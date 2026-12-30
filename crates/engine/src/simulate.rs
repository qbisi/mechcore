//! Battle simulation, MCFR recording/comparison orchestration, zero-tick
//! deployment previews, and settlement extraction.

use std::{
    ops::ControlFlow,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

use mechcore_document::{Fight, Layout};
use mechcore_frame::{AbortReason, FrameHeader, FrameSink, Identities, Settlement, TickFrame};
use mechcore_mcfr::{HashSink, Hashes, MemoryRecording, MemorySink, Recording, TickSlice};
#[cfg(feature = "archive")]
use mechcore_mcfr::{McfrReader, McfrWriter};
pub use mechcore_simulation::{
    ObservationPlan, Parallelism, Phases, SimulationCatalog, SimulationOptions, SimulationProfile,
    SlowestStep, StreamSimulationResult, TeamResult,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    error::{Error, Result},
    outcome,
};

/// Where a simulated fight's canonical frames go.
#[derive(Clone, Copy, Debug)]
pub enum Record<'a> {
    /// Nowhere: only its MCFR semantic hash is kept.
    Hash,
    /// An MCFR archive written at this path, which must not exist yet.
    /// Requires the `archive` Cargo feature; rejected at runtime without it.
    File(&'a Path),
    /// Kept in memory and handed back as [`SimulationResult::recording`].
    Memory,
}

/// Settled result of a single-round [`simulate_with`] run.
#[derive(Debug, Serialize)]
pub struct SimulationResult {
    pub schema: &'static str,
    pub game_build: String,
    pub seed: i32,
    pub seed_source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub end_reason: &'static str,
    pub steps: u64,
    pub simulated_duration_milliseconds: u64,
    pub winner: Option<&'static str>,
    pub draw: bool,
    pub teams: Vec<TeamResult>,
    pub hashes: Hashes,
    pub profiling: SimulationProfile,
    /// The recording, when `Record::Memory` was requested.
    #[serde(skip)]
    pub recording: Option<MemoryRecording>,
}

/// Result of comparing a live simulation against an MCFR recording on disk.
#[derive(Debug, Clone, Serialize)]
pub struct SimulationComparison {
    pub schema: &'static str,
    pub game_build: String,
    pub seed: i32,
    pub equal: bool,
    pub identities_equal: Option<bool>,
    pub recording: TimelineSummary,
    pub simulation: TimelineSummary,
    pub first_divergence: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub divergent_tick: Option<DivergentTick>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelineSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
    pub tick_count: u32,
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DivergentTick {
    pub recording: Option<TickSlice>,
    pub simulation: Option<TickSlice>,
}

/// Result of an observed simulation (`until` + `collect`).
#[derive(Clone, Debug)]
pub struct ObservationOutput {
    pub tick: u32,
    pub stop: Value,
    pub settled: bool,
    pub collect: serde_json::Map<String, Value>,
}

fn build_simulation_result<T>(
    streamed: StreamSimulationResult<T>,
    output: Option<&Path>,
    hashes: Hashes,
    recording: Option<MemoryRecording>,
) -> Result<SimulationResult> {
    #[cfg(not(target_arch = "wasm32"))]
    let verify_started = std::time::Instant::now();
    #[cfg(feature = "archive")]
    let (file_size_bytes, member_sizes_bytes) = if let Some(path) = output {
        let published = McfrReader::published(path).map_err(|e| Error::from_mcfr(&e))?;
        if published.hashes != hashes {
            return Err(Error::failed(
                "published MCFR hashes changed after reopening",
            ));
        }
        (
            Some(published.file_size_bytes),
            Some(published.member_sizes_bytes),
        )
    } else {
        (None, None)
    };
    #[cfg(not(feature = "archive"))]
    let (file_size_bytes, member_sizes_bytes) = (None, None);

    let mut profiling = streamed.profiling;
    #[cfg(not(target_arch = "wasm32"))]
    if output.is_some() {
        let verify_ms = verify_started.elapsed().as_secs_f64() * 1_000.0;
        profiling.phases_milliseconds.finish += verify_ms;
        profiling.generation_duration_milliseconds += verify_ms;
        if profiling.generation_duration_milliseconds > 0.0 {
            #[allow(
                clippy::cast_precision_loss,
                reason = "a millisecond count stays far below f64's exact integer range"
            )]
            {
                profiling.simulation_to_real_time_rate = streamed.simulated_duration_milliseconds
                    as f64
                    / profiling.generation_duration_milliseconds;
            }
        }
    }
    profiling.file_size_bytes = file_size_bytes;
    profiling.member_sizes_bytes = member_sizes_bytes;

    Ok(SimulationResult {
        schema: "mechcore.simulation-result",
        game_build: streamed.game_build,
        seed: streamed.seed,
        seed_source: streamed.seed_source,
        output: output.map(|path| path.display().to_string()),
        end_reason: streamed.end_reason,
        steps: streamed.steps,
        simulated_duration_milliseconds: streamed.simulated_duration_milliseconds,
        winner: streamed.winner,
        draw: streamed.draw,
        teams: streamed.teams,
        hashes,
        profiling,
        recording,
    })
}

/// Simulates `layout` against an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
/// [`crate::error::ErrorKind::Refused`] if the build mismatches, the layout is
/// invalid, or the simulator refuses an unmodeled mechanic.
pub(crate) fn simulate_with(
    catalog: &SimulationCatalog,
    layout: &Layout,
    record: Record<'_>,
    options: &SimulationOptions<'_>,
) -> Result<SimulationResult> {
    catalog
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;
    match record {
        Record::Hash => {
            let mut streamed = mechcore_simulation::simulate_into_pipelined(
                catalog,
                layout,
                options,
                HashSink::new(),
            )
            .map_err(|error| Error::from_simulation(&error))?;
            let hashes = streamed
                .output
                .take()
                .ok_or_else(|| Error::failed("hash sink stopped early"))?;
            build_simulation_result(streamed, None, hashes, None)
        }
        Record::Memory => {
            let mut layout_for_sink = layout.clone();
            if let Some(seed) = options.seed {
                layout_for_sink.seed = Some(seed);
            }
            let mut streamed = mechcore_simulation::simulate_into_pipelined(
                catalog,
                layout,
                options,
                MemorySink::new(Arc::clone(&catalog.document), layout_for_sink),
            )
            .map_err(|error| Error::from_simulation(&error))?;
            let recording = streamed
                .output
                .take()
                .ok_or_else(|| Error::failed("memory sink stopped early"))?;
            let hashes = recording.hashes().clone();
            build_simulation_result(streamed, None, hashes, Some(recording))
        }
        Record::File(path) => {
            #[cfg(feature = "archive")]
            {
                let mut layout_for_sink = layout.clone();
                if let Some(seed) = options.seed {
                    layout_for_sink.seed = Some(seed);
                }
                let mut streamed = mechcore_simulation::simulate_into_pipelined(
                    catalog,
                    layout,
                    options,
                    McfrWriter::for_archive(path, Arc::clone(&catalog.document), layout_for_sink),
                )
                .map_err(|error| Error::from_simulation(&error))?;
                let hashes = streamed
                    .output
                    .take()
                    .ok_or_else(|| Error::failed("archive writer stopped early"))?;
                build_simulation_result(streamed, Some(path), hashes, None)
            }
            #[cfg(not(feature = "archive"))]
            {
                let _ = path;
                Err(Error::refused(
                    "writing MCFR archive files requires the `archive` Cargo feature",
                ))
            }
        }
    }
}

/// Simulates `layout` to completion against an explicit [`SimulationCatalog`]
/// and returns its settled [`Fight`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] if the build mismatches or the
/// simulator refuses an unmodeled mechanic, or
/// [`crate::error::ErrorKind::Failed`] if the fight did not settle.
pub(crate) fn fight_outcome_with(
    catalog: &SimulationCatalog,
    layout: Layout,
    cancel: &AtomicBool,
) -> Result<Fight> {
    catalog
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;
    let plan = ObservationPlan::parse(None, None).map_err(Error::failed)?;
    let observation = plan
        .run(catalog, &layout, cancel)
        .map_err(|error| Error::from_simulation(&error))?;
    let evidence = observation
        .evidence
        .ok_or_else(|| Error::failed("fight did not settle"))?;
    outcome::observed_with(&catalog.document, layout, evidence, observation.tick)
}

/// Simulates `layout` to completion in memory against an explicit
/// [`SimulationCatalog`] with cooperative cancellation.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] when the build mismatches or the
/// simulator refuses an unmodeled mechanic, or
/// [`crate::error::ErrorKind::Failed`] if no recording was produced.
pub(crate) fn simulate_recording_with(
    catalog: &SimulationCatalog,
    layout: &Layout,
    seed: Option<i32>,
    parallelism: Parallelism,
    cancel: &AtomicBool,
) -> Result<(SimulationResult, MemoryRecording)> {
    let options = SimulationOptions::default()
        .with_seed(seed)
        .with_parallelism(parallelism)
        .with_cancel(cancel);
    let mut result = simulate_with(catalog, layout, Record::Memory, &options)?;
    let recording = result
        .recording
        .take()
        .ok_or_else(|| Error::failed("the simulator kept no recording of the fight"))?;
    Ok((result, recording))
}

#[cfg(feature = "archive")]
struct CompareOutput {
    hashes: Option<Hashes>,
    identities_equal: Option<bool>,
}

#[cfg(feature = "archive")]
struct CompareSink<'a> {
    hasher: HashSink,
    recording: &'a McfrReader,
    divergence: &'a mut Option<(u32, DivergentTick)>,
}

#[cfg(feature = "archive")]
impl FrameSink for CompareSink<'_> {
    type Output = CompareOutput;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        self.hasher.on_start(header)
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        let _ = self.hasher.on_tick(frame)?;
        let tick = frame.tick;
        let tick_hash = self
            .hasher
            .last_tick_hash_hex()
            .expect("hasher recorded tick");
        let expected_hash = if tick <= self.recording.tick_count() {
            Some(
                self.recording
                    .tick_hash(tick)
                    .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?,
            )
        } else {
            None
        };
        if expected_hash.as_deref() != Some(tick_hash.as_str()) {
            let recording_slice = if expected_hash.is_some() {
                Some(
                    self.recording
                        .tick(tick)
                        .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?,
                )
            } else {
                None
            };
            *self.divergence = Some((
                tick,
                DivergentTick {
                    recording: recording_slice,
                    simulation: Some(TickSlice {
                        tick,
                        state: frame.state.clone(),
                        events: frame.events.clone(),
                        tick_hash,
                    }),
                },
            ));
            return Ok(ControlFlow::Break(()));
        }
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<CompareOutput> {
        if self.hasher.tick_count() < self.recording.tick_count() {
            let div_tick = self
                .hasher
                .tick_count()
                .checked_add(1)
                .ok_or_else(|| mechcore_frame::Error::invalid("tick index overflow"))?;
            let recording_slice = self
                .recording
                .tick(div_tick)
                .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?;
            *self.divergence = Some((
                div_tick,
                DivergentTick {
                    recording: Some(recording_slice),
                    simulation: None,
                },
            ));
            self.hasher.on_abort(AbortReason::EarlyStop);
            return Ok(CompareOutput {
                hashes: None,
                identities_equal: None,
            });
        }
        let hashes = self.hasher.on_finish(identities, settlement)?;
        let identities_equal = Some(*identities == *self.recording.identities());
        Ok(CompareOutput {
            hashes: Some(hashes),
            identities_equal,
        })
    }

    fn on_abort(self, reason: AbortReason) {
        self.hasher.on_abort(reason);
    }
}

/// Simulates the layout embedded in an MCFR against an explicit [`SimulationCatalog`]
/// and compares canonical ticks directly.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled, or
/// [`crate::error::ErrorKind::Refused`] on build mismatch or simulation refusal.
#[cfg(feature = "archive")]
pub(crate) fn compare_recording_with(
    catalog: &SimulationCatalog,
    recording: &McfrReader,
    cancel: &AtomicBool,
) -> Result<SimulationComparison> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Error::cancelled("simulation cancelled"));
    }
    catalog
        .document
        .require_build(Some(recording.game_build()))
        .map_err(Error::refused)?;
    let seed = recording.layout().seed.ok_or_else(|| {
        Error::refused("embedded layout has no seed, so the recording cannot be reproduced")
    })?;
    let options = SimulationOptions::default()
        .with_seed(Some(seed))
        .with_cancel(cancel);
    let mut divergence = None;
    let execution = mechcore_simulation::simulate_into_pipelined(
        catalog,
        recording.layout(),
        &options,
        CompareSink {
            hasher: HashSink::new(),
            recording,
            divergence: &mut divergence,
        },
    )
    .map_err(|error| Error::from_simulation(&error))?;
    let (first_divergence, divergent_tick) = match divergence {
        Some((tick, slice)) => (Some(tick), Some(slice)),
        None => (None, None),
    };
    let (simulation_hashes, identities_equal) = match execution.output {
        Some(CompareOutput {
            hashes,
            identities_equal,
        }) => (hashes, identities_equal),
        None => (None, None),
    };
    Ok(SimulationComparison {
        schema: "mechcore.sim-compare-result",
        game_build: execution.game_build,
        seed,
        identities_equal,
        equal: identities_equal == Some(true)
            && simulation_hashes
                .as_ref()
                .is_some_and(|hashes| hashes == recording.hashes()),
        recording: TimelineSummary {
            result_hash: Some(recording.hashes().result_hash.clone()),
            tick_count: recording.tick_count(),
            complete: true,
        },
        simulation: TimelineSummary {
            result_hash: simulation_hashes.map(|hashes| hashes.result_hash),
            tick_count: u32::try_from(execution.steps)
                .map_err(|_| Error::failed("simulation tick count exceeds u32"))?,
            complete: first_divergence.is_none(),
        },
        first_divergence,
        divergent_tick,
    })
}

/// Computes the zero-tick pre-search deployment preview for `layout` against
/// an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
/// [`crate::error::ErrorKind::Refused`] if the layout fails placement
/// compilation or build checks, or [`crate::error::ErrorKind::Failed`] on
/// unexpected internal error.
pub(crate) fn preview_layout_with(
    catalog: &SimulationCatalog,
    layout: Layout,
    cancel: &AtomicBool,
) -> Result<Value> {
    let plan = ObservationPlan::parse(Some(json!({"tick": 0})), Some(json!({"board": "preview"})))
        .map_err(Error::failed)?;
    let mut output =
        simulate_observed_with(catalog, layout, true, plan, cancel, Parallelism::Serial)?;
    output
        .collect
        .remove("board")
        .ok_or_else(|| Error::failed("preview observation returned no board payload"))
}

/// Runs an [`ObservationPlan`] against `layout` and an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] when `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] when build validation, layout
/// compilation, or simulation fails (with `sites` preserved on simulator
/// refusals), or [`crate::error::ErrorKind::Failed`] on internal errors.
pub(crate) fn simulate_observed_with(
    catalog: &SimulationCatalog,
    layout: Layout,
    is_tick_zero: bool,
    plan: ObservationPlan,
    cancel: &AtomicBool,
    parallelism: Parallelism,
) -> Result<ObservationOutput> {
    catalog
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;

    if is_tick_zero {
        catalog.document.compile_placement_layout(layout.clone())
    } else {
        catalog.document.compile_layout(layout.clone())
    }
    .map_err(Error::refused)?;

    let outcome_names = plan.outcome_names();
    let mut observation = plan
        .run_with_parallelism(catalog, &layout, cancel, parallelism)
        .map_err(|error| {
            let err = Error::from_simulation(&error);
            if err.kind() == crate::error::ErrorKind::Refused {
                err.with_details(json!({"status": "unresolved"}))
            } else {
                err
            }
        })?;
    if !outcome_names.is_empty()
        && let Some(evidence) = observation.evidence.take()
    {
        let fight =
            outcome::observed_expanded_with(&catalog.document, layout, evidence, observation.tick)?;
        let value = serde_json::to_value(&fight.outcome)
            .map_err(|error| Error::failed(format!("cannot serialize outcome: {error}")))?;
        for name in outcome_names {
            observation.values.insert(name, value.clone());
        }
    }
    Ok(ObservationOutput {
        tick: observation.tick,
        stop: observation.stop,
        settled: observation.settled,
        collect: observation.values.into_iter().collect(),
    })
}
