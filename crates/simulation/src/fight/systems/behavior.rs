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

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{Event, EventPayload, ObjectKind, ObjectRef, UnitDeathReason, Visibility};
use mechcore_modpack::{
    BehaviorCollapseReason, BehaviorEmpPolicy, BehaviorHook, BehaviorTimerSlot, BehaviorVisibility,
    CompareOp, CompiledBehavior, CompiledBehaviorAction, CompiledBehaviorOverlay, CompiledGuard,
    pack_rules::ScalarOrByLevel,
};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index, OverlaySource},
    modifier::{BoundBehavior, RuleSourceKind, evaluate_behavior_stat_overlay},
    rules::UnitDomain,
};

use super::{
    Actor, ActorMap, DamageHit, EffectTarget, FightActorRef, HitKind, NATIVE_LOGIC_DELTA_Q32,
    Provider, Reach, Simulation, Struck, event,
    math::{
        fpoint_equal, fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal,
        fpoint_less_than, native_q32_magnitude, q32_to_space_rounded, space_to_q32,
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

/// Rolling hit credit recorded per `(target_unit_id, attacker_unit_id)` when at
/// least one behavior subscribes to `OnHitTargetKilled` / `OnHitTargetDied`.
///
/// Tracks the most recent hit age independently per `(skill_kind, hit_kind)`
/// combination so a fresh non-qualifying hit (e.g. secondary splash or extra
/// skill) never refreshes the rolling window of a stale qualifying hit:
/// - `0`: `(main_skill, primary)`
/// - `1`: `(main_skill, secondary)`
/// - `2`: `(extra_skill, primary)`
/// - `3`: `(extra_skill, secondary)`
#[derive(Debug, Clone, Copy, Default)]
struct HitRecord {
    bucket_ages_q32: [Option<i64>; 4],
}

impl HitRecord {
    const fn bucket_index(is_main_skill: bool, is_secondary: bool) -> usize {
        (if is_main_skill { 0 } else { 2 }) | (if is_secondary { 1 } else { 0 })
    }

    fn record(&mut self, is_main_skill: bool, is_secondary: bool) {
        self.bucket_ages_q32[Self::bucket_index(is_main_skill, is_secondary)] = Some(0);
    }

    fn advance_and_prune(&mut self, delta_q32: i64, max_window_q32: Option<i64>) -> bool {
        let mut any_live = false;
        for slot in &mut self.bucket_ages_q32 {
            if let Some(age) = *slot {
                let next = age.saturating_add(delta_q32);
                if max_window_q32.is_none_or(|limit| fpoint_less_or_equal(next, limit)) {
                    *slot = Some(next);
                    any_live = true;
                } else {
                    *slot = None;
                }
            }
        }
        any_live
    }

    fn matches(
        self,
        main_skill: bool,
        extra_skill: bool,
        allow_secondary: bool,
        max_window_q32: Option<i64>,
    ) -> bool {
        for (idx, age) in self.bucket_ages_q32.into_iter().enumerate() {
            let Some(age_q32) = age else {
                continue;
            };
            let is_main = idx < 2;
            let is_secondary = (idx & 1) != 0;
            let skill_ok = (main_skill && is_main) || (extra_skill && !is_main);
            if !skill_ok || (!allow_secondary && is_secondary) {
                continue;
            }
            if max_window_q32.is_none_or(|limit| fpoint_less_or_equal(age_q32, limit)) {
                return true;
            }
        }
        false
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

const fn to_mcfr_visibility(vis: BehaviorVisibility) -> Visibility {
    match vis {
        BehaviorVisibility::Normal => Visibility::Normal,
        BehaviorVisibility::Stealth => Visibility::Stealth,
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

fn eval_int_curve(curve: &ScalarOrByLevel<i64>, level: i64) -> i64 {
    match curve {
        ScalarOrByLevel::Scalar(v) => *v,
        ScalarOrByLevel::ByLevel(rows) => {
            let idx = usize::try_from(level.saturating_sub(1)).unwrap_or(0);
            rows.get(idx).or_else(|| rows.last()).copied().unwrap_or(0)
        }
    }
}

fn overlay_has_stats(overlay: &CompiledBehaviorOverlay) -> bool {
    matches!(
        overlay,
        CompiledBehaviorOverlay::StatModifiers(_)
            | CompiledBehaviorOverlay::ScaledStatModifiers { .. }
    )
}

fn state_has_scaled_stats(overlays: &[CompiledBehaviorOverlay]) -> bool {
    overlays
        .iter()
        .any(|ov| matches!(ov, CompiledBehaviorOverlay::ScaledStatModifiers { .. }))
}

fn push_scaled_damage_rate(
    out: &mut Vec<(Channel, Entry)>,
    damage_rate_per_counter_q32: i64,
    counter: i32,
    source: OverlaySource,
) {
    let rate = damage_rate_per_counter_q32.saturating_mul(i64::from(counter));
    if rate == 0 {
        return;
    }
    let correction = if rate > 0 {
        Correction::Rate {
            add: rate,
            reduce: 0,
        }
    } else {
        Correction::Rate {
            add: 0,
            reduce: -rate,
        }
    };
    out.push((
        Channel::Skill,
        Entry {
            index: Index::AttackDamage,
            source,
            correction,
        },
    ));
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

    /// Records a unit-on-unit hit into rolling behavior hit history when any
    /// active behavior in the fight subscribes to `OnHitTargetDied`.
    pub(in crate::fight) fn record_behavior_hit(&mut self, hit: &DamageHit, target_unit_id: u64) {
        if !self.behaviors.has_hook(HOOK_HIT_DEATH) {
            return;
        }
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return;
        };
        if attacker_id == target_unit_id || !self.behaviors.has_unit(attacker_id) {
            return;
        }
        let is_main_skill = self.actors.get(&attacker_id).is_none_or(|attacker| {
            hit.skill_slot
                .is_none_or(|slot| usize::from(slot) < attacker.skills.main_slots())
        });
        let is_secondary = hit.kind == HitKind::SecondarySplash;
        self.behaviors
            .hit_history
            .entry(target_unit_id)
            .or_default()
            .entry(attacker_id)
            .or_default()
            .record(is_main_skill, is_secondary);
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

    /// Post-death tick hook: advances rolling hit-history ages by one logic
    /// step and drops entries expired past the maximum rolling window when no
    /// unbounded `OnHitTargetDied` subscriber is active.
    pub(in crate::fight) fn step_behavior_hit_history(&mut self) {
        if !self.behaviors.has_hook(HOOK_HIT_DEATH) || self.behaviors.hit_history.is_empty() {
            return;
        }
        let max_window = self.behaviors.hit_history_max_window_q32;
        self.behaviors.hit_history.retain(|_, hitters| {
            hitters
                .retain(|_, record| record.advance_and_prune(NATIVE_LOGIC_DELTA_Q32, max_window));
            !hitters.is_empty()
        });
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
    fn execute_behavior_actions(
        &mut self,
        unit_id: u64,
        idx: usize,
        actions: &[CompiledBehaviorAction],
        ctx: BehaviorHookContext,
        mut events: Option<&mut Vec<Event>>,
        mut struck: Option<&mut Struck>,
    ) -> Result<()> {
        for action in actions {
            match action {
                CompiledBehaviorAction::SetCounter { value } => {
                    self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].counter = *value;
                }
                CompiledBehaviorAction::AddCounter { by } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    inst.counter = inst.counter.saturating_add(*by);
                }
                CompiledBehaviorAction::SetCounterLinear { base, step } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    inst.counter = base.saturating_add(inst.cycles.saturating_mul(*step));
                }
                CompiledBehaviorAction::AddCycles { by } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    inst.cycles = inst.cycles.saturating_add(*by);
                }
                CompiledBehaviorAction::SpawnTemporaryShield { radius_q32, energy } => {
                    let level = self.behaviors.instances[&unit_id][idx].level;
                    let resolved_energy = eval_int_curve(energy, level);
                    let _ = self.spawn_temporary_shield(unit_id, *radius_q32, resolved_energy)?;
                }
                CompiledBehaviorAction::SetTimer { slot, value_q32 } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    *inst.timer_mut(*slot) = *value_q32;
                }
                CompiledBehaviorAction::AdvanceTimer { slot } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    let timer = inst.timer_mut(*slot);
                    *timer = timer.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                }
                CompiledBehaviorAction::HealSelf {
                    life_rate_q32,
                    flat,
                } => {
                    self.heal_unit_by_rate_and_flat(
                        unit_id,
                        *life_rate_q32,
                        *flat,
                        events.as_deref_mut(),
                    )?;
                }
                CompiledBehaviorAction::HealArea {
                    range_q32,
                    flat_heal,
                    max_life_rate_q32,
                    units_only,
                    include_air,
                    include_enemies,
                } => {
                    let level = self.behaviors.instances[&unit_id][idx].level;
                    let flat = eval_int_curve(flat_heal, level);
                    self.execute_heal_area(
                        unit_id,
                        *range_q32,
                        flat,
                        *max_life_rate_q32,
                        *units_only,
                        *include_air,
                        *include_enemies,
                        events.as_deref_mut(),
                    )?;
                }
                CompiledBehaviorAction::RecycleWreckageHeal => {
                    if let BehaviorHookContext::HitTargetDied {
                        dead_max_life,
                        recycle_share_count,
                        ..
                    } = ctx
                    {
                        let share = i64::try_from(recycle_share_count.max(1)).unwrap_or(1);
                        let heal_amount = (dead_max_life / share).max(1);
                        self.heal_unit_by_amount(unit_id, heal_amount, events.as_deref_mut())?;
                    }
                }
                CompiledBehaviorAction::DetonateTarget {
                    damage_base,
                    range_q32,
                    include_allies,
                    scale_with_modifiers,
                } => {
                    if let BehaviorHookContext::LethalHit {
                        killed_unit_id,
                        source_team,
                        ..
                    } = ctx
                        && let Some(out_events) = events.as_deref_mut()
                    {
                        let amount = if *scale_with_modifiers {
                            self.apply_tower_debuff_damage_rate(unit_id, *damage_base)?
                        } else {
                            *damage_base
                        };
                        let (killed_x, killed_z, killed_domain) = {
                            let killed = &self.actors[&killed_unit_id];
                            (killed.x_q32, killed.z_q32, killed.domain)
                        };
                        let attacker_team = self.actors[&unit_id].placement.team;
                        let det_hit = DamageHit {
                            cause: None,
                            source: Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                            source_team,
                            team: attacker_team,
                            effect: if *include_allies {
                                EffectTarget::Both
                            } else {
                                EffectTarget::Opponent
                            },
                            amount,
                            provider: Provider::Skill { melee: false },
                            projectile: None,
                            skill_slot: None,
                            aimed: None,
                            center_q32: (killed_x, killed_z),
                            center_y_q32: None,
                            strikes_buildings: true,
                            splash_radius: q32_to_space_rounded(*range_q32),
                            reach: Reach::Domain(killed_domain),
                            skill_damage: None,
                            kind: HitKind::SecondarySplash,
                            shield: None,
                        };
                        let det_struck = self.perform_damage(det_hit, out_events)?;
                        if let Some(outer_struck) = struck.as_deref_mut() {
                            outer_struck.ends.extend(det_struck.ends);
                        }
                    }
                }
                CompiledBehaviorAction::CollapseTeamIfLastAnchor { reason } => {
                    self.execute_collapse_team_if_last_anchor(unit_id, idx, *reason);
                }
                CompiledBehaviorAction::SpawnTerrain {
                    kind,
                    radius_q32,
                    life_time_q32,
                    rounds,
                    remote_damage_reduction_q32,
                    buff,
                } => {
                    if *kind == mechcore_modpack::pack_rules::TerrainKind::Oil {
                        return Err(Error::new("behavior spawn_terrain does not support oil"));
                    }
                    let (owner_ref, team_id, x_q32, z_q32) = {
                        let actor = &self.actors[&unit_id];
                        (
                            actor.object_ref(),
                            actor.placement.team,
                            actor.x_q32,
                            actor.z_q32,
                        )
                    };
                    let compiled_buff = buff
                        .as_deref()
                        .map(|b| {
                            crate::modifier::CompiledBuff::from_behavior_buff(b, &self.document)
                                .map_err(Error::new)
                        })
                        .transpose()?;
                    self.spawn_terrain(super::terrain::TerrainSpawn {
                        source: owner_ref,
                        origin: mechcore_mcfr::TerrainOrigin::Unit { owner: owner_ref },
                        team_id,
                        terrain_type: super::terrain::map_terrain_type(*kind),
                        position_q32: (x_q32, 0, z_q32),
                        radius_q32: *radius_q32,
                        life_time_q32: *life_time_q32,
                        fire_life_time_q32: None,
                        remote_damage_reduction_q32: *remote_damage_reduction_q32,
                        buff: compiled_buff,
                        spec_rounds: rounds.unwrap_or(1),
                        elapsed_rounds: 0,
                        cut_by_shields: false,
                        converted: false,
                        initial_grid: None,
                    })?;
                }
                CompiledBehaviorAction::ClearTerrain {
                    radius_q32,
                    add_collision_radius,
                    kinds,
                } => {
                    let (x_q32, z_q32, eff_radius_q32) = {
                        let actor = &self.actors[&unit_id];
                        let extra = if *add_collision_radius {
                            space_to_q32(actor.rules.collision_radius())
                        } else {
                            0
                        };
                        (actor.x_q32, actor.z_q32, radius_q32.saturating_add(extra))
                    };
                    self.clear_terrains_in_radius((x_q32, z_q32), eff_radius_q32, kinds);
                }
            }
        }
        Ok(())
    }

    fn heal_unit_by_rate_and_flat(
        &mut self,
        target_id: u64,
        life_rate_q32: i64,
        flat: i64,
        events: Option<&mut Vec<Event>>,
    ) -> Result<()> {
        let Some(max_life) = self
            .actors
            .get(&target_id)
            .filter(|a| a.alive())
            .map(|a| a.stats.max_life())
        else {
            return Ok(());
        };
        let rate_part = (i128::from(max_life) * i128::from(life_rate_q32)) >> 32;
        let heal_raw =
            i64::try_from(rate_part.saturating_add(i128::from(flat))).unwrap_or(i64::MAX);
        self.heal_unit_by_amount(target_id, heal_raw, events)
    }

    fn heal_unit_by_amount(
        &mut self,
        target_id: u64,
        amount: i64,
        events: Option<&mut Vec<Event>>,
    ) -> Result<()> {
        if amount <= 0 || self.is_recover_disabled(target_id) {
            return Ok(());
        }
        let Some(actor) = self.actors.get_mut(&target_id) else {
            return Ok(());
        };
        if !actor.alive() {
            return Ok(());
        }
        let missing = actor.stats.max_life().saturating_sub(actor.life).max(0);
        let actual = amount.min(missing);
        if actual <= 0 {
            return Ok(());
        }
        let Some(out_events) = events else {
            return Err(Error::new(
                "behavior healing action invoked in a hook context without an event sink",
            ));
        };
        actor.life = actor.life.saturating_add(actual);
        let target_ref = actor.object_ref();
        out_events.push(event(
            None,
            None,
            None,
            Some(target_ref),
            EventPayload::Healing {
                amount: i32::try_from(actual).map_err(|_| Error::new("heal amount exceeds i32"))?,
            },
        ));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_heal_area(
        &mut self,
        healer_id: u64,
        range_q32: i64,
        flat_heal: i64,
        max_life_rate_q32: i64,
        units_only: bool,
        include_air: bool,
        include_enemies: bool,
        mut events: Option<&mut Vec<Event>>,
    ) -> Result<()> {
        let (healer_team, healer_x_q32, healer_z_q32) = {
            let healer = &self.actors[&healer_id];
            (healer.placement.team, healer.x_q32, healer.z_q32)
        };
        if !units_only {
            return Err(Error::new(
                "heal_area with units_only: false (building healing) is not supported in this simulator stage",
            ));
        }
        let mut target_units = Vec::new();
        for (team, candidates) in self.target_search_order() {
            if !include_enemies && team != healer_team {
                continue;
            }
            for candidate in candidates {
                if let FightActorRef::Unit(target_id) = candidate {
                    let target = &self.actors[&target_id];
                    if !target.alive()
                        || self.is_travelling(target_id)
                        || (!include_air && target.domain == UnitDomain::Air)
                    {
                        continue;
                    }
                    let dist_q32 = native_q32_magnitude(
                        target.x_q32.saturating_sub(healer_x_q32),
                        target.z_q32.saturating_sub(healer_z_q32),
                    )
                    .saturating_sub(space_to_q32(target.rules.collision_radius()));
                    if dist_q32 <= range_q32 {
                        target_units.push(target_id);
                    }
                }
            }
        }
        for target_id in target_units {
            self.heal_unit_by_rate_and_flat(
                target_id,
                max_life_rate_q32,
                flat_heal,
                events.as_deref_mut(),
            )?;
        }
        Ok(())
    }

    fn execute_collapse_team_if_last_anchor(
        &mut self,
        unit_id: u64,
        idx: usize,
        reason: BehaviorCollapseReason,
    ) {
        let Some(anchor_team) = self.behaviors.anchor_teams.remove(&(unit_id, idx)) else {
            return;
        };
        if let Some(anchors) = self.behaviors.team_anchors.get_mut(&anchor_team) {
            anchors.remove(&(unit_id, idx));
            if !anchors.is_empty() {
                return;
            }
        }
        let victims: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|&uid| {
                uid != unit_id
                    && self
                        .actors
                        .get(&uid)
                        .is_some_and(|a| a.alive() && a.placement.team == anchor_team)
            })
            .collect();
        let death_reason = match reason {
            BehaviorCollapseReason::DominionCore => UnitDeathReason::DominionCore,
        };
        let source_ref = Some(ObjectRef::new(ObjectKind::Unit, unit_id));
        for victim_id in victims {
            let (position, was_turned) = {
                let actor = self
                    .actors
                    .get_mut(&victim_id)
                    .expect("collapse victim exists");
                if !actor.alive() {
                    continue;
                }
                actor.life = 0;
                (
                    actor.recorded_position(),
                    actor.placement.team != actor.original_team,
                )
            };
            if was_turned {
                self.turned_fallen.push(victim_id);
            }
            self.on_actor_dead(victim_id);
            self.fallen_buildings.push(event(
                Some(ObjectRef::new(ObjectKind::Unit, victim_id)),
                source_ref,
                Some(anchor_team),
                None,
                EventPayload::UnitDied {
                    position,
                    reason: death_reason,
                },
            ));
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

    fn refresh_behavior_actor_stats(&mut self, unit_id: u64) -> Result<()> {
        let travelling = self.is_travelling(unit_id);
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("behavior owner exists");
        actor.refresh_life_data()?;
        if i32::try_from(actor.stats.max_life()).is_err() || i32::try_from(actor.life).is_err() {
            return Err(Error::new(format!(
                "unit {unit_id}: behavior overlay resolved life outside i32 range"
            )));
        }
        if !travelling {
            actor.rvo_max_speed_q32 = actor.stats.move_speed_q32();
        }
        Ok(())
    }

    /// Re-evaluates all stat overlays (`StatModifiers` and `ScaledStatModifiers`)
    /// for the currently active state of `(unit_id, idx)` after `counter` changed.
    fn refresh_behavior_stat_overlays(&mut self, unit_id: u64, idx: usize) -> Result<()> {
        let (overlays, counter) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.machine.states[inst.current_state].overlays.clone(),
                inst.counter,
            )
        };
        let instance_index =
            u32::try_from(idx).map_err(|_| Error::new("behavior instance index exceeds u32"))?;
        let source = OverlaySource::Behavior {
            unit_id,
            instance_index,
        };
        let mut entries = Vec::new();
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(&stats, source, &mut entries);
                }
                CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                } => {
                    push_scaled_damage_rate(
                        &mut entries,
                        damage_rate_per_counter_q32,
                        counter,
                        source,
                    );
                }
                _ => {}
            }
        }
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("behavior owner exists");
        actor.stats.overlays.channel(Channel::Unit).withdraw(source);
        actor
            .stats
            .overlays
            .channel(Channel::Skill)
            .withdraw(source);
        for (channel, entry) in entries {
            actor.stats.overlays.channel(channel).write(entry);
        }
        self.refresh_behavior_actor_stats(unit_id)
    }

    /// Atomically swaps state overlays from `current_state` to `next_state`
    /// with at most one [`Actor::refresh_life_data`] call, preventing double
    /// rounding loss when `max_life` is unchanged across states.
    #[allow(clippy::too_many_lines)]
    fn transition_behavior_overlays(
        &mut self,
        unit_id: u64,
        idx: usize,
        next_state: usize,
    ) -> Result<bool> {
        let (was_applied, counter, old_overlays, new_overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.overlays_applied(),
                inst.counter,
                inst.machine.states[inst.current_state].overlays.clone(),
                inst.machine.states[next_state].overlays.clone(),
            )
        };
        let instance_index =
            u32::try_from(idx).map_err(|_| Error::new("behavior instance index exceeds u32"))?;
        let source = OverlaySource::Behavior {
            unit_id,
            instance_index,
        };
        let mut new_rvo_radius = None;
        let mut new_visibility = None;
        let mut new_team_anchor = false;
        let mut new_entries = Vec::new();
        for overlay in new_overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { radius_q32 } => {
                    if let Some(&(owner, _)) = self.behaviors.active_rvo_radius.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous rvo_team_radius overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_rvo_radius = Some(radius_q32);
                }
                CompiledBehaviorOverlay::Visibility { visibility } => {
                    if let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous visibility overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_visibility = Some(visibility);
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    new_team_anchor = true;
                }
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(&stats, source, &mut new_entries);
                }
                CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                } => {
                    push_scaled_damage_rate(
                        &mut new_entries,
                        damage_rate_per_counter_q32,
                        counter,
                        source,
                    );
                }
            }
        }
        let had_old_stats = was_applied && old_overlays.iter().any(overlay_has_stats);
        let stats_changed = had_old_stats || !new_entries.is_empty();
        if stats_changed {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("behavior owner exists");
            if had_old_stats {
                actor.stats.overlays.channel(Channel::Unit).withdraw(source);
                actor
                    .stats
                    .overlays
                    .channel(Channel::Skill)
                    .withdraw(source);
            }
            for (channel, entry) in new_entries {
                actor.stats.overlays.channel(channel).write(entry);
            }
            self.refresh_behavior_actor_stats(unit_id)?;
        }
        if was_applied
            && self
                .behaviors
                .active_rvo_radius
                .get(&unit_id)
                .is_some_and(|&(owner, _)| owner == idx)
        {
            self.behaviors.active_rvo_radius.remove(&unit_id);
        }
        if let Some(radius_q32) = new_rvo_radius {
            self.behaviors
                .active_rvo_radius
                .insert(unit_id, (idx, radius_q32));
        }
        if was_applied
            && let Some(&(owner, old_vis)) = self.behaviors.active_visibility.get(&unit_id)
            && owner == idx
            && new_visibility.is_none()
        {
            self.behaviors.active_visibility.remove(&unit_id);
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("behavior owner exists");
            if actor.visibility == to_mcfr_visibility(old_vis) {
                actor.visibility = Visibility::Normal;
            }
        }
        if let Some(vis) = new_visibility {
            self.behaviors.active_visibility.insert(unit_id, (idx, vis));
            self.actors
                .get_mut(&unit_id)
                .expect("behavior owner exists")
                .visibility = to_mcfr_visibility(vis);
        }
        if was_applied
            && !new_team_anchor
            && let Some(team) = self.behaviors.anchor_teams.remove(&(unit_id, idx))
            && let Some(anchors) = self.behaviors.team_anchors.get_mut(&team)
        {
            anchors.remove(&(unit_id, idx));
        }
        if new_team_anchor && !self.behaviors.anchor_teams.contains_key(&(unit_id, idx)) {
            let team = self.actors[&unit_id].placement.team;
            self.behaviors
                .team_anchors
                .entry(team)
                .or_default()
                .insert((unit_id, idx));
            self.behaviors.anchor_teams.insert((unit_id, idx), team);
        }
        let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
        inst.current_state = next_state;
        inst.lifecycle = InstanceLifecycle::Active {
            overlays_applied: true,
        };
        Ok(stats_changed)
    }

    fn apply_behavior_overlays(&mut self, unit_id: u64, idx: usize) -> Result<bool> {
        let (already_applied, counter, overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.overlays_applied(),
                inst.counter,
                inst.machine.states[inst.current_state].overlays.clone(),
            )
        };
        if already_applied {
            return Ok(false);
        }
        let instance_index =
            u32::try_from(idx).map_err(|_| Error::new("behavior instance index exceeds u32"))?;
        let source = OverlaySource::Behavior {
            unit_id,
            instance_index,
        };
        let mut new_rvo_radius = None;
        let mut new_visibility = None;
        let mut new_team_anchor = false;
        let mut entries = Vec::new();
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { radius_q32 } => {
                    if let Some(&(owner, _)) = self.behaviors.active_rvo_radius.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous rvo_team_radius overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_rvo_radius = Some(radius_q32);
                }
                CompiledBehaviorOverlay::Visibility { visibility } => {
                    if let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous visibility overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_visibility = Some(visibility);
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    new_team_anchor = true;
                }
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(&stats, source, &mut entries);
                }
                CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                } => {
                    push_scaled_damage_rate(
                        &mut entries,
                        damage_rate_per_counter_q32,
                        counter,
                        source,
                    );
                }
            }
        }
        let stats_changed = !entries.is_empty();
        if stats_changed {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("behavior owner exists");
            for (channel, entry) in entries {
                actor.stats.overlays.channel(channel).write(entry);
            }
            self.refresh_behavior_actor_stats(unit_id)?;
        }
        if let Some(radius_q32) = new_rvo_radius {
            self.behaviors
                .active_rvo_radius
                .insert(unit_id, (idx, radius_q32));
        }
        if let Some(vis) = new_visibility {
            self.behaviors.active_visibility.insert(unit_id, (idx, vis));
            self.actors
                .get_mut(&unit_id)
                .expect("behavior owner exists")
                .visibility = to_mcfr_visibility(vis);
        }
        if new_team_anchor {
            let team = self.actors[&unit_id].placement.team;
            self.behaviors
                .team_anchors
                .entry(team)
                .or_default()
                .insert((unit_id, idx));
            self.behaviors.anchor_teams.insert((unit_id, idx), team);
        }
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
            InstanceLifecycle::Active {
                overlays_applied: true,
            };
        Ok(stats_changed)
    }

    fn retract_behavior_overlays(&mut self, unit_id: u64, idx: usize) -> Result<bool> {
        let (applied, overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.overlays_applied(),
                inst.machine.states[inst.current_state].overlays.clone(),
            )
        };
        if !applied {
            return Ok(false);
        }
        let mut had_stats = false;
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { .. } => {
                    if self
                        .behaviors
                        .active_rvo_radius
                        .get(&unit_id)
                        .is_some_and(|&(owner, _)| owner == idx)
                    {
                        self.behaviors.active_rvo_radius.remove(&unit_id);
                    }
                }
                CompiledBehaviorOverlay::Visibility { .. } => {
                    if let Some(&(owner, old_vis)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner == idx
                    {
                        self.behaviors.active_visibility.remove(&unit_id);
                        let actor = self
                            .actors
                            .get_mut(&unit_id)
                            .expect("behavior owner exists");
                        if actor.visibility == to_mcfr_visibility(old_vis) {
                            actor.visibility = Visibility::Normal;
                        }
                    }
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    if let Some(team) = self.behaviors.anchor_teams.remove(&(unit_id, idx))
                        && let Some(anchors) = self.behaviors.team_anchors.get_mut(&team)
                    {
                        anchors.remove(&(unit_id, idx));
                    }
                }
                CompiledBehaviorOverlay::StatModifiers(_)
                | CompiledBehaviorOverlay::ScaledStatModifiers { .. } => {
                    had_stats = true;
                }
            }
        }
        if had_stats {
            let instance_index = u32::try_from(idx)
                .map_err(|_| Error::new("behavior instance index exceeds u32"))?;
            let source = OverlaySource::Behavior {
                unit_id,
                instance_index,
            };
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("behavior owner exists");
            actor.stats.overlays.channel(Channel::Unit).withdraw(source);
            actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .withdraw(source);
            self.refresh_behavior_actor_stats(unit_id)?;
        }
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
            InstanceLifecycle::Active {
                overlays_applied: false,
            };
        Ok(had_stats)
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::OnceLock};

    use mechcore_mcfr::Recording;
    use mechcore_modpack::{
        ModPack,
        behaviors::{
            BehaviorActionSpec, BehaviorEffect, BehaviorEmpPolicy, BehaviorGuardSpec, BehaviorHook,
            BehaviorMachineSpec, BehaviorOverlaySpec, BehaviorStatOverlaySpec, BehaviorStateSpec,
            BehaviorTransitionSpec, CompareOp, TransitionFrom,
        },
        pack_rules,
    };

    use crate::{
        Record, SimulationCatalog, SimulationOptions,
        fight::{Simulation, math::space_to_q32},
        layout::prepare,
        rules::UnitDomain,
    };

    fn reference_pack() -> &'static ModPack {
        static PACK: OnceLock<ModPack> = OnceLock::new();
        PACK.get_or_init(|| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            ModPack::load(dir).expect("load reference pack")
        })
    }

    fn reference_catalog() -> &'static SimulationCatalog {
        static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            SimulationCatalog::from_pack(reference_pack()).expect("compile reference catalog")
        })
    }

    fn build_sim(catalog: &SimulationCatalog, yaml: &[u8]) -> Simulation {
        let parsed = catalog
            .document
            .parse_layout_yaml(yaml)
            .expect("parse layout");
        let (seed, compiled, _) = prepare(parsed, catalog).expect("compile layout");
        let mut sim =
            Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
                .expect("init sim");
        sim.prepare_and_enter_fight().expect("enter fight");
        sim
    }

    #[test]
    fn dynamic_rvo_spacing_behavior_widens_advancing_squad_and_skips_travelling() {
        let sim = reference_catalog();
        let x_spread = |with_tech: bool, travelling: bool, sample_tick: u32| {
            let tech_line = if with_tech {
                "  techs: {trooper: [wide_formation]}\n"
            } else {
                ""
            };
            let pos = if travelling {
                "position: {x: -330, y: 45}, travelling: true"
            } else {
                "position: {x: 5, y: -110}"
            };
            let yaml = format!(
                "kind: layout\nround: 2\nseed: 42\nblue:\n{tech_line}  units: [{{name: trooper, index: 0, {pos}}}]\nred:\n  units: [{{name: brawler, index: 0, position: {{x: 5, y: -115}}}}]\n"
            );
            let rec = crate::simulate(
                sim,
                &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
                Record::Memory,
                &SimulationOptions::default(),
            )
            .unwrap()
            .recording
            .unwrap();
            let state = rec.state(sample_tick.min(rec.terminal_tick())).unwrap();
            let xs: Vec<i64> = state
                .live_units
                .iter()
                .filter(|u| u.team_id == 0)
                .map(|u| u.position.x)
                .collect();
            *xs.iter().max().unwrap() - *xs.iter().min().unwrap()
        };

        let base_spread = x_spread(false, false, 60);
        let wide_spread = x_spread(true, false, 60);
        assert!(
            wide_spread > base_spread,
            "expected dynamic_rvo_spacing behavior to widen advancing squad ({wide_spread} vs {base_spread})"
        );
        // Travelling squad does not join RvoTeamGroup -> identical spread to baseline.
        assert_eq!(x_spread(true, true, 200), x_spread(false, true, 200));
    }

    #[test]
    fn reversible_stat_modifiers_overlay_applies_and_restores_bit_identical_stats() {
        let sim_cat = reference_catalog();
        // Blue brawler starts far from red guardian (> 25m), then approaches within 25m
        // where `close_quarters_stance` applies (+50% damage, +4 m/s speed); once the
        // target dies or fight ends, stats retract bit-identically.
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [close_quarters_stance]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -85}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
";
        let mut sim = build_sim(sim_cat, yaml);
        let brawler_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let base_speed = sim.actors[&brawler_id].stats.move_speed_q32();
        let base_damage = sim.actors[&brawler_id]
            .stats
            .attack_damage_against(UnitDomain::Ground);
        let base_max_life = sim.actors[&brawler_id].stats.max_life();

        let mut observed_boosted = false;
        for tick in 1..=300 {
            let _ = sim.step(tick).unwrap();
            if sim.actors[&brawler_id].alive()
                && sim.actors[&brawler_id].stats.move_speed_q32() == base_speed + (4_i64 << 32)
            {
                assert!(
                    sim.actors[&brawler_id]
                        .stats
                        .attack_damage_against(UnitDomain::Ground)
                        > base_damage
                );
                observed_boosted = true;
                break;
            }
        }
        assert!(observed_boosted, "brawler never entered engaged stance");

        // Retract via fight-ending hook and assert bit-exact stat restoration.
        sim.on_behaviors_fight_ending().unwrap();
        assert_eq!(sim.actors[&brawler_id].stats.move_speed_q32(), base_speed);
        assert_eq!(
            sim.actors[&brawler_id]
                .stats
                .attack_damage_against(UnitDomain::Ground),
            base_damage
        );
        assert_eq!(sim.actors[&brawler_id].stats.max_life(), base_max_life);
    }

    fn make_emp_policy_tech(policy: BehaviorEmpPolicy) -> pack_rules::TechSpec {
        let mut states = std::collections::BTreeMap::new();
        for (name, speed_add) in [("idle", 1.0), ("active", 5.0), ("emp_fallback", 9.0)] {
            states.insert(
                name.to_owned(),
                BehaviorStateSpec {
                    overlays: vec![BehaviorOverlaySpec::StatModifiers(Box::new(
                        BehaviorStatOverlaySpec {
                            move_speed_add: Some(speed_add),
                            ..BehaviorStatOverlaySpec::default()
                        },
                    ))],
                    on_enter: Vec::new(),
                },
            );
        }
        let mut transitions = vec![BehaviorTransitionSpec {
            from: TransitionFrom::Single("idle".to_owned()),
            on: BehaviorHook::OnPreStep,
            guard: Some(BehaviorGuardSpec::HasLockTarget {}),
            actions: Vec::new(),
            to: "active".to_owned(),
        }];
        if policy == BehaviorEmpPolicy::Explicit {
            transitions.push(BehaviorTransitionSpec {
                from: TransitionFrom::Single("*".to_owned()),
                on: BehaviorHook::OnEmpDisabled,
                guard: Some(BehaviorGuardSpec::EmpDisabled {}),
                actions: Vec::new(),
                to: "emp_fallback".to_owned(),
            });
            transitions.push(BehaviorTransitionSpec {
                from: TransitionFrom::Single("emp_fallback".to_owned()),
                on: BehaviorHook::OnEmpEnabled,
                guard: None,
                actions: Vec::new(),
                to: "active".to_owned(),
            });
        }
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                BehaviorMachineSpec {
                    initial: "idle".to_owned(),
                    emp_policy: policy,
                    states,
                    transitions,
                },
            ))],
        }
    }

    #[test]
    fn emp_policies_suspend_reset_and_explicit_behave_deterministically() {
        let mut pack = reference_pack().clone();
        let sniper_techs = &mut std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies;
        sniper_techs.insert(
            "emp_suspend".to_owned(),
            make_emp_policy_tech(BehaviorEmpPolicy::Suspend),
        );
        sniper_techs.insert(
            "emp_reset".to_owned(),
            make_emp_policy_tech(BehaviorEmpPolicy::Reset),
        );
        sniper_techs.insert(
            "emp_explicit".to_owned(),
            make_emp_policy_tech(BehaviorEmpPolicy::Explicit),
        );

        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let base_speed = space_to_q32(catalog.config.units.get("sniper").unwrap().move_speed());

        let run_case = |tech: &str| {
            let yaml = format!(
                "kind: layout\nround: 1\nseed: 42\nblue:\n  techs: {{sniper: [{tech}]}}\n  units: [{{name: sniper, index: 0, position: {{x: 0, y: -50}}}}]\nred:\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -50}}}}]\n"
            );
            let mut sim = build_sim(&catalog, yaml.as_bytes());
            let id = sim
                .actors
                .values()
                .find(|a| a.placement.team == 0)
                .unwrap()
                .placement
                .unit_id;
            assert_eq!(
                sim.actors[&id].stats.move_speed_q32(),
                base_speed + (1_i64 << 32)
            );
            let _ = sim.step(1).unwrap();
            assert_eq!(
                sim.actors[&id].stats.move_speed_q32(),
                base_speed + (5_i64 << 32)
            );
            (sim, id)
        };

        // 1. Suspend: retracts overlays (+0), preserves `active` state, restores +5 m/s on release.
        let (mut sim, id) = run_case("emp_suspend");
        sim.set_tech_disabled(id, true).unwrap();
        assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
        sim.set_tech_disabled(id, false).unwrap();
        assert_eq!(
            sim.actors[&id].stats.move_speed_q32(),
            base_speed + (5_i64 << 32)
        );

        // 2. Reset: retracts overlays (+0), resets to `idle` (`counter = 0`, `timer_q32 = 0`),
        //    re-applies `idle` (+1 m/s) immediately upon release before next tick.
        let (mut sim, id) = run_case("emp_reset");
        {
            let inst = &mut sim.behaviors.instances.get_mut(&id).unwrap()[0];
            inst.counter = 7;
            inst.timer_q32 = 1234;
        }
        sim.set_tech_disabled(id, true).unwrap();
        assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
        assert_eq!(sim.behaviors.instances[&id][0].counter, 0);
        assert_eq!(sim.behaviors.instances[&id][0].timer_q32, 0);
        sim.set_tech_disabled(id, false).unwrap();
        assert_eq!(
            sim.actors[&id].stats.move_speed_q32(),
            base_speed + (1_i64 << 32)
        );

        // 3. Explicit: transitions immediately to `emp_fallback` (+9 m/s) on OnEmpDisabled,
        //    then back to `active` (+5 m/s) on OnEmpEnabled.
        let (mut sim, id) = run_case("emp_explicit");
        sim.set_tech_disabled(id, true).unwrap();
        assert_eq!(
            sim.actors[&id].stats.move_speed_q32(),
            base_speed + (9_i64 << 32)
        );
        sim.set_tech_disabled(id, false).unwrap();
        assert_eq!(
            sim.actors[&id].stats.move_speed_q32(),
            base_speed + (5_i64 << 32)
        );

        // 4. Death hook deactivates instance and retracts active overlays cleanly.
        sim.on_behaviors_unit_dead(id).unwrap();
        assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
        assert!(!sim.behaviors.instances[&id][0].is_active());
    }

    #[test]
    fn conflicting_simultaneous_rvo_team_radius_overlays_fail_closed() {
        let mut pack = reference_pack().clone();
        let make_rvo_tech = |radius: f64| pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                BehaviorMachineSpec {
                    initial: "spread".to_owned(),
                    emp_policy: BehaviorEmpPolicy::Suspend,
                    states: std::collections::BTreeMap::from([(
                        "spread".to_owned(),
                        BehaviorStateSpec {
                            overlays: vec![BehaviorOverlaySpec::RvoTeamRadius { radius }],
                            on_enter: Vec::new(),
                        },
                    )]),
                    transitions: vec![BehaviorTransitionSpec {
                        from: TransitionFrom::Single("spread".to_owned()),
                        on: BehaviorHook::OnPostMove,
                        guard: Some(BehaviorGuardSpec::LockTargetEdgeDistance {
                            op: CompareOp::Lt,
                            value: 0.0,
                        }),
                        actions: Vec::new(),
                        to: "spread".to_owned(),
                    }],
                },
            ))],
        };
        let techs = &mut std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("trooper")
            .unwrap()
            .technologies;
        techs.insert("rvo_a".to_owned(), make_rvo_tech(4.0));
        techs.insert("rvo_b".to_owned(), make_rvo_tech(5.0));

        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {trooper: [rvo_a, rvo_b]}
  units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]
red:
  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]
";
        let layout = catalog.document.parse_layout_yaml(yaml).unwrap();
        let err = crate::simulate(
            &catalog,
            &layout,
            Record::Hash,
            &SimulationOptions::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("conflicting simultaneous rvo_team_radius"),
            "{err}"
        );
    }

    #[test]
    fn dynamic_max_life_overflow_fails_closed_without_panic() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "overflow_life".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        BehaviorMachineSpec {
                            initial: "idle".to_owned(),
                            emp_policy: BehaviorEmpPolicy::Suspend,
                            states: std::collections::BTreeMap::from([
                                ("idle".to_owned(), BehaviorStateSpec::default()),
                                (
                                    "giant".to_owned(),
                                    BehaviorStateSpec {
                                        overlays: vec![BehaviorOverlaySpec::StatModifiers(
                                            Box::new(BehaviorStatOverlaySpec {
                                                max_life_rate: Some(1_000_000.0),
                                                ..BehaviorStatOverlaySpec::default()
                                            }),
                                        )],
                                        on_enter: Vec::new(),
                                    },
                                ),
                            ]),
                            transitions: vec![BehaviorTransitionSpec {
                                from: TransitionFrom::Single("idle".to_owned()),
                                on: BehaviorHook::OnPreStep,
                                guard: Some(BehaviorGuardSpec::Always {}),
                                actions: Vec::new(),
                                to: "giant".to_owned(),
                            }],
                        },
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [overflow_life]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let layout = catalog.document.parse_layout_yaml(yaml).unwrap();
        let err = crate::simulate(
            &catalog,
            &layout,
            Record::Memory,
            &SimulationOptions::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("outside i32 range"), "{err}");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn state_transition_preserves_exact_hp_and_guards_track_held_lock_target() {
        let mut pack = reference_pack().clone();
        let make_stance = |speed: f64| BehaviorStateSpec {
            overlays: vec![BehaviorOverlaySpec::StatModifiers(Box::new(
                BehaviorStatOverlaySpec {
                    max_life_rate: Some(0.5),
                    move_speed_add: Some(speed),
                    ..BehaviorStatOverlaySpec::default()
                },
            ))],
            on_enter: Vec::new(),
        };
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("trooper")
            .unwrap()
            .technologies
            .insert(
                "same_hp_swap".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        BehaviorMachineSpec {
                            initial: "stance_a".to_owned(),
                            emp_policy: BehaviorEmpPolicy::Suspend,
                            states: std::collections::BTreeMap::from([
                                ("stance_a".to_owned(), make_stance(1.0)),
                                ("stance_b".to_owned(), make_stance(2.0)),
                            ]),
                            transitions: vec![BehaviorTransitionSpec {
                                from: TransitionFrom::Single("stance_a".to_owned()),
                                on: BehaviorHook::OnPreStep,
                                guard: Some(BehaviorGuardSpec::Always {}),
                                actions: Vec::new(),
                                to: "stance_b".to_owned(),
                            }],
                        },
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {trooper: [same_hp_swap]}
  units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        // Trooper base max_life = 200; stance_a applies +50% => max_life = 300.
        // Set damaged HP = 149; atomic swap stance_a -> stance_b must keep 149 (not 148).
        assert_eq!(sim.actors[&blue_id].stats.max_life(), 300);
        sim.actors.get_mut(&blue_id).unwrap().life = 149;
        sim.step_pre_step_behaviors().unwrap();
        assert_eq!(sim.actors[&blue_id].stats.max_life(), 300);
        assert_eq!(sim.actors[&blue_id].life, 149);

        // Guards evaluate against the currently held `mech_lock()` (including same-tick
        // dead targets before lock clear, matching `life-rates-multiply-in-turn.yaml`),
        // and evaluate false once the lock is cleared.
        let dist_guard = mechcore_modpack::CompiledGuard::LockTargetEdgeDistance {
            op: CompareOp::Ge,
            value_q32: 0,
        };
        sim.actors.get_mut(&red_id).unwrap().life = 0;
        let inst = sim.behaviors.instances[&blue_id][0].clone();
        assert!(sim.eval_behavior_guard(
            blue_id,
            &inst,
            super::BehaviorHookContext::None,
            &mechcore_modpack::CompiledGuard::HasLockTarget
        ));
        assert!(sim.eval_behavior_guard(
            blue_id,
            &inst,
            super::BehaviorHookContext::None,
            &dist_guard
        ));

        sim.actors
            .get_mut(&blue_id)
            .unwrap()
            .skills
            .main
            .drop_lock();
        assert!(!sim.eval_behavior_guard(
            blue_id,
            &inst,
            super::BehaviorHookContext::None,
            &mechcore_modpack::CompiledGuard::HasLockTarget
        ));
        assert!(!sim.eval_behavior_guard(
            blue_id,
            &inst,
            super::BehaviorHookContext::None,
            &dist_guard
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn charged_damage_reduction_fsm_depletes_same_tick_and_emp_preserves_charges() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "reactive_plates".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        BehaviorMachineSpec {
                            initial: "charged".to_owned(),
                            emp_policy: BehaviorEmpPolicy::Suspend,
                            states: std::collections::BTreeMap::from([
                                (
                                    "charged".to_owned(),
                                    BehaviorStateSpec {
                                        overlays: vec![BehaviorOverlaySpec::StatModifiers(
                                            Box::new(BehaviorStatOverlaySpec {
                                                amplify_damage_rate: Some(-0.8),
                                                ..BehaviorStatOverlaySpec::default()
                                            }),
                                        )],
                                        on_enter: vec![BehaviorActionSpec::SetCounter { value: 2 }],
                                    },
                                ),
                                ("depleted".to_owned(), BehaviorStateSpec::default()),
                            ]),
                            transitions: vec![
                                BehaviorTransitionSpec {
                                    from: TransitionFrom::Single("charged".to_owned()),
                                    on: BehaviorHook::OnDamaged,
                                    guard: Some(BehaviorGuardSpec::Counter {
                                        op: CompareOp::Le,
                                        value: 1,
                                    }),
                                    actions: vec![BehaviorActionSpec::SetCounter { value: 0 }],
                                    to: "depleted".to_owned(),
                                },
                                BehaviorTransitionSpec {
                                    from: TransitionFrom::Single("charged".to_owned()),
                                    on: BehaviorHook::OnDamaged,
                                    guard: Some(BehaviorGuardSpec::Counter {
                                        op: CompareOp::Gt,
                                        value: 1,
                                    }),
                                    actions: vec![BehaviorActionSpec::AddCounter { by: -1 }],
                                    to: "charged".to_owned(),
                                },
                            ],
                        },
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [reactive_plates]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        // Active -0.8 damage-taken rate gives 0.2x damage (1000 -> ~200 under Q32 truncation).
        let reduced = sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1_000, false)
            .unwrap()
            .1;
        assert!((199..=200).contains(&reduced), "got {reduced}");

        // First hit consumes 1 charge (2 -> 1), remains in `charged`.
        sim.on_behaviors_unit_damaged(blue_id).unwrap();
        assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 1);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .apply_damage_taken_rate(1_000, false)
                .unwrap()
                .1,
            reduced
        );

        // EMP suspends overlay while preserving counter == 1, then restores overlay.
        sim.set_tech_disabled(blue_id, true).unwrap();
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .apply_damage_taken_rate(1_000, false)
                .unwrap()
                .1,
            1_000
        );
        assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 1);
        sim.set_tech_disabled(blue_id, false).unwrap();
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .apply_damage_taken_rate(1_000, false)
                .unwrap()
                .1,
            reduced
        );

        // Second hit consumes last charge (1 -> 0) and IMMEDIATELY drops -0.8 overlay.
        sim.on_behaviors_unit_damaged(blue_id).unwrap();
        assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 0);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .apply_damage_taken_rate(1_000, false)
                .unwrap()
                .1,
            1_000
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn hit_counter_spawn_shield_fsm_spawns_temporary_shield_on_linear_schedule() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "accum_dome".to_owned(),
                pack_rules::TechSpec {
                    supply: 250,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        BehaviorMachineSpec {
                            initial: "charging".to_owned(),
                            emp_policy: BehaviorEmpPolicy::Suspend,
                            states: std::collections::BTreeMap::from([
                                (
                                    "charging".to_owned(),
                                    BehaviorStateSpec {
                                        overlays: Vec::new(),
                                        on_enter: vec![BehaviorActionSpec::SetCounter { value: 2 }],
                                    },
                                ),
                                ("exhausted".to_owned(), BehaviorStateSpec::default()),
                            ]),
                            transitions: vec![
                                BehaviorTransitionSpec {
                                    from: TransitionFrom::Single("charging".to_owned()),
                                    on: BehaviorHook::OnPrimaryHit,
                                    guard: Some(BehaviorGuardSpec::All {
                                        guards: vec![
                                            BehaviorGuardSpec::Counter {
                                                op: CompareOp::Le,
                                                value: 1,
                                            },
                                            BehaviorGuardSpec::Cycles {
                                                op: CompareOp::Lt,
                                                value: 2,
                                            },
                                        ],
                                    }),
                                    actions: vec![
                                        BehaviorActionSpec::SpawnTemporaryShield {
                                            radius: 40.0,
                                            energy: pack_rules::ScalarOrByLevel::ByLevel(vec![
                                                1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000,
                                                8_000, 9_000,
                                            ]),
                                        },
                                        BehaviorActionSpec::AddCycles { by: 1 },
                                        BehaviorActionSpec::SetCounterLinear { base: 2, step: 3 },
                                    ],
                                    to: "charging".to_owned(),
                                },
                                BehaviorTransitionSpec {
                                    from: TransitionFrom::Single("charging".to_owned()),
                                    on: BehaviorHook::OnPrimaryHit,
                                    guard: Some(BehaviorGuardSpec::All {
                                        guards: vec![
                                            BehaviorGuardSpec::Counter {
                                                op: CompareOp::Gt,
                                                value: 1,
                                            },
                                            BehaviorGuardSpec::Cycles {
                                                op: CompareOp::Lt,
                                                value: 2,
                                            },
                                        ],
                                    }),
                                    actions: vec![BehaviorActionSpec::AddCounter { by: -1 }],
                                    to: "charging".to_owned(),
                                },
                                BehaviorTransitionSpec {
                                    from: TransitionFrom::Single("charging".to_owned()),
                                    on: BehaviorHook::OnPrimaryHit,
                                    guard: Some(BehaviorGuardSpec::Cycles {
                                        op: CompareOp::Ge,
                                        value: 2,
                                    }),
                                    actions: Vec::new(),
                                    to: "exhausted".to_owned(),
                                },
                            ],
                        },
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [accum_dome]}
  units: [{name: guardian, index: 0, level: 2, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        assert_eq!(sim.shields.snapshots().as_slice(), []);

        // Hit 1: counter 2 -> 1, no spawn.
        sim.on_behaviors_primary_hit(blue_id).unwrap();
        assert_eq!(sim.shields.snapshots().as_slice(), []);

        // Hit 2: spawns shield #1 (level 2 -> energy 2000), reloads counter = 2 + 1*3 = 5.
        sim.on_behaviors_primary_hit(blue_id).unwrap();
        let snaps = sim.shields.snapshots();
        assert_eq!(snaps.len(), 1);
        assert_eq!(
            snaps[0].source_kind,
            mechcore_mcfr::ShieldSourceKind::SpawnedTemporary
        );
        assert_eq!(
            snaps[0].round_policy,
            mechcore_mcfr::ShieldRoundPolicy::DestroyAtRoundEnd
        );
        assert_eq!(snaps[0].energy.maximum, 2_000);
        assert_eq!(snaps[0].radius, 40_i64 << 32);
        assert_eq!(snaps[0].owner, None);
        assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 5);

        // Hits 3..6 decrement 5->4->3->2->1 (no spawn); hit 7 spawns shield #2 and exhausts.
        for _ in 0..4 {
            sim.on_behaviors_primary_hit(blue_id).unwrap();
        }
        assert_eq!(sim.shields.snapshots().len(), 1);
        sim.on_behaviors_primary_hit(blue_id).unwrap();
        assert_eq!(sim.shields.snapshots().len(), 2);

        // Further hits after exhaustion do not spawn past max_spawns = 2.
        for _ in 0..10 {
            sim.on_behaviors_primary_hit(blue_id).unwrap();
        }
        assert_eq!(sim.shields.snapshots().len(), 2);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn behavior_spawn_shield_on_initial_enter_and_on_fight_ending_flushes_cleanly() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "lifecycle_shields".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        BehaviorMachineSpec {
                            initial: "opening".to_owned(),
                            emp_policy: BehaviorEmpPolicy::Suspend,
                            states: std::collections::BTreeMap::from([
                                (
                                    "opening".to_owned(),
                                    BehaviorStateSpec {
                                        overlays: Vec::new(),
                                        on_enter: vec![BehaviorActionSpec::SpawnTemporaryShield {
                                            radius: 30.0,
                                            energy: pack_rules::ScalarOrByLevel::Scalar(1_000),
                                        }],
                                    },
                                ),
                                (
                                    "closing".to_owned(),
                                    BehaviorStateSpec {
                                        overlays: Vec::new(),
                                        on_enter: vec![BehaviorActionSpec::SpawnTemporaryShield {
                                            radius: 25.0,
                                            energy: pack_rules::ScalarOrByLevel::Scalar(500),
                                        }],
                                    },
                                ),
                            ]),
                            transitions: vec![BehaviorTransitionSpec {
                                from: TransitionFrom::Single("opening".to_owned()),
                                on: BehaviorHook::OnFightEnding,
                                guard: None,
                                actions: Vec::new(),
                                to: "closing".to_owned(),
                            }],
                        },
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [lifecycle_shields]}
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -80}}]
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
";
        // Deployment contraption shield (id=1) finalizes before initial behavior on_enter
        // spawns temporary shield (id=2); no panic and both manifest entries are distinct.
        let mut sim = build_sim(&catalog, yaml);
        let snaps = sim.shields.snapshots();
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].shield_id, 1);
        assert_eq!(
            snaps[0].source_kind,
            mechcore_mcfr::ShieldSourceKind::Contraption
        );
        assert_eq!(snaps[1].shield_id, 2);
        assert_eq!(
            snaps[1].source_kind,
            mechcore_mcfr::ShieldSourceKind::SpawnedTemporary
        );
        assert_eq!(sim.manifest.shields.len(), 2);

        // Kill the red sniper so the next step hits `ready_to_finish()` and fires
        // `on_fight_ending`, flushing the closing `ShieldCreated` event on that tick.
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        sim.actors.get_mut(&red_id).unwrap().life = 0;
        sim.on_actor_dead(red_id);

        let mut closing_event_emitted = false;
        for step in 0..40_u64 {
            let events = sim.step(step).unwrap();
            if events.events.iter().any(|ev| {
                ev.subject
                    == Some(mechcore_mcfr::ObjectRef::new(
                        mechcore_mcfr::ObjectKind::Shield,
                        3,
                    ))
                    && matches!(
                        ev.payload,
                        mechcore_mcfr::EventPayload::ShieldCreated {
                            source_kind: mechcore_mcfr::ShieldSourceKind::SpawnedTemporary,
                            ..
                        }
                    )
            }) {
                closing_event_emitted = true;
                break;
            }
        }
        assert!(
            closing_event_emitted,
            "expected on_fight_ending ShieldCreated event to be flushed on terminal tick"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn l3_timer_recovery_and_area_healing_respect_exact_and_fpoint_intervals() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        // Self-recovery: warmup delay -1.0s -> 0.0s (20 ticks), then heal 10% every 0.1s (2 ticks).
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "self_repair".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "warmup",
                                "emp_policy": "suspend",
                                "states": {
                                    "warmup": {
                                        "on_enter": [
                                            {"kind": "set_timer", "slot": "delay", "value": -1.0},
                                            {"kind": "set_timer", "slot": "primary", "value": 0.0}
                                        ]
                                    },
                                    "ready": {}
                                },
                                "transitions": [
                                    {
                                        "from": "warmup",
                                        "on": "on_post_deployment_tick",
                                        "guard": {
                                            "kind": "all",
                                            "guards": [
                                                {"kind": "life_below_max"},
                                                {"kind": "timer", "slot": "delay", "op": "ge", "value": 0.0, "after_step": true}
                                            ]
                                        },
                                        "actions": [
                                            {"kind": "advance_timer", "slot": "delay"},
                                            {"kind": "advance_timer", "slot": "primary"}
                                        ],
                                        "to": "ready"
                                    },
                                    {
                                        "from": "warmup",
                                        "on": "on_post_deployment_tick",
                                        "guard": {"kind": "life_below_max"},
                                        "actions": [{"kind": "advance_timer", "slot": "delay"}],
                                        "to": "warmup"
                                    },
                                    {
                                        "from": "ready",
                                        "on": "on_post_deployment_tick",
                                        "guard": {
                                            "kind": "all",
                                            "guards": [
                                                {"kind": "life_below_max"},
                                                {"kind": "timer", "slot": "primary", "op": "ge", "value": 0.1, "after_step": true}
                                            ]
                                        },
                                        "actions": [
                                            {"kind": "set_timer", "slot": "primary", "value": 0.0},
                                            {"kind": "heal_self", "life_rate": 0.1}
                                        ],
                                        "to": "ready"
                                    },
                                    {
                                        "from": "ready",
                                        "on": "on_post_deployment_tick",
                                        "guard": {"kind": "life_below_max"},
                                        "actions": [{"kind": "advance_timer", "slot": "primary"}],
                                        "to": "ready"
                                    }
                                ]
                            }"#,
                        )
                        .expect("parse self_repair machine"),
                    ))],
                },
            );
        // Area healing: exact 3.0s (61 ticks), flat 250 within 100m.
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "repair_pulse".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "active",
                                "emp_policy": "reset",
                                "states": {
                                    "active": {
                                        "on_enter": [{"kind": "set_timer", "slot": "primary", "value": 0.0}]
                                    }
                                },
                                "transitions": [
                                    {
                                        "from": "active",
                                        "on": "on_late_healing_tick",
                                        "guard": {"kind": "timer", "slot": "primary", "op": "ge", "value": 3.0, "exact": true, "after_step": true},
                                        "actions": [
                                            {"kind": "set_timer", "slot": "primary", "value": 0.0},
                                            {"kind": "heal_area", "range": 100.0, "flat_heal": 250, "max_life_rate": 0.0, "units_only": true, "include_air": true, "include_enemies": false}
                                        ],
                                        "to": "active"
                                    },
                                    {
                                        "from": "active",
                                        "on": "on_late_healing_tick",
                                        "actions": [{"kind": "advance_timer", "slot": "primary"}],
                                        "to": "active"
                                    }
                                ]
                            }"#,
                        )
                        .expect("parse repair_pulse machine"),
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [self_repair], sniper: [repair_pulse]}
  units:
    - {name: guardian, index: 0, position: {x: 0, y: -100}}
    - {name: sniper, index: 1, position: {x: 40, y: -100}}
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -300}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let guardian_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.placement.type_name == "guardian")
            .unwrap()
            .placement
            .unit_id;
        let max_life = sim.actors[&guardian_id].stats.max_life();
        sim.actors.get_mut(&guardian_id).unwrap().life = max_life - 1000;

        // First 20 ticks warm up delay (-1.0 -> 0.0) without healing; tick 21 heals 10%.
        let mut events = Vec::new();
        for _ in 0..20 {
            sim.step_post_deployment_behaviors(&mut events).unwrap();
        }
        assert_eq!(events.as_slice(), []);
        sim.step_post_deployment_behaviors(&mut events).unwrap();
        assert_eq!(events.len(), 1);
        assert!(sim.actors[&guardian_id].life > max_life - 1000);

        // Area healing exact 3.0s threshold: 60 ticks produce nothing, 61st tick heals +250.
        sim.actors.get_mut(&guardian_id).unwrap().life = max_life - 500;
        let mut late_events = Vec::new();
        for _ in 0..60 {
            sim.step_late_healing_behaviors(&mut late_events).unwrap();
        }
        assert_eq!(late_events.as_slice(), []);
        sim.step_late_healing_behaviors(&mut late_events).unwrap();
        assert_eq!(late_events.len(), 1);
        assert_eq!(sim.actors[&guardian_id].life, max_life - 250);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn l3_visibility_stealth_nested_emp_and_exact_duration_timer_work() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "cloak_trigger".to_owned(),
                pack_rules::TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "pending",
                                "emp_policy": "explicit",
                                "states": {
                                    "pending": {},
                                    "suppressed": {},
                                    "active": {
                                        "overlays": [{"type": "visibility", "visibility": "stealth"}],
                                        "on_enter": [{"kind": "set_timer", "slot": "primary", "value": 0.0}]
                                    },
                                    "spent": {}
                                },
                                "transitions": [
                                    {"from": "pending", "on": "on_damaged", "guard": {"kind": "life_ratio", "op": "le", "value": 0.5}, "to": "active"},
                                    {"from": "pending", "on": "on_emp_disabled", "actions": [{"kind": "set_counter", "value": 1}], "to": "suppressed"},
                                    {"from": "suppressed", "on": "on_emp_enabled", "guard": {"kind": "all", "guards": [{"kind": "counter", "op": "le", "value": 1}, {"kind": "life_ratio", "op": "le", "value": 0.5}]}, "actions": [{"kind": "set_counter", "value": 0}], "to": "active"},
                                    {"from": "suppressed", "on": "on_emp_enabled", "guard": {"kind": "counter", "op": "le", "value": 1}, "actions": [{"kind": "set_counter", "value": 0}], "to": "pending"},
                                    {"from": "active", "on": "on_emp_disabled", "to": "spent"},
                                    {"from": "active", "on": "on_before_repair", "guard": {"kind": "timer", "slot": "primary", "op": "gt", "value": 4.0, "exact": true}, "to": "spent"},
                                    {"from": "active", "on": "on_before_repair", "actions": [{"kind": "advance_timer", "slot": "primary"}], "to": "active"}
                                ]
                            }"#,
                        )
                        .expect("parse cloak machine"),
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [cloak_trigger]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -100}}]
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -300}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let gid = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let max_life = sim.actors[&gid].stats.max_life();

        // EMP suppresses trigger while below half life; clearing EMP activates stealth immediately.
        sim.set_tech_disabled(gid, true).unwrap();
        sim.actors.get_mut(&gid).unwrap().life = max_life / 2;
        sim.on_behaviors_unit_damaged(gid).unwrap();
        assert_eq!(
            sim.actors[&gid].visibility,
            mechcore_mcfr::Visibility::Normal
        );

        sim.set_tech_disabled(gid, false).unwrap();
        assert_eq!(
            sim.actors[&gid].visibility,
            mechcore_mcfr::Visibility::Stealth
        );

        // 81 updates stay in stealth (80*delta <= 4.0s); 82nd update exits to Normal.
        for _ in 0..81 {
            sim.step_before_repair_behaviors().unwrap();
            assert_eq!(
                sim.actors[&gid].visibility,
                mechcore_mcfr::Visibility::Stealth
            );
        }
        sim.step_before_repair_behaviors().unwrap();
        assert_eq!(
            sim.actors[&gid].visibility,
            mechcore_mcfr::Visibility::Normal
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn l3_kill_scaling_wreckage_recycling_detonation_and_team_anchor_collapse_work() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        // Specialist: kill_count_damage_scaling (+10% per kill, retracts on fight end).
        rules.specialists.insert(
            "kill_scaler".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: Some(pack_rules::UnitFilter {
                    units: vec!["brawler".to_owned()],
                    ..pack_rules::UnitFilter::default()
                }),
                deferred: false,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "active",
                            "emp_policy": "explicit",
                            "states": {
                                "active": {
                                    "overlays": [{"type": "scaled_stat_modifiers", "damage_rate_per_counter": 0.1}]
                                }
                            },
                            "transitions": [{
                                "from": "active",
                                "on": "on_hit_target_killed",
                                "actions": [{"kind": "add_counter", "by": 1}],
                                "to": "active"
                            }]
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
        // Tech: wreckage_recycling (split heal within 2s & 50m).
        rules
            .units
            .get_mut("brawler")
            .unwrap()
            .technologies
            .insert(
                "salvage".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "tracking",
                                "states": {"tracking": {}},
                                "transitions": [{
                                    "from": "tracking",
                                    "on": "on_hit_target_died",
                                    "guard": {
                                        "kind": "all",
                                        "guards": [
                                            {"kind": "life_below_max"},
                                            {"kind": "hit_context", "max_window": 2.0, "max_distance": 100.0}
                                        ]
                                    },
                                    "actions": [{"kind": "recycle_wreckage_heal"}],
                                    "to": "tracking"
                                }]
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
        // Equipment: team_collapse_on_loss (+100% life, collapses team when last anchor dies or converts).
        rules.equipments.insert(
            "core_anchor".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "anchored",
                            "emp_policy": "explicit",
                            "states": {
                                "anchored": {
                                    "overlays": [
                                        {"type": "stat_modifiers", "max_life_rate": 1.0},
                                        {"type": "team_anchor"}
                                    ]
                                },
                                "detached": {}
                            },
                            "transitions": [
                                {"from": "anchored", "on": "on_death", "actions": [{"kind": "collapse_team_if_last_anchor", "reason": "dominion_core"}], "to": "detached"},
                                {"from": "anchored", "on": "on_team_changed", "actions": [{"kind": "collapse_team_if_last_anchor", "reason": "dominion_core"}], "to": "detached"}
                            ]
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [kill_scaler]
  techs: {brawler: [salvage]}
  units:
    - {name: brawler, index: 0, position: {x: -15, y: -35}}
    - {name: brawler, index: 1, position: {x: 15, y: -35}}
red:
  units:
    - {name: guardian, index: 0, position: {x: 0, y: -40}, equipments: [core_anchor]}
    - {name: sniper, index: 1, position: {x: 0, y: -200}}
";
        let mut sim = build_sim(&catalog, yaml);
        let blues: Vec<u64> = sim
            .actors
            .values()
            .filter(|a| a.placement.team == 0)
            .map(|a| a.placement.unit_id)
            .collect();
        let red_anchor = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.type_name == "guardian")
            .unwrap()
            .placement
            .unit_id;
        let red_mate = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.type_name == "sniper")
            .unwrap()
            .placement
            .unit_id;

        let base_dmg = sim.actors[&blues[0]]
            .stats
            .attack_damage_against(UnitDomain::Ground);
        let red_anchor_max = sim.actors[&red_anchor].stats.max_life();
        // Damage both blue brawlers so both can receive split salvage healing.
        for &b in &blues {
            let max_hp = sim.actors[&b].stats.max_life();
            sim.actors.get_mut(&b).unwrap().life = max_hp - 3000;
        }
        // Record hits from both brawlers onto red_anchor, then kill red_anchor via `land`.
        for &b in &blues {
            let dummy_hit = super::DamageHit::of_skill(
                &sim.actors[&b],
                0,
                (super::FightActorRef::Unit(red_anchor), UnitDomain::Ground),
                10,
            );
            sim.record_behavior_hit(&dummy_hit, red_anchor);
        }
        let lethal = sim.actors[&red_anchor].life;
        let _ = sim
            .land(
                red_anchor,
                Some((Some(sim.actors[&blues[0]].object_ref()), 0)),
                (lethal, lethal),
                true,
            )
            .unwrap();
        // Both brawlers immediately stepped up damage on kill (assist + killer).
        for &b in &blues {
            assert!(
                sim.actors[&b]
                    .stats
                    .attack_damage_against(UnitDomain::Ground)
                    > base_dmg
            );
        }
        // Death cleanup triggers BOTH team collapse (killing red_mate with DominionCore)
        // and split wreckage recycling healing for both brawlers.
        sim.on_behaviors_unit_dead(red_anchor).unwrap();
        assert!(!sim.actors[&red_mate].alive());
        assert!(sim.fallen_buildings.iter().any(|ev| {
            ev.subject == Some(sim.actors[&red_mate].object_ref())
                && matches!(
                    ev.payload,
                    mechcore_mcfr::EventPayload::UnitDied {
                        reason: mechcore_mcfr::UnitDeathReason::DominionCore,
                        ..
                    }
                )
        }));
        let follow = sim.behaviors.take_death_follow_events(red_anchor);
        assert_eq!(follow.len(), 2);
        let expected_share = i32::try_from((red_anchor_max / 2).min(3000)).unwrap();
        for ev in follow {
            assert_eq!(
                ev.payload,
                mechcore_mcfr::EventPayload::Healing {
                    amount: expected_share
                }
            );
        }

        // Fight ending retracts ScaledStatModifiers back to exact base damage.
        sim.on_behaviors_fight_ending().unwrap();
        for &b in &blues {
            assert_eq!(
                sim.actors[&b]
                    .stats
                    .attack_damage_against(UnitDomain::Ground),
                base_dmg
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn l3_detonate_target_stops_on_first_survivor_respects_domain_and_does_not_chain() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "lethal_blast".to_owned(),
                pack_rules::TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "armed",
                                "states": {"armed": {}},
                                "transitions": [{
                                    "from": "armed",
                                    "on": "on_lethal_hit",
                                    "guard": {
                                        "kind": "hit_context",
                                        "main_skill": true,
                                        "extra_skill": false,
                                        "allow_secondary": false
                                    },
                                    "actions": [{
                                        "kind": "detonate_target",
                                        "damage_base": 80,
                                        "range": 60.0,
                                        "include_allies": true,
                                        "scale_with_modifiers": false
                                    }],
                                    "to": "armed"
                                }]
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [lethal_blast]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
red:
  units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
    - {name: gunship, index: 1, position: {x: 0, y: -85}}
";
        let mut sim = build_sim(&catalog, yaml);
        let sniper_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let troopers: Vec<u64> = sim
            .actors
            .values()
            .filter(|a| a.placement.team == 1 && a.placement.type_name == "trooper")
            .map(|a| a.placement.unit_id)
            .collect();
        let flyers: Vec<u64> = sim
            .actors
            .values()
            .filter(|a| a.placement.team == 1 && a.placement.type_name == "gunship")
            .map(|a| a.placement.unit_id)
            .collect();
        assert!(troopers.len() >= 2 && !flyers.is_empty());

        // Case 1: first struck target survives -> walk stops, dead second target does NOT detonate.
        let t0 = troopers[0];
        let t1 = troopers[1];
        sim.actors.get_mut(&t1).unwrap().life = 0;
        let hit = super::DamageHit::of_skill(
            &sim.actors[&sniper_id],
            0,
            (super::FightActorRef::Unit(t0), UnitDomain::Ground),
            10,
        );
        let mut struck = super::Struck {
            targets: vec![
                super::FightActorRef::Unit(t0),
                super::FightActorRef::Unit(t1),
            ],
            ..super::Struck::default()
        };
        let mut events = Vec::new();
        sim.on_behaviors_lethal_hit(&hit, &mut struck, &mut events)
            .unwrap();
        assert_eq!(
            events.as_slice(),
            [],
            "survivor first must halt lethal walk"
        );

        // Case 2: dead ground target first -> detonates ground neighbors only (flyers untouched);
        // a second primary-struck target (`t0`) killed mid-walk by `t1`'s 80-damage detonation
        // explodes in turn, while detonation-only victims outside `struck.targets` (`t2`, `t3`)
        // do NOT chain when `allow_secondary: false` (`t4` starts at 200 HP and ends at 40 HP
        // after exactly two 80-damage blasts).
        let flyer_life_before: Vec<i64> = flyers.iter().map(|id| sim.actors[id].life).collect();
        let (t2, t3, t4) = (troopers[2], troopers[3], troopers[4]);
        sim.actors.get_mut(&t0).unwrap().life = 50;
        sim.actors.get_mut(&t2).unwrap().life = 50;
        sim.actors.get_mut(&t3).unwrap().life = 100;
        sim.actors.get_mut(&t4).unwrap().life = 200;
        let mut struck2 = super::Struck {
            targets: vec![
                super::FightActorRef::Unit(t1),
                super::FightActorRef::Unit(t0),
            ],
            ..super::Struck::default()
        };
        sim.on_behaviors_lethal_hit(&hit, &mut struck2, &mut events)
            .unwrap();
        assert!(!sim.actors[&t0].alive(), "t0 killed by t1 blast");
        assert!(!sim.actors[&t2].alive(), "t2 killed by t1 blast");
        assert!(!sim.actors[&t3].alive(), "t3 killed by t0 follow-up blast");
        assert_eq!(
            sim.actors[&t4].life, 40,
            "t4 must take exactly 2 blasts (t1 + t0) with zero chaining from t2/t3"
        );
        let t4_hits = events
            .iter()
            .filter(|ev| {
                ev.target == Some(sim.actors[&t4].object_ref())
                    && matches!(ev.payload, mechcore_mcfr::EventPayload::Damage { .. })
            })
            .count();
        assert_eq!(t4_hits, 2);
        for (id, before) in flyers.iter().zip(flyer_life_before) {
            assert_eq!(
                sim.actors[id].life, before,
                "ground detonation must not hit aerial unit {id}"
            );
        }
    }

    #[test]
    fn hit_record_tracks_ages_per_bucket_so_secondary_hit_never_refreshes_primary() {
        let mut rec = super::HitRecord::default();
        rec.record(true, false); // primary main-skill hit at t=0
        let window_q32 = 2_i64 << 32; // 2.0s = 40 ticks

        // Advance 41 ticks so the primary main-skill hit expires past 2.0s.
        for _ in 0..41 {
            let _ = rec.advance_and_prune(super::NATIVE_LOGIC_DELTA_Q32, None);
        }
        assert!(!rec.matches(true, false, false, Some(window_q32)));

        // A fresh secondary hit arrives at age 0: must satisfy `allow_secondary: true`,
        // but must NOT refresh the expired primary-only bucket (`allow_secondary: false`).
        rec.record(true, true);
        assert!(rec.matches(true, false, true, Some(window_q32)));
        assert!(!rec.matches(true, false, false, Some(window_q32)));
        assert!(!rec.matches(false, true, true, Some(window_q32)));
    }

    #[test]
    fn l3_detonate_target_uses_flat_damage_base_regardless_of_attacker_level() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "flat_blast".to_owned(),
                pack_rules::TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "armed",
                                "states": {"armed": {}},
                                "transitions": [{
                                    "from": "armed",
                                    "on": "on_lethal_hit",
                                    "actions": [{
                                        "kind": "detonate_target",
                                        "damage_base": 115,
                                        "range": 60.0,
                                        "include_allies": true,
                                        "scale_with_modifiers": false
                                    }],
                                    "to": "armed"
                                }]
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [flat_blast]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -150}, level: 6}]
red:
  units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let sniper_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let troopers: Vec<u64> = sim
            .actors
            .values()
            .filter(|a| a.placement.team == 1)
            .map(|a| a.placement.unit_id)
            .collect();
        let dead_t = troopers[0];
        let neighbor_t = troopers[1];
        sim.actors.get_mut(&dead_t).unwrap().life = 0;
        sim.actors.get_mut(&neighbor_t).unwrap().life = 500;
        let hit = super::DamageHit::of_skill(
            &sim.actors[&sniper_id],
            0,
            (super::FightActorRef::Unit(dead_t), UnitDomain::Ground),
            10,
        );
        let mut struck = super::Struck {
            targets: vec![super::FightActorRef::Unit(dead_t)],
            ..super::Struck::default()
        };
        let mut events = Vec::new();
        sim.on_behaviors_lethal_hit(&hit, &mut struck, &mut events)
            .unwrap();
        assert_eq!(
            sim.actors[&neighbor_t].life,
            500 - 115,
            "level-6 attacker must deal flat damage_base (115), not 6 * 115"
        );
    }

    #[test]
    fn travelling_unit_activates_equipment_overlays_at_s0_while_deferring_tech_behaviors() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.equipments.insert(
            "core_anchor".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "anchored",
                            "emp_policy": "explicit",
                            "states": {
                                "anchored": {
                                    "overlays": [
                                        {"type": "stat_modifiers", "max_life_rate": 1.0},
                                        {"type": "team_anchor"}
                                    ]
                                },
                                "detached": {}
                            },
                            "transitions": []
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_armor".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "charged",
                                "states": {
                                    "charged": {
                                        "overlays": [{"type": "stat_modifiers", "amplify_damage_rate": -0.8}]
                                    }
                                },
                                "transitions": []
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs: {guardian: [tech_armor]}
  units: [{name: guardian, index: 0, position: {x: -330, y: 40}, equipments: [core_anchor], travelling: true}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let base_life = sim.actors[&blue_id].rules.max_life;
        // Equipment overlay applies at S(0) while travelling; technology behavior stays inactive.
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 2);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .apply_damage_taken_rate(1000, false)
                .unwrap()
                .1,
            1000,
            "technology damage-reduction behavior must stay inactive while travelling"
        );
        // Arrival activates the deferred technology behavior without double-applying equipment overlays.
        sim.on_behaviors_unit_arrived(blue_id).unwrap();
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 2);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .apply_damage_taken_rate(1000, false)
                .unwrap()
                .1,
            200,
            "technology behavior must activate on arrival"
        );
    }
}
