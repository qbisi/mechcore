//! Minimal L3 declarative state-machine runtime kernel (`BehaviorSystem`).
//!
//! Executes pre-compiled [`CompiledBehavior`] machines attached to units via a
//! pure sparse side-table (`BTreeMap<u64, Vec<BehaviorInstance>>`) with zero
//! fields added to `Actor` or `Placement`.
//!
//! Key guarantees:
//! - Deterministic declaration-order transition evaluation (at most one
//!   transition per hook invocation per instance, eliminating infinite loops).
//! - Automatic reversible state overlays (`RvoTeamRadius`, `StatModifiers`,
//!   `Visibility`, `ScaledStatModifiers`, and `TeamAnchor` tagged with
//!   `OverlaySource::Behavior { unit_id, instance_index }`) applied on state
//!   entry and retracted on state exit, EMP suppression, death, or fight end.
//! - First-class EMP policies (`Suspend`, `Reset`, `Explicit`) wired via
//!   [`Simulation::set_tech_disabled`].

mod actions;
mod locals;
pub(in crate::fight) use locals::Locals;
mod hit_history;
mod overlays;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use mechcore_frame::{Event, ObjectKind};
use mechcore_modpack::{
    BehaviorDistanceMetric, BehaviorEmpPolicy, BehaviorHook, BehaviorStartPhase, BehaviorTargetRef,
    BehaviorTimerSlot, BehaviorVisibility, CompareOp, CompiledBehavior, CompiledBehaviorAction,
    CompiledDistanceRhs, CompiledGuard, CompiledTrigger,
};

use crate::{
    Result,
    data::{Channel, Entry},
    modifier::{BoundBehavior, RuleSourceKind},
    rules::{
        BehaviorMovementBindings, MovementAbilityDef, MovementEventId, UnitDomain,
        bind_behavior_to_movement,
    },
};

use self::{
    actions::resolve_behavior_domain, hit_history::HitRecord, overlays::state_has_scaled_stats,
};
use super::{
    Actor, ActorMap, DamageHit, EffectTarget, FightActorRef, HitKind, NATIVE_LOGIC_DELTA_Q32,
    Provider, Reach, Simulation, SkillRef, SkillSlot, Struck, event,
    math::{
        fpoint_equal, fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal,
        fpoint_less_than, native_q32_magnitude_3d, space_to_q32,
    },
    search::target_edge_distance_q32,
};

/// Trigger matched during behavior transition evaluation: either a built-in
/// lifecycle hook or a host-resolved movement provider event handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchTrigger {
    Hook(BehaviorHook),
    MovementEvent(MovementEventId),
}

/// Lifecycle phase of a [`BehaviorInstance`], making `inactive && overlays_applied`
/// unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstanceLifecycle {
    Inactive,
    Active { overlays_applied: bool },
}

/// One live behavior state-machine instance attached to a unit.
///
/// Immutable IR is shared. Only indexed locals and lifecycle state vary by actor.
#[derive(Debug, Clone)]
pub(in crate::fight) struct BehaviorInstance {
    source_kind: RuleSourceKind,
    source_id: i32,
    template: Option<std::sync::Arc<str>>,
    emp_immune: bool,
    level: i64,
    machine: std::sync::Arc<CompiledBehavior>,
    locals: Locals,
    movement_bindings: Option<Box<BehaviorMovementBindings>>,
    current_state: usize,
    counter: i32,
    timer_q32: i64,
    delay_timer_q32: i64,
    active_timer: Option<(u64, u64, bool)>,
    emp_disabled: bool,
    lifecycle: InstanceLifecycle,
}

impl BehaviorInstance {
    fn from_bound(
        bound: &BoundBehavior,
        movement_bindings: Option<BehaviorMovementBindings>,
    ) -> Self {
        Self {
            source_kind: bound.source_kind,
            source_id: bound.source_id,
            template: bound.template.clone(),
            emp_immune: bound.emp_immune,
            level: bound.level,
            current_state: bound.machine.initial_state,
            machine: bound.machine.clone(),
            locals: Locals::new(bound.machine.local_count),
            movement_bindings: movement_bindings.map(Box::new),
            counter: 0,
            timer_q32: 0,
            delay_timer_q32: 0,
            active_timer: None,
            emp_disabled: false,
            lifecycle: InstanceLifecycle::Inactive,
        }
    }

    const fn is_active(&self) -> bool {
        matches!(self.lifecycle, InstanceLifecycle::Active { .. })
    }

    const fn overlays_applied(&self) -> bool {
        matches!(
            self.lifecycle,
            InstanceLifecycle::Active {
                overlays_applied: true
            }
        )
    }

    const fn affected_by_emp(&self) -> bool {
        matches!(
            self.source_kind,
            RuleSourceKind::Technology | RuleSourceKind::Variant
        ) && !self.emp_immune
    }

    fn scaled_count(&self, state: usize) -> i32 {
        self.machine.states[state]
            .scaled_source
            .map_or(self.counter, |i| {
                i32::try_from(self.locals.get(i)).expect("integer slot")
            })
    }
    fn is_paused(&self) -> bool {
        !self.is_active()
            || (self.emp_disabled
                && matches!(
                    self.machine.emp_policy,
                    BehaviorEmpPolicy::Suspend | BehaviorEmpPolicy::Reset
                ))
    }

    const fn timer_mut(&mut self, slot: BehaviorTimerSlot) -> &mut i64 {
        match slot {
            BehaviorTimerSlot::Primary => &mut self.timer_q32,
            BehaviorTimerSlot::Delay => &mut self.delay_timer_q32,
        }
    }

    const fn timer(&self, slot: BehaviorTimerSlot) -> i64 {
        match slot {
            BehaviorTimerSlot::Primary => self.timer_q32,
            BehaviorTimerSlot::Delay => self.delay_timer_q32,
        }
    }
}

/// Subscription bitmask for O(1) fast-path skips when no active behavior in a
/// fight listens on a given lifecycle hook.
const HOOK_PRE_STEP: u32 = 1 << 0;
const HOOK_BEFORE_REPAIR: u32 = 1 << 1;
const HOOK_POST_DEPLOYMENT: u32 = 1 << 2;
const HOOK_LATE_HEALING: u32 = 1 << 3;
const HOOK_LETHAL_HIT: u32 = 1 << 4;
const HOOK_HIT_KILLED: u32 = 1 << 5;
const HOOK_HIT_DEATH: u32 = 1 << 6;
const HOOK_MOVEMENT_EVENT: u32 = 1 << 7;
const HOOK_POST_COLLISION: u32 = 1 << 8;
const HOOK_DEFERRED_DEATH: u32 = 1 << 9;
const HOOK_SLOT_START_CHECK: u32 = 1 << 10;
const HOOK_SLOT_BLOW_COMMITTED: u32 = 1 << 11;
const HOOK_SLOT_LEAVE_IDLE: u32 = 1 << 12;
const HOOK_SLOT_ENTER_IDLE: u32 = 1 << 13;
const HOOK_PREEMPTIVE_CHECK: u32 = 1 << 14;
const HOOK_SLOT_ATTACK_STARTED: u32 = 1 << 17;
const HOOK_SLOT_RESET: u32 = 1 << 18;
const HOOK_SLOT_CYCLE_COMPLETED: u32 = 1 << 19;
const HOOK_POST_HIT_EXPIRY: u32 = 1 << 20;
const HOOK_TECH_BOUNDARY: u32 = 1 << 21;
const HOOK_FIGHT_END: u32 = 1 << 22;
const HOOK_POST_TERRAIN: u32 = 1 << 23;
const HOOK_SLOT_PRE_UPDATE: u32 = 1 << 24;

/// Transient hook-specific payload threaded through guard evaluation and action
/// execution without storing temporary fields on `BehaviorSystem`.
#[derive(Debug, Clone, Copy, Default)]
enum BehaviorHookContext {
    #[default]
    None,
    LethalHit {
        killed_unit_id: u64,
        source_team: u32,
        is_main_skill: bool,
        is_secondary: bool,
    },
    /// Immediate fatal-damage notification (`OnHitTargetKilled`); intentionally
    /// separate from `HitTargetDied` so deferred death-only actions such as
    /// `RecycleWreckageHeal` cannot execute during fatal damage resolution.
    HitTargetKilled {
        dead_x_q32: i64,
        dead_z_q32: i64,
        dead_radius: i64,
        hit_record: HitRecord,
    },
    HitTargetDied {
        dead_max_life: i64,
        dead_x_q32: i64,
        dead_z_q32: i64,
        dead_radius: i64,
        hit_record: HitRecord,
        recycle_share_count: usize,
    },
    DeferredDeath {
        remaining_life: Option<i64>,
    },
    Slot {
        slot: SkillSlot,
        member: usize,
    },
    UnitJoined {
        from_travel: bool,
    },
    MovementEvent {
        event_id: MovementEventId,
    },
}

/// Runtime member resolution for a declared logical skill slot slug on a unit.
pub(super) enum ResolvedBehaviorSlot {
    Main,
    /// One or more `join_group` members inside `SkillSlot::Main` (1-based offsets).
    MainJoined(Vec<usize>),
    /// One or more `SkillSlot::Extra(index)` instances sharing the same `slot_id`.
    Extra(Vec<usize>),
}

/// Sparse side-table managing per-unit L3 combat behavior state machines.
#[derive(Debug, Default)]
pub(in crate::fight) struct BehaviorSystem {
    instances: BTreeMap<u64, Vec<BehaviorInstance>>,
    /// Active `rvo_team_radius` overlay per unit: `(instance_index, radius_q32)`.
    active_rvo_radius: BTreeMap<u64, (usize, i64)>,
    /// Active `visibility` overlay per unit: `(instance_index, visibility)`.
    active_visibility: BTreeMap<u64, (usize, BehaviorVisibility)>,
    /// Active `motion_stop` overlay owners per unit: `unit_id -> {instance_index}`.
    active_motion_stop: BTreeMap<u64, BTreeSet<usize>>,
    /// Active `export_siege_elapsed` overlay owner per unit: `unit_id -> instance_index`.
    active_siege_elapsed: BTreeMap<u64, usize>,
    /// Active `team_anchor` instances per team: `team -> {(unit_id, instance_index)}`.
    team_anchors: BTreeMap<u32, BTreeSet<(u64, usize)>>,
    /// Team each active `team_anchor` instance is currently anchored to.
    anchor_teams: BTreeMap<(u64, usize), u32>,
    /// Sparse per-unit modifier domain & domain-conditional specialist corrections
    /// for units owning a domain-transition behavior (zero `Actor` bloat).
    domain_state: BTreeMap<u64, (UnitDomain, Vec<crate::layout::DomainCorrection>)>,
    /// Per-target hit credit history: `target -> (attacker_unit_id -> HitRecord)`.
    hit_history: BTreeMap<FightActorRef, BTreeMap<u64, HitRecord>>,
    /// Death-follow events (e.g. wreckage-recycling healing) keyed by dead unit ID,
    /// drained immediately after the corresponding `UnitDied` event.
    death_follow_events: BTreeMap<u64, Vec<Event>>,
    /// Units whose technologies are currently EMP-disabled.
    tech_disabled_units: BTreeSet<u64>,
    /// Pre-suicide remaining HP for units that self-destructed on this tick,
    /// consumed during `step_deferred_death_behaviors` after final RVO motion.
    suicided_remaining_life: BTreeMap<u64, i64>,
    /// Synchronous authorization result populated by `AuthorizeSlotStart`
    /// during `OnSlotStartCheck` evaluation.
    slot_start_authorized: bool,
    /// Set by `BeginSlotReload` / `FinishSlotReload` during `OnSlotPreUpdate`
    /// to end the slot's tick update while preserving its lock.
    slot_pre_update_consumed: bool,
    /// Precomputed fast-path hook subscription bitmask (zero overhead when unused).
    hook_mask: u32,
    /// Activation order for `OnPostDeploymentTick` units: `(team_at_activation, unit_id)`
    /// grouped by team at activation (unaffected by mid-battle team conversions);
    /// initial non-travelling units sorted by `(team, z_q32, x_q32, unit_id)`,
    /// followed within each team bucket by arriving, summoned, and reborn units.
    post_deployment_order: Vec<(u32, u64)>,
    /// Fixed registration order for `OnPostHitExpiryTick` units: initial units
    /// sorted by `(original_team, z_q32, x_q32, unit_id)`, followed by joined
    /// summons in join order.
    post_hit_expiry_order: Vec<u64>,
    /// Activation order for `OnLateHealingTick` units: initial non-travelling
    /// units followed by summoned, arriving, and reborn units in activation order.
    late_healing_order: Vec<u64>,
    /// `None` when any `OnHitTargetKilled` / `OnHitTargetDied` subscriber needs
    /// unbounded history; `Some(max_window_q32)` when all use bounded windows.
    hit_history_max_window_q32: Option<i64>,
    /// Permanent preemptions acquired during the current transition/hook
    /// execution (`(unit_id, instance_idx, flat_slot)`), flushed once actions
    /// and destination `on_enter` settle so `duration_ticks` reflects the
    /// effective timer.
    pending_permanent_preemptions: Vec<(u64, usize, u16)>,
}

impl BehaviorSystem {
    /// Initializes inactive behavior instances for all units carrying compiled
    /// [`BoundBehavior`] declarations (zero allocations when unused).
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_behaviors: &BTreeMap<(u32, i32), Vec<BoundBehavior>>,
        formation_domain_corrections: &crate::layout::FormationDomainCorrections,
    ) -> Result<Self> {
        let mut system = Self {
            hit_history_max_window_q32: Some(0),
            ..Self::default()
        };
        if formation_behaviors.is_empty() {
            return Ok(system);
        }
        let mut post_deployment = Vec::new();
        let mut post_hit_expiry = Vec::new();
        let mut late_healing = Vec::new();
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(list) = formation_behaviors.get(&key)
                && !list.is_empty()
            {
                system.register_bound_behaviors(
                    unit_id,
                    &actor.rules.type_name,
                    actor.rules.movement_ability.as_deref(),
                    list,
                )?;
                if list.iter().any(|b| b.machine.changes_domain()) {
                    let corrections = formation_domain_corrections
                        .get(&key)
                        .cloned()
                        .unwrap_or_default();
                    system
                        .domain_state
                        .insert(unit_id, (actor.rules.domain, corrections));
                }
                if !actor.placement.travelling
                    && list.iter().any(|b| {
                        b.machine
                            .subscribes_hook(BehaviorHook::OnPostDeploymentTick)
                    })
                {
                    post_deployment.push((actor.original_team, actor.z_q32, actor.x_q32, unit_id));
                }
                if list
                    .iter()
                    .any(|b| b.machine.subscribes_hook(BehaviorHook::OnPostHitExpiryTick))
                {
                    post_hit_expiry.push((actor.original_team, actor.z_q32, actor.x_q32, unit_id));
                }
                if !actor.placement.travelling
                    && list
                        .iter()
                        .any(|b| b.machine.subscribes_hook(BehaviorHook::OnLateHealingTick))
                {
                    late_healing.push((actor.original_team, actor.z_q32, actor.x_q32, unit_id));
                }
            }
        }
        post_deployment.sort_unstable();
        system.post_deployment_order = post_deployment
            .into_iter()
            .map(|(team, _, _, unit_id)| (team, unit_id))
            .collect();
        post_hit_expiry.sort_unstable();
        system.post_hit_expiry_order = post_hit_expiry
            .into_iter()
            .map(|(_, _, _, unit_id)| unit_id)
            .collect();
        late_healing.sort_unstable();
        system.late_healing_order = late_healing
            .into_iter()
            .map(|(_, _, _, unit_id)| unit_id)
            .collect();
        Ok(system)
    }

    fn register_bound_behaviors(
        &mut self,
        unit_id: u64,
        unit_type: &str,
        movement_ability: Option<&MovementAbilityDef>,
        list: &[BoundBehavior],
    ) -> Result<()> {
        for bound in list {
            let _ = self.register_one_behavior(unit_id, unit_type, movement_ability, bound)?;
        }
        Ok(())
    }

    pub(in crate::fight) fn register_one_behavior(
        &mut self,
        unit_id: u64,
        unit_type: &str,
        movement_ability: Option<&MovementAbilityDef>,
        bound: &BoundBehavior,
    ) -> Result<usize> {
        const HOOK_FLAGS: &[(BehaviorHook, u32)] = &[
            (BehaviorHook::OnPreStep, HOOK_PRE_STEP),
            (BehaviorHook::OnBeforeRepair, HOOK_BEFORE_REPAIR),
            (BehaviorHook::OnPostDeploymentTick, HOOK_POST_DEPLOYMENT),
            (BehaviorHook::OnLateHealingTick, HOOK_LATE_HEALING),
            (BehaviorHook::OnLethalHit, HOOK_LETHAL_HIT),
            (BehaviorHook::OnHitTargetKilled, HOOK_HIT_KILLED),
            (BehaviorHook::OnPostCollisionTick, HOOK_POST_COLLISION),
            (BehaviorHook::OnDeferredDeath, HOOK_DEFERRED_DEATH),
            (BehaviorHook::OnSlotStartCheck, HOOK_SLOT_START_CHECK),
            (BehaviorHook::OnSlotBlowCommitted, HOOK_SLOT_BLOW_COMMITTED),
            (BehaviorHook::OnSlotLeaveIdle, HOOK_SLOT_LEAVE_IDLE),
            (BehaviorHook::OnSlotEnterIdle, HOOK_SLOT_ENTER_IDLE),
            (BehaviorHook::OnPreemptiveCheck, HOOK_PREEMPTIVE_CHECK),
            (BehaviorHook::OnSlotAttackStarted, HOOK_SLOT_ATTACK_STARTED),
            (BehaviorHook::OnSlotReset, HOOK_SLOT_RESET),
            (
                BehaviorHook::OnSlotCycleCompleted,
                HOOK_SLOT_CYCLE_COMPLETED,
            ),
            (BehaviorHook::OnPostHitExpiryTick, HOOK_POST_HIT_EXPIRY),
            (BehaviorHook::OnBeforeTechApply, HOOK_TECH_BOUNDARY),
            (BehaviorHook::OnAfterTechRemove, HOOK_TECH_BOUNDARY),
            (BehaviorHook::OnFightEnd, HOOK_FIGHT_END),
            (BehaviorHook::OnPostTerrainTick, HOOK_POST_TERRAIN),
            (BehaviorHook::OnSlotPreUpdate, HOOK_SLOT_PRE_UPDATE),
        ];
        let bind_who = match bound.template.as_deref() {
            Some(tpl) => format!("unit {unit_type:?} (id {unit_id}, template {tpl:?})"),
            None => format!("unit {unit_type:?} (id {unit_id})"),
        };
        let movement_bindings =
            bind_behavior_to_movement(&bind_who, &bound.machine, movement_ability)?;
        for &(hook, flag) in HOOK_FLAGS {
            if bound.machine.subscribes_hook(hook) {
                self.hook_mask |= flag;
            }
        }
        if let Some(bindings) = movement_bindings.as_ref()
            && !bindings.events.is_empty()
        {
            self.hook_mask |= HOOK_MOVEMENT_EVENT;
        }
        if let Some(window) = bound.machine.hit_history_window_q32() {
            self.hook_mask |= HOOK_HIT_DEATH;
            match window {
                None => self.hit_history_max_window_q32 = None,
                Some(w) => {
                    if let Some(cur) = self.hit_history_max_window_q32 {
                        self.hit_history_max_window_q32 = Some(cur.max(w));
                    }
                }
            }
        }
        let list = self.instances.entry(unit_id).or_default();
        let idx = list.len();
        list.push(BehaviorInstance::from_bound(bound, movement_bindings));
        Ok(idx)
    }

    #[inline]
    const fn has_hook(&self, flag: u32) -> bool {
        self.hook_mask & flag != 0
    }

    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    #[inline]
    pub(in crate::fight) fn has_unit(&self, unit_id: u64) -> bool {
        !self.instances.is_empty() && self.instances.contains_key(&unit_id)
    }

    /// Returns the active `rvo_team_radius` override in Q32.32 metres for
    /// `unit_id`, if any active behavior state currently overrides it.
    #[inline]
    pub(in crate::fight) fn active_rvo_team_radius(&self, unit_id: u64) -> Option<i64> {
        if self.active_rvo_radius.is_empty() {
            return None;
        }
        self.active_rvo_radius
            .get(&unit_id)
            .map(|&(_, radius)| radius)
    }

    /// Returns the active behavior-overlay visibility for `unit_id`, if any.
    #[inline]
    pub(in crate::fight) fn active_visibility_of(
        &self,
        unit_id: u64,
    ) -> Option<mechcore_frame::Visibility> {
        if self.active_visibility.is_empty() {
            return None;
        }
        self.active_visibility
            .get(&unit_id)
            .map(|&(_, vis)| overlays::to_mcfr_visibility(vis))
    }

    /// Drains any behavior events triggered by `dead_unit_id`'s death so they
    /// emit immediately after its `UnitDied` event.
    pub(in crate::fight) fn take_death_follow_events(&mut self, dead_unit_id: u64) -> Vec<Event> {
        if self.death_follow_events.is_empty() {
            return Vec::new();
        }
        self.death_follow_events
            .remove(&dead_unit_id)
            .unwrap_or_default()
    }

    /// Returns whether `unit_id` currently holds at least one active
    /// `motion_stop` behavior overlay (e.g. siege stance or melee transition).
    #[inline]
    pub(in crate::fight) fn has_motion_stop(&self, unit_id: u64) -> bool {
        !self.active_motion_stop.is_empty() && self.active_motion_stop.contains_key(&unit_id)
    }

    /// Returns MCFR `siege_elapsed` exported by an active `export_siege_elapsed`
    /// behavior state overlay on `unit_id`.
    #[inline]
    pub(in crate::fight) fn siege_elapsed(&self, unit_id: u64) -> Option<i64> {
        if self.active_siege_elapsed.is_empty() {
            return None;
        }
        let &idx = self.active_siege_elapsed.get(&unit_id)?;
        let inst = self.instances.get(&unit_id)?.get(idx)?;
        Some(
            inst.machine.states[inst.current_state]
                .elapsed_source
                .map_or(inst.timer_q32, |i| inst.locals.get(i)),
        )
    }

    /// Clears any residual death-follow events at the end of a tick.
    pub(in crate::fight) fn clear_death_follow_events(&mut self) {
        self.death_follow_events.clear();
    }
}

fn compare_q32(op: CompareOp, lhs: i64, rhs: i64) -> bool {
    match op {
        CompareOp::Lt => fpoint_less_than(lhs, rhs),
        CompareOp::Le => fpoint_less_or_equal(lhs, rhs),
        CompareOp::Eq => fpoint_equal(lhs, rhs),
        CompareOp::Ne => !fpoint_equal(lhs, rhs),
        CompareOp::Ge => fpoint_greater_or_equal(lhs, rhs),
        CompareOp::Gt => fpoint_greater_than(lhs, rhs),
    }
}

const fn compare_i64(op: CompareOp, lhs: i64, rhs: i64) -> bool {
    match op {
        CompareOp::Lt => lhs < rhs,
        CompareOp::Le => lhs <= rhs,
        CompareOp::Eq => lhs == rhs,
        CompareOp::Ne => lhs != rhs,
        CompareOp::Ge => lhs >= rhs,
        CompareOp::Gt => lhs > rhs,
    }
}

const fn compare_i32(op: CompareOp, lhs: i32, rhs: i32) -> bool {
    match op {
        CompareOp::Lt => lhs < rhs,
        CompareOp::Le => lhs <= rhs,
        CompareOp::Eq => lhs == rhs,
        CompareOp::Ne => lhs != rhs,
        CompareOp::Ge => lhs >= rhs,
        CompareOp::Gt => lhs > rhs,
    }
}

impl Simulation {
    /// Activates `BehaviorStartPhase::Early` behavior states before initial
    /// attack-interval sampling and target presearch (so domain transitions
    /// update `domain` and specialist `modifier_domain` overlays before `S(0)`).
    ///
    /// Non-travelling units activate all early behaviors and run `OnFightStart`;
    /// travelling units activate only non-technology (e.g. equipment) behaviors
    /// so static equipment overlays apply immediately while unit-technology
    /// fight effects defer until arrival.
    pub(in crate::fight) fn start_early_behaviors(&mut self) -> Result<()> {
        self.start_behaviors_for_phase(BehaviorStartPhase::Early)
    }

    /// Activates `BehaviorStartPhase::PostPresearch` behavior states after
    /// initial attack-interval sampling and target presearch, before `S(0)`.
    pub(in crate::fight) fn start_post_presearch_behaviors(&mut self) -> Result<()> {
        self.start_behaviors_for_phase(BehaviorStartPhase::PostPresearch)
    }

    fn start_behaviors_for_phase(&mut self, phase: BehaviorStartPhase) -> Result<()> {
        if self.behaviors.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<u64> = self.behaviors.instances.keys().copied().collect();
        for unit_id in unit_ids {
            if !self.actors[&unit_id].alive() {
                continue;
            }
            let travelling = self.is_travelling(unit_id);
            let activated = self.activate_unit_behaviors(unit_id, travelling, Some(phase))?;
            if !travelling {
                for idx in activated {
                    let _ = self.dispatch_behavior_hook_for_instance(
                        unit_id,
                        idx,
                        BehaviorHook::OnFightStart,
                        BehaviorHookContext::None,
                        None,
                        None,
                        None,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn register_behavior_activation_orders(&mut self, unit_id: u64) {
        let Some(insts) = self.behaviors.instances.get(&unit_id) else {
            return;
        };
        let has_post_deploy = insts.iter().any(|inst| {
            inst.machine
                .subscribes_hook(BehaviorHook::OnPostDeploymentTick)
        });
        let has_late_healing = insts.iter().any(|inst| {
            inst.machine
                .subscribes_hook(BehaviorHook::OnLateHealingTick)
        });
        let team = self.actors[&unit_id].placement.team;
        if has_post_deploy
            && !self
                .behaviors
                .post_deployment_order
                .iter()
                .any(|&(_, id)| id == unit_id)
        {
            let pos = self
                .behaviors
                .post_deployment_order
                .partition_point(|&(registered_team, _)| registered_team <= team);
            self.behaviors
                .post_deployment_order
                .insert(pos, (team, unit_id));
        }
        if has_late_healing && !self.behaviors.late_healing_order.contains(&unit_id) {
            self.behaviors.late_healing_order.push(unit_id);
        }
    }

    /// Activates remaining (deferred technology) behaviors for a travelling
    /// unit upon arrival (even if lethal damage struck earlier in the same
    /// tick, so arrival domain updates settle before death recording) and
    /// dispatches `OnUnitJoined`.
    pub(in crate::fight) fn on_behaviors_unit_arrived(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        self.register_behavior_activation_orders(unit_id);
        let _activated = self.activate_unit_behaviors(unit_id, false, None)?;
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            if self.behaviors.instances[&unit_id][idx].is_active() {
                let _ = self.dispatch_behavior_hook_for_instance(
                    unit_id,
                    idx,
                    BehaviorHook::OnUnitJoined,
                    BehaviorHookContext::UnitJoined { from_travel: true },
                    None,
                    None,
                    None,
                )?;
            }
        }
        Ok(())
    }

    /// Registers and immediately activates behaviors for a mid-battle joining
    /// summoned unit, dispatching `OnUnitJoined`.
    pub(in crate::fight) fn join_behaviors_unit(
        &mut self,
        unit_id: u64,
        bound: &[BoundBehavior],
        domain_corrections: &[(UnitDomain, Channel, Entry)],
    ) -> Result<()> {
        if bound.is_empty() {
            return Ok(());
        }
        let (unit_type, movement_ability) = {
            let actor = &self.actors[&unit_id];
            (
                actor.rules.type_name.clone(),
                actor.rules.movement_ability.clone(),
            )
        };
        self.behaviors.register_bound_behaviors(
            unit_id,
            &unit_type,
            movement_ability.as_deref(),
            bound,
        )?;
        if bound.iter().any(|b| b.machine.changes_domain()) {
            let base = self.actors[&unit_id].rules.domain;
            self.behaviors
                .domain_state
                .insert(unit_id, (base, domain_corrections.to_vec()));
        }
        if bound
            .iter()
            .any(|b| b.machine.subscribes_hook(BehaviorHook::OnPostHitExpiryTick))
            && !self.behaviors.post_hit_expiry_order.contains(&unit_id)
        {
            self.behaviors.post_hit_expiry_order.push(unit_id);
        }
        if self.actors[&unit_id].alive() {
            self.register_behavior_activation_orders(unit_id);
            let activated = self.activate_unit_behaviors(unit_id, false, None)?;
            for idx in activated {
                let _ = self.dispatch_behavior_hook_for_instance(
                    unit_id,
                    idx,
                    BehaviorHook::OnUnitJoined,
                    BehaviorHookContext::UnitJoined { from_travel: false },
                    None,
                    None,
                    None,
                )?;
            }
        }
        Ok(())
    }

    /// Resets and re-activates behaviors for a unit that has just revived.
    pub(in crate::fight) fn on_behaviors_unit_reborn(&mut self, unit_id: u64) -> Result<()> {
        if let Some(actor) = self.actors.get_mut(&unit_id) {
            actor.motion.body_disabled = false;
        }
        if !self.behaviors.has_unit(unit_id) || !self.actors[&unit_id].alive() {
            return Ok(());
        }
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            self.cancel_behavior_timer(unit_id, idx);
        }
        if let Some(insts) = self.behaviors.instances.get_mut(&unit_id) {
            for inst in insts {
                inst.current_state = inst.machine.initial_state;
                inst.locals.clear();
                inst.counter = 0;
                inst.timer_q32 = 0;
                inst.delay_timer_q32 = 0;
                inst.emp_disabled = false;
                inst.lifecycle = InstanceLifecycle::Inactive;
            }
        }
        self.register_behavior_activation_orders(unit_id);
        let activated = self.activate_unit_behaviors(unit_id, false, None)?;
        for idx in activated {
            let _ = self.dispatch_behavior_hook_for_instance(
                unit_id,
                idx,
                BehaviorHook::OnUnitJoined,
                BehaviorHookContext::UnitJoined { from_travel: false },
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    fn activate_unit_behaviors(
        &mut self,
        unit_id: u64,
        skip_tech: bool,
        phase_filter: Option<BehaviorStartPhase>,
    ) -> Result<Vec<usize>> {
        let count = self.behaviors.instances[&unit_id].len();
        let tech_disabled = self.behaviors.tech_disabled_units.contains(&unit_id);
        let mut activated = Vec::new();
        for idx in 0..count {
            let inst = &self.behaviors.instances[&unit_id][idx];
            if inst.is_active()
                || (skip_tech
                    && (matches!(inst.source_kind, RuleSourceKind::Technology)
                        || (inst.source_kind == RuleSourceKind::Variant && !inst.emp_immune)))
                || phase_filter.is_some_and(|phase| inst.machine.start_phase != phase)
            {
                continue;
            }
            if self.activate_behavior_instance(unit_id, idx, tech_disabled)? {
                activated.push(idx);
            }
        }
        Ok(activated)
    }

    fn activate_behavior_instance(
        &mut self,
        unit_id: u64,
        idx: usize,
        tech_disabled: bool,
    ) -> Result<bool> {
        if self.behaviors.instances[&unit_id][idx].is_active() {
            return Ok(false);
        }
        let (should_apply, fire_emp_disabled, machine, initial) = {
            let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
            inst.lifecycle = InstanceLifecycle::Active {
                overlays_applied: false,
            };
            inst.emp_disabled = tech_disabled && inst.affected_by_emp();
            let paused = inst.is_paused();
            let fire_emp =
                inst.emp_disabled && inst.machine.emp_policy == BehaviorEmpPolicy::Explicit;
            (!paused, fire_emp, inst.machine.clone(), inst.current_state)
        };
        if should_apply {
            self.execute_behavior_actions(
                unit_id,
                idx,
                &machine.states[initial].on_enter,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
            self.apply_behavior_overlays(unit_id, idx)?;
            self.flush_pending_permanent_preemptions(unit_id, idx);
        }
        if self.has_stepped {
            self.emit_behavior_state(unit_id, idx);
        }
        if fire_emp_disabled {
            let _ = self.dispatch_behavior_hook_for_instance(
                unit_id,
                idx,
                BehaviorHook::OnEmpDisabled,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        Ok(true)
    }

    /// Timer callback driving `BehaviorHook::OnTimerFired` from the shared
    /// deterministic timer queue (`update_timers`). Returns `true` to keep the
    /// timer scheduled for a later tick, or `false` once fired or stale.
    pub(in crate::fight) fn step_behavior_timer(
        &mut self,
        unit_id: u64,
        idx: usize,
        timer: u64,
        step: u64,
    ) -> Result<bool> {
        let Some(inst) = self
            .behaviors
            .instances
            .get(&unit_id)
            .and_then(|list| list.get(idx))
        else {
            return Ok(false);
        };
        let Some((active_id, due, allow_dead)) = inst.active_timer else {
            return Ok(false);
        };
        if active_id != timer {
            return Ok(false);
        }
        // Preserve suspended callbacks until EMP lifts rather than dropping them.
        if !allow_dead && inst.is_paused() {
            return Ok(true);
        }
        if allow_dead
            && inst.emp_disabled
            && matches!(
                inst.machine.emp_policy,
                BehaviorEmpPolicy::Suspend | BehaviorEmpPolicy::Reset
            )
        {
            return Ok(true);
        }
        if due > step {
            return Ok(true);
        }
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].active_timer = None;
        let _ = self.dispatch_behavior_hook_for_instance_ext(
            unit_id,
            idx,
            BehaviorHook::OnTimerFired,
            BehaviorHookContext::None,
            allow_dead,
            None,
            None,
            None,
        )?;
        Ok(false)
    }

    /// Stage 3 hook: evaluates `OnPreStep` transitions for active units in
    /// deterministic update order. Refreshes search-range snapshots if any
    /// `StatModifiers` overlay changed so Serial and Parallel prepared searches
    /// observe identical ranges.
    pub(in crate::fight) fn step_pre_step_behaviors(&mut self) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_PRE_STEP) {
            return Ok(());
        }
        let ordered: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|&id| {
                self.behaviors.has_unit(id) && self.actors[&id].alive() && !self.is_travelling(id)
            })
            .collect();
        let mut stats_changed = false;
        for unit_id in ordered {
            stats_changed |= self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnPreStep,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        if stats_changed {
            self.snapshot_search_ranges(true);
        }
        Ok(())
    }

    /// Stage 4 hook: evaluates `OnPostMove` transitions for `actor_id`
    /// immediately after unit motion and before RVO position integration.
    pub(in crate::fight) fn step_post_move_behaviors(&mut self, actor_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(actor_id) || !self.actors[&actor_id].alive() {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            actor_id,
            BehaviorHook::OnPostMove,
            BehaviorHookContext::None,
            None,
            None,
            None,
        )?;
        Ok(())
    }

    /// Damage-pipeline hook: evaluates `OnDamaged` transitions immediately
    /// after `unit_id` loses `> 0` actual HP so subsequent hits on the same
    /// tick observe updated damage-taken or visibility overlays.
    pub(in crate::fight) fn on_behaviors_unit_damaged(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) || !self.actors[&unit_id].alive() {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnDamaged,
            BehaviorHookContext::None,
            None,
            None,
            None,
        )?;
        Ok(())
    }

    /// Damage-pipeline hook: evaluates `OnPrimaryHit` transitions once per
    /// primary main-skill hit resolution by `unit_id`.
    pub(in crate::fight) fn on_behaviors_primary_hit(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) || !self.actors[&unit_id].alive() {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnPrimaryHit,
            BehaviorHookContext::None,
            None,
            None,
            None,
        )?;
        Ok(())
    }

    /// Damage-pipeline hook: evaluates `OnLethalHit` for `hit.source`, walking
    /// `struck.targets` in strike order and stopping at the first still-living
    /// target.
    ///
    /// Note: `alive()` is intentionally checked live as the walk advances across
    /// `struck.targets` (the primary hit's own struck target list). If target A's
    /// detonation kills target B which was also struck by the same primary hit,
    /// B is dead when the walk reaches it and triggers its own detonation in
    /// turn, while detonation-only kills outside `struck.targets` are blocked
    /// from chaining by `HitKind::SecondarySplash` + `allow_secondary: false`
    /// (MCFR-verified by `tests/mechanics/damage/crawlers.yaml`, tick 78).
    pub(in crate::fight) fn on_behaviors_lethal_hit(
        &mut self,
        hit: &DamageHit,
        struck: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_LETHAL_HIT) {
            return Ok(());
        }
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return Ok(());
        };
        if !self.behaviors.has_unit(attacker_id) {
            return Ok(());
        }
        let is_main_skill = self.actors.get(&attacker_id).is_none_or(|attacker| {
            hit.skill_slot
                .is_none_or(|slot| attacker.skills.at_slot(usize::from(slot)).0 == SkillSlot::Main)
        });
        let is_secondary = hit.kind == HitKind::SecondarySplash;
        let targets = struck.targets.clone();
        for target in targets {
            let FightActorRef::Unit(killed_unit_id) = target else {
                if self.fight_actor_is_alive(target) {
                    break;
                }
                continue;
            };
            if self.actors.get(&killed_unit_id).is_some_and(Actor::alive) {
                break;
            }
            let ctx = BehaviorHookContext::LethalHit {
                killed_unit_id,
                source_team: hit.source_team,
                is_main_skill,
                is_secondary,
            };
            let _ = self.dispatch_behavior_hook(
                attacker_id,
                BehaviorHook::OnLethalHit,
                ctx,
                Some(events),
                Some(struck),
                None,
            )?;
        }
        Ok(())
    }

    /// Pre-repair post-projectile hook (`OnBeforeRepair`): runs timers such as
    /// timed visibility / concealment windows before deployment and self-repair.
    pub(in crate::fight) fn step_before_repair_behaviors(&mut self) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_BEFORE_REPAIR) {
            return Ok(());
        }
        let ordered: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|&id| {
                self.behaviors.has_unit(id) && self.actors[&id].alive() && !self.is_travelling(id)
            })
            .collect();
        for unit_id in ordered {
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnBeforeRepair,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Post-deployment tick hook (`OnPostDeploymentTick`): evaluates periodic
    /// self-recovery behaviors in activation order grouped by team at
    /// activation (unaffected by mid-battle team conversions).
    pub(in crate::fight) fn step_post_deployment_behaviors(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_POST_DEPLOYMENT) {
            return Ok(());
        }
        let ordered = self.behaviors.post_deployment_order.clone();
        for (_, unit_id) in ordered {
            if !self.behaviors.has_unit(unit_id)
                || !self.actors[&unit_id].alive()
                || self.is_travelling(unit_id)
            {
                continue;
            }
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnPostDeploymentTick,
                BehaviorHookContext::None,
                Some(events),
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Dispatches a host-bound movement provider lifecycle event to every
    /// behavior instance on `unit_id` that resolved `event_id` during binding.
    pub(in crate::fight) fn on_behaviors_movement_event(
        &mut self,
        unit_id: u64,
        event_id: MovementEventId,
        allow_dead: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_MOVEMENT_EVENT)
            || !self.behaviors.has_unit(unit_id)
            || (!allow_dead && !self.actors[&unit_id].alive())
            || self.is_travelling(unit_id)
        {
            return Ok(());
        }
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            let subscribes = self.behaviors.instances[&unit_id][idx]
                .movement_bindings
                .as_deref()
                .is_some_and(|b| b.events.contains(&event_id));
            if !subscribes {
                continue;
            }
            let _ = self.dispatch_behavior_trigger_for_instance_ext(
                unit_id,
                idx,
                DispatchTrigger::MovementEvent(event_id),
                BehaviorHookContext::MovementEvent { event_id },
                false,
                Some(events),
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Registers and immediately activates one behavior instance bound against
    /// `unit_id`'s movement provider exports, failing closed if any cross-machine
    /// reference is unresolved, mistyped, or invoked on an illegal movement event.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "entry point for non-burrow movement consumers bound to provider exports"
        )
    )]
    pub(in crate::fight) fn bind_and_activate_movement_behavior(
        &mut self,
        unit_id: u64,
        bound: &BoundBehavior,
        domain_corrections: &[crate::layout::DomainCorrection],
    ) -> Result<usize> {
        let (unit_type, movement_ability) = {
            let actor = &self.actors[&unit_id];
            (
                actor.rules.type_name.clone(),
                actor.rules.movement_ability.clone(),
            )
        };
        let idx = self.behaviors.register_one_behavior(
            unit_id,
            &unit_type,
            movement_ability.as_deref(),
            bound,
        )?;
        if bound.machine.changes_domain() {
            let base = self.actors[&unit_id].rules.domain;
            self.behaviors
                .domain_state
                .entry(unit_id)
                .or_insert_with(|| (base, domain_corrections.to_vec()));
        }
        if bound
            .machine
            .subscribes_hook(BehaviorHook::OnPostHitExpiryTick)
            && !self.behaviors.post_hit_expiry_order.contains(&unit_id)
        {
            self.behaviors.post_hit_expiry_order.push(unit_id);
        }
        let team = self.actors[&unit_id].placement.team;
        if bound
            .machine
            .subscribes_hook(BehaviorHook::OnPostDeploymentTick)
            && !self
                .behaviors
                .post_deployment_order
                .iter()
                .any(|&(_, id)| id == unit_id)
        {
            let pos = self
                .behaviors
                .post_deployment_order
                .partition_point(|&(registered_team, _)| registered_team <= team);
            self.behaviors
                .post_deployment_order
                .insert(pos, (team, unit_id));
        }
        if bound
            .machine
            .subscribes_hook(BehaviorHook::OnLateHealingTick)
            && !self.behaviors.late_healing_order.contains(&unit_id)
        {
            self.behaviors.late_healing_order.push(unit_id);
        }
        let tech_disabled = self.behaviors.tech_disabled_units.contains(&unit_id);
        let _ = self.activate_behavior_instance(unit_id, idx, tech_disabled)?;
        Ok(idx)
    }

    /// Post-hit-expiry tick hook (`OnPostHitExpiryTick`): runs after hit
    /// history expiration and before crystal collisions, in deterministic
    /// `(original_team, initial_z, initial_x, unit_id)` registration order.
    pub(in crate::fight) fn step_post_hit_expiry_behaviors(&mut self) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_POST_HIT_EXPIRY) {
            return Ok(());
        }
        let ordered = self.behaviors.post_hit_expiry_order.clone();
        for unit_id in ordered {
            if !self.behaviors.has_unit(unit_id)
                || !self.actors[&unit_id].alive()
                || self.is_travelling(unit_id)
            {
                continue;
            }
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnPostHitExpiryTick,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Stage 8d hook: evaluates `OnPostTerrainTick` transitions (e.g. siege
    /// idle countdown and withdrawal) in deterministic update order after
    /// rebirths and before crystal death cleanup.
    pub(in crate::fight) fn step_post_terrain_behaviors(&mut self) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_POST_TERRAIN) {
            return Ok(());
        }
        let ordered: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|&id| {
                self.behaviors.has_unit(id) && self.actors[&id].alive() && !self.is_travelling(id)
            })
            .collect();
        for unit_id in ordered {
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnPostTerrainTick,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Post-collision tick hook (`OnPostCollisionTick`): evaluates behaviors
    /// such as terrain clearing in deterministic update order immediately after
    /// building collisions.
    pub(in crate::fight) fn step_post_collision_behaviors(&mut self) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_POST_COLLISION) {
            return Ok(());
        }
        let ordered: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|&id| {
                self.behaviors.has_unit(id) && self.actors[&id].alive() && !self.is_travelling(id)
            })
            .collect();
        for unit_id in ordered {
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnPostCollisionTick,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Late-healing post-death tick hook (`OnLateHealingTick`): evaluates
    /// periodic area-healing behaviors in activation order.
    pub(in crate::fight) fn step_late_healing_behaviors(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_LATE_HEALING) {
            return Ok(());
        }
        let ordered = self.behaviors.late_healing_order.clone();
        for unit_id in ordered {
            if !self.behaviors.has_unit(unit_id)
                || !self.actors[&unit_id].alive()
                || self.is_travelling(unit_id)
            {
                continue;
            }
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnLateHealingTick,
                BehaviorHookContext::None,
                Some(events),
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Team-conversion hook (`OnTeamChanged`): runs immediately after
    /// `unit_id` changes team (before locks are dropped and `UnitTeamChanged`
    /// is recorded).
    pub(in crate::fight) fn on_behaviors_team_changed(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) || !self.actors[&unit_id].alive() {
            return Ok(());
        }
        let stats_changed = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnTeamChanged,
            BehaviorHookContext::None,
            None,
            None,
            None,
        )?;
        if stats_changed {
            self.refresh_skill_attack_intervals_for_emp(unit_id, false)?;
        }
        Ok(())
    }

    /// Immediate fatal-damage hook (`OnHitTargetKilled`): notifies every
    /// living subscriber that previously hit `target` (plus the current
    /// `lethal_attacker`) immediately when `target` (unit or building) falls
    /// to 0 HP, so subsequent targets in the same splash observe updated
    /// scaled damage.
    pub(in crate::fight) fn on_behaviors_target_killed(
        &mut self,
        target: FightActorRef,
        lethal_attacker: Option<u64>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_HIT_KILLED) {
            return Ok(());
        }
        let mut hitters: BTreeMap<u64, HitRecord> = match target {
            FightActorRef::Unit(_) => self
                .behaviors
                .hit_history
                .get(&target)
                .cloned()
                .unwrap_or_default(),
            FightActorRef::Building(_) => self
                .behaviors
                .hit_history
                .remove(&target)
                .unwrap_or_default(),
        };
        if let Some(attacker_id) = lethal_attacker
            && target != FightActorRef::Unit(attacker_id)
            && self.behaviors.has_unit(attacker_id)
        {
            hitters.entry(attacker_id).or_default().record(true, false);
        }
        if hitters.is_empty() {
            return Ok(());
        }
        let (dead_x_q32, dead_z_q32, dead_radius) = match target {
            FightActorRef::Unit(dead_unit_id) => {
                let dead = &self.actors[&dead_unit_id];
                (dead.x_q32, dead.z_q32, dead.rules.collision_radius())
            }
            FightActorRef::Building(building_id) => self
                .buildings
                .iter()
                .find(|building| building.building_id == building_id)
                .map_or((0, 0, 0), |building| {
                    (
                        building.position.x,
                        building.position.z,
                        crate::fight::building_radius(building),
                    )
                }),
        };
        let ordered_hitters: Vec<(u64, HitRecord)> = self
            .units_in_update_order()
            .into_iter()
            .filter_map(|hitter_id| {
                let record = hitters.get(&hitter_id).copied()?;
                (self.behaviors.has_unit(hitter_id)
                    && self.actors.get(&hitter_id).is_some_and(Actor::alive)
                    && !self.is_travelling(hitter_id))
                .then_some((hitter_id, record))
            })
            .collect();
        for (hitter_id, hit_record) in ordered_hitters {
            let ctx = BehaviorHookContext::HitTargetKilled {
                dead_x_q32,
                dead_z_q32,
                dead_radius,
                hit_record,
            };
            let _ = self.dispatch_behavior_hook(
                hitter_id,
                BehaviorHook::OnHitTargetKilled,
                ctx,
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Records pre-suicide remaining HP for `unit_id` so final RVO movement
    /// and deferred death detonation run cleanly on this tick.
    pub(in crate::fight) fn record_suicide_remaining_life(&mut self, unit_id: u64, life: i64) {
        self.behaviors.suicided_remaining_life.insert(unit_id, life);
    }

    /// Returns whether `unit_id` self-destructed on the current tick and still
    /// finishes its final RVO step before death cleanup.
    pub(in crate::fight) fn suicided_this_tick(&self, unit_id: u64) -> bool {
        !self.behaviors.suicided_remaining_life.is_empty()
            && self
                .behaviors
                .suicided_remaining_life
                .contains_key(&unit_id)
    }

    /// Resolves a declared logical skill slot slug (`"main"`, a `join_group`
    /// slot ID, or an extra slot ID) on `unit_id` into its runtime member(s).
    pub(super) fn resolve_behavior_slot_members(
        &self,
        unit_id: u64,
        slot_id: &str,
    ) -> Option<ResolvedBehaviorSlot> {
        let actor = self.actors.get(&unit_id)?;
        if slot_id == "main" {
            return Some(ResolvedBehaviorSlot::Main);
        }
        if let Some(group) = &actor.skills.main.group {
            let joined: Vec<usize> = group
                .joined
                .iter()
                .enumerate()
                .filter_map(|(idx, slot)| {
                    slot.as_ref()
                        .is_some_and(|j| j.slot_id == slot_id)
                        .then_some(idx + 1)
                })
                .collect();
            if !joined.is_empty() {
                return Some(ResolvedBehaviorSlot::MainJoined(joined));
            }
        }
        let extras: Vec<usize> = self
            .extra_skills
            .get(&unit_id)?
            .iter()
            .enumerate()
            .filter_map(|(idx, extra)| (extra.slot_id == slot_id).then_some(idx))
            .collect();
        if extras.is_empty() {
            None
        } else {
            Some(ResolvedBehaviorSlot::Extra(extras))
        }
    }

    /// Resolves a skill slot slug (`"main"` or first extra slot ID) on `unit_id`.
    pub(super) fn resolve_behavior_slot(&self, unit_id: u64, slot_id: &str) -> Option<SkillSlot> {
        match self.resolve_behavior_slot_members(unit_id, slot_id)? {
            ResolvedBehaviorSlot::Main => Some(SkillSlot::Main),
            ResolvedBehaviorSlot::Extra(indices) => indices.first().copied().map(SkillSlot::Extra),
            ResolvedBehaviorSlot::MainJoined(_) => None,
        }
    }

    fn behavior_slot_matches(
        &self,
        unit_id: u64,
        actual: SkillSlot,
        member: usize,
        expected: &str,
    ) -> bool {
        self.member_slot_id(unit_id, actual, member) == Some(expected)
    }

    /// Returns whether `skill_ref` has any behavior instance subscribing to
    /// `OnSlotStartCheck` for that slot.
    pub(in crate::fight) fn behaviors_slot_has_start_check(&self, skill_ref: SkillRef) -> bool {
        if !self.behaviors.has_hook(HOOK_SLOT_START_CHECK) {
            return false;
        }
        let FightActorRef::Unit(unit_id) = skill_ref.owner else {
            return false;
        };
        let Some(insts) = self.behaviors.instances.get(&unit_id) else {
            return false;
        };
        insts.iter().any(|inst| {
            inst.is_active()
                && inst.machine.transitions.iter().any(|tr| {
                    tr.on == CompiledTrigger::Hook(BehaviorHook::OnSlotStartCheck)
                        && guard_may_match_slot(&tr.guard, |slot_id| {
                            self.behavior_slot_matches(unit_id, skill_ref.slot, 0, slot_id)
                        })
                })
        })
    }

    /// Evaluates synchronous `OnSlotStartCheck` transitions for `skill_ref`,
    /// returning `true` only when a matching transition runs `AuthorizeSlotStart`.
    pub(in crate::fight) fn on_behaviors_slot_start_check(
        &mut self,
        skill_ref: SkillRef,
    ) -> Result<bool> {
        let FightActorRef::Unit(unit_id) = skill_ref.owner else {
            return Ok(false);
        };
        if !self.behaviors.has_hook(HOOK_SLOT_START_CHECK) || !self.behaviors.has_unit(unit_id) {
            return Ok(false);
        }
        self.behaviors.slot_start_authorized = false;
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotStartCheck,
            BehaviorHookContext::Slot {
                slot: skill_ref.slot,
                member: 0,
            },
            None,
            None,
            None,
        )?;
        Ok(std::mem::take(&mut self.behaviors.slot_start_authorized))
    }

    /// Dispatches `OnSlotPreUpdate` at the start of `(slot, member)`'s tick
    /// update (e.g. magazine reload FSMs). Returns `true` if an action consumed
    /// this tick's update.
    pub(in crate::fight) fn on_behaviors_slot_pre_update(
        &mut self,
        unit_id: u64,
        slot: SkillSlot,
        member: usize,
    ) -> Result<bool> {
        if !self.behaviors.has_hook(HOOK_SLOT_PRE_UPDATE) || !self.behaviors.has_unit(unit_id) {
            return Ok(false);
        }
        self.behaviors.slot_pre_update_consumed = false;
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotPreUpdate,
            BehaviorHookContext::Slot { slot, member },
            None,
            None,
            None,
        )?;
        Ok(std::mem::take(&mut self.behaviors.slot_pre_update_consumed))
    }

    /// Dispatches `OnSlotAttackStarted` right before `(slot, member)` on `unit_id`
    /// schedules a new blow windup.
    pub(in crate::fight) fn on_behaviors_slot_attack_started(
        &mut self,
        unit_id: u64,
        slot: SkillSlot,
        member: usize,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_SLOT_ATTACK_STARTED) || !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotAttackStarted,
            BehaviorHookContext::Slot { slot, member },
            None,
            None,
            None,
        )?;
        Ok(())
    }

    /// Dispatches `OnSlotReset` when `(slot, member)` on `unit_id` resets its
    /// in-fight attack state (for example on fight exit).
    pub(in crate::fight) fn on_behaviors_slot_reset(
        &mut self,
        unit_id: u64,
        slot: SkillSlot,
        member: usize,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_SLOT_RESET) || !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotReset,
            BehaviorHookContext::Slot { slot, member },
            None,
            None,
            None,
        )?;
        Ok(())
    }

    /// Dispatches `OnSlotBlowCommitted` when `(slot, member)` on `unit_id` commits a blow.
    pub(in crate::fight) fn on_behaviors_slot_blow_committed(
        &mut self,
        unit_id: u64,
        slot: SkillSlot,
        member: usize,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_SLOT_BLOW_COMMITTED) || !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotBlowCommitted,
            BehaviorHookContext::Slot { slot, member },
            None,
            None,
            None,
        )?;
        Ok(())
    }

    /// Dispatches `OnSlotCycleCompleted` when a skill member completes an attack
    /// blow cycle (`perform_count` advanced since the start of its tick update).
    pub(in crate::fight) fn notify_slot_cycle_completed(
        &mut self,
        skill_ref: SkillRef,
        member: usize,
        performed_before: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_SLOT_CYCLE_COMPLETED) {
            return Ok(());
        }
        let FightActorRef::Unit(unit_id) = skill_ref.owner else {
            return Ok(());
        };
        if !self.behaviors.has_unit(unit_id)
            || self.skill(skill_ref).group_skill(member).perform_count <= performed_before
        {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotCycleCompleted,
            BehaviorHookContext::Slot {
                slot: skill_ref.slot,
                member,
            },
            Some(events),
            None,
            None,
        )?;
        Ok(())
    }

    /// Dispatches `OnBeforeTechApply` (`before_apply == true`) or
    /// `OnAfterTechRemove` (`before_apply == false`) to technology-bound
    /// behavior instances matching `source_id` on `unit_id`.
    pub(in crate::fight) fn on_behaviors_tech_overlay_boundary(
        &mut self,
        unit_id: u64,
        source_kind: RuleSourceKind,
        source_id: i32,
        before_apply: bool,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_TECH_BOUNDARY) || !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let hook = if before_apply {
            BehaviorHook::OnBeforeTechApply
        } else {
            BehaviorHook::OnAfterTechRemove
        };
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            let matches = {
                let inst = &self.behaviors.instances[&unit_id][idx];
                inst.source_kind == source_kind && inst.source_id == source_id
            };
            if matches {
                let _ = self.dispatch_behavior_hook_for_instance(
                    unit_id,
                    idx,
                    hook,
                    BehaviorHookContext::None,
                    None,
                    None,
                    None,
                )?;
            }
        }
        Ok(())
    }

    /// Dispatches `OnSlotLeaveIdle` when an extra skill leaves idle.
    pub(in crate::fight) fn on_behaviors_slot_leave_idle(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let FightActorRef::Unit(unit_id) = skill_ref.owner else {
            return Ok(());
        };
        if !self.behaviors.has_hook(HOOK_SLOT_LEAVE_IDLE) || !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnSlotLeaveIdle,
            BehaviorHookContext::Slot {
                slot: skill_ref.slot,
                member: 0,
            },
            None,
            None,
            Some(target_search_order),
        )?;
        Ok(())
    }

    /// Dispatches `OnSlotEnterIdle` when an extra skill returns to idle.
    pub(in crate::fight) fn on_behaviors_slot_enter_idle(
        &mut self,
        unit_id: u64,
        slot: SkillSlot,
    ) -> Result<()> {
        if self.behaviors.has_hook(HOOK_SLOT_ENTER_IDLE) && self.behaviors.has_unit(unit_id) {
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnSlotEnterIdle,
                BehaviorHookContext::Slot { slot, member: 0 },
                None,
                None,
                None,
            )?;
        }
        // If EMP suspended the owning FSM before it could run `release_preemption`,
        // clean up any lingering transient lease held by this returning extra slot
        // so `main` is never left permanently locked once EMP expires.
        if let SkillSlot::Extra(index) = slot
            && self.actors.get(&unit_id).is_some_and(|actor| {
                matches!(
                    actor.skills.preemption,
                    Some(crate::fight::skill::MainPreemption {
                        holder: crate::fight::skill::PreemptionHolder::Extra(holder),
                        kind: crate::fight::skill::PreemptionKind::Transient,
                    }) if holder == index
                )
            })
        {
            self.preemptive_enters_idle(unit_id, index);
            let has_command = self.has_waypoint_command(unit_id);
            let mut need_cancel = false;
            if let Some(actor) = self.actors.get_mut(&unit_id)
                && actor.skills.motion_attacker == slot
            {
                actor.skills.motion_attacker = SkillSlot::Main;
                let was_moving = actor.motion.state == mechcore_frame::MotionState::Moving;
                let entered_idle = actor.motion.state != mechcore_frame::MotionState::Idle;
                actor.lose_target_motion(entered_idle, has_command);
                if was_moving
                    && actor.motion.state == mechcore_frame::MotionState::Idle
                    && actor.movement_ability_is_active()
                {
                    need_cancel = true;
                }
            }
            if need_cancel {
                self.cancel_movement_ability_for_motion_override(unit_id);
            }
        }
        Ok(())
    }

    /// Dispatches `OnPreemptiveCheck` at the end of `unit_id`'s skill updates,
    /// immediately before motion runs.
    pub(in crate::fight) fn on_behaviors_preemptive_check(
        &mut self,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_PREEMPTIVE_CHECK)
            || !self.behaviors.has_unit(unit_id)
            || !self.actors[&unit_id].alive()
            || self.is_travelling(unit_id)
        {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnPreemptiveCheck,
            BehaviorHookContext::None,
            Some(events),
            None,
            None,
        )?;
        Ok(())
    }

    /// Deferred death-effect queue (`OnDeferredDeath`): evaluates death
    /// explosions and self-destruct blasts in FIFO `dead_actors` order before
    /// dead-unit buff teardown so EMP state active at death still applies and
    /// chained kills append to the same queue.
    pub(in crate::fight) fn step_deferred_death_behaviors(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_DEFERRED_DEATH) || self.dead_actors.is_empty() {
            self.behaviors.suicided_remaining_life.clear();
            return Ok(());
        }
        let mut idx = 0;
        while idx < self.dead_actors.len() {
            let dead_actor = self.dead_actors[idx];
            idx += 1;
            let FightActorRef::Unit(unit_id) = dead_actor else {
                continue;
            };
            let remaining_life = self.behaviors.suicided_remaining_life.remove(&unit_id);
            if remaining_life.is_some() {
                // A self-destructing unit finished its final RVO step; exit fight
                // and patch its recorded `UnitDied` position before detonating.
                let (subject, x_q32, z_q32) = {
                    let unit = self
                        .actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable");
                    unit.exit_fight_on_death();
                    (unit.object_ref(), unit.x_q32, unit.z_q32)
                };
                self.clear_waypoint_command(unit_id);
                for event in &mut *events {
                    if event.subject == Some(subject)
                        && let mechcore_frame::EventPayload::UnitDied { position, .. } =
                            &mut event.payload
                    {
                        position.x = x_q32;
                        position.z = z_q32;
                    }
                }
            }
            if remaining_life.is_none() && self.is_travelling(unit_id) {
                continue;
            }
            if !self.behaviors.has_unit(unit_id) {
                continue;
            }
            let mut struck = Struck::default();
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnDeferredDeath,
                BehaviorHookContext::DeferredDeath { remaining_life },
                Some(events),
                Some(&mut struck),
                None,
            )?;
            if !struck.ends.is_empty() {
                let mut ends = Vec::new();
                self.record_ends(struck.ends, &mut ends);
                self.fallen_buildings.extend(ends);
            }
        }
        self.behaviors.suicided_remaining_life.clear();
        Ok(())
    }

    /// Stage 6 hook: evaluates `OnDeath`, deactivates all instances on
    /// `unit_id`, retracts all active state overlays, and notifies any living
    /// `OnHitTargetDied` subscribers in `(position, unit_id)` order.
    #[allow(
        clippy::too_many_lines,
        reason = "death deactivation, overlay retraction, recycler share counting, and OnHitTargetDied dispatch"
    )]
    pub(in crate::fight) fn on_behaviors_unit_dead(&mut self, unit_id: u64) -> Result<()> {
        if self.behaviors.has_unit(unit_id) {
            self.behaviors
                .post_deployment_order
                .retain(|&(_, id)| id != unit_id);
            self.behaviors
                .late_healing_order
                .retain(|&id| id != unit_id);
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnDeath,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
            let count = self.behaviors.instances[&unit_id].len();
            for idx in 0..count {
                let keep_timer = self.behaviors.instances[&unit_id][idx]
                    .active_timer
                    .is_some_and(|(_, _, allow_dead)| allow_dead);
                if !keep_timer {
                    self.cancel_behavior_timer(unit_id, idx);
                }
                let preserve_stats = {
                    let inst = &self.behaviors.instances[&unit_id][idx];
                    inst.source_kind == RuleSourceKind::Equipment
                        && inst.machine.emp_policy == BehaviorEmpPolicy::Explicit
                };
                if preserve_stats {
                    self.retract_behavior_non_stat_overlays(unit_id, idx);
                } else {
                    self.retract_behavior_overlays(unit_id, idx)?;
                }
                self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
                    InstanceLifecycle::Inactive;
            }
        }
        if !self.behaviors.has_hook(HOOK_HIT_DEATH) {
            return Ok(());
        }
        let Some(hitters) = self
            .behaviors
            .hit_history
            .remove(&FightActorRef::Unit(unit_id))
        else {
            return Ok(());
        };
        let (dead_max_life, dead_x_q32, dead_z_q32, dead_radius) = {
            let dead = &self.actors[&unit_id];
            (
                dead.stats.max_life(),
                dead.x_q32,
                dead.z_q32,
                dead.rules.collision_radius(),
            )
        };
        // Order living hitters in deterministic initial `(position, unit_id)` order.
        let ordered_hitters: Vec<(u64, HitRecord)> = self
            .units_in_update_order()
            .into_iter()
            .filter_map(|hitter_id| {
                let record = hitters.get(&hitter_id).copied()?;
                (self.behaviors.has_unit(hitter_id)
                    && self.actors.get(&hitter_id).is_some_and(Actor::alive)
                    && !self.is_travelling(hitter_id))
                .then_some((hitter_id, record))
            })
            .collect();
        if ordered_hitters.is_empty() {
            return Ok(());
        }
        // Pre-count qualifying `RecycleWreckageHeal` beneficiaries so shared
        // kills divide the dead target's max life evenly across all eligible
        // recyclers.
        let mut recycle_share_count = 0usize;
        for &(hitter_id, hit_record) in &ordered_hitters {
            let probe_ctx = BehaviorHookContext::HitTargetDied {
                dead_max_life,
                dead_x_q32,
                dead_z_q32,
                dead_radius,
                hit_record,
                recycle_share_count: 1,
            };
            let insts = &self.behaviors.instances[&hitter_id];
            for inst in insts {
                if inst.is_paused() {
                    continue;
                }
                if let Some(tr) = inst.machine.transitions.iter().find(|tr| {
                    tr.on == CompiledTrigger::Hook(BehaviorHook::OnHitTargetDied)
                        && tr.from.matches(inst.current_state)
                        && self.eval_behavior_guard(hitter_id, inst, probe_ctx, &tr.guard)
                }) && tr
                    .actions
                    .iter()
                    .any(|act| matches!(act, CompiledBehaviorAction::RecycleWreckageHeal))
                {
                    recycle_share_count += 1;
                }
            }
        }
        let mut follow_events = Vec::new();
        for (hitter_id, hit_record) in ordered_hitters {
            let ctx = BehaviorHookContext::HitTargetDied {
                dead_max_life,
                dead_x_q32,
                dead_z_q32,
                dead_radius,
                hit_record,
                recycle_share_count: recycle_share_count.max(1),
            };
            let _ = self.dispatch_behavior_hook(
                hitter_id,
                BehaviorHook::OnHitTargetDied,
                ctx,
                Some(&mut follow_events),
                None,
                None,
            )?;
        }
        if !follow_events.is_empty() {
            self.behaviors
                .death_follow_events
                .entry(unit_id)
                .or_default()
                .extend(follow_events);
        }
        Ok(())
    }

    /// Stage 10 pre-settlement hook: evaluates `OnFightEnding` transitions
    /// (such as retracting burrowed approach modifiers) before final attack
    /// intervals are settled.
    pub(in crate::fight) fn on_behaviors_fight_ending(&mut self) -> Result<()> {
        if self.behaviors.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<u64> = self.behaviors.instances.keys().copied().collect();
        for unit_id in unit_ids {
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnFightEnding,
                BehaviorHookContext::None,
                None,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Stage 10 post-settlement / timeout hook: evaluates `OnFightEnd`, cancels
    /// pending behavior timers, retracts all remaining active overlays, and
    /// deactivates every behavior instance.
    pub(in crate::fight) fn on_behaviors_fight_end(&mut self) -> Result<()> {
        if self.behaviors.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<u64> = self.behaviors.instances.keys().copied().collect();
        for unit_id in unit_ids {
            if self.behaviors.has_hook(HOOK_FIGHT_END) {
                let _ = self.dispatch_behavior_hook(
                    unit_id,
                    BehaviorHook::OnFightEnd,
                    BehaviorHookContext::None,
                    None,
                    None,
                    None,
                )?;
            }
            let count = self.behaviors.instances[&unit_id].len();
            for idx in 0..count {
                let keep_timer = self.behaviors.instances[&unit_id][idx]
                    .active_timer
                    .is_some_and(|(_, _, allow_dead)| allow_dead);
                if !keep_timer {
                    self.cancel_behavior_timer(unit_id, idx);
                }
                let preserve_stats = {
                    let inst = &self.behaviors.instances[&unit_id][idx];
                    inst.source_kind == RuleSourceKind::Equipment
                        && inst.machine.emp_policy == BehaviorEmpPolicy::Explicit
                };
                if preserve_stats {
                    self.retract_behavior_non_stat_overlays(unit_id, idx);
                } else {
                    self.retract_behavior_overlays(unit_id, idx)?;
                }
                self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
                    InstanceLifecycle::Inactive;
            }
        }
        Ok(())
    }

    /// Restores explicit-EMP behavior instances (e.g. `domain_transition`) when
    /// a dying unit's EMP buff is dropped before death deactivation, while
    /// leaving `Suspend`/`Reset` machines paused through their death hook.
    pub(in crate::fight) fn on_behaviors_dead_emp_cleared(&mut self, unit_id: u64) -> Result<()> {
        self.behaviors.tech_disabled_units.remove(&unit_id);
        if !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            let dispatch = {
                let inst = &self.behaviors.instances[&unit_id][idx];
                inst.affected_by_emp()
                    && inst.is_active()
                    && inst.emp_disabled
                    && inst.machine.emp_policy == BehaviorEmpPolicy::Explicit
            };
            if dispatch {
                self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].emp_disabled = false;
                let _ = self.dispatch_behavior_hook_for_instance(
                    unit_id,
                    idx,
                    BehaviorHook::OnEmpEnabled,
                    BehaviorHookContext::None,
                    None,
                    None,
                    None,
                )?;
            }
        }
        Ok(())
    }

    /// Deterministic EMP technology-disable toggle hook.
    ///
    /// Enforces each behavior instance's first-class [`BehaviorEmpPolicy`]:
    /// - `Suspend`: retracts overlays and pauses while disabled; restores current
    ///   state overlays when re-enabled.
    /// - `Reset`: retracts overlays, resets to `initial` (`counter = 0`,
    ///   `timer_q32 = 0`, `delay_timer_q32 = 0`), pauses while disabled;
    ///   re-applies `initial` overlays when re-enabled.
    /// - `Explicit`: stays active and dispatches `OnEmpDisabled` / `OnEmpEnabled`.
    pub(in crate::fight) fn set_tech_disabled(
        &mut self,
        unit_id: u64,
        disabled: bool,
    ) -> Result<()> {
        if disabled {
            self.behaviors.tech_disabled_units.insert(unit_id);
        } else {
            self.behaviors.tech_disabled_units.remove(&unit_id);
        }
        self.set_shield_tech_disabled(unit_id, disabled);
        if !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            let (affected, active, prev_disabled, policy, initial_state) = {
                let inst = &self.behaviors.instances[&unit_id][idx];
                (
                    inst.affected_by_emp(),
                    inst.is_active(),
                    inst.emp_disabled,
                    inst.machine.emp_policy,
                    inst.machine.initial_state,
                )
            };
            if !affected || prev_disabled == disabled {
                continue;
            }
            self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].emp_disabled = disabled;
            if !active {
                continue;
            }
            match policy {
                BehaviorEmpPolicy::Suspend => {
                    if disabled {
                        self.retract_behavior_overlays(unit_id, idx)?;
                    } else {
                        self.apply_behavior_overlays(unit_id, idx)?;
                    }
                }
                BehaviorEmpPolicy::Reset => {
                    self.apply_behavior_emp_reset(unit_id, idx, initial_state, disabled)?;
                }
                BehaviorEmpPolicy::Explicit => {
                    let hook = if disabled {
                        BehaviorHook::OnEmpDisabled
                    } else {
                        BehaviorHook::OnEmpEnabled
                    };
                    let _ = self.dispatch_behavior_hook_for_instance(
                        unit_id,
                        idx,
                        hook,
                        BehaviorHookContext::None,
                        None,
                        None,
                        None,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn apply_behavior_emp_reset(
        &mut self,
        unit_id: u64,
        idx: usize,
        initial_state: usize,
        disabled: bool,
    ) -> Result<()> {
        if disabled {
            let prev_had_timer = self.behaviors.instances[&unit_id][idx]
                .active_timer
                .is_some();
            self.cancel_behavior_timer(unit_id, idx);
            self.retract_behavior_overlays(unit_id, idx)?;
            let changed = {
                let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                let prev = inst.current_state;
                inst.current_state = initial_state;
                inst.locals.clear();
                inst.counter = 0;
                inst.timer_q32 = 0;
                inst.delay_timer_q32 = 0;
                prev != initial_state
            };
            if changed || prev_had_timer {
                self.emit_behavior_state(unit_id, idx);
            }
            return Ok(());
        }
        let (prev_state, prev_timer, machine) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (inst.current_state, inst.active_timer, inst.machine.clone())
        };
        self.execute_behavior_actions(
            unit_id,
            idx,
            &machine.states[initial_state].on_enter,
            BehaviorHookContext::None,
            None,
            None,
            None,
        )?;
        self.apply_behavior_overlays(unit_id, idx)?;
        self.flush_pending_permanent_preemptions(unit_id, idx);
        let (next_state, next_timer) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (inst.current_state, inst.active_timer)
        };
        if next_state != prev_state || next_timer != prev_timer {
            self.emit_behavior_state(unit_id, idx);
        }
        Ok(())
    }

    fn dispatch_behavior_hook(
        &mut self,
        unit_id: u64,
        hook: BehaviorHook,
        ctx: BehaviorHookContext,
        mut events: Option<&mut Vec<Event>>,
        mut struck: Option<&mut Struck>,
        target_search_order: Option<&BTreeMap<u32, Vec<FightActorRef>>>,
    ) -> Result<bool> {
        let count = self.behaviors.instances[&unit_id].len();
        let mut stats_changed = false;
        for idx in 0..count {
            stats_changed |= self.dispatch_behavior_hook_for_instance(
                unit_id,
                idx,
                hook,
                ctx,
                events.as_deref_mut(),
                struck.as_deref_mut(),
                target_search_order,
            )?;
        }
        Ok(stats_changed)
    }

    /// Evaluates transitions in declaration order for `(unit_id, idx)` on `hook`,
    /// taking at most one matching transition per invocation. Returns `true` if
    /// any stat overlay was applied, updated, or retracted.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_behavior_hook_for_instance(
        &mut self,
        unit_id: u64,
        idx: usize,
        hook: BehaviorHook,
        ctx: BehaviorHookContext,
        events: Option<&mut Vec<Event>>,
        struck: Option<&mut Struck>,
        target_search_order: Option<&BTreeMap<u32, Vec<FightActorRef>>>,
    ) -> Result<bool> {
        self.dispatch_behavior_hook_for_instance_ext(
            unit_id,
            idx,
            hook,
            ctx,
            false,
            events,
            struck,
            target_search_order,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_behavior_hook_for_instance_ext(
        &mut self,
        unit_id: u64,
        idx: usize,
        hook: BehaviorHook,
        ctx: BehaviorHookContext,
        allow_inactive: bool,
        events: Option<&mut Vec<Event>>,
        struck: Option<&mut Struck>,
        target_search_order: Option<&BTreeMap<u32, Vec<FightActorRef>>>,
    ) -> Result<bool> {
        self.dispatch_behavior_trigger_for_instance_ext(
            unit_id,
            idx,
            DispatchTrigger::Hook(hook),
            ctx,
            allow_inactive,
            events,
            struck,
            target_search_order,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_behavior_trigger_for_instance_ext(
        &mut self,
        unit_id: u64,
        idx: usize,
        trigger: DispatchTrigger,
        ctx: BehaviorHookContext,
        allow_inactive: bool,
        mut events: Option<&mut Vec<Event>>,
        mut struck: Option<&mut Struck>,
        target_search_order: Option<&BTreeMap<u32, Vec<FightActorRef>>>,
    ) -> Result<bool> {
        let (paused, current_state, prev_counter) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            let paused = if allow_inactive {
                inst.emp_disabled
                    && matches!(
                        inst.machine.emp_policy,
                        BehaviorEmpPolicy::Suspend | BehaviorEmpPolicy::Reset
                    )
            } else {
                inst.is_paused()
            };
            (
                paused,
                inst.current_state,
                inst.scaled_count(inst.current_state),
            )
        };
        if paused {
            return Ok(false);
        }
        let machine = self.behaviors.instances[&unit_id][idx].machine.clone();
        let matched = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            machine.transitions.iter().find_map(|tr| {
                let trigger_matches = match (trigger, tr.on) {
                    (DispatchTrigger::Hook(expected), CompiledTrigger::Hook(actual)) => {
                        expected == actual
                    }
                    (
                        DispatchTrigger::MovementEvent(event_id),
                        CompiledTrigger::MachineEvent { slot },
                    ) => inst
                        .movement_bindings
                        .as_deref()
                        .and_then(|b| b.events.get(usize::from(slot)).copied())
                        .is_some_and(|bound_id| bound_id == event_id),
                    _ => false,
                };
                (trigger_matches
                    && tr.from.matches(current_state)
                    && self.eval_behavior_guard(unit_id, inst, ctx, &tr.guard))
                .then_some((tr.to, &tr.actions))
            })
        };
        let Some((next_state, actions)) = matched else {
            return Ok(false);
        };
        self.execute_behavior_actions(
            unit_id,
            idx,
            actions,
            ctx,
            events.as_deref_mut(),
            struck.as_deref_mut(),
            target_search_order,
        )?;
        if next_state == current_state {
            let changed = self.refresh_scaled_overlays_if_counter_changed(
                unit_id,
                idx,
                prev_counter,
                current_state,
            )?;
            self.flush_pending_permanent_preemptions(unit_id, idx);
            return Ok(changed);
        }
        // Inactive instances woken by post-death `allow_dead` callbacks may
        // still execute domain-cleanup actions and advance `current_state`, but
        // must never re-activate or mount live overlays (e.g. `team_anchor`).
        // Active instances still executing `OnDeath` before Stage 6 deactivation
        // must transition overlays so outgoing overlays are withdrawn (avoiding
        // duplicate stacking after rebirth) and death-state stat overlays are
        // applied before non-stat retraction.
        let mount_overlays = self.behaviors.instances[&unit_id][idx].is_active();
        let mut stats_changed = if mount_overlays {
            self.transition_behavior_overlays(unit_id, idx, next_state)?
        } else {
            self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].current_state = next_state;
            false
        };
        let pre_enter_counter = self.behaviors.instances[&unit_id][idx].scaled_count(next_state);
        let on_enter = &machine.states[next_state].on_enter;
        self.execute_behavior_actions(
            unit_id,
            idx,
            on_enter,
            ctx,
            events,
            struck,
            target_search_order,
        )?;
        if self.refresh_scaled_overlays_if_counter_changed(
            unit_id,
            idx,
            pre_enter_counter,
            next_state,
        )? {
            stats_changed = true;
        }
        self.flush_pending_permanent_preemptions(unit_id, idx);
        self.emit_behavior_state(unit_id, idx);
        Ok(stats_changed)
    }

    fn refresh_scaled_overlays_if_counter_changed(
        &mut self,
        unit_id: u64,
        idx: usize,
        prev_counter: i32,
        state: usize,
    ) -> Result<bool> {
        let (counter_changed, has_scaled, applied) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.scaled_count(inst.current_state) != prev_counter,
                state_has_scaled_stats(&inst.machine.states[state].overlays),
                inst.overlays_applied(),
            )
        };
        if counter_changed && has_scaled && applied {
            self.refresh_behavior_stat_overlays(unit_id, idx)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Resolves the base semantic machine slug for a stateful behavior instance
    /// (template slug when instantiated from a template, else source semantic slug).
    fn behavior_base_machine_name(&self, unit_id: u64, inst: &BehaviorInstance) -> Option<String> {
        if inst.machine.states.len() <= 1 {
            return None;
        }
        if let Some(tpl) = &inst.template {
            return Some(tpl.to_string());
        }
        match inst.source_kind {
            RuleSourceKind::Technology => {
                let unit_type = self.actors.get(&unit_id)?.rules.unit_type_id;
                let uid = i32::try_from(unit_type).ok()?;
                self.rules
                    .technology_key(uid, inst.source_id)
                    .map(str::to_owned)
            }
            RuleSourceKind::Variant => self
                .rules
                .variant_ref_key(inst.source_id)
                .map(str::to_owned),
            RuleSourceKind::Equipment => {
                self.rules.equipment_key(inst.source_id).map(str::to_owned)
            }
            RuleSourceKind::Specialist if inst.source_id != 0 => {
                self.rules.specialist_key(inst.source_id).map(str::to_owned)
            }
            RuleSourceKind::Specialist => None,
        }
    }

    /// Resolves a deterministic, collision-free machine identifier for
    /// `(unit_id, idx)`. Preserves the bare semantic slug when unique on the
    /// unit, and disambiguates collisions as `<slug>#<ordinal>`.
    fn behavior_machine_name(&self, unit_id: u64, idx: usize) -> Option<String> {
        let list = self.behaviors.instances.get(&unit_id)?;
        let base = self.behavior_base_machine_name(unit_id, list.get(idx)?)?;
        let mut ordinal = 0usize;
        let mut total = 0usize;
        for (i, other) in list.iter().enumerate() {
            if self.behavior_base_machine_name(unit_id, other).as_deref() == Some(base.as_str()) {
                if i < idx {
                    ordinal += 1;
                }
                total += 1;
            }
        }
        if total > 1 {
            Some(format!("{base}#{ordinal}"))
        } else {
            Some(base)
        }
    }

    /// Flushes permanent preemptions acquired during the settled transition /
    /// `on_enter` for `(unit_id, idx)`, deriving `duration_ticks` from the
    /// effective runtime timer rather than scanning static action lists.
    fn flush_pending_permanent_preemptions(&mut self, unit_id: u64, idx: usize) {
        if self.behaviors.pending_permanent_preemptions.is_empty() {
            return;
        }
        let duration_ticks = self
            .behaviors
            .instances
            .get(&unit_id)
            .and_then(|list| list.get(idx))
            .and_then(|inst| inst.active_timer)
            .and_then(|(_, due, _)| u32::try_from(due.saturating_sub(self.step_now)).ok())
            .unwrap_or(0);
        let mut remaining = Vec::new();
        let pending = std::mem::take(&mut self.behaviors.pending_permanent_preemptions);
        for entry in pending {
            if entry.0 == unit_id && entry.1 == idx {
                if let Some(ann) = self.tick_annotations.as_mut() {
                    ann.preemptions
                        .push(mechcore_frame::annotations::PreemptionAnnotation {
                            unit_id: entry.0,
                            slot: entry.2,
                            duration_ticks,
                        });
                }
            } else {
                remaining.push(entry);
            }
        }
        self.behaviors.pending_permanent_preemptions = remaining;
    }

    /// Emits a `BehaviorStateAnnotation` for `(unit_id, idx)` when annotations
    /// are enabled and the instance is a stateful machine (`states.len() > 1`).
    pub(in crate::fight) fn emit_behavior_state(&mut self, unit_id: u64, idx: usize) {
        if self.tick_annotations.is_none() {
            return;
        }
        let Some(machine) = self.behavior_machine_name(unit_id, idx) else {
            return;
        };
        let Some(inst) = self
            .behaviors
            .instances
            .get(&unit_id)
            .and_then(|list| list.get(idx))
        else {
            return;
        };
        let state = inst.machine.states[inst.current_state].name.clone();
        let timer_ticks = inst.active_timer.and_then(|(_, due, _)| {
            u32::try_from(due.saturating_sub(self.step_now))
                .ok()
                .filter(|&t| t > 0)
        });
        if let Some(ann) = self.tick_annotations.as_mut() {
            ann.behavior_states
                .push(mechcore_frame::annotations::BehaviorStateAnnotation {
                    unit_id,
                    machine,
                    state,
                    timer_ticks,
                });
        }
    }

    /// Emits initial settled states for all active stateful behaviors at `S(0)`.
    pub(in crate::fight) fn emit_all_active_behavior_states(&mut self) {
        if self.tick_annotations.is_none() {
            return;
        }
        let active_pairs: Vec<(u64, usize)> = self
            .behaviors
            .instances
            .iter()
            .flat_map(|(&unit_id, list)| {
                list.iter()
                    .enumerate()
                    .filter(|(_, inst)| inst.is_active())
                    .map(move |(idx, _)| (unit_id, idx))
            })
            .collect();
        for (unit_id, idx) in active_pairs {
            self.emit_behavior_state(unit_id, idx);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn eval_behavior_guard(
        &self,
        unit_id: u64,
        inst: &BehaviorInstance,
        ctx: BehaviorHookContext,
        guard: &CompiledGuard,
    ) -> bool {
        match guard {
            CompiledGuard::Always => true,
            CompiledGuard::All(guards) => guards
                .iter()
                .all(|g| self.eval_behavior_guard(unit_id, inst, ctx, g)),
            CompiledGuard::Any(guards) => guards
                .iter()
                .any(|g| self.eval_behavior_guard(unit_id, inst, ctx, g)),
            CompiledGuard::Not(inner) => !self.eval_behavior_guard(unit_id, inst, ctx, inner),
            // Note: `HasLockTarget` and `LockTargetEdgeDistance` intentionally inspect
            // the currently held `mech_lock()` reference via `fight_actor(lock)` without
            // filtering `target.alive`: a unit still holding a same-tick dead lock target
            // during backswing/before lock-clear must evaluate against that held lock
            // (MCFR-verified by `tests/mechanics/modifiers/life-rates-multiply-in-turn.yaml`).
            CompiledGuard::HasLockTarget => self.actors[&unit_id]
                .mech_lock()
                .and_then(|lock| self.fight_actor(lock))
                .is_some(),
            CompiledGuard::LockTargetEdgeDistance { op, value_q32 } => {
                let actor = &self.actors[&unit_id];
                actor
                    .mech_lock()
                    .and_then(|lock| self.fight_actor(lock))
                    .is_some_and(|target| {
                        let dist_q32 = target_edge_distance_q32(
                            actor.x_q32,
                            actor.z_q32,
                            actor.rules.collision_radius(),
                            target.x_q32,
                            target.z_q32,
                            target.radius,
                        );
                        compare_q32(*op, dist_q32, *value_q32)
                    })
            }
            CompiledGuard::Compare {
                op,
                left,
                right,
                approx,
            } => {
                let (a, b) = (inst.locals.eval(left), inst.locals.eval(right));
                if *approx {
                    compare_q32(*op, a, b)
                } else {
                    compare_i64(*op, a, b)
                }
            }
            CompiledGuard::Counter { op, value } => compare_i32(*op, inst.counter, *value),
            CompiledGuard::EmpDisabled => inst.emp_disabled,
            CompiledGuard::LifeBelowMax => {
                let actor = &self.actors[&unit_id];
                actor.alive() && actor.life < actor.stats.max_life()
            }
            CompiledGuard::LifeRatio { op, value_q32 } => {
                let actor = &self.actors[&unit_id];
                let max_life = actor.stats.max_life().max(1);
                let ratio_q32 =
                    i64::try_from((i128::from(actor.life) << 32) / i128::from(max_life))
                        .unwrap_or(0);
                compare_q32(*op, ratio_q32, *value_q32)
            }
            CompiledGuard::InState { slot } => inst
                .movement_bindings
                .as_deref()
                .and_then(|b| b.states.get(usize::from(*slot)).copied())
                .is_some_and(|state_id| self.actors[&unit_id].eval_movement_state(state_id)),
            CompiledGuard::OddTick => self.step_now % 2 == 1,
            CompiledGuard::Timer {
                slot,
                op,
                value_q32,
                exact,
                after_step,
            } => {
                let base = inst.timer(*slot);
                let lhs = if *after_step {
                    base.saturating_add(NATIVE_LOGIC_DELTA_Q32)
                } else {
                    base
                };
                if *exact {
                    compare_i64(*op, lhs, *value_q32)
                } else {
                    compare_q32(*op, lhs, *value_q32)
                }
            }
            CompiledGuard::HitContext {
                main_skill,
                extra_skill,
                allow_secondary,
                max_window_q32,
                max_distance_q32,
            } => match ctx {
                BehaviorHookContext::LethalHit {
                    is_main_skill,
                    is_secondary,
                    ..
                } => {
                    let skill_ok =
                        (*main_skill && is_main_skill) || (*extra_skill && !is_main_skill);
                    let kind_ok = *allow_secondary || !is_secondary;
                    skill_ok && kind_ok && max_window_q32.is_none() && max_distance_q32.is_none()
                }
                BehaviorHookContext::HitTargetKilled {
                    dead_x_q32,
                    dead_z_q32,
                    dead_radius,
                    hit_record,
                }
                | BehaviorHookContext::HitTargetDied {
                    dead_x_q32,
                    dead_z_q32,
                    dead_radius,
                    hit_record,
                    ..
                } => {
                    if !hit_record.matches(
                        *main_skill,
                        *extra_skill,
                        *allow_secondary,
                        *max_window_q32,
                    ) {
                        return false;
                    }
                    if let Some(max_dist) = *max_distance_q32 {
                        let actor = &self.actors[&unit_id];
                        let dist_q32 = target_edge_distance_q32(
                            actor.x_q32,
                            actor.z_q32,
                            actor.rules.collision_radius(),
                            dead_x_q32,
                            dead_z_q32,
                            dead_radius,
                        );
                        if !fpoint_less_or_equal(dist_q32, max_dist) {
                            return false;
                        }
                    }
                    true
                }
                BehaviorHookContext::None
                | BehaviorHookContext::DeferredDeath { .. }
                | BehaviorHookContext::Slot { .. }
                | BehaviorHookContext::UnitJoined { .. }
                | BehaviorHookContext::MovementEvent { .. } => false,
            },
            CompiledGuard::SlotIs { slot } => matches!(
                ctx,
                BehaviorHookContext::Slot {
                    slot: actual,
                    member,
                } if self.behavior_slot_matches(unit_id, actual, member, slot)
            ),
            CompiledGuard::SlotReloading => match ctx {
                BehaviorHookContext::Slot { slot, member } => {
                    self.actors.get(&unit_id).is_some_and(|actor| {
                        let holder = actor.skills.get(slot);
                        member < holder.group_size().max(1)
                            && matches!(
                                holder.group_skill(member).state,
                                crate::fight::skill::SkillState::Reloading
                            )
                    })
                }
                _ => false,
            },
            CompiledGuard::CanPreempt => self.actors[&unit_id].skills.can_preempt(),
            CompiledGuard::HasPermanentPreemption => {
                self.actors[&unit_id].skills.has_permanent_preemption()
            }
            CompiledGuard::MainAtRest => self.main_skill_at_rest(unit_id),
            CompiledGuard::SlotTargetInRange { slot } => self
                .resolve_behavior_slot_members(unit_id, slot)
                .is_some_and(|resolved| {
                    let owner = FightActorRef::Unit(unit_id);
                    match resolved {
                        ResolvedBehaviorSlot::Main => {
                            let skill_ref = SkillRef::main(owner);
                            self.skill(skill_ref).attack_target().is_some_and(|target| {
                                self.target_in_attack_range(skill_ref, target)
                            })
                        }
                        ResolvedBehaviorSlot::MainJoined(members) => {
                            let skill_ref = SkillRef::main(owner);
                            members.into_iter().any(|member| {
                                self.skill(skill_ref)
                                    .group_skill(member)
                                    .attack_target()
                                    .is_some_and(|target| {
                                        self.slot_target_in_attack_range(
                                            skill_ref,
                                            Some(member),
                                            target,
                                        )
                                    })
                            })
                        }
                        ResolvedBehaviorSlot::Extra(indices) => indices.into_iter().any(|idx| {
                            let skill_ref = SkillRef::extra(owner, idx);
                            self.skill(skill_ref).attack_target().is_some_and(|target| {
                                self.target_in_attack_range(skill_ref, target)
                            })
                        }),
                    }
                }),
            CompiledGuard::SlotEnemiesInRadius {
                slot,
                radius_q32,
                min_count,
            } => self
                .resolve_behavior_slot_members(unit_id, slot)
                .is_some_and(|resolved| {
                    let owner = FightActorRef::Unit(unit_id);
                    match resolved {
                        ResolvedBehaviorSlot::Main | ResolvedBehaviorSlot::MainJoined(_) => self
                            .slot_enemies_in_radius(SkillRef::main(owner), *radius_q32, *min_count),
                        ResolvedBehaviorSlot::Extra(indices) => indices.into_iter().any(|idx| {
                            self.slot_enemies_in_radius(
                                SkillRef::extra(owner, idx),
                                *radius_q32,
                                *min_count,
                            )
                        }),
                    }
                }),
            CompiledGuard::Alive => self.actors.get(&unit_id).is_some_and(Actor::alive),
            CompiledGuard::MainSearcherActive => !self.actors[&unit_id].skills.main.idle,
            CompiledGuard::HasTarget { target } => self
                .resolve_behavior_target(unit_id, *target)
                .and_then(|t| self.fight_actor(t))
                .is_some(),
            CompiledGuard::TargetDistance {
                target,
                metric,
                op,
                rhs,
            } => {
                let Some(view) = self
                    .resolve_behavior_target(unit_id, *target)
                    .and_then(|t| self.fight_actor(t))
                else {
                    return false;
                };
                let actor = &self.actors[&unit_id];
                let radius = actor.rules.collision_radius();
                let dist_q32 = match metric {
                    BehaviorDistanceMetric::Edge2d => target_edge_distance_q32(
                        actor.x_q32,
                        actor.z_q32,
                        radius,
                        view.x_q32,
                        view.z_q32,
                        view.radius,
                    ),
                    BehaviorDistanceMetric::SignedEdge2d => native_q32_magnitude_3d(
                        view.x_q32.saturating_sub(actor.x_q32),
                        0,
                        view.z_q32.saturating_sub(actor.z_q32),
                    )
                    .saturating_sub(space_to_q32(radius))
                    .saturating_sub(space_to_q32(view.radius)),
                };
                let rhs_q32 = match rhs {
                    CompiledDistanceRhs::MetersQ32(v) => *v,
                    CompiledDistanceRhs::MainRange => self.main_attack_range_q32(unit_id),
                };
                compare_q32(*op, dist_q32, rhs_q32)
            }
            CompiledGuard::HasSlot { slot } => {
                self.resolve_behavior_slot_members(unit_id, slot).is_some()
            }
            CompiledGuard::DomainIs { domain } => {
                let actor = &self.actors[&unit_id];
                actor.domain == resolve_behavior_domain(actor.rules.domain, *domain)
            }
            CompiledGuard::HasEnemyInMainRange => {
                let Some(attacker) =
                    self.skill_attacker(SkillRef::main(FightActorRef::Unit(unit_id)))
                else {
                    return false;
                };
                let enemies = self.range_targets(
                    attacker.team,
                    (attacker.x_q32, attacker.z_q32),
                    space_to_q32(attacker.radius),
                    space_to_q32(attacker.attack_range),
                    attacker.targets,
                );
                enemies.into_iter().any(|candidate| match candidate {
                    FightActorRef::Building(id) => !self.constructions.blocks.contains(&id),
                    FightActorRef::Unit(_) => true,
                })
            }
            CompiledGuard::FromTravel => {
                matches!(ctx, BehaviorHookContext::UnitJoined { from_travel: true })
            }
            CompiledGuard::CombatActive => self.ending.stop_step.is_none(),
        }
    }

    fn resolve_behavior_target(
        &self,
        unit_id: u64,
        target: BehaviorTargetRef,
    ) -> Option<FightActorRef> {
        let actor = self.actors.get(&unit_id)?;
        match target {
            BehaviorTargetRef::Nearest => actor.skills.main.nearest_actor,
            BehaviorTargetRef::Attack => actor.slot_attack_target(0),
            BehaviorTargetRef::Lock => actor.mech_lock(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotGuardMatch {
    DefTrue,
    DefFalse,
    Maybe,
}

fn eval_slot_guard_match(
    guard: &CompiledGuard,
    matches: impl Fn(&str) -> bool + Copy,
) -> SlotGuardMatch {
    match guard {
        CompiledGuard::Always => SlotGuardMatch::DefTrue,
        CompiledGuard::SlotIs { slot } => {
            if matches(slot) {
                SlotGuardMatch::DefTrue
            } else {
                SlotGuardMatch::DefFalse
            }
        }
        CompiledGuard::Not(inner) => match eval_slot_guard_match(inner, matches) {
            SlotGuardMatch::DefTrue => SlotGuardMatch::DefFalse,
            SlotGuardMatch::DefFalse => SlotGuardMatch::DefTrue,
            SlotGuardMatch::Maybe => SlotGuardMatch::Maybe,
        },
        CompiledGuard::All(guards) => {
            let mut all_true = true;
            for g in guards {
                match eval_slot_guard_match(g, matches) {
                    SlotGuardMatch::DefFalse => return SlotGuardMatch::DefFalse,
                    SlotGuardMatch::Maybe => all_true = false,
                    SlotGuardMatch::DefTrue => {}
                }
            }
            if all_true {
                SlotGuardMatch::DefTrue
            } else {
                SlotGuardMatch::Maybe
            }
        }
        CompiledGuard::Any(guards) => {
            let mut all_false = true;
            for g in guards {
                match eval_slot_guard_match(g, matches) {
                    SlotGuardMatch::DefTrue => return SlotGuardMatch::DefTrue,
                    SlotGuardMatch::Maybe => all_false = false,
                    SlotGuardMatch::DefFalse => {}
                }
            }
            if all_false {
                SlotGuardMatch::DefFalse
            } else {
                SlotGuardMatch::Maybe
            }
        }
        _ => SlotGuardMatch::Maybe,
    }
}

/// Returns whether `guard` is satisfiable for a slot satisfying `matches`.
/// Uses conservative 3-valued evaluation over `SlotIs`/`Not`/`All`/`Any` so
/// negated or guardless `OnSlotStartCheck` rules are never bypassed.
pub(in crate::fight) fn guard_may_match_slot(
    guard: &CompiledGuard,
    matches: impl Fn(&str) -> bool + Copy,
) -> bool {
    eval_slot_guard_match(guard, matches) != SlotGuardMatch::DefFalse
}
