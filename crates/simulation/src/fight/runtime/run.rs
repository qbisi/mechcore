use std::ops::ControlFlow;
use std::sync::Arc;

use super::*;

#[derive(Clone, Copy)]
pub(in crate::fight) struct Clock {
    #[cfg(not(target_arch = "wasm32"))]
    inner: std::time::Instant,
}

impl Clock {
    #[inline]
    pub(in crate::fight) fn now() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            inner: std::time::Instant::now(),
        }
    }

    #[inline]
    #[cfg_attr(target_arch = "wasm32", allow(clippy::unused_self))]
    pub(in crate::fight) fn elapsed(self) -> Duration {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.elapsed()
        }
        #[cfg(target_arch = "wasm32")]
        {
            Duration::ZERO
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamResult {
    pub team: &'static str,
    pub unit: String,
    pub alive: bool,
    pub remaining_life: i64,
    pub max_life: i64,
}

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
    /// The timeline, when it was asked to be kept in memory.
    #[serde(skip)]
    pub recording: Option<MemoryRecording>,
}

/// Output of streaming a single-round simulation directly into a [`FrameSink`].
#[derive(Debug)]
pub struct StreamSimulationResult<T> {
    pub seed: i32,
    pub seed_source: &'static str,
    pub steps: u64,
    pub end_reason: &'static str,
    /// `Some(output)` when the stream finished naturally via `FrameSink::on_finish`;
    /// `None` when the sink returned `ControlFlow::Break(())` and aborted with
    /// `AbortReason::EarlyStop`.
    pub output: Option<T>,
}

/// What a fight cost to compute, for following the simulator's speed from one
/// change to the next.
#[derive(Debug, Clone, Serialize)]
pub struct SimulationProfile {
    pub generation_duration_milliseconds: f64,
    pub simulation_to_real_time_rate: f64,
    /// Where the generation went: the four phases add up to it.
    pub phases_milliseconds: Phases,
    /// Live units summed over every tick: the fight's size, which the step's
    /// cost grows with.
    pub unit_ticks: u64,
    /// The most units alive on one tick.
    pub peak_live_units: u64,
    /// The step phase over the ticks fought.
    pub step_milliseconds_per_tick: f64,
    /// The step phase over the unit-ticks fought.
    pub step_microseconds_per_unit_tick: f64,
    /// The tick whose step took longest.
    pub slowest_step: SlowestStep,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_sizes_bytes: Option<BTreeMap<String, u64>>,
}

/// Where a fight's generation went, in milliseconds.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Phases {
    /// Building the scene and its first targets, before the first tick.
    pub prepare: f64,
    /// Advancing the fight a tick: the rules themselves.
    pub step: f64,
    /// Reading each tick's state out of the fight and putting it in order.
    pub snapshot: f64,
    /// Hashing each tick and, for a kept recording, storing it.
    pub record: f64,
    /// Closing the recording, and reopening a written one to check it.
    pub finish: f64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SlowestStep {
    pub tick: u32,
    pub milliseconds: f64,
    pub live_units: u64,
}

/// What [`execute_into`] measures as it fights.
#[derive(Default)]
pub(in crate::fight) struct Costs {
    prepare: Duration,
    step: Duration,
    snapshot: Duration,
    record: Duration,
    unit_ticks: u64,
    peak_live_units: u64,
    slowest_step: (Duration, u32, u64),
}

impl Costs {
    /// Counts one tick's step and the units alive after it.
    fn stepped(&mut self, tick: u32, took: Duration, live_units: usize) {
        let live_units = u64::try_from(live_units).unwrap_or(u64::MAX);
        self.step += took;
        self.unit_ticks += live_units;
        self.peak_live_units = self.peak_live_units.max(live_units);
        if took > self.slowest_step.0 {
            self.slowest_step = (took, tick, live_units);
        }
    }
}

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

struct StreamExecution<T> {
    simulation: Simulation,
    steps: u64,
    end_reason: &'static str,
    output: Option<T>,
    costs: Costs,
    finish: Duration,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    record: Record<'_>,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<SimulationResult> {
    let generation_started = Clock::now();
    match record {
        Record::Hash => {
            let execution = execute_into_pipelined(
                layout,
                catalog,
                seed,
                replay_layout,
                parallelism,
                cancel,
                HashSink::new(),
            )?;
            let hashes = execution
                .output
                .ok_or_else(|| Error::new("hash sink stopped early"))?;
            build_simulation_result(
                catalog,
                seed,
                seed_source,
                None,
                generation_started,
                &execution.simulation,
                execution.steps,
                execution.end_reason,
                &execution.costs,
                execution.finish,
                hashes,
                None,
            )
        }
        Record::Memory => {
            let execution = execute_into_pipelined(
                layout,
                catalog,
                seed,
                replay_layout,
                parallelism,
                cancel,
                MemorySink::new(Arc::clone(&catalog.document)),
            )?;
            let recording = execution
                .output
                .ok_or_else(|| Error::new("memory sink stopped early"))?;
            let hashes = recording.hashes().clone();
            build_simulation_result(
                catalog,
                seed,
                seed_source,
                None,
                generation_started,
                &execution.simulation,
                execution.steps,
                execution.end_reason,
                &execution.costs,
                execution.finish,
                hashes,
                Some(recording),
            )
        }
        Record::File(path) => {
            #[cfg(feature = "archive")]
            {
                let execution = execute_into_pipelined(
                    layout,
                    catalog,
                    seed,
                    replay_layout,
                    parallelism,
                    cancel,
                    McfrWriter::for_archive(path, Arc::clone(&catalog.document)),
                )?;
                let hashes = execution
                    .output
                    .ok_or_else(|| Error::new("archive writer stopped early"))?;
                build_simulation_result(
                    catalog,
                    seed,
                    seed_source,
                    Some(path),
                    generation_started,
                    &execution.simulation,
                    execution.steps,
                    execution.end_reason,
                    &execution.costs,
                    execution.finish,
                    hashes,
                    None,
                )
            }
            #[cfg(not(feature = "archive"))]
            {
                let _ = path;
                Err(Error::new(
                    "writing MCFR archive files requires the `archive` Cargo feature",
                ))
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_into_inline<S: FrameSink>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let execution = execute_into_inline(
        layout,
        catalog,
        seed,
        replay_layout,
        parallelism,
        cancel,
        sink,
    )?;
    Ok(StreamSimulationResult {
        seed,
        seed_source,
        steps: execution.steps,
        end_reason: execution.end_reason,
        output: execution.output,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_into_pipelined<S: FrameSink + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let execution = execute_into_pipelined(
        layout,
        catalog,
        seed,
        replay_layout,
        parallelism,
        cancel,
        sink,
    )?;
    Ok(StreamSimulationResult {
        seed,
        seed_source,
        steps: execution.steps,
        end_reason: execution.end_reason,
        output: execution.output,
    })
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(feature = "archive"), allow(clippy::unnecessary_wraps))]
fn build_simulation_result(
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    output: Option<&std::path::Path>,
    generation_started: Clock,
    simulation: &Simulation,
    steps: u64,
    end_reason: &'static str,
    costs: &Costs,
    finish_elapsed: Duration,
    hashes: Hashes,
    recording: Option<MemoryRecording>,
) -> Result<SimulationResult> {
    let config = &catalog.config;
    let verify_started = Clock::now();
    #[cfg(feature = "archive")]
    let (file_size_bytes, member_sizes_bytes) = if let Some(path) = output {
        let published = mechcore_mcfr::McfrReader::published(path)?;
        if published.hashes != hashes {
            return Err(Error::new("published MCFR hashes changed after reopening"));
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
    let finish = finish_elapsed + verify_started.elapsed();
    let generation_duration = generation_started.elapsed();
    let simulated_duration_milliseconds = steps
        .saturating_mul(LOGIC_TICK_TIME_UNITS)
        .saturating_mul(1_000)
        / TIME_UNITS_PER_SECOND;
    #[allow(
        clippy::cast_precision_loss,
        reason = "a millisecond count stays far below f64's exact integer range"
    )]
    let simulation_to_real_time_rate =
        simulated_duration_milliseconds as f64 / generation_duration.as_secs_f64() / 1_000.0;
    let winner = simulation.winner().map(team_name);
    Ok(SimulationResult {
        schema: "mechcore.simulation-result",
        game_build: config.game_build.clone(),
        seed,
        seed_source,
        output: output.map(|path| path.display().to_string()),
        end_reason,
        steps,
        simulated_duration_milliseconds,
        winner,
        draw: winner.is_none(),
        teams: simulation
            .actors
            .values()
            .map(|actor| TeamResult {
                team: team_name(actor.placement.team),
                unit: actor.placement.type_name.clone(),
                alive: actor.alive(),
                remaining_life: actor.life,
                max_life: actor.stats.max_life(),
            })
            .collect(),
        hashes,
        profiling: SimulationProfile {
            generation_duration_milliseconds: milliseconds(generation_duration),
            simulation_to_real_time_rate,
            phases_milliseconds: Phases {
                prepare: milliseconds(costs.prepare),
                step: milliseconds(costs.step),
                snapshot: milliseconds(costs.snapshot),
                record: milliseconds(costs.record),
                finish: milliseconds(finish),
            },
            unit_ticks: costs.unit_ticks,
            peak_live_units: costs.peak_live_units,
            step_milliseconds_per_tick: per(milliseconds(costs.step), steps),
            step_microseconds_per_unit_tick: per(
                milliseconds(costs.step) * 1_000.0,
                costs.unit_ticks,
            ),
            slowest_step: SlowestStep {
                tick: costs.slowest_step.1,
                milliseconds: milliseconds(costs.slowest_step.0),
                live_units: costs.slowest_step.2,
            },
            file_size_bytes,
            member_sizes_bytes,
        },
        recording,
    })
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

/// A total over a count, zero over none.
#[allow(
    clippy::cast_precision_loss,
    reason = "a tick or unit-tick count stays far below f64's exact integer range"
)]
fn per(total: f64, count: u64) -> f64 {
    if count == 0 {
        0.0
    } else {
        total / count as f64
    }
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

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_mcfr::Result<()> {
        self.hasher.on_start(header)
    }

    fn on_tick(
        &mut self,
        tick: u32,
        state: &WorldSnapshot,
        events: &TransitionEvents,
    ) -> mechcore_mcfr::Result<ControlFlow<()>> {
        let _ = self.hasher.on_tick(tick, state, events)?;
        let tick_hash = self
            .hasher
            .last_tick_hash_hex()
            .expect("hasher recorded tick");
        let expected_hash = if tick <= self.recording.tick_count() {
            Some(self.recording.tick_hash(tick)?)
        } else {
            None
        };
        if expected_hash.as_deref() != Some(tick_hash.as_str()) {
            let recording_slice = if expected_hash.is_some() {
                Some(self.recording.tick(tick)?)
            } else {
                None
            };
            *self.divergence = Some((
                tick,
                DivergentTick {
                    recording: recording_slice,
                    simulation: Some(TickSlice {
                        tick,
                        state: state.clone(),
                        events: events.clone(),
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
        identities: &mechcore_mcfr::Identities,
        settlement: &Settlement,
    ) -> mechcore_mcfr::Result<CompareOutput> {
        if self.hasher.tick_count() < self.recording.tick_count() {
            let div_tick = self
                .hasher
                .tick_count()
                .checked_add(1)
                .ok_or_else(|| mechcore_mcfr::Error::invalid("tick index overflow"))?;
            *self.divergence = Some((
                div_tick,
                DivergentTick {
                    recording: Some(self.recording.tick(div_tick)?),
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

#[cfg(feature = "archive")]
pub(crate) fn compare(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    recording: &McfrReader,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<SimulationComparison> {
    let config = &catalog.config;
    if recording.game_build() != config.game_build {
        return Err(Error::new(format!(
            "game_build mismatch: recording={}, simulation={}",
            recording.game_build(),
            config.game_build
        )));
    }
    let mut divergence = None;
    let execution = execute_into_pipelined(
        layout,
        catalog,
        seed,
        recording.layout(),
        crate::Parallelism::Serial,
        cancel,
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
        game_build: config.game_build.clone(),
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
                .map_err(|_| Error::new("simulation tick count exceeds u32"))?,
            complete: first_divergence.is_none(),
        },
        first_divergence,
        divergent_tick,
    })
}

fn build_frame_header(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    replay_layout: &mechcore_document::Layout,
) -> Result<FrameHeader> {
    let divisor = gcd(LOGIC_TICK_TIME_UNITS, TIME_UNITS_PER_SECOND);
    let context = DurableContext {
        logic_step: Rational {
            numerator: u32::try_from(LOGIC_TICK_TIME_UNITS / divisor)
                .map_err(|_| Error::new("logic-step numerator exceeds u32"))?,
            denominator: u32::try_from(TIME_UNITS_PER_SECOND / divisor)
                .map_err(|_| Error::new("logic-step denominator exceeds u32"))?,
        },
        time_units_per_second: u32::try_from(TIME_UNITS_PER_SECOND)
            .map_err(|_| Error::new("time units per second exceeds u32"))?,
        combat_round: layout.round,
        match_seed: seed,
    };
    let mut embedded = replay_layout.clone();
    embedded.seed = Some(seed);
    Ok(FrameHeader {
        producer: Producer::Simulator,
        game_build: catalog.document.build.clone(),
        pack_fingerprint: Some(catalog.document.fingerprint.clone()),
        context,
        layout: embedded,
    })
}

fn abort_for_error<S: FrameSink>(sink: S, error: &Error) {
    let reason = if error.is_cancelled() {
        AbortReason::Cancelled
    } else {
        AbortReason::ProducerFailed(error.to_string())
    };
    sink.on_abort(reason);
}

enum PreparedStream<S> {
    Ready {
        simulation: Simulation,
        sink: S,
        numbering: mechcore_mcfr::UnitNumbering,
    },
    StoppedEarly {
        simulation: Simulation,
    },
}

#[allow(clippy::too_many_arguments)]
fn prepare_stream_execution<S: FrameSink>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    mut sink: S,
    costs: &mut Costs,
) -> Result<PreparedStream<S>> {
    if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
        sink.on_abort(AbortReason::Cancelled);
        return Err(Error::cancelled("simulation cancelled"));
    }
    let header = match build_frame_header(layout, catalog, seed, replay_layout) {
        Ok(header) => header,
        Err(err) => {
            abort_for_error(sink, &err);
            return Err(err);
        }
    };
    let prepare_started = Clock::now();
    let mut simulation = match Simulation::new_unprepared_with_catalog(layout, catalog, seed) {
        Ok(simulation) => simulation,
        Err(err) => {
            abort_for_error(sink, &err);
            return Err(err);
        }
    };
    simulation.parallelism = parallelism;
    if let Err(err) = sink.on_start(&header) {
        let err = Error::from(err);
        abort_for_error(sink, &err);
        return Err(err);
    }
    if let Err(err) = simulation.prepare_and_enter_fight() {
        abort_for_error(sink, &err);
        return Err(err);
    }
    costs.prepare = prepare_started.elapsed();
    let snapshot_started = Clock::now();
    let mut s0 = simulation.snapshot();
    s0.canonicalize();
    let numbering = mechcore_mcfr::UnitNumbering::of_initial_snapshot(&s0);
    costs.snapshot += snapshot_started.elapsed();
    let record_started = Clock::now();
    let empty = TransitionEvents { events: Vec::new() };
    let flow = match sink.on_tick(0, &s0, &empty) {
        Ok(flow) => flow,
        Err(err) => {
            let err = Error::from(err);
            abort_for_error(sink, &err);
            return Err(err);
        }
    };
    costs.record += record_started.elapsed();
    if flow.is_break() {
        sink.on_abort(AbortReason::EarlyStop);
        return Ok(PreparedStream::StoppedEarly { simulation });
    }
    Ok(PreparedStream::Ready {
        simulation,
        sink,
        numbering,
    })
}

fn finish_stream<S: FrameSink>(
    simulation: Simulation,
    numbering: &mechcore_mcfr::UnitNumbering,
    sink: S,
    ticks: u32,
    end_reason: &'static str,
    costs: Costs,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<StreamExecution<S::Output>> {
    if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
        sink.on_abort(AbortReason::Cancelled);
        return Err(Error::cancelled("simulation cancelled"));
    }
    let finish_started = Clock::now();
    let settlement = match simulation.settlement() {
        Ok(settlement) => settlement,
        Err(err) => {
            abort_for_error(sink, &err);
            return Err(err);
        }
    };
    let identities = simulation.identities(numbering);
    if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
        sink.on_abort(AbortReason::Cancelled);
        return Err(Error::cancelled("simulation cancelled"));
    }
    let output = sink.on_finish(&identities, &settlement)?;
    let finish = finish_started.elapsed();
    Ok(StreamExecution {
        simulation,
        steps: u64::from(ticks),
        end_reason,
        output: Some(output),
        costs,
        finish,
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_into_inline<S: FrameSink>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamExecution<S::Output>> {
    let mut costs = Costs::default();
    let (mut simulation, mut sink, mut numbering) = match prepare_stream_execution(
        layout,
        catalog,
        seed,
        replay_layout,
        parallelism,
        cancel,
        sink,
        &mut costs,
    )? {
        PreparedStream::Ready {
            simulation,
            sink,
            numbering,
        } => (simulation, sink, numbering),
        PreparedStream::StoppedEarly { simulation } => {
            return Ok(StreamExecution {
                simulation,
                steps: 0,
                end_reason: "early_stop",
                output: None,
                costs,
                finish: Duration::ZERO,
            });
        }
    };
    let mut stopped_early = false;
    let sim_result = advance_fight(
        &mut simulation,
        cancel,
        |simulation, tick, mut events, step_started| {
            let stepped = step_started.elapsed();
            let snapshot_started = Clock::now();
            let state = simulation.recorded(&mut numbering, &mut events.events);
            costs.snapshot += snapshot_started.elapsed();
            costs.stepped(tick, stepped, state.live_units.len());
            let record_started = Clock::now();
            let flow = sink.on_tick(tick, &state, &events)?;
            costs.record += record_started.elapsed();
            if flow.is_break() {
                stopped_early = true;
                return Ok(true);
            }
            Ok(false)
        },
    );
    match sim_result {
        Err(err) => {
            abort_for_error(sink, &err);
            Err(err)
        }
        Ok((ticks, _)) if stopped_early => {
            sink.on_abort(AbortReason::EarlyStop);
            Ok(StreamExecution {
                simulation,
                steps: u64::from(ticks),
                end_reason: "early_stop",
                output: None,
                costs,
                finish: Duration::ZERO,
            })
        }
        Ok((ticks, end_reason)) => finish_stream(
            simulation, &numbering, sink, ticks, end_reason, costs, cancel,
        ),
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)]
fn execute_into_pipelined<S: FrameSink + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamExecution<S::Output>> {
    execute_into_inline(
        layout,
        catalog,
        seed,
        replay_layout,
        parallelism,
        cancel,
        sink,
    )
}

#[cfg(not(target_arch = "wasm32"))]
const RECORD_CHANNEL_CAPACITY: usize = 32;

#[cfg(not(target_arch = "wasm32"))]
struct RecordedTick {
    tick: u32,
    state: WorldSnapshot,
    events: TransitionEvents,
}

#[cfg(not(target_arch = "wasm32"))]
enum ConsumerOutcome<S> {
    Streaming(S),
    StoppedEarly { tick: u32 },
    Cancelled,
    ProducerAborted,
}

#[cfg(not(target_arch = "wasm32"))]
fn run_consumer_loop<S: FrameSink>(
    rx: &std::sync::mpsc::Receiver<RecordedTick>,
    mut sink: S,
    stop_early: &std::sync::atomic::AtomicBool,
    producer_aborted: &std::sync::atomic::AtomicBool,
    abort_reason: &std::sync::Mutex<Option<AbortReason>>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<ConsumerOutcome<S>> {
    use std::sync::atomic::Ordering;

    while let Ok(RecordedTick {
        tick,
        state,
        events,
    }) = rx.recv()
    {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            stop_early.store(true, Ordering::Release);
            sink.on_abort(AbortReason::Cancelled);
            return Ok(ConsumerOutcome::Cancelled);
        }
        if producer_aborted.load(Ordering::Acquire) {
            let reason = abort_reason
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .unwrap_or(AbortReason::Cancelled);
            sink.on_abort(reason);
            return Ok(ConsumerOutcome::ProducerAborted);
        }
        match sink.on_tick(tick, &state, &events) {
            Ok(ControlFlow::Continue(())) => {}
            Ok(ControlFlow::Break(())) => {
                stop_early.store(true, Ordering::Release);
                sink.on_abort(AbortReason::EarlyStop);
                return Ok(ConsumerOutcome::StoppedEarly { tick });
            }
            Err(err) => {
                stop_early.store(true, Ordering::Release);
                let err = Error::from(err);
                abort_for_error(sink, &err);
                return Err(err);
            }
        }
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        sink.on_abort(AbortReason::Cancelled);
        return Ok(ConsumerOutcome::Cancelled);
    }
    if producer_aborted.load(Ordering::Acquire) {
        let reason = abort_reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .unwrap_or(AbortReason::Cancelled);
        sink.on_abort(reason);
        return Ok(ConsumerOutcome::ProducerAborted);
    }
    Ok(ConsumerOutcome::Streaming(sink))
}

/// Runs the simulation loop on the calling thread while overlapping sink
/// consumption (hashing, Parquet encoding, comparison, or timeline projection)
/// on a scoped consumer thread fed through a bounded channel.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn execute_into_pipelined<S: FrameSink + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    replay_layout: &mechcore_document::Layout,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamExecution<S::Output>> {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    };

    let mut costs = Costs::default();
    let (mut simulation, sink, mut numbering) = match prepare_stream_execution(
        layout,
        catalog,
        seed,
        replay_layout,
        parallelism,
        cancel,
        sink,
        &mut costs,
    )? {
        PreparedStream::Ready {
            simulation,
            sink,
            numbering,
        } => (simulation, sink, numbering),
        PreparedStream::StoppedEarly { simulation } => {
            return Ok(StreamExecution {
                simulation,
                steps: 0,
                end_reason: "early_stop",
                output: None,
                costs,
                finish: Duration::ZERO,
            });
        }
    };

    let (tx, rx) = sync_channel::<RecordedTick>(RECORD_CHANNEL_CAPACITY);
    let stop_early = AtomicBool::new(false);
    let producer_aborted = AtomicBool::new(false);
    let abort_reason = Mutex::new(None::<AbortReason>);

    let (sim_result, consumer_result) = std::thread::scope(|scope| {
        let stop_ref = &stop_early;
        let aborted_ref = &producer_aborted;
        let reason_ref = &abort_reason;
        let consumer = scope
            .spawn(move || run_consumer_loop(&rx, sink, stop_ref, aborted_ref, reason_ref, cancel));

        let mut sender = Some(tx);
        let sim_result = advance_fight(
            &mut simulation,
            cancel,
            |simulation, tick, mut events, step_started| {
                let stepped = step_started.elapsed();
                let snapshot_started = Clock::now();
                let state = simulation.recorded(&mut numbering, &mut events.events);
                costs.snapshot += snapshot_started.elapsed();
                costs.stepped(tick, stepped, state.live_units.len());
                let record_started = Clock::now();
                if stop_early.load(Ordering::Acquire) {
                    costs.record += record_started.elapsed();
                    return Ok(true);
                }
                let send_res = sender
                    .as_ref()
                    .expect("sender stays open until loop completes")
                    .send(RecordedTick {
                        tick,
                        state,
                        events,
                    });
                costs.record += record_started.elapsed();
                Ok(send_res.is_err())
            },
        );
        if let Err(ref err) = sim_result {
            let reason = if err.is_cancelled() {
                AbortReason::Cancelled
            } else {
                AbortReason::ProducerFailed(err.to_string())
            };
            *abort_reason
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason);
            producer_aborted.store(true, Ordering::Release);
        }
        let drain_started = Clock::now();
        drop(sender.take());
        let consumer_result = match consumer.join() {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        costs.record += drain_started.elapsed();
        (sim_result, consumer_result)
    });

    let (ticks, end_reason) = sim_result?;
    match consumer_result? {
        ConsumerOutcome::Streaming(sink) => finish_stream(
            simulation, &numbering, sink, ticks, end_reason, costs, cancel,
        ),
        ConsumerOutcome::StoppedEarly { tick } => Ok(StreamExecution {
            simulation,
            steps: u64::from(tick),
            end_reason: "early_stop",
            output: None,
            costs,
            finish: Duration::ZERO,
        }),
        ConsumerOutcome::Cancelled => Err(Error::cancelled("simulation cancelled")),
        ConsumerOutcome::ProducerAborted => Err(Error::new("frame stream aborted unexpectedly")),
    }
}

pub(in crate::fight) fn fight_ticks() -> u64 {
    FIGHT_TIME_SECONDS
        .saturating_mul(TIME_UNITS_PER_SECOND)
        .div_ceil(LOGIC_TICK_TIME_UNITS)
}

/// Advances a prepared fight through settlement. A sink or observer can stop
/// early by returning `true` from `observe`.
pub(in crate::fight) fn advance_fight(
    simulation: &mut Simulation,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    mut observe: impl FnMut(&Simulation, u32, TransitionEvents, Clock) -> Result<bool>,
) -> Result<(u32, &'static str)> {
    let max_steps = fight_ticks();
    let mut tick = 0_u32;
    while u64::from(tick) < max_steps {
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(Error::cancelled("simulation cancelled"));
        }
        let started = Clock::now();
        let events = simulation.step(u64::from(tick))?;
        tick = tick
            .checked_add(1)
            .ok_or_else(|| Error::new("tick index exceeds u32"))?;
        simulation.close_tick()?;
        if observe(simulation, tick, events, started)? {
            return Ok((tick, "observer"));
        }
        if simulation.ready_to_finish() {
            return Ok((tick, "natural_module_drain"));
        }
    }
    simulation.stop_fight()?;
    Ok((tick, "forced_time_limit"))
}

impl Simulation {
    /// Deployed IDs come from S(0). Dynamic IDs follow snapshot order,
    /// then creation order for units absent from their first snapshot.
    fn recorded(
        &self,
        numbering: &mut mechcore_mcfr::UnitNumbering,
        events: &mut [Event],
    ) -> WorldSnapshot {
        let mut state = self.snapshot();
        state.canonicalize();
        numbering.number_new_units(&state, events);
        numbering.apply(&mut state, events);
        state
    }
}
