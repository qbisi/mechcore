//! CLI archive orchestration and streaming comparison.
use mechcore_document::{Fight, FightHash, Layout, Source, fight::Trajectory};
use mechcore_engine::{
    Error, MechEngine, Result, SimulationOptions, StreamSimulationResult,
    simulate::{SimulationProfile, TeamResult},
};
use mechcore_frame::{
    AbortReason, FrameHeader, FrameSink, HASH_PROFILE, HashSink, Hashes, Identities, Producer,
    Settlement, TickFrame,
};
use mechcore_mcfr::{EvidenceDetail, McfrReader, McfrWriter, TickSlice, settlement_evidence};
use serde::Serialize;
use std::{
    ops::ControlFlow,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

fn archive_error(error: mechcore_mcfr::Error) -> Error {
    match error {
        mechcore_mcfr::Error::Invalid(message) => Error::refused(message),
        mechcore_mcfr::Error::Cancelled(message) => Error::cancelled(message),
        other => Error::failed(other.to_string()),
    }
}

pub(crate) fn open(engine: &MechEngine, path: &Path) -> Result<McfrReader> {
    McfrReader::open_with(path, engine.rules())
        .map_err(|error| Error::refused(format!("cannot read {}: {error}", path.display())))
}

pub(crate) fn fight(engine: &MechEngine, path: &Path, expanded: bool) -> Result<Fight> {
    read_fight(engine, &open(engine, path)?, expanded)
}

pub(crate) fn read_fight(
    engine: &MechEngine,
    reader: &McfrReader,
    expanded: bool,
) -> Result<Fight> {
    let detail = if expanded {
        EvidenceDetail::Expanded
    } else {
        EvidenceDetail::Compact
    };
    let source = match reader.producer() {
        Producer::Game => Source::Game,
        Producer::Simulator => Source::Simulator,
    };
    let trajectory = Trajectory {
        ticks: reader.terminal_tick(),
        hash: FightHash {
            profile: HASH_PROFILE.to_owned(),
            result: reader.hashes().result_hash.clone(),
        },
    };
    engine.project_fight(
        reader.layout().clone(),
        settlement_evidence(reader, detail).map_err(archive_error)?,
        trajectory,
        source,
        expanded,
    )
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

fn build_simulation_result<T>(
    streamed: StreamSimulationResult<T>,
    output: Option<&Path>,
    hashes: Hashes,
    verify_started: std::time::Instant,
    file_sizes: (Option<u64>, Option<std::collections::BTreeMap<String, u64>>),
) -> SimulationResult {
    let mut profiling = streamed.profiling;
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
    profiling.file_size_bytes = file_sizes.0;
    profiling.member_sizes_bytes = file_sizes.1;

    SimulationResult {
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
    }
}

pub(crate) fn simulate_with(
    engine: &MechEngine,
    layout: &Layout,
    record: Option<&Path>,
    options: &SimulationOptions<'_>,
) -> Result<SimulationResult> {
    match record {
        None => {
            let mut streamed = engine.simulate_into(layout, options, HashSink::new())?;
            let hashes = streamed
                .output
                .take()
                .ok_or_else(|| Error::failed("hash sink stopped early"))?;
            Ok(build_simulation_result(
                streamed,
                None,
                hashes,
                std::time::Instant::now(),
                (None, None),
            ))
        }
        Some(path) => {
            let mut layout_for_sink = layout.clone();
            if let Some(seed) = options.seed {
                layout_for_sink.seed = Some(seed);
            }
            let mut streamed = engine.simulate_into(
                layout,
                options,
                McfrWriter::for_archive(path, Arc::clone(engine.rules()), layout_for_sink),
            )?;
            let hashes = streamed
                .output
                .take()
                .ok_or_else(|| Error::failed("archive writer stopped early"))?;
            let verify_started = std::time::Instant::now();
            let published = McfrReader::published(path).map_err(archive_error)?;
            if published.hashes != hashes {
                return Err(Error::failed(
                    "published MCFR hashes changed after reopening",
                ));
            }
            Ok(build_simulation_result(
                streamed,
                Some(path),
                hashes,
                verify_started,
                (
                    Some(published.file_size_bytes),
                    Some(published.member_sizes_bytes),
                ),
            ))
        }
    }
}
struct CompareOutput {
    hashes: Option<Hashes>,
    identities_equal: Option<bool>,
}

struct CompareSink<'a> {
    hasher: HashSink,
    recording: &'a McfrReader,
    divergence: &'a mut Option<(u32, DivergentTick)>,
}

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

pub(crate) fn compare_recording_with(
    engine: &MechEngine,
    recording: &McfrReader,
    cancel: &AtomicBool,
) -> Result<SimulationComparison> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Error::cancelled("simulation cancelled"));
    }
    engine
        .rules()
        .require_build(Some(recording.game_build()))
        .map_err(Error::refused)?;
    let seed = recording.layout().seed.ok_or_else(|| {
        Error::refused("embedded layout has no seed, so the recording cannot be reproduced")
    })?;
    let options = SimulationOptions::default()
        .with_seed(Some(seed))
        .with_cancel(cancel);
    let mut divergence = None;
    let execution = engine.simulate_into(
        recording.layout(),
        &options,
        CompareSink {
            hasher: HashSink::new(),
            recording,
            divergence: &mut divergence,
        },
    )?;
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

#[cfg(test)]
#[path = "recording_tests.rs"]
mod tests;
