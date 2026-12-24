use super::*;

#[derive(Clone, Copy)]
pub(super) struct Clock {
    #[cfg(not(target_arch = "wasm32"))]
    inner: std::time::Instant,
}

impl Clock {
    #[inline]
    pub(super) fn now() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            inner: std::time::Instant::now(),
        }
    }

    #[inline]
    #[cfg_attr(target_arch = "wasm32", allow(clippy::unused_self))]
    pub(super) fn elapsed(self) -> Duration {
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

/// What [`execute`] measures as it fights.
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

pub(in crate::fight) struct Execution {
    pub(in crate::fight) simulation: Simulation,
    pub(in crate::fight) writer: McfrWriter,
    numbering: mechcore_mcfr::UnitNumbering,
    pub(in crate::fight) steps: u64,
    pub(in crate::fight) end_reason: &'static str,
    pub(in crate::fight) first_divergence: Option<u32>,
    #[cfg(feature = "archive")]
    pub(in crate::fight) divergent_tick: Option<DivergentTick>,
    pub(in crate::fight) costs: Costs,
}

impl Execution {
    fn settlement(&self) -> Result<mechcore_mcfr::Settlement> {
        self.simulation.settlement()
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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
    let config = &catalog.config;
    let generation_started = Clock::now();
    let execution = execute(
        layout,
        catalog,
        seed,
        record,
        #[cfg(feature = "archive")]
        None,
        Some(replay_layout),
        parallelism,
        cancel,
    )?;
    let settlement = execution.settlement()?;
    let identities = match record {
        Record::Hash => mechcore_mcfr::Identities::default(),
        Record::File(_) | Record::Memory => execution.simulation.identities(&execution.numbering),
    };
    let Execution {
        simulation,
        writer,
        steps,
        end_reason,
        first_divergence,
        costs,
        ..
    } = execution;
    debug_assert!(first_divergence.is_none());
    let finish_started = Clock::now();
    let (hashes, recording) = match record {
        Record::Memory => {
            let recording = writer.finish_in_memory(settlement, identities)?;
            (recording.hashes().clone(), Some(recording))
        }
        Record::Hash | Record::File(_) => (writer.finish(&settlement, &identities)?, None),
    };
    let output = match record {
        Record::File(path) => Some(path),
        Record::Hash | Record::Memory => None,
    };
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
    let finish = finish_started.elapsed();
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
    let execution = execute(
        layout,
        catalog,
        seed,
        Record::Hash,
        Some(recording),
        None,
        crate::Parallelism::Serial,
        cancel,
    )?;
    let identities_equal = execution
        .first_divergence
        .is_none()
        .then(|| execution.simulation.identities(&execution.numbering) == *recording.identities());
    let settlement = execution
        .first_divergence
        .is_none()
        .then(|| execution.settlement())
        .transpose()?;
    let Execution {
        writer,
        steps,
        first_divergence,
        divergent_tick,
        ..
    } = execution;
    let simulation_hashes = if first_divergence.is_none() {
        Some(writer.finish(
            settlement.as_ref().expect("a complete execution settled"),
            &mechcore_mcfr::Identities::default(),
        )?)
    } else {
        None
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
            tick_count: u32::try_from(steps)
                .map_err(|_| Error::new("simulation tick count exceeds u32"))?,
            complete: first_divergence.is_none(),
        },
        first_divergence,
        divergent_tick,
    })
}

#[allow(clippy::too_many_arguments)]
pub(in crate::fight) fn execute(
    layout: &CompiledLayout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    record: Record<'_>,
    #[cfg(feature = "archive")] recording: Option<&McfrReader>,
    replay_layout: Option<&mechcore_document::Layout>,
    parallelism: crate::Parallelism,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Execution> {
    if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
        return Err(Error::cancelled("simulation cancelled"));
    }
    let config = &catalog.config;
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
    let mut costs = Costs::default();
    let prepare_started = Clock::now();
    let mut simulation = Simulation::new_unprepared_with_catalog(layout, catalog, seed)?;
    simulation.parallelism = parallelism;
    let mut writer = writer(record, replay_layout, seed, config, &context)?;
    simulation.prepare_and_enter_fight()?;
    costs.prepare = prepare_started.elapsed();
    let mut numbering = mechcore_mcfr::UnitNumbering::default();
    #[cfg(not(target_arch = "wasm32"))]
    let (
        ticks,
        mut end_reason,
        RecorderOutcome {
            mut first_divergence,
            #[cfg(feature = "archive")]
            mut divergent_tick,
        },
    ) = execute_pipelined(
        &mut simulation,
        &mut writer,
        &mut numbering,
        #[cfg(feature = "archive")]
        recording,
        &mut costs,
        cancel,
    )?;
    #[cfg(target_arch = "wasm32")]
    let (
        ticks,
        mut end_reason,
        RecorderOutcome {
            mut first_divergence,
            #[cfg(feature = "archive")]
            mut divergent_tick,
        },
    ) = execute_inline(
        &mut simulation,
        &mut writer,
        &mut numbering,
        &mut costs,
        cancel,
    )?;
    let steps = if let Some(div_tick) = first_divergence {
        end_reason = "first_divergence";
        u64::from(div_tick)
    } else {
        u64::from(ticks)
    };
    #[cfg(feature = "archive")]
    if first_divergence.is_none()
        && let Some(recording) = recording
        && steps < u64::from(recording.tick_count())
    {
        let tick = u32::try_from(steps)
            .map_err(|_| Error::new("tick index exceeds u32"))?
            .checked_add(1)
            .ok_or_else(|| Error::new("tick index overflow"))?;
        first_divergence = Some(tick);
        divergent_tick = Some(DivergentTick {
            recording: Some(recording.tick(tick)?),
            simulation: None,
        });
        end_reason = "first_divergence";
    }
    #[cfg(not(feature = "archive"))]
    let _ = (&mut end_reason, &mut first_divergence);
    Ok(Execution {
        simulation,
        writer,
        numbering,
        steps,
        end_reason,
        first_divergence,
        #[cfg(feature = "archive")]
        divergent_tick,
        costs,
    })
}

#[cfg(not(target_arch = "wasm32"))]
const RECORD_CHANNEL_CAPACITY: usize = 32;

#[cfg(not(target_arch = "wasm32"))]
struct RecordedTick {
    tick: u32,
    state: WorldSnapshot,
    events: TransitionEvents,
}

struct RecorderOutcome {
    first_divergence: Option<u32>,
    #[cfg(feature = "archive")]
    divergent_tick: Option<DivergentTick>,
}

#[cfg(target_arch = "wasm32")]
fn execute_inline(
    simulation: &mut Simulation,
    writer: &mut McfrWriter,
    numbering: &mut mechcore_mcfr::UnitNumbering,
    costs: &mut Costs,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(u32, &'static str, RecorderOutcome)> {
    let (ticks, end_reason) = advance_fight(
        simulation,
        cancel,
        |simulation, tick, mut events, step_started| {
            let stepped = step_started.elapsed();
            let snapshot_started = Clock::now();
            let state = simulation.recorded(tick, numbering, &mut events.events);
            costs.snapshot += snapshot_started.elapsed();
            costs.stepped(tick, stepped, state.live_units.len());
            let record_started = Clock::now();
            writer.append_canonical_tick(state, &events)?;
            costs.record += record_started.elapsed();
            Ok(false)
        },
    )?;
    Ok((
        ticks,
        end_reason,
        RecorderOutcome {
            first_divergence: None,
            #[cfg(feature = "archive")]
            divergent_tick: None,
        },
    ))
}

#[cfg(not(target_arch = "wasm32"))]
fn run_recorder_loop(
    rx: &std::sync::mpsc::Receiver<RecordedTick>,
    writer: &mut McfrWriter,
    #[cfg(feature = "archive")] recording: Option<&McfrReader>,
    stop_early: &std::sync::atomic::AtomicBool,
) -> Result<RecorderOutcome> {
    use std::sync::atomic::Ordering;

    #[cfg_attr(not(feature = "archive"), allow(unused_mut))]
    let mut first_divergence = None;
    #[cfg(feature = "archive")]
    let mut divergent_tick = None;
    while let Ok(RecordedTick {
        tick,
        state,
        events,
    }) = rx.recv()
    {
        #[cfg(feature = "archive")]
        if let Some(recording) = recording {
            let tick_hashes = match writer.append_canonical_tick_ref(&state, &events) {
                Ok(hashes) => hashes,
                Err(err) => {
                    stop_early.store(true, Ordering::Release);
                    return Err(err.into());
                }
            };
            let expected_hash = if tick <= recording.tick_count() {
                match recording.tick_hash(tick) {
                    Ok(hash) => Some(hash),
                    Err(err) => {
                        stop_early.store(true, Ordering::Release);
                        return Err(err.into());
                    }
                }
            } else {
                None
            };
            if expected_hash.as_deref() != Some(&tick_hashes.tick_hash) {
                let recording_slice = if expected_hash.is_some() {
                    match recording.tick(tick) {
                        Ok(slice) => Some(slice),
                        Err(err) => {
                            stop_early.store(true, Ordering::Release);
                            return Err(err.into());
                        }
                    }
                } else {
                    None
                };
                first_divergence = Some(tick);
                divergent_tick = Some(DivergentTick {
                    recording: recording_slice,
                    simulation: Some(TickSlice {
                        tick,
                        state,
                        events,
                        tick_hash: tick_hashes.tick_hash,
                    }),
                });
                stop_early.store(true, Ordering::Release);
                break;
            }
            continue;
        }
        #[cfg(not(feature = "archive"))]
        let _ = tick;
        if let Err(err) = writer.append_canonical_tick(state, &events) {
            stop_early.store(true, Ordering::Release);
            return Err(err.into());
        }
    }
    Ok(RecorderOutcome {
        first_divergence,
        #[cfg(feature = "archive")]
        divergent_tick,
    })
}

/// Runs the simulation loop on the calling thread while overlapping canonical
/// hashing, optional recording comparison, and Parquet encoding on a scoped
/// consumer thread fed through a bounded channel.
#[cfg(not(target_arch = "wasm32"))]
fn execute_pipelined(
    simulation: &mut Simulation,
    writer: &mut McfrWriter,
    numbering: &mut mechcore_mcfr::UnitNumbering,
    #[cfg(feature = "archive")] recording: Option<&McfrReader>,
    costs: &mut Costs,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(u32, &'static str, RecorderOutcome)> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    };

    let (tx, rx) = sync_channel::<RecordedTick>(RECORD_CHANNEL_CAPACITY);
    let stop_early = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let stop_ref = &stop_early;
        let recorder = scope.spawn(move || {
            run_recorder_loop(
                &rx,
                writer,
                #[cfg(feature = "archive")]
                recording,
                stop_ref,
            )
        });

        let mut sender = Some(tx);
        let sim_result = advance_fight(
            simulation,
            cancel,
            |simulation, tick, mut events, step_started| {
                let stepped = step_started.elapsed();
                let snapshot_started = Clock::now();
                let state = simulation.recorded(tick, numbering, &mut events.events);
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
        let drain_started = Clock::now();
        drop(sender.take());
        let recorder_result = match recorder.join() {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        costs.record += drain_started.elapsed();

        let (ticks, end_reason) = sim_result?;
        let outcome = recorder_result?;
        Ok((ticks, end_reason, outcome))
    })
}

pub(super) fn fight_ticks() -> u64 {
    FIGHT_TIME_SECONDS
        .saturating_mul(TIME_UNITS_PER_SECOND)
        .div_ceil(LOGIC_TICK_TIME_UNITS)
}

/// Advances a prepared fight through settlement. A recording comparison can
/// stop at the first divergent tick by returning true from the observer.
pub(super) fn advance_fight(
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
        tick: u32,
        numbering: &mut mechcore_mcfr::UnitNumbering,
        events: &mut [Event],
    ) -> WorldSnapshot {
        let mut state = self.snapshot();
        state.canonicalize();
        if tick == 1 {
            *numbering = mechcore_mcfr::UnitNumbering::of_first_snapshot(&state, events);
        } else {
            numbering.number_new_units(&state, events);
        }
        numbering.apply(&mut state, events);
        state
    }
}

/// The writer a fight records into: a recording at a path or in memory,
/// which embeds the replay layout under the seed the fight ran with, or only
/// the hash.
fn writer(
    record: Record<'_>,
    replay_layout: Option<&mechcore_document::Layout>,
    seed: i32,
    config: &SimulationConfig,
    context: &DurableContext,
) -> Result<McfrWriter> {
    let path = match record {
        Record::Hash => return McfrWriter::hash_only(context).map_err(Into::into),
        Record::File(path) => Some(path),
        Record::Memory => None,
    };
    let mut replay_layout = replay_layout
        .ok_or_else(|| Error::new("a recorded fight requires a replay layout"))?
        .clone();
    replay_layout.seed = Some(seed);
    match path {
        #[cfg(feature = "archive")]
        Some(path) => McfrWriter::create(
            path,
            Producer::Simulator,
            &config.game_build,
            context,
            &replay_layout,
        )
        .map_err(Into::into),
        #[cfg(not(feature = "archive"))]
        Some(_) => Err(Error::new(
            "writing MCFR archive files requires the `archive` Cargo feature",
        )),
        None => McfrWriter::in_memory(
            Producer::Simulator,
            &config.game_build,
            context,
            &replay_layout,
        )
        .map_err(Into::into),
    }
}
