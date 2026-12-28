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
mod hit_history;
mod overlays;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{Event, ObjectKind};
use mechcore_modpack::{
    BehaviorEmpPolicy, BehaviorHook, BehaviorTimerSlot, BehaviorVisibility, CompareOp,
    CompiledBehavior, CompiledBehaviorAction, CompiledGuard,
};

use crate::{
    Result,
    modifier::{BoundBehavior, RuleSourceKind},
};

use self::{hit_history::HitRecord, overlays::state_has_scaled_stats};
use super::{
    Actor, ActorMap, DamageHit, EffectTarget, FightActorRef, HitKind, NATIVE_LOGIC_DELTA_Q32,
    Provider, Reach, Simulation, Struck, event,
    math::{
        fpoint_equal, fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal,
        fpoint_less_than,
    },
    search::target_edge_distance_q32,
    underground,
};

/// Lifecycle phase of a [`BehaviorInstance`], making `inactive && overlays_applied`
/// unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstanceLifecycle {
    Inactive,
    Active { overlays_applied: bool },
}

/// One live behavior state-machine instance attached to a unit.
///
/// Holds only fixed minimal runtime state (`current_state`, `counter`,
/// `cycles`, `timer_q32`, `delay_timer_q32`, `emp_disabled`) plus lifecycle
/// state—no arbitrary variable map.
#[derive(Debug, Clone)]
pub(in crate::fight) struct BehaviorInstance {
    source_kind: RuleSourceKind,
    #[allow(dead_code, reason = "retained for diagnostics and source correlation")]
    source_id: i32,
    emp_immune: bool,
    level: i64,
    machine: CompiledBehavior,
    current_state: usize,
    counter: i32,
    cycles: i32,
    timer_q32: i64,
    delay_timer_q32: i64,
    emp_disabled: bool,
    lifecycle: InstanceLifecycle,
}

impl BehaviorInstance {
    fn from_bound(bound: &BoundBehavior) -> Self {
        Self {
            source_kind: bound.source_kind,
            source_id: bound.source_id,
            emp_immune: bound.emp_immune,
            level: bound.level,
            current_state: bound.machine.initial_state,
            machine: bound.machine.clone(),
            counter: 0,
            cycles: 0,
            timer_q32: 0,
            delay_timer_q32: 0,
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
        matches!(self.source_kind, RuleSourceKind::Technology) && !self.emp_immune
    }

    const fn is_paused(&self) -> bool {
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
const HOOK_PRE_STEP: u16 = 1 << 0;
const HOOK_BEFORE_REPAIR: u16 = 1 << 1;
const HOOK_POST_DEPLOYMENT: u16 = 1 << 2;
const HOOK_LATE_HEALING: u16 = 1 << 3;
const HOOK_LETHAL_HIT: u16 = 1 << 4;
const HOOK_HIT_KILLED: u16 = 1 << 5;
const HOOK_HIT_DEATH: u16 = 1 << 6;
const HOOK_EMERGE_FINISH: u16 = 1 << 7;
const HOOK_POST_COLLISION: u16 = 1 << 8;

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
}

/// Sparse side-table managing per-unit L3 combat behavior state machines.
#[derive(Debug, Default)]
pub(in crate::fight) struct BehaviorSystem {
    instances: BTreeMap<u64, Vec<BehaviorInstance>>,
    /// Active `rvo_team_radius` overlay per unit: `(instance_index, radius_q32)`.
    active_rvo_radius: BTreeMap<u64, (usize, i64)>,
    /// Active `visibility` overlay per unit: `(instance_index, visibility)`.
    active_visibility: BTreeMap<u64, (usize, BehaviorVisibility)>,
    /// Active `team_anchor` instances per team: `team -> {(unit_id, instance_index)}`.
    team_anchors: BTreeMap<u32, BTreeSet<(u64, usize)>>,
    /// Team each active `team_anchor` instance is currently anchored to.
    anchor_teams: BTreeMap<(u64, usize), u32>,
    /// Per-target hit credit history: `target_unit_id -> (attacker_unit_id -> HitRecord)`.
    hit_history: BTreeMap<u64, BTreeMap<u64, HitRecord>>,
    /// Death-follow events (e.g. wreckage-recycling healing) keyed by dead unit ID,
    /// drained immediately after the corresponding `UnitDied` event.
    death_follow_events: BTreeMap<u64, Vec<Event>>,
    /// Units whose technologies are currently EMP-disabled.
    tech_disabled_units: BTreeSet<u64>,
    /// Precomputed fast-path hook subscription bitmask (zero overhead when unused).
    hook_mask: u16,
    /// `None` when any `OnHitTargetKilled` / `OnHitTargetDied` subscriber needs
    /// unbounded history; `Some(max_window_q32)` when all use bounded windows.
    hit_history_max_window_q32: Option<i64>,
}

impl BehaviorSystem {
    /// Initializes inactive behavior instances for all units carrying compiled
    /// [`BoundBehavior`] declarations (zero allocations when unused).
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_behaviors: &BTreeMap<(u32, i32), Vec<BoundBehavior>>,
    ) -> Self {
        let mut system = Self::default();
        if formation_behaviors.is_empty() {
            return system;
        }
        let mut bounded_window: Option<i64> = Some(0);
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(list) = formation_behaviors.get(&key)
                && !list.is_empty()
            {
                let mut instances = Vec::with_capacity(list.len());
                for bound in list {
                    if bound.machine.subscribes_hook(BehaviorHook::OnPreStep) {
                        system.hook_mask |= HOOK_PRE_STEP;
                    }
                    if bound.machine.subscribes_hook(BehaviorHook::OnBeforeRepair) {
                        system.hook_mask |= HOOK_BEFORE_REPAIR;
                    }
                    if bound
                        .machine
                        .subscribes_hook(BehaviorHook::OnPostDeploymentTick)
                    {
                        system.hook_mask |= HOOK_POST_DEPLOYMENT;
                    }
                    if bound
                        .machine
                        .subscribes_hook(BehaviorHook::OnLateHealingTick)
                    {
                        system.hook_mask |= HOOK_LATE_HEALING;
                    }
                    if bound.machine.subscribes_hook(BehaviorHook::OnLethalHit) {
                        system.hook_mask |= HOOK_LETHAL_HIT;
                    }
                    if bound
                        .machine
                        .subscribes_hook(BehaviorHook::OnHitTargetKilled)
                    {
                        system.hook_mask |= HOOK_HIT_KILLED;
                    }
                    if bound.machine.subscribes_hook(BehaviorHook::OnEmergeFinish) {
                        system.hook_mask |= HOOK_EMERGE_FINISH;
                    }
                    if bound
                        .machine
                        .subscribes_hook(BehaviorHook::OnPostCollisionTick)
                    {
                        system.hook_mask |= HOOK_POST_COLLISION;
                    }
                    if let Some(window) = bound.machine.hit_history_window_q32() {
                        system.hook_mask |= HOOK_HIT_DEATH;
                        match window {
                            None => bounded_window = None,
                            Some(w) => {
                                if let Some(cur) = bounded_window {
                                    bounded_window = Some(cur.max(w));
                                }
                            }
                        }
                    }
                    instances.push(BehaviorInstance::from_bound(bound));
                }
                system.instances.insert(unit_id, instances);
            }
        }
        system.hit_history_max_window_q32 = if system.has_hook(HOOK_HIT_DEATH) {
            bounded_window
        } else {
            Some(0)
        };
        system
    }

    #[inline]
    const fn has_hook(&self, flag: u16) -> bool {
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
    /// Activates initial behavior states and applies `initial` overlays at
    /// battle entry (before `S(0)` snapshot).
    ///
    /// Non-travelling units activate all behaviors at `S(0)`; travelling units
    /// activate only non-technology (e.g. equipment) behaviors at `S(0)` so
    /// static equipment overlays apply immediately while unit-technology fight
    /// effects defer until arrival (and all periodic hooks pause until arrival).
    pub(in crate::fight) fn start_behaviors(&mut self) -> Result<()> {
        if self.behaviors.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<u64> = self.behaviors.instances.keys().copied().collect();
        for unit_id in unit_ids {
            if !self.actors[&unit_id].alive() {
                continue;
            }
            let travelling = self.is_travelling(unit_id);
            self.activate_unit_behaviors(unit_id, travelling)?;
        }
        Ok(())
    }

    /// Activates remaining (deferred technology) behaviors for a travelling
    /// unit once it arrives alive on the battlefield.
    pub(in crate::fight) fn on_behaviors_unit_arrived(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) || !self.actors[&unit_id].alive() {
            return Ok(());
        }
        self.activate_unit_behaviors(unit_id, false)
    }

    fn activate_unit_behaviors(&mut self, unit_id: u64, skip_tech: bool) -> Result<()> {
        let count = self.behaviors.instances[&unit_id].len();
        let tech_disabled = self.behaviors.tech_disabled_units.contains(&unit_id);
        for idx in 0..count {
            let inst = &self.behaviors.instances[&unit_id][idx];
            if inst.is_active()
                || (skip_tech && matches!(inst.source_kind, RuleSourceKind::Technology))
            {
                continue;
            }
            let (should_apply, fire_emp_disabled, initial_on_enter) = {
                let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                inst.lifecycle = InstanceLifecycle::Active {
                    overlays_applied: false,
                };
                inst.emp_disabled = tech_disabled && inst.affected_by_emp();
                let paused = inst.is_paused();
                let fire_emp =
                    inst.emp_disabled && inst.machine.emp_policy == BehaviorEmpPolicy::Explicit;
                let on_enter = if paused {
                    Vec::new()
                } else {
                    inst.machine.states[inst.current_state].on_enter.clone()
                };
                (!paused, fire_emp, on_enter)
            };
            if should_apply {
                self.execute_behavior_actions(
                    unit_id,
                    idx,
                    &initial_on_enter,
                    BehaviorHookContext::None,
                    None,
                    None,
                )?;
                self.apply_behavior_overlays(unit_id, idx)?;
            }
            if fire_emp_disabled {
                let _ = self.dispatch_behavior_hook_for_instance(
                    unit_id,
                    idx,
                    BehaviorHook::OnEmpDisabled,
                    BehaviorHookContext::None,
                    None,
                    None,
                )?;
            }
        }
        Ok(())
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
                .is_none_or(|slot| usize::from(slot) < attacker.skills.main_slots())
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
            )?;
        }
        Ok(())
    }

    /// Post-deployment tick hook (`OnPostDeploymentTick`): evaluates periodic
    /// self-recovery behaviors in deterministic `(team_id, position)` order.
    pub(in crate::fight) fn step_post_deployment_behaviors(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_POST_DEPLOYMENT) {
            return Ok(());
        }
        let base_order = self.units_in_update_order();
        let teams: BTreeSet<u32> = base_order
            .iter()
            .filter(|&&id| {
                self.behaviors.has_unit(id) && self.actors[&id].alive() && !self.is_travelling(id)
            })
            .map(|&id| self.actors[&id].placement.team)
            .collect();
        for team in teams {
            for &unit_id in &base_order {
                if !self.behaviors.has_unit(unit_id)
                    || !self.actors[&unit_id].alive()
                    || self.is_travelling(unit_id)
                    || self.actors[&unit_id].placement.team != team
                {
                    continue;
                }
                let _ = self.dispatch_behavior_hook(
                    unit_id,
                    BehaviorHook::OnPostDeploymentTick,
                    BehaviorHookContext::None,
                    Some(events),
                    None,
                )?;
            }
        }
        Ok(())
    }

    /// Surfacing hook (`OnEmergeFinish`): fires when a living burrowed unit
    /// finishes surfacing back to the ground layer.
    pub(in crate::fight) fn on_behaviors_emerge_finished(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_EMERGE_FINISH)
            || !self.behaviors.has_unit(unit_id)
            || !self.actors[&unit_id].alive()
            || self.is_travelling(unit_id)
        {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(
            unit_id,
            BehaviorHook::OnEmergeFinish,
            BehaviorHookContext::None,
            None,
            None,
        )?;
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
            )?;
        }
        Ok(())
    }

    /// Late-healing post-death tick hook (`OnLateHealingTick`): evaluates
    /// periodic area-healing behaviors in deterministic position order.
    pub(in crate::fight) fn step_late_healing_behaviors(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_LATE_HEALING) {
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
                BehaviorHook::OnLateHealingTick,
                BehaviorHookContext::None,
                Some(events),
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
        )?;
        if stats_changed {
            self.refresh_skill_attack_intervals_for_emp(unit_id);
        }
        Ok(())
    }

    /// Immediate fatal-damage hook (`OnHitTargetKilled`): notifies every
    /// living subscriber that previously hit `dead_unit_id` (plus the current
    /// `lethal_attacker`) immediately when `dead_unit_id` falls to 0 HP, so
    /// subsequent targets in the same splash observe updated scaled damage.
    pub(in crate::fight) fn on_behaviors_target_killed(
        &mut self,
        dead_unit_id: u64,
        lethal_attacker: Option<u64>,
    ) -> Result<()> {
        if !self.behaviors.has_hook(HOOK_HIT_KILLED) {
            return Ok(());
        }
        let mut hitters: BTreeMap<u64, HitRecord> = self
            .behaviors
            .hit_history
            .get(&dead_unit_id)
            .cloned()
            .unwrap_or_default();
        if let Some(attacker_id) = lethal_attacker
            && attacker_id != dead_unit_id
            && self.behaviors.has_unit(attacker_id)
        {
            hitters.entry(attacker_id).or_default().record(true, false);
        }
        if hitters.is_empty() {
            return Ok(());
        }
        let (dead_x_q32, dead_z_q32, dead_radius) = {
            let dead = &self.actors[&dead_unit_id];
            (dead.x_q32, dead.z_q32, dead.rules.collision_radius())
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
            )?;
        }
        Ok(())
    }

    /// Stage 6 hook: evaluates `OnDeath`, deactivates all instances on
    /// `unit_id`, retracts all active state overlays, and notifies any living
    /// `OnHitTargetDied` subscribers in `(position, unit_id)` order.
    pub(in crate::fight) fn on_behaviors_unit_dead(&mut self, unit_id: u64) -> Result<()> {
        if self.behaviors.has_unit(unit_id) {
            let _ = self.dispatch_behavior_hook(
                unit_id,
                BehaviorHook::OnDeath,
                BehaviorHookContext::None,
                None,
                None,
            )?;
            let count = self.behaviors.instances[&unit_id].len();
            for idx in 0..count {
                self.retract_behavior_overlays(unit_id, idx)?;
                self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
                    InstanceLifecycle::Inactive;
            }
        }
        if !self.behaviors.has_hook(HOOK_HIT_DEATH) {
            return Ok(());
        }
        let Some(hitters) = self.behaviors.hit_history.remove(&unit_id) else {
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
                    tr.on == BehaviorHook::OnHitTargetDied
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

    /// Stage 10 / timeout hook: evaluates `OnFightEnding`, deactivates all
    /// remaining active instances, and retracts all active state overlays.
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
            )?;
            let count = self.behaviors.instances[&unit_id].len();
            for idx in 0..count {
                self.retract_behavior_overlays(unit_id, idx)?;
                self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
                    InstanceLifecycle::Inactive;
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
    #[allow(
        dead_code,
        reason = "Phase 6 EMP buff integration hook, tested in-process"
    )]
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
                    if disabled {
                        self.retract_behavior_overlays(unit_id, idx)?;
                        let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                        inst.current_state = initial_state;
                        inst.counter = 0;
                        inst.cycles = 0;
                        inst.timer_q32 = 0;
                        inst.delay_timer_q32 = 0;
                    } else {
                        let on_enter = self.behaviors.instances[&unit_id][idx].machine.states
                            [initial_state]
                            .on_enter
                            .clone();
                        self.execute_behavior_actions(
                            unit_id,
                            idx,
                            &on_enter,
                            BehaviorHookContext::None,
                            None,
                            None,
                        )?;
                        self.apply_behavior_overlays(unit_id, idx)?;
                    }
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
                    )?;
                }
            }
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
            )?;
        }
        Ok(stats_changed)
    }

    /// Evaluates transitions in declaration order for `(unit_id, idx)` on `hook`,
    /// taking at most one matching transition per invocation. Returns `true` if
    /// any stat overlay was applied, updated, or retracted.
    fn dispatch_behavior_hook_for_instance(
        &mut self,
        unit_id: u64,
        idx: usize,
        hook: BehaviorHook,
        ctx: BehaviorHookContext,
        mut events: Option<&mut Vec<Event>>,
        mut struck: Option<&mut Struck>,
    ) -> Result<bool> {
        let (paused, current_state, prev_counter) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (inst.is_paused(), inst.current_state, inst.counter)
        };
        if paused {
            return Ok(false);
        }
        let matched = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            inst.machine.transitions.iter().find_map(|tr| {
                (tr.on == hook
                    && tr.from.matches(current_state)
                    && self.eval_behavior_guard(unit_id, inst, ctx, &tr.guard))
                .then(|| (tr.to, tr.actions.clone()))
            })
        };
        let Some((next_state, actions)) = matched else {
            return Ok(false);
        };
        self.execute_behavior_actions(
            unit_id,
            idx,
            &actions,
            ctx,
            events.as_deref_mut(),
            struck.as_deref_mut(),
        )?;
        if next_state == current_state {
            let (counter_changed, has_scaled, applied) = {
                let inst = &self.behaviors.instances[&unit_id][idx];
                (
                    inst.counter != prev_counter,
                    state_has_scaled_stats(&inst.machine.states[current_state].overlays),
                    inst.overlays_applied(),
                )
            };
            if counter_changed && has_scaled && applied {
                self.refresh_behavior_stat_overlays(unit_id, idx)?;
                return Ok(true);
            }
            return Ok(false);
        }
        let mut stats_changed = self.transition_behavior_overlays(unit_id, idx, next_state)?;
        let pre_enter_counter = self.behaviors.instances[&unit_id][idx].counter;
        let on_enter = self.behaviors.instances[&unit_id][idx].machine.states[next_state]
            .on_enter
            .clone();
        self.execute_behavior_actions(unit_id, idx, &on_enter, ctx, events, struck)?;
        let (counter_changed, has_scaled, applied) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.counter != pre_enter_counter,
                state_has_scaled_stats(&inst.machine.states[next_state].overlays),
                inst.overlays_applied(),
            )
        };
        if counter_changed && has_scaled && applied {
            self.refresh_behavior_stat_overlays(unit_id, idx)?;
            stats_changed = true;
        }
        Ok(stats_changed)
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
            CompiledGuard::Counter { op, value } => compare_i32(*op, inst.counter, *value),
            CompiledGuard::Cycles { op, value } => compare_i32(*op, inst.cycles, *value),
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
            CompiledGuard::Underground => self.actors[&unit_id]
                .underground
                .as_ref()
                .is_some_and(|u| u.state == underground::AbilityState::Moving),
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
                BehaviorHookContext::None => false,
            },
        }
    }
}
