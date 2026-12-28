//! Minimal L3 declarative state-machine runtime kernel (`BehaviorSystem`).
//!
//! Executes pre-compiled [`CompiledBehavior`] machines attached to units via a
//! pure sparse side-table (`BTreeMap<u64, Vec<BehaviorInstance>>`) with zero
//! fields added to `Actor` or `Placement`.
//!
//! Key guarantees:
//! - Deterministic declaration-order transition evaluation (at most one
//!   transition per hook invocation per instance, eliminating infinite loops).
//! - Automatic reversible state overlays (`RvoTeamRadius` and `StatModifiers`
//!   tagged with `OverlaySource::Behavior { unit_id, instance_index }`) applied
//!   on state entry and retracted on state exit, EMP suppression, death, or
//!   fight end.
//! - First-class EMP policies (`Suspend`, `Reset`, `Explicit`) wired via
//!   [`Simulation::set_tech_disabled`].

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::{
    BehaviorEmpPolicy, BehaviorHook, CompareOp, CompiledBehavior, CompiledBehaviorOverlay,
    CompiledGuard,
};

use crate::{
    Error, Result,
    data::{Channel, OverlaySource},
    modifier::{BoundBehavior, RuleSourceKind, evaluate_behavior_stat_overlay},
};

use super::{
    ActorMap, Simulation,
    math::{
        fpoint_equal, fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal,
        fpoint_less_than,
    },
    search::target_edge_distance_q32,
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
/// `timer_q32`, `emp_disabled`) plus lifecycle state—no arbitrary variable map.
#[derive(Debug, Clone)]
pub(in crate::fight) struct BehaviorInstance {
    source_kind: RuleSourceKind,
    #[allow(
        dead_code,
        reason = "retained for diagnostics and Phase 6+ source correlation"
    )]
    source_id: i32,
    emp_immune: bool,
    machine: CompiledBehavior,
    current_state: usize,
    counter: i32,
    timer_q32: i64,
    emp_disabled: bool,
    lifecycle: InstanceLifecycle,
}

impl BehaviorInstance {
    fn from_bound(bound: &BoundBehavior) -> Self {
        Self {
            source_kind: bound.source_kind,
            source_id: bound.source_id,
            emp_immune: bound.emp_immune,
            current_state: bound.machine.initial_state,
            machine: bound.machine.clone(),
            counter: 0,
            timer_q32: 0,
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
}

/// Sparse side-table managing per-unit L3 combat behavior state machines.
#[derive(Debug, Default)]
pub(in crate::fight) struct BehaviorSystem {
    instances: BTreeMap<u64, Vec<BehaviorInstance>>,
    /// Active `rvo_team_radius` overlay per unit: `(instance_index, radius_q32)`.
    active_rvo_radius: BTreeMap<u64, (usize, i64)>,
    /// Units whose technologies are currently EMP-disabled (ready for Phase 6).
    tech_disabled_units: BTreeSet<u64>,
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
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(list) = formation_behaviors.get(&key)
                && !list.is_empty()
            {
                let instances = list.iter().map(BehaviorInstance::from_bound).collect();
                system.instances.insert(unit_id, instances);
            }
        }
        system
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

impl Simulation {
    /// Activates initial behavior states and applies `initial` overlays for all
    /// non-travelling living units at battle entry (before `S(0)` snapshot).
    pub(in crate::fight) fn start_behaviors(&mut self) -> Result<()> {
        if self.behaviors.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<u64> = self.behaviors.instances.keys().copied().collect();
        for unit_id in unit_ids {
            if !self.actors[&unit_id].alive() || self.is_travelling(unit_id) {
                continue;
            }
            self.activate_unit_behaviors(unit_id)?;
        }
        Ok(())
    }

    /// Activates behaviors for a travelling unit once it arrives alive on the
    /// battlefield.
    pub(in crate::fight) fn on_behaviors_unit_arrived(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) || !self.actors[&unit_id].alive() {
            return Ok(());
        }
        self.activate_unit_behaviors(unit_id)
    }

    fn activate_unit_behaviors(&mut self, unit_id: u64) -> Result<()> {
        let count = self.behaviors.instances[&unit_id].len();
        let tech_disabled = self.behaviors.tech_disabled_units.contains(&unit_id);
        for idx in 0..count {
            let (should_apply, fire_emp_disabled) = {
                let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                inst.lifecycle = InstanceLifecycle::Active {
                    overlays_applied: false,
                };
                inst.emp_disabled = tech_disabled && inst.affected_by_emp();
                let paused = inst.is_paused();
                let fire_emp =
                    inst.emp_disabled && inst.machine.emp_policy == BehaviorEmpPolicy::Explicit;
                (!paused, fire_emp)
            };
            if should_apply {
                self.apply_behavior_overlays(unit_id, idx)?;
            }
            if fire_emp_disabled {
                let _ = self.dispatch_behavior_hook_for_instance(
                    unit_id,
                    idx,
                    BehaviorHook::OnEmpDisabled,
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
        if self.behaviors.is_empty() {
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
            stats_changed |= self.dispatch_behavior_hook(unit_id, BehaviorHook::OnPreStep)?;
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
        let _ = self.dispatch_behavior_hook(actor_id, BehaviorHook::OnPostMove)?;
        Ok(())
    }

    /// Stage 6 hook: evaluates `OnDeath`, deactivates all instances on
    /// `unit_id`, and retracts all active state overlays.
    pub(in crate::fight) fn on_behaviors_unit_dead(&mut self, unit_id: u64) -> Result<()> {
        if !self.behaviors.has_unit(unit_id) {
            return Ok(());
        }
        let _ = self.dispatch_behavior_hook(unit_id, BehaviorHook::OnDeath)?;
        let count = self.behaviors.instances[&unit_id].len();
        for idx in 0..count {
            self.retract_behavior_overlays(unit_id, idx)?;
            self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
                InstanceLifecycle::Inactive;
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
            let _ = self.dispatch_behavior_hook(unit_id, BehaviorHook::OnFightEnding)?;
            let count = self.behaviors.instances[&unit_id].len();
            for idx in 0..count {
                self.retract_behavior_overlays(unit_id, idx)?;
                self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
                    InstanceLifecycle::Inactive;
            }
        }
        Ok(())
    }

    /// Deterministic EMP technology-disable toggle hook (ready for Phase 6).
    ///
    /// Enforces each behavior instance's first-class [`BehaviorEmpPolicy`]:
    /// - `Suspend`: retracts overlays and pauses while disabled; restores current
    ///   state overlays when re-enabled.
    /// - `Reset`: retracts overlays, resets to `initial` (`counter = 0`,
    ///   `timer_q32 = 0`), pauses while disabled; re-applies `initial` overlays
    ///   when re-enabled.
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
                        inst.timer_q32 = 0;
                    } else {
                        self.apply_behavior_overlays(unit_id, idx)?;
                    }
                }
                BehaviorEmpPolicy::Explicit => {
                    let hook = if disabled {
                        BehaviorHook::OnEmpDisabled
                    } else {
                        BehaviorHook::OnEmpEnabled
                    };
                    let _ = self.dispatch_behavior_hook_for_instance(unit_id, idx, hook)?;
                }
            }
        }
        Ok(())
    }

    fn dispatch_behavior_hook(&mut self, unit_id: u64, hook: BehaviorHook) -> Result<bool> {
        let count = self.behaviors.instances[&unit_id].len();
        let mut stats_changed = false;
        for idx in 0..count {
            stats_changed |= self.dispatch_behavior_hook_for_instance(unit_id, idx, hook)?;
        }
        Ok(stats_changed)
    }

    /// Evaluates transitions in declaration order for `(unit_id, idx)` on `hook`,
    /// taking at most one matching transition per invocation. Returns `true` if
    /// any `StatModifiers` overlay was applied or retracted.
    fn dispatch_behavior_hook_for_instance(
        &mut self,
        unit_id: u64,
        idx: usize,
        hook: BehaviorHook,
    ) -> Result<bool> {
        let (paused, current_state, emp_disabled) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (inst.is_paused(), inst.current_state, inst.emp_disabled)
        };
        if paused {
            return Ok(false);
        }
        let target_state = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            inst.machine.transitions.iter().find_map(|tr| {
                (tr.on == hook
                    && tr.from.matches(current_state)
                    && self.eval_behavior_guard(unit_id, emp_disabled, &tr.guard))
                .then_some(tr.to)
            })
        };
        let Some(next_state) = target_state else {
            return Ok(false);
        };
        if next_state == current_state {
            return Ok(false);
        }
        self.transition_behavior_overlays(unit_id, idx, next_state)
    }

    fn eval_behavior_guard(&self, unit_id: u64, emp_disabled: bool, guard: &CompiledGuard) -> bool {
        match guard {
            CompiledGuard::Always => true,
            CompiledGuard::All(guards) => guards
                .iter()
                .all(|g| self.eval_behavior_guard(unit_id, emp_disabled, g)),
            CompiledGuard::Any(guards) => guards
                .iter()
                .any(|g| self.eval_behavior_guard(unit_id, emp_disabled, g)),
            CompiledGuard::Not(inner) => !self.eval_behavior_guard(unit_id, emp_disabled, inner),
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
            CompiledGuard::EmpDisabled => emp_disabled,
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

    /// Atomically swaps state overlays from `current_state` to `next_state`
    /// with at most one [`Actor::refresh_life_data`] call, preventing double
    /// rounding loss when `max_life` is unchanged across states.
    fn transition_behavior_overlays(
        &mut self,
        unit_id: u64,
        idx: usize,
        next_state: usize,
    ) -> Result<bool> {
        let (was_applied, old_overlays, new_overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.overlays_applied(),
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
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(*stats, source, &mut new_entries);
                }
            }
        }
        let had_old_stats = was_applied
            && old_overlays
                .iter()
                .any(|ov| matches!(ov, CompiledBehaviorOverlay::StatModifiers(_)));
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
        let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
        inst.current_state = next_state;
        inst.lifecycle = InstanceLifecycle::Active {
            overlays_applied: true,
        };
        Ok(stats_changed)
    }

    fn apply_behavior_overlays(&mut self, unit_id: u64, idx: usize) -> Result<bool> {
        let (already_applied, overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.overlays_applied(),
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
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(*stats, source, &mut entries);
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
                CompiledBehaviorOverlay::StatModifiers(_) => {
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

    use mechcore_document::{
        ModPack,
        behaviors::{
            BehaviorEffect, BehaviorEmpPolicy, BehaviorGuardSpec, BehaviorHook,
            BehaviorMachineSpec, BehaviorOverlaySpec, BehaviorStatOverlaySpec, BehaviorStateSpec,
            BehaviorTransitionSpec, CompareOp, TransitionFrom,
        },
        pack_rules,
    };
    use mechcore_mcfr::Recording;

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
                },
            );
        }
        let mut transitions = vec![BehaviorTransitionSpec {
            from: TransitionFrom::Single("idle".to_owned()),
            on: BehaviorHook::OnPreStep,
            guard: Some(BehaviorGuardSpec::HasLockTarget {}),
            to: "active".to_owned(),
        }];
        if policy == BehaviorEmpPolicy::Explicit {
            transitions.push(BehaviorTransitionSpec {
                from: TransitionFrom::Single("*".to_owned()),
                on: BehaviorHook::OnEmpDisabled,
                guard: Some(BehaviorGuardSpec::EmpDisabled {}),
                to: "emp_fallback".to_owned(),
            });
            transitions.push(BehaviorTransitionSpec {
                from: TransitionFrom::Single("emp_fallback".to_owned()),
                on: BehaviorHook::OnEmpEnabled,
                guard: None,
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
                        },
                    )]),
                    transitions: vec![BehaviorTransitionSpec {
                        from: TransitionFrom::Single("spread".to_owned()),
                        on: BehaviorHook::OnPostMove,
                        guard: Some(BehaviorGuardSpec::LockTargetEdgeDistance {
                            op: CompareOp::Lt,
                            value: 0.0,
                        }),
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
                                    },
                                ),
                            ]),
                            transitions: vec![BehaviorTransitionSpec {
                                from: TransitionFrom::Single("idle".to_owned()),
                                on: BehaviorHook::OnPreStep,
                                guard: Some(BehaviorGuardSpec::Always {}),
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
        let dist_guard = mechcore_document::CompiledGuard::LockTargetEdgeDistance {
            op: CompareOp::Ge,
            value_q32: 0,
        };
        sim.actors.get_mut(&red_id).unwrap().life = 0;
        assert!(sim.eval_behavior_guard(
            blue_id,
            false,
            &mechcore_document::CompiledGuard::HasLockTarget
        ));
        assert!(sim.eval_behavior_guard(blue_id, false, &dist_guard));

        sim.actors
            .get_mut(&blue_id)
            .unwrap()
            .skills
            .main
            .drop_lock();
        assert!(!sim.eval_behavior_guard(
            blue_id,
            false,
            &mechcore_document::CompiledGuard::HasLockTarget
        ));
        assert!(!sim.eval_behavior_guard(blue_id, false, &dist_guard));
    }
}
