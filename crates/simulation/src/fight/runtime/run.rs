use std::ops::ControlFlow;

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

/// Output of streaming a single-round simulation directly into a [`FrameSink`].
#[derive(Debug)]
pub struct StreamSimulationResult<T> {
    pub game_build: String,
    pub seed: i32,
    pub seed_source: &'static str,
    pub steps: u64,
    pub simulated_duration_milliseconds: u64,
    pub end_reason: &'static str,
    pub winner: Option<&'static str>,
    pub draw: bool,
    pub teams: Vec<TeamResult>,
    pub profiling: SimulationProfile,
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
    /// Where the generation went: the phases add up to it.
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
    /// Consuming each tick in the downstream sink.
    pub record: f64,
    /// Closing the sink, and optionally verifying a published archive.
    pub finish: f64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SlowestStep {
    pub tick: u32,
    pub milliseconds: f64,
    pub live_units: u64,
}

/// What [`execute_into_inline`] / [`execute_into_pipelined`] measures as it fights.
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

    #[cfg(not(target_arch = "wasm32"))]
    fn merge_steps(&mut self, steps: &Self) {
        self.step += steps.step;
        self.snapshot += steps.snapshot;
        self.unit_ticks += steps.unit_ticks;
        self.peak_live_units = self.peak_live_units.max(steps.peak_live_units);
        if steps.slowest_step.0 > self.slowest_step.0 {
            self.slowest_step = steps.slowest_step;
        }
    }
}

struct StreamExecution<T> {
    simulation: Option<Box<Simulation>>,
    steps: u64,
    end_reason: &'static str,
    output: Option<T>,
    costs: Costs,
    finish: Duration,
}

/// Internal consumer adapter unifying plain [`FrameSink`] (zero annotation
/// allocation) and [`AnnotatedFrameSink`] execution paths.
trait StreamConsumer: Sized {
    type Output;
    type Payload: Send;
    const COLLECT_ANNOTATIONS: bool;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()>;
    fn make_payload(
        frame: TickFrame,
        annotations: Option<mechcore_frame::TickAnnotations>,
    ) -> Self::Payload;
    fn payload_tick(payload: &Self::Payload) -> u32;
    fn on_payload(&mut self, payload: &Self::Payload) -> mechcore_frame::Result<ControlFlow<()>>;
    fn on_finish(
        self,
        identities: &mechcore_frame::Identities,
        settlement: &mechcore_frame::Settlement,
    ) -> mechcore_frame::Result<Self::Output>;
    fn on_abort(self, reason: AbortReason);
}

struct PlainConsumer<S>(S);

impl<S: FrameSink> StreamConsumer for PlainConsumer<S> {
    type Output = S::Output;
    type Payload = TickFrame;
    const COLLECT_ANNOTATIONS: bool = false;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        self.0.on_start(header)
    }

    fn make_payload(
        frame: TickFrame,
        _annotations: Option<mechcore_frame::TickAnnotations>,
    ) -> Self::Payload {
        frame
    }

    fn payload_tick(payload: &Self::Payload) -> u32 {
        payload.tick
    }

    fn on_payload(&mut self, payload: &Self::Payload) -> mechcore_frame::Result<ControlFlow<()>> {
        self.0.on_tick(payload)
    }

    fn on_finish(
        self,
        identities: &mechcore_frame::Identities,
        settlement: &mechcore_frame::Settlement,
    ) -> mechcore_frame::Result<Self::Output> {
        self.0.on_finish(identities, settlement)
    }

    fn on_abort(self, reason: AbortReason) {
        self.0.on_abort(reason);
    }
}

struct AnnotatedConsumer<S>(S);

impl<S: mechcore_frame::AnnotatedFrameSink> StreamConsumer for AnnotatedConsumer<S> {
    type Output = S::Output;
    type Payload = (TickFrame, mechcore_frame::TickAnnotations);
    const COLLECT_ANNOTATIONS: bool = true;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        self.0.on_start(header)
    }

    fn make_payload(
        frame: TickFrame,
        annotations: Option<mechcore_frame::TickAnnotations>,
    ) -> Self::Payload {
        (frame, annotations.unwrap_or_default())
    }

    fn payload_tick(payload: &Self::Payload) -> u32 {
        payload.0.tick
    }

    fn on_payload(&mut self, payload: &Self::Payload) -> mechcore_frame::Result<ControlFlow<()>> {
        self.0.on_tick(mechcore_frame::AnnotatedTick {
            frame: &payload.0,
            annotations: &payload.1,
        })
    }

    fn on_finish(
        self,
        identities: &mechcore_frame::Identities,
        settlement: &mechcore_frame::Settlement,
    ) -> mechcore_frame::Result<Self::Output> {
        self.0.on_finish(identities, settlement)
    }

    fn on_abort(self, reason: AbortReason) {
        self.0.on_abort(reason);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_into_inline<S: FrameSink>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let started = Clock::now();
    let execution = execute_into_inline(
        layout,
        catalog,
        seed,
        parallelism,
        cancel,
        PlainConsumer(sink),
    )?;
    Ok(build_stream_result(
        catalog,
        seed,
        seed_source,
        started,
        execution,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_into_pipelined<S: FrameSink + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let started = Clock::now();
    let execution = execute_into_pipelined(
        layout,
        catalog,
        seed,
        parallelism,
        cancel,
        PlainConsumer(sink),
    )?;
    Ok(build_stream_result(
        catalog,
        seed,
        seed_source,
        started,
        execution,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_annotated_into_inline<S: mechcore_frame::AnnotatedFrameSink>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let started = Clock::now();
    let execution = execute_into_inline(
        layout,
        catalog,
        seed,
        parallelism,
        cancel,
        AnnotatedConsumer(sink),
    )?;
    Ok(build_stream_result(
        catalog,
        seed,
        seed_source,
        started,
        execution,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_annotated_into_pipelined<S: mechcore_frame::AnnotatedFrameSink + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let started = Clock::now();
    let execution = execute_into_pipelined(
        layout,
        catalog,
        seed,
        parallelism,
        cancel,
        AnnotatedConsumer(sink),
    )?;
    Ok(build_stream_result(
        catalog,
        seed,
        seed_source,
        started,
        execution,
    ))
}

fn build_stream_result<T>(
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
    started: Clock,
    execution: StreamExecution<T>,
) -> StreamSimulationResult<T> {
    let generation_duration = started.elapsed();
    let simulated_duration_milliseconds = execution
        .steps
        .saturating_mul(LOGIC_TICK_TIME_UNITS)
        .saturating_mul(1_000)
        / TIME_UNITS_PER_SECOND;
    #[allow(
        clippy::cast_precision_loss,
        reason = "a millisecond count stays far below f64's exact integer range"
    )]
    let simulation_to_real_time_rate =
        simulated_duration_milliseconds as f64 / generation_duration.as_secs_f64() / 1_000.0;
    let (winner, draw, teams) = if let Some(simulation) = execution.simulation.as_ref() {
        let winner = simulation.winner().map(team_name);
        let teams = simulation
            .actors
            .values()
            .map(|actor| TeamResult {
                team: team_name(actor.placement.team),
                unit: actor.placement.type_name.clone(),
                alive: actor.alive(),
                remaining_life: actor.life,
                max_life: actor.stats.max_life(),
            })
            .collect();
        (winner, winner.is_none(), teams)
    } else {
        (None, false, Vec::new())
    };
    let costs = &execution.costs;
    StreamSimulationResult {
        game_build: catalog.config.game_build.clone(),
        seed,
        seed_source,
        steps: execution.steps,
        simulated_duration_milliseconds,
        end_reason: execution.end_reason,
        winner,
        draw,
        teams,
        profiling: SimulationProfile {
            generation_duration_milliseconds: milliseconds(generation_duration),
            simulation_to_real_time_rate,
            phases_milliseconds: Phases {
                prepare: milliseconds(costs.prepare),
                step: milliseconds(costs.step),
                snapshot: milliseconds(costs.snapshot),
                record: milliseconds(costs.record),
                finish: milliseconds(execution.finish),
            },
            unit_ticks: costs.unit_ticks,
            peak_live_units: costs.peak_live_units,
            step_milliseconds_per_tick: per(milliseconds(costs.step), execution.steps),
            step_microseconds_per_unit_tick: per(
                milliseconds(costs.step) * 1_000.0,
                costs.unit_ticks,
            ),
            slowest_step: SlowestStep {
                tick: costs.slowest_step.1,
                milliseconds: milliseconds(costs.slowest_step.0),
                live_units: costs.slowest_step.2,
            },
            file_size_bytes: None,
            member_sizes_bytes: None,
        },
        output: execution.output,
    }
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

fn build_frame_header(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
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
    Ok(FrameHeader {
        producer: Producer::Simulator,
        game_build: catalog.document.build.clone(),
        pack_fingerprint: Some(catalog.document.fingerprint.clone()),
        context,
    })
}

fn abort_for_error<C: StreamConsumer>(sink: C, error: &Error) {
    let reason = if error.is_cancelled() {
        AbortReason::Cancelled
    } else {
        AbortReason::ProducerFailed(error.to_string())
    };
    sink.on_abort(reason);
}

enum PreparedStream<C> {
    Ready {
        simulation: Box<Simulation>,
        sink: C,
        numbering: mechcore_frame::UnitNumbering,
    },
    StoppedEarly,
}

#[allow(clippy::too_many_arguments)]
fn prepare_stream_execution<C: StreamConsumer>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    mut sink: C,
    costs: &mut Costs,
) -> Result<PreparedStream<C>> {
    if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
        sink.on_abort(AbortReason::Cancelled);
        return Err(Error::cancelled("simulation cancelled"));
    }
    let header = match build_frame_header(layout, catalog, seed) {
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
    if C::COLLECT_ANNOTATIONS {
        simulation.enable_annotations();
    }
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
    let numbering = mechcore_frame::UnitNumbering::of_initial_snapshot(&s0);
    let ann0 = if C::COLLECT_ANNOTATIONS {
        simulation.emit_s0_annotations();
        let mut ann = simulation.take_tick_annotations();
        numbering.apply_annotations(&mut ann);
        Some(ann)
    } else {
        None
    };
    costs.snapshot += snapshot_started.elapsed();
    let record_started = Clock::now();
    let frame0 = TickFrame {
        tick: 0,
        state: s0,
        events: TransitionEvents { events: Vec::new() },
    };
    let payload0 = C::make_payload(frame0, ann0);
    let flow = match sink.on_payload(&payload0) {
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
        return Ok(PreparedStream::StoppedEarly);
    }
    Ok(PreparedStream::Ready {
        simulation: Box::new(simulation),
        sink,
        numbering,
    })
}

fn finish_stream<C: StreamConsumer>(
    simulation: Box<Simulation>,
    numbering: &mechcore_frame::UnitNumbering,
    sink: C,
    ticks: u32,
    end_reason: &'static str,
    costs: Costs,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<StreamExecution<C::Output>> {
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
        simulation: Some(simulation),
        steps: u64::from(ticks),
        end_reason,
        output: Some(output),
        costs,
        finish,
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_into_inline<C: StreamConsumer>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: C,
) -> Result<StreamExecution<C::Output>> {
    let mut costs = Costs::default();
    let (mut simulation, mut sink, mut numbering) = match prepare_stream_execution(
        layout,
        catalog,
        seed,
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
        PreparedStream::StoppedEarly => {
            return Ok(StreamExecution {
                simulation: None,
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
            let ann = if C::COLLECT_ANNOTATIONS {
                let mut ann = simulation.take_tick_annotations();
                numbering.apply_annotations(&mut ann);
                Some(ann)
            } else {
                None
            };
            costs.snapshot += snapshot_started.elapsed();
            costs.stepped(tick, stepped, state.live_units.len());
            let record_started = Clock::now();
            let frame = TickFrame {
                tick,
                state,
                events,
            };
            let payload = C::make_payload(frame, ann);
            let flow = sink.on_payload(&payload)?;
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
                simulation: None,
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
fn execute_into_pipelined<C: StreamConsumer + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: C,
) -> Result<StreamExecution<C::Output>> {
    execute_into_inline(layout, catalog, seed, parallelism, cancel, sink)
}

#[cfg(not(target_arch = "wasm32"))]
const RECORD_CHANNEL_CAPACITY: usize = 32;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
struct StepCost {
    tick: u32,
    step: Duration,
    snapshot: Duration,
    live_units: usize,
}

#[cfg(not(target_arch = "wasm32"))]
enum ConsumerOutcome<C> {
    Streaming(C, Costs),
    StoppedEarly { tick: u32, step_costs: Costs },
    Cancelled,
    ProducerAborted,
}

#[cfg(not(target_arch = "wasm32"))]
fn run_consumer_loop<C: StreamConsumer>(
    rx: &std::sync::mpsc::Receiver<(C::Payload, StepCost)>,
    mut sink: C,
    stop_early: &std::sync::atomic::AtomicBool,
    producer_aborted: &std::sync::atomic::AtomicBool,
    abort_reason: &std::sync::Mutex<Option<AbortReason>>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<ConsumerOutcome<C>> {
    use std::sync::atomic::Ordering;

    let mut step_costs = Costs::default();
    while let Ok((payload, step_cost)) = rx.recv() {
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
        let tick = C::payload_tick(&payload);
        step_costs.snapshot += step_cost.snapshot;
        step_costs.stepped(step_cost.tick, step_cost.step, step_cost.live_units);
        match sink.on_payload(&payload) {
            Ok(ControlFlow::Continue(())) => {}
            Ok(ControlFlow::Break(())) => {
                stop_early.store(true, Ordering::Release);
                sink.on_abort(AbortReason::EarlyStop);
                return Ok(ConsumerOutcome::StoppedEarly { tick, step_costs });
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
    Ok(ConsumerOutcome::Streaming(sink, step_costs))
}

/// Runs the simulation loop on the calling thread while overlapping sink
/// consumption (hashing, Parquet encoding, comparison, or timeline projection)
/// on a scoped consumer thread fed through a bounded channel.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn execute_into_pipelined<C: StreamConsumer + Send>(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    sink: C,
) -> Result<StreamExecution<C::Output>> {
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
        PreparedStream::StoppedEarly => {
            return Ok(StreamExecution {
                simulation: None,
                steps: 0,
                end_reason: "early_stop",
                output: None,
                costs,
                finish: Duration::ZERO,
            });
        }
    };

    let (tx, rx) = sync_channel::<(C::Payload, StepCost)>(RECORD_CHANNEL_CAPACITY);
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
                let ann = if C::COLLECT_ANNOTATIONS {
                    let mut ann = simulation.take_tick_annotations();
                    numbering.apply_annotations(&mut ann);
                    Some(ann)
                } else {
                    None
                };
                let snapshot = snapshot_started.elapsed();
                let step_cost = StepCost {
                    tick,
                    step: stepped,
                    snapshot,
                    live_units: state.live_units.len(),
                };
                let record_started = Clock::now();
                if stop_early.load(Ordering::Acquire) {
                    costs.record += record_started.elapsed();
                    return Ok(true);
                }
                let payload = C::make_payload(
                    TickFrame {
                        tick,
                        state,
                        events,
                    },
                    ann,
                );
                let send_res = sender
                    .as_ref()
                    .expect("sender stays open until loop completes")
                    .send((payload, step_cost));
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
        ConsumerOutcome::Streaming(sink, step_costs) => {
            costs.merge_steps(&step_costs);
            finish_stream(
                simulation, &numbering, sink, ticks, end_reason, costs, cancel,
            )
        }
        ConsumerOutcome::StoppedEarly { tick, step_costs } => {
            costs.merge_steps(&step_costs);
            Ok(StreamExecution {
                simulation: None,
                steps: u64::from(tick),
                end_reason: "early_stop",
                output: None,
                costs,
                finish: Duration::ZERO,
            })
        }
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
    mut observe: impl FnMut(&mut Simulation, u32, TransitionEvents, Clock) -> Result<bool>,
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
        numbering: &mut mechcore_frame::UnitNumbering,
        events: &mut [Event],
    ) -> WorldSnapshot {
        let mut state = self.snapshot();
        state.canonicalize();
        numbering.number_new_units(&state, events);
        numbering.apply(&mut state, events);
        state
    }
}
