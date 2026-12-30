//! Movement-transition (`Locomotion` / `Underground`) timeline projection.

use mechcore_document::{CompiledCatalog, Layout};
use mechcore_mcfr::{BuffRemovedReason, ObjectKind, ObjectRef};

use super::{
    Locomotion, LocomotionTransition, LocomotionTransitionKind, PreemptiveSpan, TickSpan,
    TimelineEvent, TimelineEventPayload, Track, Underground, UndergroundTransition,
    UndergroundTransitionKind, UnitSpan, layout_side_techs,
};

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "validated positive locomotion durations on the 1/2000 s grid fit u64 and i64 Q32.32"
)]
fn locomotion_seconds_to_q32(secs: f64) -> i64 {
    const TIME_UNITS_PER_SECOND: f64 = 2_000.0;
    const TIME_UNITS_PER_SECOND_SCALE: i128 = 2_000;
    let units = (secs.max(0.0) * TIME_UNITS_PER_SECOND).round() as u64;
    i64::try_from(
        i128::from(units) * i128::from(mechcore_modpack::fixed::Q32_ONE)
            / TIME_UNITS_PER_SECOND_SCALE,
    )
    .unwrap_or(i64::MAX)
}

/// Computes the exact logic-tick count required for `update_transition` to
/// finish a timed movement transition of `duration_q32` under the kernel's
/// `fpoint_greater_or_equal(elapsed_q32, duration_q32)` completion semantics.
fn locomotion_completion_ticks(duration_q32: i64) -> u32 {
    use mechcore_modpack::fixed::{LOGIC_DELTA_RAW, fpoint_less_than};

    if duration_q32 <= 43 {
        return 1;
    }
    let threshold = duration_q32.saturating_sub(43);
    let mut ticks = (threshold - 1) / LOGIC_DELTA_RAW + 1;
    while ticks > 1 && !fpoint_less_than((ticks - 1).saturating_mul(LOGIC_DELTA_RAW), duration_q32)
    {
        ticks -= 1;
    }
    while fpoint_less_than(ticks.saturating_mul(LOGIC_DELTA_RAW), duration_q32) {
        ticks = ticks.saturating_add(1);
    }
    u32::try_from(ticks.max(1)).unwrap_or(u32::MAX)
}

/// Exact tick offset from exit start at which movement visibility releases
/// (`0` when `fpoint_greater_or_equal(0, reveal_q32)` releases on exit start).
fn locomotion_reveal_ticks(reveal_q32: i64) -> u32 {
    if mechcore_modpack::fixed::fpoint_less_than(0, reveal_q32) {
        locomotion_completion_ticks(reveal_q32)
    } else {
        0
    }
}

fn is_tick_in_spans(spans: &[TickSpan], tick: u32) -> bool {
    spans
        .iter()
        .any(|span| span.from <= tick && tick <= span.to)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ExitOutcome {
    duration_ticks: u32,
    reveal_ticks: Option<u32>,
}

#[derive(Clone, Copy)]
struct ObservedExitRun {
    from: u32,
    to: u32,
    len: u32,
    reveal_offset: Option<u32>,
    vis_dropped_at_next: bool,
}

trait LocomotionTracker {
    fn on_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        len: u32,
        completed: bool,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32;
    /// Evaluates a 1-tick `Transitioning` run that could otherwise be an
    /// `Idle -> Attacking` pass-through (when `idle_to_attack_passthrough` is
    /// enabled and `next_motion` is neither `Moving` nor `Attacking`). Returns
    /// `Some(duration)` when the run is a completed 1-tick Enter whose
    /// `enter_finish` callback overrode motion to `Stopped` or `Idle` (advancing
    /// deterministic callback state), or `None` to discard it as a pass-through
    /// without mutating tracker state.
    fn on_ambiguous_one_tick_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> Option<u32>;
    fn on_exit(
        &mut self,
        run: ObservedExitRun,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32;
}

fn guard_is_trackable(
    machine: &mechcore_modpack::CompiledBehavior,
    loco: &mechcore_modpack::CompiledMovementMachine,
    allow_movement_states: bool,
    allow_from_travel: bool,
    guard: &mechcore_modpack::CompiledGuard,
) -> bool {
    use mechcore_modpack::{CompiledGuard, behaviors::BehaviorMachineKind};
    match guard {
        CompiledGuard::Always
        | CompiledGuard::EmpDisabled
        | CompiledGuard::OddTick
        | CompiledGuard::Counter { .. }
        | CompiledGuard::Cycles { .. } => true,
        CompiledGuard::FromTravel => allow_from_travel,
        CompiledGuard::InState { slot } if allow_movement_states => machine
            .machine_states
            .get(usize::from(*slot))
            .is_some_and(|st| {
                st.machine == BehaviorMachineKind::Movement
                    && loco.exported_states.iter().any(|name| name == &st.state)
            }),
        CompiledGuard::Not(inner) => guard_is_trackable(
            machine,
            loco,
            allow_movement_states,
            allow_from_travel,
            inner,
        ),
        CompiledGuard::All(list) | CompiledGuard::Any(list) => list.iter().all(|g| {
            guard_is_trackable(machine, loco, allow_movement_states, allow_from_travel, g)
        }),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_trackable_guard(
    machine: &mechcore_modpack::CompiledBehavior,
    guard: &mechcore_modpack::CompiledGuard,
    counter: i32,
    cycles: i32,
    emp_disabled: bool,
    from_travel: bool,
    tick: u32,
    state_values: &[(&str, bool)],
) -> bool {
    use mechcore_modpack::{
        CompiledGuard,
        behaviors::{BehaviorMachineKind, CompareOp},
    };
    let compare_i32 = |op: CompareOp, lhs: i32, rhs: i32| match op {
        CompareOp::Lt => lhs < rhs,
        CompareOp::Le => lhs <= rhs,
        CompareOp::Eq => lhs == rhs,
        CompareOp::Ne => lhs != rhs,
        CompareOp::Ge => lhs >= rhs,
        CompareOp::Gt => lhs > rhs,
    };
    match guard {
        CompiledGuard::Always => true,
        CompiledGuard::EmpDisabled => emp_disabled,
        CompiledGuard::OddTick => tick % 2 == 1,
        CompiledGuard::FromTravel => from_travel,
        CompiledGuard::InState { slot } => machine
            .machine_states
            .get(usize::from(*slot))
            .is_some_and(|st| {
                st.machine == BehaviorMachineKind::Movement
                    && state_values
                        .iter()
                        .find_map(|&(name, val)| (name == st.state).then_some(val))
                        .unwrap_or(false)
            }),
        CompiledGuard::Counter { op, value } => compare_i32(*op, counter, *value),
        CompiledGuard::Cycles { op, value } => compare_i32(*op, cycles, *value),
        CompiledGuard::Not(inner) => !eval_trackable_guard(
            machine,
            inner,
            counter,
            cycles,
            emp_disabled,
            from_travel,
            tick,
            state_values,
        ),
        CompiledGuard::All(list) => list.iter().all(|g| {
            eval_trackable_guard(
                machine,
                g,
                counter,
                cycles,
                emp_disabled,
                from_travel,
                tick,
                state_values,
            )
        }),
        CompiledGuard::Any(list) => list.iter().any(|g| {
            eval_trackable_guard(
                machine,
                g,
                counter,
                cycles,
                emp_disabled,
                from_travel,
                tick,
                state_values,
            )
        }),
        _ => false,
    }
}

fn extract_scale_multipliers_from_actions(
    machine: &mechcore_modpack::CompiledBehavior,
    actions: &[mechcore_modpack::CompiledBehaviorAction],
    scale_action: &str,
) -> Vec<i64> {
    use mechcore_modpack::{
        CompiledBehaviorAction, CompiledMachineArg, behaviors::BehaviorMachineKind,
    };
    let mut out = Vec::new();
    for act in actions {
        if let CompiledBehaviorAction::MachineAction { slot } = *act
            && let Some(call) = machine.machine_actions.get(usize::from(slot))
            && call.machine == BehaviorMachineKind::Movement
            && call.action == scale_action
            && let Some(rate_arg) = call.params.get("rate")
        {
            let rate_q32 = match *rate_arg {
                CompiledMachineArg::ScalarQ32 { q32, .. } => q32,
                CompiledMachineArg::Int(v) if (-1..=0).contains(&v) => v << 32,
                CompiledMachineArg::Int(_) | CompiledMachineArg::Bool(_) => continue,
            };
            let remaining = mechcore_modpack::fixed::Q32_ONE
                .saturating_add(rate_q32.clamp(-mechcore_modpack::fixed::Q32_ONE, 0));
            out.push(remaining);
        }
    }
    out
}

fn apply_counter_actions(
    actions: &[mechcore_modpack::CompiledBehaviorAction],
    counter: &mut i32,
    cycles: &mut i32,
) {
    use mechcore_modpack::CompiledBehaviorAction;
    for act in actions {
        match *act {
            CompiledBehaviorAction::SetCounter { value } => *counter = value,
            CompiledBehaviorAction::AddCounter { by } => *counter = counter.saturating_add(by),
            CompiledBehaviorAction::SetCounterLinear { base, step } => {
                *counter = base.saturating_add(cycles.saturating_mul(step));
            }
            CompiledBehaviorAction::AddCycles { by } => *cycles = cycles.saturating_add(by),
            _ => {}
        }
    }
}

#[derive(Clone)]
struct DeterministicScaleBehavior<'a> {
    machine: &'a mechcore_modpack::CompiledBehavior,
    affected_by_emp: bool,
    state: usize,
    counter: i32,
    cycles: i32,
    emp_disabled: bool,
}

impl DeterministicScaleBehavior<'_> {
    fn is_trackable(
        machine: &mechcore_modpack::CompiledBehavior,
        loco: &mechcore_modpack::CompiledMovementMachine,
    ) -> bool {
        use mechcore_modpack::{
            CompiledTrigger,
            behaviors::{BehaviorHook, BehaviorMachineKind},
        };
        // Only timed Enter/Exit transitions emit observable `TRANSITIONING` frames
        // in `motion[]`; behaviors subscribing to immediate (0-tick) movement events
        // fall back to conservative static analysis instead of silently desyncing.
        let exported_events = [
            loco.enter_duration().and_then(|_| loco.enter_start_event()),
            loco.enter_duration()
                .and_then(|_| loco.enter_finish_event()),
            loco.exit_duration().and_then(|_| loco.exit_start_event()),
            loco.exit_duration().and_then(|_| loco.exit_finish_event()),
        ];
        machine.transitions.iter().all(|tr| {
            let (trigger_ok, allow_movement_states, allow_from_travel) = match tr.on {
                CompiledTrigger::MachineEvent { slot } => (
                    machine
                        .machine_events
                        .get(usize::from(slot))
                        .is_some_and(|ev| {
                            ev.machine == BehaviorMachineKind::Movement
                                && exported_events.contains(&Some(ev.event.as_str()))
                        }),
                    true,
                    false,
                ),
                CompiledTrigger::Hook(
                    BehaviorHook::OnEmpDisabled
                    | BehaviorHook::OnEmpEnabled
                    | BehaviorHook::OnFightStart,
                ) => (true, false, false),
                CompiledTrigger::Hook(BehaviorHook::OnUnitJoined) => (true, false, true),
                CompiledTrigger::Hook(_) => (false, false, false),
            };
            trigger_ok
                && guard_is_trackable(
                    machine,
                    loco,
                    allow_movement_states,
                    allow_from_travel,
                    &tr.guard,
                )
        })
    }

    const fn is_paused(&self) -> bool {
        self.emp_disabled
            && !matches!(
                self.machine.emp_policy,
                mechcore_modpack::behaviors::BehaviorEmpPolicy::Explicit
            )
    }

    fn reset(
        &mut self,
        initial_emp_raw: bool,
        activation_tick: u32,
        activation_hook: Option<mechcore_modpack::behaviors::BehaviorHook>,
        from_travel: bool,
    ) {
        self.state = self.machine.initial_state;
        self.counter = 0;
        self.cycles = 0;
        self.emp_disabled = initial_emp_raw && self.affected_by_emp;
        if !self.is_paused()
            && let Some(st) = self.machine.states.get(self.state)
        {
            apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
        }
        if self.emp_disabled
            && self.machine.emp_policy == mechcore_modpack::behaviors::BehaviorEmpPolicy::Explicit
        {
            self.fire_hook(
                mechcore_modpack::behaviors::BehaviorHook::OnEmpDisabled,
                false,
                activation_tick,
            );
        }
        if let Some(hook) = activation_hook
            && !self.is_paused()
        {
            self.fire_hook(hook, from_travel, activation_tick);
        }
    }

    fn sync_emp(&mut self, new_emp_raw: bool, tick: u32) {
        use mechcore_modpack::behaviors::{BehaviorEmpPolicy, BehaviorHook};
        let new_emp = new_emp_raw && self.affected_by_emp;
        if new_emp == self.emp_disabled {
            return;
        }
        self.emp_disabled = new_emp;
        match self.machine.emp_policy {
            BehaviorEmpPolicy::Suspend => {}
            BehaviorEmpPolicy::Reset => {
                if new_emp {
                    self.state = self.machine.initial_state;
                    self.counter = 0;
                    self.cycles = 0;
                } else if let Some(st) = self.machine.states.get(self.state) {
                    apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
                }
            }
            BehaviorEmpPolicy::Explicit => {
                let hook = if new_emp {
                    BehaviorHook::OnEmpDisabled
                } else {
                    BehaviorHook::OnEmpEnabled
                };
                self.fire_hook(hook, false, tick);
            }
        }
    }

    fn fire_hook(
        &mut self,
        hook: mechcore_modpack::behaviors::BehaviorHook,
        from_travel: bool,
        tick: u32,
    ) {
        use mechcore_modpack::{CompiledTransitionFrom, CompiledTrigger};
        let matched = self.machine.transitions.iter().find(|tr| {
            let from_ok = match &tr.from {
                CompiledTransitionFrom::Any => true,
                CompiledTransitionFrom::States(list) => list.contains(&self.state),
            };
            from_ok
                && tr.on == CompiledTrigger::Hook(hook)
                && eval_trackable_guard(
                    self.machine,
                    &tr.guard,
                    self.counter,
                    self.cycles,
                    self.emp_disabled,
                    from_travel,
                    tick,
                    &[],
                )
        });
        if let Some(tr) = matched {
            apply_counter_actions(&tr.actions, &mut self.counter, &mut self.cycles);
            let prev = self.state;
            self.state = tr.to;
            if tr.to != prev
                && let Some(st) = self.machine.states.get(tr.to)
            {
                apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
            }
        }
    }

    fn fire_movement_event(
        &mut self,
        event: &str,
        scale_action: Option<&str>,
        state_values: &[(&str, bool)],
        tick: u32,
    ) -> Vec<i64> {
        use mechcore_modpack::{
            CompiledTransitionFrom, CompiledTrigger, behaviors::BehaviorMachineKind,
        };
        if self.is_paused() {
            return Vec::new();
        }
        let matched = self.machine.transitions.iter().find(|tr| {
            let from_ok = match &tr.from {
                CompiledTransitionFrom::Any => true,
                CompiledTransitionFrom::States(list) => list.contains(&self.state),
            };
            let on_ok = matches!(
                tr.on,
                CompiledTrigger::MachineEvent { slot }
                    if self.machine.machine_events.get(usize::from(slot)).is_some_and(|ev| {
                        ev.machine == BehaviorMachineKind::Movement && ev.event == event
                    })
            );
            from_ok
                && on_ok
                && eval_trackable_guard(
                    self.machine,
                    &tr.guard,
                    self.counter,
                    self.cycles,
                    self.emp_disabled,
                    false,
                    tick,
                    state_values,
                )
        });
        let Some(tr) = matched else {
            return Vec::new();
        };
        let multipliers = scale_action.map_or_else(Vec::new, |act| {
            extract_scale_multipliers_from_actions(self.machine, &tr.actions, act)
        });
        apply_counter_actions(&tr.actions, &mut self.counter, &mut self.cycles);
        let prev = self.state;
        self.state = tr.to;
        if tr.to != prev
            && let Some(st) = self.machine.states.get(tr.to)
        {
            apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
        }
        multipliers
    }
}

#[derive(Clone)]
enum TrackedScaleEntry<'a> {
    Deterministic(DeterministicScaleBehavior<'a>),
    Static {
        machine: &'a mechcore_modpack::CompiledBehavior,
        affected_by_emp: bool,
    },
}

fn build_emp_edges(tech_disabled: &[TickSpan]) -> Vec<(u32, bool)> {
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for span in tech_disabled {
        if let Some(last) = merged.last_mut()
            && span.from <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(span.to);
        } else {
            merged.push((span.from, span.to));
        }
    }
    let mut edges = Vec::with_capacity(merged.len() * 2);
    for (from, to) in merged {
        edges.push((from, true));
        if let Some(after) = to.checked_add(1) {
            edges.push((after, false));
        }
    }
    edges
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmpBoundaryClass {
    Unchanged,
    Shifted,
    Ambiguous,
}

fn classify_emp_start_tick(
    tick_events: &[TimelineEvent],
    unit_ref: ObjectRef,
    emp_buff_ids: &std::collections::BTreeSet<u32>,
) -> EmpBoundaryClass {
    let mut in_projectile_phase = false;
    let mut any_pre = false;
    let mut any_post = false;
    let mut any_ambiguous = false;
    for ev in tick_events {
        if matches!(ev.payload, TimelineEventPayload::ProjectileRemoved { .. })
            || (matches!(ev.payload, TimelineEventPayload::Damage { .. })
                && ev.subject.is_some_and(|s| s.kind == ObjectKind::Projectile))
        {
            in_projectile_phase = true;
        }
        if ev.target == Some(unit_ref)
            && let TimelineEventPayload::BuffApplied { buff_id, .. } = ev.payload
            && emp_buff_ids.contains(&buff_id)
        {
            if ev
                .source
                .is_some_and(|s| matches!(s.kind, ObjectKind::BattleSkill | ObjectKind::Terrain))
            {
                any_pre = true;
            } else if in_projectile_phase {
                any_post = true;
            } else {
                any_ambiguous = true;
            }
        }
    }
    if any_pre {
        EmpBoundaryClass::Unchanged
    } else if any_post && !any_ambiguous {
        EmpBoundaryClass::Shifted
    } else if any_ambiguous {
        EmpBoundaryClass::Ambiguous
    } else {
        EmpBoundaryClass::Unchanged
    }
}

fn classify_emp_end_tick(
    tick_events: &[TimelineEvent],
    unit_ref: ObjectRef,
    emp_buff_ids: &std::collections::BTreeSet<u32>,
) -> EmpBoundaryClass {
    let mut saw_expired = false;
    let mut saw_other_removed = false;
    let mut saw_applied = false;
    for ev in tick_events {
        if ev.target != Some(unit_ref) {
            continue;
        }
        match ev.payload {
            TimelineEventPayload::BuffRemoved {
                buff_id, reason, ..
            } if emp_buff_ids.contains(&buff_id) => {
                if reason == BuffRemovedReason::Expired {
                    saw_expired = true;
                } else {
                    saw_other_removed = true;
                }
            }
            TimelineEventPayload::BuffApplied { buff_id, .. }
                if emp_buff_ids.contains(&buff_id) =>
            {
                saw_applied = true;
            }
            _ => {}
        }
    }
    if saw_expired && !saw_applied {
        // `step_actor_buffs` expires buffs strictly after `step_actor_before_buffs`,
        // so pre-motion EMP at this tick was still active.
        EmpBoundaryClass::Shifted
    } else if saw_other_removed || (saw_expired && saw_applied) {
        EmpBoundaryClass::Ambiguous
    } else {
        EmpBoundaryClass::Unchanged
    }
}

/// Reconciles end-of-tick `tech_disabled` snapshots against same-tick
/// `BuffApplied` / `BuffRemoved` events into the EMP state visible to
/// `step_actor_before_buffs` (where movement transitions run), returning
/// `(pre_motion_tech_disabled, ambiguous_emp_ticks)`.
fn reconcile_pre_motion_emp_spans(
    unit_id: u64,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    events: &[TimelineEvent],
    emp_buff_ids: &std::collections::BTreeSet<u32>,
) -> (Vec<TickSpan>, std::collections::BTreeSet<u32>) {
    if tech_disabled.is_empty() || events.is_empty() || emp_buff_ids.is_empty() {
        return (tech_disabled.to_vec(), std::collections::BTreeSet::new());
    }
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for span in tech_disabled {
        if let Some(last) = merged.last_mut()
            && span.from <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(span.to);
        } else {
            merged.push((span.from, span.to));
        }
    }
    let events_at = |tick: u32| -> &[TimelineEvent] {
        let start = events.partition_point(|ev| ev.tick < tick);
        let len = events[start..].partition_point(|ev| ev.tick == tick);
        &events[start..start + len]
    };
    let unit_alive_at = |tick: u32| spans.iter().any(|sp| sp.from <= tick && tick <= sp.to);
    let unit_ref = ObjectRef::new(ObjectKind::Unit, unit_id);

    let mut adjusted: Vec<TickSpan> = Vec::with_capacity(merged.len());
    let mut ambiguous = std::collections::BTreeSet::new();
    for (from, to) in merged {
        let mut adj_from = from;
        let mut adj_to = to;
        if from >= 1 {
            match classify_emp_start_tick(events_at(from), unit_ref, emp_buff_ids) {
                EmpBoundaryClass::Unchanged => {}
                EmpBoundaryClass::Shifted => adj_from = from.saturating_add(1),
                EmpBoundaryClass::Ambiguous => {
                    ambiguous.insert(from);
                    adj_from = from.saturating_add(1);
                }
            }
        }
        if let Some(after) = to.checked_add(1)
            && unit_alive_at(after)
        {
            match classify_emp_end_tick(events_at(after), unit_ref, emp_buff_ids) {
                EmpBoundaryClass::Unchanged => {}
                EmpBoundaryClass::Shifted => adj_to = after,
                EmpBoundaryClass::Ambiguous => {
                    ambiguous.insert(after);
                }
            }
        }
        if adj_from <= adj_to {
            if let Some(last) = adjusted.last_mut()
                && adj_from <= last.to.saturating_add(1)
            {
                last.to = last.to.max(adj_to);
            } else {
                adjusted.push(TickSpan {
                    from: adj_from,
                    to: adj_to,
                });
            }
        }
    }
    ambiguous.retain(|&tick| !is_tick_in_spans(&adjusted, tick));
    (adjusted, ambiguous)
}

fn collect_specialist_behaviors<'a>(
    catalog: &'a CompiledCatalog,
    unit_category: Option<&mechcore_modpack::Category<'_>>,
    original_team: u32,
    layout: Option<&Layout>,
    out: &mut Vec<(&'a mechcore_modpack::CompiledBehavior, bool)>,
) {
    let Some(side) = layout.and_then(|l| match original_team {
        0 => Some(&l.blue),
        1 => Some(&l.red),
        _ => None,
    }) else {
        return;
    };
    let mut officer_ids = side.officers.clone();
    officer_ids.extend(
        side.blueprints
            .iter()
            .filter_map(|&bp| catalog.chain_officer(bp)),
    );
    officer_ids.sort_unstable();
    for spec_id in officer_ids {
        let Some((slug, _)) = catalog
            .ids
            .specialists
            .iter()
            .find(|&(_, &id)| id == spec_id)
        else {
            continue;
        };
        let Some(spec) = catalog.rules.specialists.get(slug) else {
            continue;
        };
        if spec.deferred
            || spec
                .filter
                .as_ref()
                .is_some_and(|filter| unit_category.is_none_or(|cat| !filter.matches(cat)))
        {
            continue;
        }
        for idx in 0..spec.effects.len() {
            if let Some(machine) = catalog.behaviors.specialist_behavior(slug, idx) {
                out.push((machine, false));
            }
        }
    }
}

fn collect_unit_active_behaviors<'a>(
    catalog: &'a CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    unit_equipments: &[i32],
    layout: Option<&Layout>,
) -> Vec<(&'a mechcore_modpack::CompiledBehavior, bool)> {
    let Some(unit_spec) = catalog.rules.units.get(unit_kind) else {
        return Vec::new();
    };
    let unit_category = catalog.unit_category(unit_kind);
    let mut active_behaviors: Vec<(&'a mechcore_modpack::CompiledBehavior, bool)> = Vec::new();

    // Mirror `Simulation::compile_formation` overlay order:
    // 1. Specialists (layout officers + chain-blueprint officers, sorted ascending)
    // 2. Unit technologies (dropping `BehaviorEffect::Template` superseded by worn equipment)
    // 3. Worn equipments (preserving exact order and duplicate multiplicity)
    collect_specialist_behaviors(
        catalog,
        unit_category.as_ref(),
        original_team,
        layout,
        &mut active_behaviors,
    );

    let mut equip_behavior_templates: std::collections::BTreeSet<&'a str> =
        std::collections::BTreeSet::new();
    let mut equipment_behaviors: Vec<(&'a mechcore_modpack::CompiledBehavior, bool)> = Vec::new();
    let wears_equipment = unit_spec.price.as_ref().is_none_or(|p| p.wears_equipment);
    if wears_equipment && !unit_equipments.is_empty() {
        for &equip_id in unit_equipments {
            let Some((slug, _)) = catalog
                .ids
                .equipments
                .iter()
                .find(|&(_, &id)| id == equip_id)
            else {
                continue;
            };
            let Some(equip) = catalog.rules.equipments.get(slug) else {
                continue;
            };
            if equip.filter.as_ref().is_some_and(|filter| {
                unit_category
                    .as_ref()
                    .is_none_or(|cat| !filter.matches(cat))
            }) {
                continue;
            }
            for (idx, effect) in equip.effects.iter().enumerate() {
                if let Some(machine) = catalog.behaviors.equipment_behavior(slug, idx) {
                    if let mechcore_modpack::pack_rules::Effect::Behavior(
                        mechcore_modpack::BehaviorEffect::Template(tpl),
                    ) = effect
                    {
                        equip_behavior_templates.insert(tpl.template.as_str());
                    }
                    equipment_behaviors.push((machine, false));
                }
            }
        }
    }

    let side_techs = layout.map_or(&[][..], |l| layout_side_techs(l, original_team));
    for tech_id in side_techs {
        let Some((owner, tech_slug)) = catalog.ids.technologies_by_id.get(tech_id) else {
            continue;
        };
        if owner != unit_kind {
            continue;
        }
        let Some(tech) = unit_spec.technologies.get(tech_slug) else {
            continue;
        };
        for (idx, effect) in tech.effects.iter().enumerate() {
            if let mechcore_modpack::pack_rules::Effect::Behavior(
                mechcore_modpack::BehaviorEffect::Template(tpl),
            ) = effect
                && equip_behavior_templates.contains(tpl.template.as_str())
            {
                continue;
            }
            if let Some(machine) = catalog
                .behaviors
                .technology_behavior(unit_kind, tech_slug, idx)
            {
                active_behaviors.push((machine, !tech.emp_immune));
            }
        }
    }
    active_behaviors.extend(equipment_behaviors);
    active_behaviors
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnterFinishOverride {
    None,
    WhenNotEmp,
    Always,
}

impl EnterFinishOverride {
    fn from_behaviors(
        active_behaviors: &[(&mechcore_modpack::CompiledBehavior, bool)],
        event: Option<&str>,
        predicate: impl Fn(&mechcore_modpack::CompiledBehavior, &str) -> bool,
    ) -> Self {
        let Some(ev) = event else {
            return Self::None;
        };
        let mut any = false;
        let mut active_under_emp = false;
        for &(machine, affected_by_emp) in active_behaviors {
            if predicate(machine, ev) {
                any = true;
                if !affected_by_emp
                    || machine.emp_policy
                        == mechcore_modpack::behaviors::BehaviorEmpPolicy::Explicit
                {
                    active_under_emp = true;
                }
            }
        }
        if active_under_emp {
            Self::Always
        } else if any {
            Self::WhenNotEmp
        } else {
            Self::None
        }
    }

    const fn active(self, definitively_emp: bool) -> bool {
        match self {
            Self::None => false,
            Self::WhenNotEmp => !definitively_emp,
            Self::Always => true,
        }
    }
}

struct SpanLocomotionTracker<'a> {
    loco: &'a mechcore_modpack::CompiledMovementMachine,
    entries: Vec<TrackedScaleEntry<'a>>,
    base_enter_q32: i64,
    base_exit_q32: i64,
    base_reveal_q32: Option<i64>,
    may_cancel_to_idle: bool,
    has_preemption_enter_motion_idle: bool,
    has_visibility_overlay: bool,
    enter_finish_motion_stop: EnterFinishOverride,
    tech_disabled: Vec<TickSpan>,
    ambiguous_emp_ticks: std::collections::BTreeSet<u32>,
    preemptive: &'a [PreemptiveSpan],
    emp_edges: Vec<(u32, bool)>,
    next_emp_edge: usize,
}

impl<'a> SpanLocomotionTracker<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        catalog: &'a CompiledCatalog,
        unit_id: u64,
        unit_kind: &str,
        original_team: u32,
        spans: &[UnitSpan],
        unit_equipments: &[i32],
        base_enter_q32: i64,
        base_exit_q32: i64,
        base_reveal_q32: Option<i64>,
        raw_tech_disabled: &[TickSpan],
        preemptive: &'a [PreemptiveSpan],
        events: &[TimelineEvent],
        layout: Option<&Layout>,
    ) -> Option<Self> {
        use mechcore_modpack::behaviors::BehaviorMachineKind;
        let loco = catalog.resolved_unit_locomotion(unit_kind)?;
        let active_behaviors = collect_unit_active_behaviors(
            catalog,
            unit_kind,
            original_team,
            unit_equipments,
            layout,
        );

        let may_cancel_to_idle = active_behaviors
            .iter()
            .any(|(m, _)| m.has_enter_motion_idle());
        let has_preemption_enter_motion_idle = active_behaviors
            .iter()
            .any(|(m, _)| m.has_preemption_enter_motion_idle());
        let has_visibility_overlay = active_behaviors
            .iter()
            .any(|(m, _)| m.has_visibility_overlay());
        let enter_finish_motion_stop = EnterFinishOverride::from_behaviors(
            &active_behaviors,
            loco.enter_finish_event(),
            mechcore_modpack::CompiledBehavior::has_movement_event_motion_stop,
        );

        let scale_enter_action = loco.enter_scale_pair().map(|(_, act)| act);
        let scale_exit_action = loco.exit_scale_pair().map(|(_, act)| act);
        let mut entries = Vec::new();
        for (machine, affected_by_emp) in active_behaviors {
            let has_scale_action = machine.machine_actions.iter().any(|call| {
                call.machine == BehaviorMachineKind::Movement
                    && (scale_enter_action == Some(call.action.as_str())
                        || scale_exit_action == Some(call.action.as_str()))
            });
            if !has_scale_action {
                continue;
            }
            if DeterministicScaleBehavior::is_trackable(machine, loco) {
                entries.push(TrackedScaleEntry::Deterministic(
                    DeterministicScaleBehavior {
                        machine,
                        affected_by_emp,
                        state: machine.initial_state,
                        counter: 0,
                        cycles: 0,
                        emp_disabled: false,
                    },
                ));
            } else {
                entries.push(TrackedScaleEntry::Static {
                    machine,
                    affected_by_emp,
                });
            }
        }

        let (tech_disabled, ambiguous_emp_ticks) = reconcile_pre_motion_emp_spans(
            unit_id,
            spans,
            raw_tech_disabled,
            events,
            catalog.emp_buff_ids(),
        );
        let emp_edges = build_emp_edges(&tech_disabled);

        Some(Self {
            loco,
            entries,
            base_enter_q32,
            base_exit_q32,
            base_reveal_q32,
            may_cancel_to_idle,
            has_preemption_enter_motion_idle,
            has_visibility_overlay,
            enter_finish_motion_stop,
            tech_disabled,
            ambiguous_emp_ticks,
            preemptive,
            emp_edges,
            next_emp_edge: 0,
        })
    }

    fn begin_span(&mut self, span: &UnitSpan) {
        use mechcore_modpack::behaviors::BehaviorHook;
        let started_travelling = span.from == 0
            && span.rebirth_count == 0
            && span
                .active
                .as_ref()
                .and_then(|a| a.values().first().copied())
                == Some(0);
        let (activation_tick, activation_hook, from_travel) = if started_travelling {
            let arrival_offset = span
                .active
                .as_ref()
                .and_then(|a| a.values().iter().position(|&v| v != 0))
                .and_then(|idx| u32::try_from(idx).ok());
            match arrival_offset {
                Some(offset) => (
                    span.from.saturating_add(offset),
                    Some(BehaviorHook::OnUnitJoined),
                    true,
                ),
                None => (span.from, None, true),
            }
        } else if span.from == 0 && span.rebirth_count == 0 {
            (0, Some(BehaviorHook::OnFightStart), false)
        } else {
            (span.from, Some(BehaviorHook::OnUnitJoined), false)
        };
        let initial_emp = is_tick_in_spans(&self.tech_disabled, activation_tick);
        for entry in &mut self.entries {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                det.reset(initial_emp, activation_tick, activation_hook, from_travel);
            }
        }
        self.next_emp_edge = self
            .emp_edges
            .partition_point(|&(edge_tick, _)| edge_tick <= activation_tick);
    }

    fn advance_entries_emp(
        entries: &mut [TrackedScaleEntry<'a>],
        emp_edges: &[(u32, bool)],
        next_emp_edge: &mut usize,
        tick: u32,
    ) {
        while *next_emp_edge < emp_edges.len() && emp_edges[*next_emp_edge].0 <= tick {
            let (edge_tick, new_emp) = emp_edges[*next_emp_edge];
            for entry in entries.iter_mut() {
                if let TrackedScaleEntry::Deterministic(det) = entry {
                    det.sync_emp(new_emp, edge_tick);
                }
            }
            *next_emp_edge += 1;
        }
    }

    fn advance_emp_to(&mut self, tick: u32) {
        Self::advance_entries_emp(
            &mut self.entries,
            &self.emp_edges,
            &mut self.next_emp_edge,
            tick,
        );
    }

    fn fire_deterministic_finish(&mut self, tick: u32, event: Option<&str>, is_exit: bool) {
        self.advance_emp_to(tick);
        let Some(ev) = event else {
            return;
        };
        let state_values = self.loco.finish_event_state_values(is_exit);
        for entry in &mut self.entries {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                let _ = det.fire_movement_event(ev, None, &state_values, tick);
            }
        }
    }

    fn expand_exit_scale_states(
        states: &mut Option<Vec<(i64, Option<i64>)>>,
        choices: &[Vec<i64>],
    ) {
        const MAX_EXIT_OUTCOME_STATES: usize = 256;
        if choices.len() == 1 && choices[0].is_empty() {
            return;
        }
        let Some(cur) = states.take() else {
            return;
        };
        let mut next = std::collections::BTreeSet::new();
        for &(dur_q32, rev_q32) in &cur {
            for mults in choices {
                let mut d = dur_q32;
                let mut r = rev_q32;
                for &m in mults {
                    d = mechcore_modpack::fixed::q32_raw_mul(d, m);
                    if let Some(rv) = &mut r {
                        *rv = mechcore_modpack::fixed::q32_raw_mul(*rv, m);
                    }
                }
                next.insert((d, r));
                if next.len() > MAX_EXIT_OUTCOME_STATES {
                    return;
                }
            }
        }
        *states = Some(next.into_iter().collect());
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_exit_start_entries(
        loco: &'a mechcore_modpack::CompiledMovementMachine,
        base_exit_q32: i64,
        base_reveal_q32: Option<i64>,
        entries: &mut [TrackedScaleEntry<'a>],
        emp: bool,
        tick: u32,
        exit_states: &[(&str, bool)],
    ) -> (u32, Option<Vec<ExitOutcome>>) {
        let exit_start = loco.exit_start_event();
        let exit_scale = loco.exit_scale_pair();
        let scale_exit_action = exit_scale.map(|(_, act)| act);
        let mut default_dur_q32 = base_exit_q32;
        let mut states = Some(vec![(base_exit_q32, base_reveal_q32)]);
        for entry in entries.iter_mut() {
            match entry {
                TrackedScaleEntry::Deterministic(det) => {
                    let mults = exit_start
                        .map(|ev| det.fire_movement_event(ev, scale_exit_action, exit_states, tick))
                        .unwrap_or_default();
                    for &m in &mults {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    if !mults.is_empty()
                        && let Some(cur) = states.as_mut()
                    {
                        for (d, r) in cur.iter_mut() {
                            for &m in &mults {
                                *d = mechcore_modpack::fixed::q32_raw_mul(*d, m);
                                if let Some(rv) = r.as_mut() {
                                    *rv = mechcore_modpack::fixed::q32_raw_mul(*rv, m);
                                }
                            }
                        }
                    }
                }
                TrackedScaleEntry::Static {
                    machine,
                    affected_by_emp,
                } => {
                    let Some((exit_ev, exit_act)) = exit_scale else {
                        continue;
                    };
                    let eff_emp = emp && *affected_by_emp;
                    for m in machine.movement_transition_scale_multipliers_q32_with_states(
                        exit_ev,
                        exit_act,
                        eff_emp,
                        exit_states,
                    ) {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    let choices = machine
                        .possible_movement_transition_scale_multipliers_q32_with_states(
                            exit_ev,
                            exit_act,
                            eff_emp,
                            exit_states,
                        );
                    Self::expand_exit_scale_states(&mut states, &choices);
                }
            }
        }
        let outcomes = states.map(|cur| {
            let set: std::collections::BTreeSet<ExitOutcome> = cur
                .into_iter()
                .map(|(d, r)| ExitOutcome {
                    duration_ticks: locomotion_completion_ticks(d),
                    reveal_ticks: r.map(locomotion_reveal_ticks),
                })
                .collect();
            set.into_iter().collect()
        });
        (locomotion_completion_ticks(default_dur_q32), outcomes)
    }

    fn step_exit_start(&mut self, run: ObservedExitRun) -> (u32, Option<Vec<ExitOutcome>>) {
        let tr_from = run.from;
        let exit_states = self.loco.start_event_state_values(true);
        if !self.ambiguous_emp_ticks.contains(&tr_from) {
            self.advance_emp_to(tr_from);
            let emp = is_tick_in_spans(&self.tech_disabled, tr_from);
            return Self::eval_exit_start_entries(
                self.loco,
                self.base_exit_q32,
                self.base_reveal_q32,
                &mut self.entries,
                emp,
                tr_from,
                &exit_states,
            );
        }
        self.advance_emp_to(tr_from.saturating_sub(1));
        let mut entries_false = self.entries.clone();
        let mut next_false = self.next_emp_edge;
        Self::advance_entries_emp(
            &mut entries_false,
            &self.emp_edges,
            &mut next_false,
            tr_from,
        );
        let (default_false, outcomes_false) = Self::eval_exit_start_entries(
            self.loco,
            self.base_exit_q32,
            self.base_reveal_q32,
            &mut entries_false,
            false,
            tr_from,
            &exit_states,
        );

        let mut entries_true = self.entries.clone();
        let mut next_true = self.next_emp_edge;
        for entry in &mut entries_true {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                det.sync_emp(true, tr_from);
            }
        }
        let (default_true, outcomes_true) = Self::eval_exit_start_entries(
            self.loco,
            self.base_exit_q32,
            self.base_reveal_q32,
            &mut entries_true,
            true,
            tr_from,
            &exit_states,
        );
        Self::advance_entries_emp(&mut entries_true, &self.emp_edges, &mut next_true, tr_from);
        let post_emp = tr_from
            .checked_add(1)
            .is_some_and(|next_tick| is_tick_in_spans(&self.tech_disabled, next_tick));
        if !post_emp {
            for entry in &mut entries_true {
                if let TrackedScaleEntry::Deterministic(det) = entry {
                    det.sync_emp(false, tr_from.saturating_add(1));
                }
            }
        }

        let matches_false = self.exit_run_matches_completed(run, outcomes_false.as_deref());
        let matches_true = self.exit_run_matches_completed(run, outcomes_true.as_deref());
        let select_true = if matches_true == matches_false {
            let feasible_false = self.exit_run_feasible(run, outcomes_false.as_deref());
            let feasible_true = self.exit_run_feasible(run, outcomes_true.as_deref());
            feasible_true && !feasible_false
        } else {
            matches_true
        };
        let selected_default = if select_true {
            self.entries = entries_true;
            self.next_emp_edge = next_true;
            default_true
        } else {
            self.entries = entries_false;
            self.next_emp_edge = next_false;
            default_false
        };
        let merged_outcomes = match (outcomes_false, outcomes_true) {
            (Some(a), Some(b)) => {
                let mut set: std::collections::BTreeSet<ExitOutcome> = a.into_iter().collect();
                set.extend(b);
                Some(set.into_iter().collect())
            }
            _ => None,
        };
        (selected_default, merged_outcomes)
    }

    fn exit_outcome_feasible(&self, run: ObservedExitRun, outcome: ExitOutcome) -> bool {
        let check_vis = !self.has_visibility_overlay;
        outcome.duration_ticks >= run.len
            && (!check_vis
                || match run.reveal_offset {
                    Some(obs) => outcome.reveal_ticks == Some(obs),
                    None => outcome.reveal_ticks.is_none_or(|r| r >= run.len),
                })
    }

    fn exit_run_feasible(&self, run: ObservedExitRun, outcomes: Option<&[ExitOutcome]>) -> bool {
        let Some(outcomes) = outcomes else {
            return true;
        };
        outcomes
            .iter()
            .any(|&outcome| self.exit_outcome_feasible(run, outcome))
    }

    fn exit_run_matches_completed(
        &self,
        run: ObservedExitRun,
        outcomes: Option<&[ExitOutcome]>,
    ) -> bool {
        let Some(outcomes) = outcomes else {
            return true;
        };
        let check_vis = !self.has_visibility_overlay;
        outcomes.iter().any(|outcome| {
            outcome.duration_ticks == run.len
                && (!check_vis
                    || match run.reveal_offset {
                        Some(obs) => outcome.reveal_ticks == Some(obs),
                        None if run.vis_dropped_at_next => {
                            outcome.reveal_ticks.is_none_or(|r| r >= run.len)
                        }
                        None => true,
                    })
        })
    }

    fn is_idle_exit_cancelled(
        &self,
        run: ObservedExitRun,
        outcomes: Option<&[ExitOutcome]>,
    ) -> bool {
        if !self.may_cancel_to_idle {
            return false;
        }
        if self.has_preemption_enter_motion_idle
            && self
                .preemptive
                .iter()
                .any(|p| p.from == run.to || p.ready_tick == Some(run.to))
        {
            return true;
        }
        !self.exit_run_matches_completed(run, outcomes)
    }

    fn eval_enter_start_entries(
        loco: &'a mechcore_modpack::CompiledMovementMachine,
        base_enter_q32: i64,
        entries: &mut [TrackedScaleEntry<'a>],
        emp: bool,
        tick: u32,
        enter_states: &[(&str, bool)],
    ) -> (u32, Option<Vec<u32>>) {
        const MAX_ENTER_OUTCOME_STATES: usize = 256;
        let enter_start = loco.enter_start_event();
        let enter_scale = loco.enter_scale_pair();
        let scale_enter_action = enter_scale.map(|(_, act)| act);
        let mut default_dur_q32 = base_enter_q32;
        let mut durations = Some(vec![base_enter_q32]);
        for entry in entries.iter_mut() {
            match entry {
                TrackedScaleEntry::Deterministic(det) => {
                    let mults = enter_start
                        .map(|ev| {
                            det.fire_movement_event(ev, scale_enter_action, enter_states, tick)
                        })
                        .unwrap_or_default();
                    for &m in &mults {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    if !mults.is_empty()
                        && let Some(cur) = durations.as_mut()
                    {
                        for d in cur.iter_mut() {
                            for &m in &mults {
                                *d = mechcore_modpack::fixed::q32_raw_mul(*d, m);
                            }
                        }
                    }
                }
                TrackedScaleEntry::Static {
                    machine,
                    affected_by_emp,
                } => {
                    let Some((enter_ev, enter_act)) = enter_scale else {
                        continue;
                    };
                    let eff_emp = emp && *affected_by_emp;
                    for m in machine.movement_transition_scale_multipliers_q32_with_states(
                        enter_ev,
                        enter_act,
                        eff_emp,
                        enter_states,
                    ) {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    let choices = machine
                        .possible_movement_transition_scale_multipliers_q32_with_states(
                            enter_ev,
                            enter_act,
                            eff_emp,
                            enter_states,
                        );
                    if choices.len() == 1 && choices[0].is_empty() {
                        continue;
                    }
                    if let Some(cur) = durations.take() {
                        let mut next = std::collections::BTreeSet::new();
                        let mut overflowed = false;
                        for &dur_q32 in &cur {
                            for mults in &choices {
                                let mut d = dur_q32;
                                for &m in mults {
                                    d = mechcore_modpack::fixed::q32_raw_mul(d, m);
                                }
                                next.insert(d);
                                if next.len() > MAX_ENTER_OUTCOME_STATES {
                                    overflowed = true;
                                    break;
                                }
                            }
                            if overflowed {
                                break;
                            }
                        }
                        if !overflowed {
                            durations = Some(next.into_iter().collect());
                        }
                    }
                }
            }
        }
        let ticks = durations.map(|cur| {
            let set: std::collections::BTreeSet<u32> =
                cur.into_iter().map(locomotion_completion_ticks).collect();
            set.into_iter().collect()
        });
        (locomotion_completion_ticks(default_dur_q32), ticks)
    }

    fn step_enter_start(&mut self, tr_from: u32, observed_len: u32) -> (u32, Option<Vec<u32>>) {
        let enter_states = self.loco.start_event_state_values(false);
        if !self.ambiguous_emp_ticks.contains(&tr_from) {
            self.advance_emp_to(tr_from);
            let emp = is_tick_in_spans(&self.tech_disabled, tr_from);
            return Self::eval_enter_start_entries(
                self.loco,
                self.base_enter_q32,
                &mut self.entries,
                emp,
                tr_from,
                &enter_states,
            );
        }
        self.advance_emp_to(tr_from.saturating_sub(1));
        let mut entries_false = self.entries.clone();
        let mut next_false = self.next_emp_edge;
        Self::advance_entries_emp(
            &mut entries_false,
            &self.emp_edges,
            &mut next_false,
            tr_from,
        );
        let (default_false, ticks_false) = Self::eval_enter_start_entries(
            self.loco,
            self.base_enter_q32,
            &mut entries_false,
            false,
            tr_from,
            &enter_states,
        );

        let mut entries_true = self.entries.clone();
        let mut next_true = self.next_emp_edge;
        for entry in &mut entries_true {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                det.sync_emp(true, tr_from);
            }
        }
        let (default_true, ticks_true) = Self::eval_enter_start_entries(
            self.loco,
            self.base_enter_q32,
            &mut entries_true,
            true,
            tr_from,
            &enter_states,
        );
        Self::advance_entries_emp(&mut entries_true, &self.emp_edges, &mut next_true, tr_from);
        let post_emp = tr_from
            .checked_add(1)
            .is_some_and(|next_tick| is_tick_in_spans(&self.tech_disabled, next_tick));
        if !post_emp {
            for entry in &mut entries_true {
                if let TrackedScaleEntry::Deterministic(det) = entry {
                    det.sync_emp(false, tr_from.saturating_add(1));
                }
            }
        }

        let matches_false = ticks_false
            .as_deref()
            .is_some_and(|ticks| ticks.contains(&observed_len));
        let matches_true = ticks_true
            .as_deref()
            .is_some_and(|ticks| ticks.contains(&observed_len));
        let select_true = if matches_true == matches_false {
            let feasible_false = ticks_false
                .as_deref()
                .is_none_or(|ticks| ticks.iter().any(|&t| t >= observed_len));
            let feasible_true = ticks_true
                .as_deref()
                .is_none_or(|ticks| ticks.iter().any(|&t| t >= observed_len));
            feasible_true && !feasible_false
        } else {
            matches_true
        };
        let selected_default = if select_true {
            self.entries = entries_true;
            self.next_emp_edge = next_true;
            default_true
        } else {
            self.entries = entries_false;
            self.next_emp_edge = next_false;
            default_false
        };
        let merged_ticks = match (ticks_false, ticks_true) {
            (Some(a), Some(b)) => {
                let mut set: std::collections::BTreeSet<u32> = a.into_iter().collect();
                set.extend(b);
                Some(set.into_iter().collect())
            }
            _ => None,
        };
        (selected_default, merged_ticks)
    }

    fn select_feasible_duration(feasible: &[u32], observed_len: u32, default_ticks: u32) -> u32 {
        if feasible.is_empty() {
            return observed_len.max(default_ticks);
        }
        if feasible.len() == 1 {
            return feasible[0];
        }
        if feasible.contains(&default_ticks) {
            return default_ticks;
        }
        *feasible.iter().max().expect("non-empty feasible outcomes")
    }

    fn resolve_interrupted_exit_ticks(
        &self,
        run: ObservedExitRun,
        default_exit_ticks: u32,
        outcomes: Option<&[ExitOutcome]>,
    ) -> u32 {
        if let Some(outcomes) = outcomes {
            let mut vis_feasible: Vec<u32> = outcomes
                .iter()
                .copied()
                .filter(|&outcome| self.exit_outcome_feasible(run, outcome))
                .map(|outcome| outcome.duration_ticks)
                .collect();
            vis_feasible.sort_unstable();
            vis_feasible.dedup();
            if !vis_feasible.is_empty() {
                return Self::select_feasible_duration(&vis_feasible, run.len, default_exit_ticks);
            }
            let mut len_feasible: Vec<u32> = outcomes
                .iter()
                .copied()
                .filter(|outcome| outcome.duration_ticks >= run.len)
                .map(|outcome| outcome.duration_ticks)
                .collect();
            len_feasible.sort_unstable();
            len_feasible.dedup();
            if !len_feasible.is_empty() {
                return Self::select_feasible_duration(&len_feasible, run.len, default_exit_ticks);
            }
        }
        run.len.max(default_exit_ticks)
    }
}

impl LocomotionTracker for SpanLocomotionTracker<'_> {
    fn on_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        len: u32,
        completed: bool,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32 {
        const STOPPED: i64 = 3;
        let (default_ticks, possible_ticks) = self.step_enter_start(tr_from, len);
        let completed_via_finish_override = !completed
            && !truncated_at_tail
            && next_motion == Some(STOPPED)
            && possible_ticks
                .as_deref()
                .is_some_and(|ticks| ticks.contains(&len));
        if completed || completed_via_finish_override {
            self.fire_deterministic_finish(tr_to, self.loco.enter_finish_event(), false);
            len
        } else {
            let feasible: Vec<u32> = possible_ticks
                .as_deref()
                .map(|ticks| ticks.iter().copied().filter(|&d| d >= len).collect())
                .unwrap_or_default();
            Self::select_feasible_duration(&feasible, len, default_ticks)
        }
    }

    fn on_ambiguous_one_tick_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> Option<u32> {
        const STOPPED: i64 = 3;
        if truncated_at_tail || next_motion != Some(STOPPED) {
            return None;
        }
        let definitively_emp_at_finish = is_tick_in_spans(&self.tech_disabled, tr_to)
            && !self.ambiguous_emp_ticks.contains(&tr_to);
        if !self
            .enter_finish_motion_stop
            .active(definitively_emp_at_finish)
        {
            return None;
        }
        // Speculatively step `enter_start` and commit only when a 1-tick Enter
        // is actually feasible at `tr_from`; otherwise roll back tracker state
        // so pass-through filtering leaves deterministic behaviors untouched.
        let saved_entries = self.entries.clone();
        let saved_next_emp_edge = self.next_emp_edge;
        let (_default_ticks, possible_ticks) = self.step_enter_start(tr_from, 1);
        if possible_ticks
            .as_deref()
            .is_some_and(|ticks| ticks.contains(&1))
        {
            self.fire_deterministic_finish(tr_to, self.loco.enter_finish_event(), false);
            Some(1)
        } else {
            self.entries = saved_entries;
            self.next_emp_edge = saved_next_emp_edge;
            None
        }
    }

    fn on_exit(
        &mut self,
        run: ObservedExitRun,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32 {
        const IDLE: i64 = 0;
        const STOPPED: i64 = 3;
        let (default_ticks, outcomes) = self.step_exit_start(run);
        let cancelled_mid_fight = match next_motion {
            Some(STOPPED) => !self.exit_run_matches_completed(run, outcomes.as_deref()),
            Some(IDLE) => self.is_idle_exit_cancelled(run, outcomes.as_deref()),
            _ => false,
        };
        if truncated_at_tail || cancelled_mid_fight {
            self.resolve_interrupted_exit_ticks(run, default_ticks, outcomes.as_deref())
        } else {
            self.fire_deterministic_finish(run.to, self.loco.exit_finish_event(), true);
            run.len
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn locomotion_for_unit_with_events(
    catalog: &CompiledCatalog,
    unit_id: u64,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    unit_equipments: &[i32],
    preemptive: &[PreemptiveSpan],
    events: &[TimelineEvent],
    layout: Option<&Layout>,
) -> (Option<Locomotion>, Option<Underground>) {
    let Some(config) = catalog.unit_locomotion(unit_kind) else {
        return (None, None);
    };
    let base_enter_q32 = locomotion_seconds_to_q32(config.enter);
    let base_exit_q32 = locomotion_seconds_to_q32(config.exit);
    let base_reveal_q32 = config.exit_reveal_at.map(locomotion_seconds_to_q32);
    let Some(mut tracker) = SpanLocomotionTracker::new(
        catalog,
        unit_id,
        unit_kind,
        original_team,
        spans,
        unit_equipments,
        base_enter_q32,
        base_exit_q32,
        base_reveal_q32,
        tech_disabled,
        preemptive,
        events,
        layout,
    ) else {
        return (None, None);
    };

    let active_vis = config.active_visibility.map(|vis| match vis {
        mechcore_modpack::pack_rules::LocomotionVisibility::Disappear => 1_i64,
        mechcore_modpack::pack_rules::LocomotionVisibility::Stealth => 2_i64,
        mechcore_modpack::pack_rules::LocomotionVisibility::Hide => 3_i64,
    });
    let mut transitions = Vec::new();
    for span in spans {
        tracker.begin_span(span);
        transitions.extend(classify_locomotion_transitions_with(
            span.motion.values(),
            span.visibility.as_ref().map(Track::values),
            span.from,
            active_vis,
            config.idle_to_attack_passthrough,
            &mut tracker,
        ));
    }
    let underground = config.is_subterranean.then(|| Underground {
        transitions: transitions
            .iter()
            .map(|tr| UndergroundTransition {
                kind: match tr.kind {
                    LocomotionTransitionKind::Enter => UndergroundTransitionKind::Burrow,
                    LocomotionTransitionKind::Exit => UndergroundTransitionKind::Emerge,
                },
                from: tr.from,
                to: tr.to,
                duration: tr.duration,
            })
            .collect(),
    });
    (Some(Locomotion { transitions }), underground)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn locomotion_for_unit(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    unit_equipments: &[i32],
    preemptive: &[PreemptiveSpan],
    layout: Option<&Layout>,
) -> (Option<Locomotion>, Option<Underground>) {
    locomotion_for_unit_with_events(
        catalog,
        0,
        unit_kind,
        original_team,
        spans,
        tech_disabled,
        unit_equipments,
        preemptive,
        &[],
        layout,
    )
}

#[cfg(test)]
struct FixedLocomotionTracker {
    enter_ticks: u32,
    exit_ticks: u32,
    cancel_idle_exits: bool,
}

#[cfg(test)]
impl LocomotionTracker for FixedLocomotionTracker {
    fn on_enter(
        &mut self,
        _tr_from: u32,
        _tr_to: u32,
        len: u32,
        completed: bool,
        _truncated_at_tail: bool,
        _next_motion: Option<i64>,
    ) -> u32 {
        if completed {
            len
        } else {
            len.max(self.enter_ticks)
        }
    }

    fn on_ambiguous_one_tick_enter(
        &mut self,
        _tr_from: u32,
        _tr_to: u32,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> Option<u32> {
        const IDLE: i64 = 0;
        const STOPPED: i64 = 3;
        if !truncated_at_tail
            && self.enter_ticks == 1
            && (next_motion == Some(STOPPED)
                || (next_motion == Some(IDLE) && self.cancel_idle_exits))
        {
            Some(1)
        } else {
            None
        }
    }

    fn on_exit(
        &mut self,
        run: ObservedExitRun,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32 {
        let cancelled =
            next_motion == Some(3) || (self.cancel_idle_exits && next_motion == Some(0));
        if truncated_at_tail || cancelled {
            run.len.max(self.exit_ticks)
        } else {
            run.len
        }
    }
}

#[cfg(test)]
fn classify_locomotion_transitions(
    motion: &[i64],
    visibility: Option<&[i64]>,
    from: u32,
    enter_ticks: u32,
    exit_ticks: u32,
    active_vis: Option<i64>,
    idle_to_attack_passthrough: bool,
) -> Vec<LocomotionTransition> {
    let mut tracker = FixedLocomotionTracker {
        enter_ticks,
        exit_ticks,
        cancel_idle_exits: false,
    };
    classify_locomotion_transitions_with(
        motion,
        visibility,
        from,
        active_vis,
        idle_to_attack_passthrough,
        &mut tracker,
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "single-pass motion-track transition classifier"
)]
fn classify_locomotion_transitions_with(
    motion: &[i64],
    visibility: Option<&[i64]>,
    from: u32,
    active_vis: Option<i64>,
    idle_to_attack_passthrough: bool,
    tracker: &mut impl LocomotionTracker,
) -> Vec<LocomotionTransition> {
    const IDLE: i64 = 0;
    const MOVING: i64 = 1;
    const ATTACKING: i64 = 2;
    const TRANSITIONING: i64 = 4;
    const HIDE: i64 = 3;

    let n = motion.len();
    let vis = |idx: usize| {
        visibility
            .and_then(|track| track.get(idx))
            .copied()
            .unwrap_or(0)
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if motion[i] != TRANSITIONING {
            i += 1;
            continue;
        }
        let start = i;
        while i + 1 < n && motion[i + 1] == TRANSITIONING {
            i += 1;
        }
        let end = i;
        let next = end + 1;
        let len = u32::try_from(next - start).unwrap_or(u32::MAX);
        let tr_from = from + u32::try_from(start).unwrap_or(0);
        let tr_to = from + u32::try_from(next).unwrap_or(0);
        let next_motion = motion.get(next).copied();
        let next_is_moving = next_motion == Some(MOVING);
        // On the battle's terminal tick, `exit_fight()` transitions surviving
        // units to `Idle (0)` before recording `S(ticks)`, so a fight-end
        // truncated run ends at `next == n - 1` with `motion[next] == IDLE`.
        let truncated_at_tail = next == n || (next + 1 == n && next_motion == Some(IDLE));
        let reveal_offset = active_vis.and_then(|v| {
            if vis(start) == v {
                ((start + 1)..=end)
                    .find(|&j| vis(j) != v)
                    .map(|j| u32::try_from(j - start).unwrap_or(u32::MAX))
            } else if start > 0 && vis(start - 1) == v {
                Some(0)
            } else {
                None
            }
        });
        let vis_dropped_at_next =
            active_vis.is_some_and(|v| next < n && vis(end) == v && vis(next) != v);
        let starts_in_hide = active_vis == Some(HIDE) && vis(start) == HIDE;
        let is_exit = if start > 0 {
            motion[start - 1] == MOVING || (starts_in_hide && !next_is_moving)
        } else {
            starts_in_hide && !next_is_moving
        };

        if is_exit {
            let exit_run = ObservedExitRun {
                from: tr_from,
                to: tr_to,
                len,
                reveal_offset,
                vis_dropped_at_next,
            };
            let duration = tracker.on_exit(exit_run, truncated_at_tail, next_motion);
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if next_is_moving
            || (next < n
                && active_vis == Some(HIDE)
                && (vis(next) == HIDE || (start..=end).any(|j| vis(j) == HIDE)))
        {
            let duration =
                tracker.on_enter(tr_from, tr_to, len, true, truncated_at_tail, next_motion);
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if (next == n || next_motion != Some(ATTACKING))
            && (len >= 2
                || !idle_to_attack_passthrough
                || (start > 0 && motion[start - 1] != IDLE)
                || (active_vis == Some(HIDE) && vis(end) == HIDE))
        {
            let duration =
                tracker.on_enter(tr_from, tr_to, len, false, truncated_at_tail, next_motion);
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if len == 1
            && idle_to_attack_passthrough
            && next_motion != Some(ATTACKING)
            && let Some(duration) =
                tracker.on_ambiguous_one_tick_enter(tr_from, tr_to, truncated_at_tail, next_motion)
        {
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: tr_from,
                to: tr_to,
                duration,
            });
        }
        i = next;
    }
    out
}

#[cfg(test)]
#[path = "locomotion_tests.rs"]
mod tests;
