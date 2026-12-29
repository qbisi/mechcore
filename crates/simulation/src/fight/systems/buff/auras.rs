//! Declarative `BuffTrigger` dispatch (`on_hit`, `on_be_hit`,
//! `on_battle_start`, `periodic`) and movement-distance tracking for
//! [`BuffState`].

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{Event, ObjectKind, ObjectRef, Visibility};
use mechcore_modpack::pack_rules::{BuffTargetScope, BuffTriggerKind};

use crate::{
    Result,
    fight::math::{
        fpoint_less_or_equal, native_q32_magnitude, native_q32_magnitude_3d, seconds_q32_to_steps,
        space_to_q32,
    },
    modifier::{BoundBuffTrigger, CompiledBuffStackCondition},
};

use super::{Actor, FightActorRef, PendingUnitBuff, PeriodicSourcePhase, Simulation};

/// Number of `Tracking` ticks before a continuous periodic aura first applies
/// (1 tick in `Starting` + 8 ticks counting `frame` `1..=8` => tick 9).
const CONTINUOUS_AURA_WARMUP_FRAMES: u32 = 8;

pub(super) fn initial_periodic_phase(trigger: &BoundBuffTrigger) -> PeriodicSourcePhase {
    match trigger.trigger {
        BuffTriggerKind::OnBattleStart => PeriodicSourcePhase::Delay {
            elapsed_steps: 0,
            repeats: false,
        },
        BuffTriggerKind::Periodic => {
            if trigger.continuous {
                PeriodicSourcePhase::Starting
            } else {
                PeriodicSourcePhase::Delay {
                    elapsed_steps: 0,
                    repeats: true,
                }
            }
        }
        BuffTriggerKind::OnHit | BuffTriggerKind::OnBeHit | BuffTriggerKind::OnDamaged => {
            PeriodicSourcePhase::Done
        }
    }
}

impl Simulation {
    /// Orders battle-start periodic buff sources in deterministic unit update
    /// order right before `S(0)`.
    pub(in crate::fight) fn sort_periodic_buff_sources(&mut self) {
        if self.buffs.periodic_sources.len() <= 1 {
            return;
        }
        let unit_rank: BTreeMap<u64, usize> = self
            .units_in_update_order()
            .into_iter()
            .enumerate()
            .map(|(rank, id)| (id, rank))
            .collect();
        self.buffs.periodic_sources.sort_by_key(|src| {
            (
                unit_rank
                    .get(&src.owner_unit_id)
                    .copied()
                    .unwrap_or(usize::MAX),
                src.owner_unit_id,
                src.trigger.source_id,
                src.trigger.declaration_index,
            )
        });
    }

    /// Dispatches `on_hit` buff triggers owned by `attacker_id` onto `targets`,
    /// and spawns any hit-center buff terrain once per primary hit.
    pub(in crate::fight) fn dispatch_on_hit_buff_triggers(
        &mut self,
        attacker_id: u64,
        source_team: u32,
        targets: &[FightActorRef],
        center_q32: (i64, i64),
        is_primary: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.hit_triggers.is_empty() {
            return Ok(());
        }
        let Some(triggers) = self.buffs.hit_triggers.get(&attacker_id).cloned() else {
            return Ok(());
        };
        let tech_disabled = self.is_tech_disabled(attacker_id);
        let source_ref = ObjectRef::new(ObjectKind::Unit, attacker_id);
        for trigger in triggers {
            if trigger.affected_by_emp() && tech_disabled {
                continue;
            }
            for &target in targets {
                let FightActorRef::Unit(target_id) = target else {
                    continue;
                };
                if !self.unit_matches_buff_filter(target_id, trigger.filter.as_ref()) {
                    continue;
                }
                self.try_apply_compiled_buff(
                    target_id,
                    Some(source_ref),
                    source_team,
                    &trigger.buff,
                    trigger.probability_q32,
                    events,
                )?;
            }
            if is_primary && let Some(terrain) = &trigger.spawn_terrain {
                self.spawn_buff_terrain(
                    source_ref,
                    source_team,
                    terrain.kind,
                    center_q32,
                    terrain.radius_q32,
                    terrain.life_time_q32,
                    terrain.buff.clone(),
                )?;
            }
        }
        Ok(())
    }

    /// Dispatches `on_be_hit` buff triggers owned by `defender_id` back onto
    /// `attacker_id` (immediately or queued onto `attacker_id`'s pending buff
    /// queue when `trigger.queued == true`).
    pub(in crate::fight) fn dispatch_on_be_hit_buff_triggers(
        &mut self,
        defender_id: u64,
        attacker_id: u64,
        can_disable_tech: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.be_hit_triggers.is_empty() || self.is_travelling(defender_id) {
            return Ok(());
        }
        // Non-invincible targets struck by a technology-disabling hit are
        // pre-marked before hit dispatch, suppressing reactive `on_be_hit` triggers.
        if can_disable_tech && !self.unit_is_invincible(defender_id) {
            return Ok(());
        }
        let Some(triggers) = self.buffs.be_hit_triggers.get(&defender_id).cloned() else {
            return Ok(());
        };
        if !self.actors.get(&attacker_id).is_some_and(Actor::alive) {
            return Ok(());
        }
        let defender_team = self.actors[&defender_id].placement.team;
        let tech_disabled = self.is_tech_disabled(defender_id);
        let source_ref = ObjectRef::new(ObjectKind::Unit, defender_id);
        for trigger in triggers {
            if trigger.affected_by_emp() && tech_disabled {
                continue;
            }
            if !self.unit_matches_buff_filter(attacker_id, trigger.filter.as_ref()) {
                continue;
            }
            if trigger.queued {
                self.buffs
                    .pending_unit_buffs
                    .entry(attacker_id)
                    .or_default()
                    .push(PendingUnitBuff {
                        source: Some(source_ref),
                        source_team: defender_team,
                        buff: trigger.buff,
                        probability_q32: trigger.probability_q32,
                    });
            } else {
                self.try_apply_compiled_buff(
                    attacker_id,
                    Some(source_ref),
                    defender_team,
                    &trigger.buff,
                    trigger.probability_q32,
                    events,
                )?;
            }
        }
        Ok(())
    }

    /// Dispatches `on_damaged` self-buff triggers owned by `unit_id` after HP
    /// deduction (skipped while travelling or when technologies are disabled).
    pub(in crate::fight) fn dispatch_on_damaged_buff_triggers(
        &mut self,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.damaged_triggers.is_empty() || self.is_travelling(unit_id) {
            return Ok(());
        }
        let Some(triggers) = self.buffs.damaged_triggers.get(&unit_id).cloned() else {
            return Ok(());
        };
        let Some(owner_team) = self
            .actors
            .get(&unit_id)
            .filter(|a| a.alive())
            .map(|a| a.placement.team)
        else {
            return Ok(());
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        let source_ref = ObjectRef::new(ObjectKind::Unit, unit_id);
        for trigger in triggers {
            if trigger.affected_by_emp() && tech_disabled {
                continue;
            }
            if !self.unit_matches_buff_filter(unit_id, trigger.filter.as_ref()) {
                continue;
            }
            self.try_apply_compiled_buff(
                unit_id,
                Some(source_ref),
                owner_team,
                &trigger.buff,
                trigger.probability_q32,
                events,
            )?;
        }
        Ok(())
    }

    /// Pre-unit tick update for all battle-start and periodic aura buff sources.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn step_periodic_buff_sources(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.periodic_sources.is_empty() {
            return Ok(());
        }
        let count = self.buffs.periodic_sources.len();
        for idx in 0..count {
            let (owner_id, enabled) = {
                let src = &self.buffs.periodic_sources[idx];
                (src.owner_unit_id, src.enabled)
            };
            if !enabled || !self.actors.get(&owner_id).is_some_and(Actor::alive) {
                continue;
            }
            let action = {
                let src = &mut self.buffs.periodic_sources[idx];
                match &mut src.phase {
                    PeriodicSourcePhase::WaitingArrival | PeriodicSourcePhase::Done => None,
                    PeriodicSourcePhase::Delay {
                        elapsed_steps,
                        repeats,
                    } => {
                        *elapsed_steps = elapsed_steps.saturating_add(1);
                        let delay_steps =
                            u32::try_from(seconds_q32_to_steps(src.trigger.delay_q32))
                                .unwrap_or(u32::MAX);
                        if *elapsed_steps >= delay_steps {
                            if *repeats {
                                let rem = elapsed_steps.saturating_sub(delay_steps);
                                src.phase = PeriodicSourcePhase::Repeat { elapsed_steps: rem };
                            } else {
                                src.phase = PeriodicSourcePhase::Done;
                            }
                            Some(false)
                        } else {
                            None
                        }
                    }
                    PeriodicSourcePhase::Repeat { elapsed_steps } => {
                        *elapsed_steps = elapsed_steps.saturating_add(1);
                        let interval_steps =
                            u32::try_from(seconds_q32_to_steps(src.trigger.interval_q32))
                                .unwrap_or(u32::MAX);
                        if *elapsed_steps >= interval_steps {
                            *elapsed_steps = elapsed_steps.saturating_sub(interval_steps);
                            Some(false)
                        } else {
                            None
                        }
                    }
                    PeriodicSourcePhase::Starting => {
                        src.phase = PeriodicSourcePhase::Tracking {
                            frame: 0,
                            members: Vec::new(),
                        };
                        None
                    }
                    PeriodicSourcePhase::Tracking { frame, .. } => {
                        *frame = frame.saturating_add(1);
                        if *frame >= CONTINUOUS_AURA_WARMUP_FRAMES {
                            Some(true)
                        } else {
                            None
                        }
                    }
                }
            };
            let Some(is_tracking) = action else {
                continue;
            };
            let trigger = self.buffs.periodic_sources[idx].trigger.clone();
            let owner_team = self.actors[&owner_id].placement.team;
            let source_ref = ObjectRef::new(ObjectKind::Unit, owner_id);
            let candidates = self.collect_periodic_buff_targets(owner_id, owner_team, &trigger);
            let targets = if is_tracking {
                let PeriodicSourcePhase::Tracking { members, .. } =
                    &mut self.buffs.periodic_sources[idx].phase
                else {
                    unreachable!("tracking action requires tracking phase");
                };
                let candidate_set: BTreeSet<u64> = candidates.iter().copied().collect();
                members.retain(|uid| candidate_set.contains(uid));
                for uid in candidates {
                    if !members.contains(&uid) {
                        members.push(uid);
                    }
                }
                members.clone()
            } else {
                candidates
            };
            for target_id in targets {
                self.try_apply_compiled_buff(
                    target_id,
                    Some(source_ref),
                    owner_team,
                    &trigger.buff,
                    trigger.probability_q32,
                    events,
                )?;
            }
        }
        Ok(())
    }

    fn collect_periodic_buff_targets(
        &self,
        owner_id: u64,
        owner_team: u32,
        trigger: &BoundBuffTrigger,
    ) -> Vec<u64> {
        if trigger.target == BuffTargetScope::SelfUnit {
            return if self.unit_matches_buff_filter(owner_id, trigger.filter.as_ref()) {
                vec![owner_id]
            } else {
                Vec::new()
            };
        }
        let Some(range_q32) = trigger.range_q32 else {
            return Vec::new();
        };
        let owner = &self.actors[&owner_id];
        let (ox, oz) = (owner.x_q32, owner.z_q32);
        let target_team = match trigger.target {
            BuffTargetScope::OtherAllies | BuffTargetScope::AlliesAndSelf => owner_team,
            BuffTargetScope::Enemies => owner_team ^ 1,
            BuffTargetScope::SelfUnit => unreachable!(),
        };
        // Iterate target team's actors in deterministic target-search order
        // (matching `actors_in_range`: excludes `Visibility::Hide` only, not
        // `Visibility::Stealth`, and applies no arbitrary spatial-box clip).
        let mut out = Vec::new();
        let search_order = self.target_search_order();
        if let Some(candidates) = search_order.get(&target_team) {
            for &candidate in candidates {
                let FightActorRef::Unit(uid) = candidate else {
                    continue;
                };
                if trigger.target == BuffTargetScope::OtherAllies && uid == owner_id {
                    continue;
                }
                let Some(actor) = self.actors.get(&uid) else {
                    continue;
                };
                if !actor.alive()
                    || actor.placement.team != target_team
                    || actor.visibility == Visibility::Hide
                {
                    continue;
                }
                if !self.unit_matches_buff_filter(uid, trigger.filter.as_ref()) {
                    continue;
                }
                let mut dist = native_q32_magnitude(
                    actor.x_q32.saturating_sub(ox),
                    actor.z_q32.saturating_sub(oz),
                );
                if trigger.include_target_radius {
                    dist = dist
                        .saturating_sub(space_to_q32(actor.rules.collision_radius()))
                        .max(0);
                }
                if fpoint_less_or_equal(dist, range_q32) && !out.contains(&uid) {
                    out.push(uid);
                }
            }
        }
        out
    }

    pub(in crate::fight) fn unit_matches_buff_filter(
        &self,
        unit_id: u64,
        filter: Option<&mechcore_modpack::pack_rules::UnitFilter>,
    ) -> bool {
        let Some(filter) = filter else {
            return true;
        };
        if filter.is_empty() {
            return true;
        }
        let Some(actor) = self.actors.get(&unit_id) else {
            return false;
        };
        let mut category = actor.rules.category();
        category.ground = actor.domain == crate::rules::UnitDomain::Ground;
        filter.matches(&category)
    }

    /// Registers buff triggers, immunities, and EMP tech sources for a
    /// mid-battle joining summoned unit, activating periodic/battle-start
    /// sources immediately.
    pub(in crate::fight) fn join_buff_unit(
        &mut self,
        unit_id: u64,
        triggers: Vec<BoundBuffTrigger>,
        immunities: Vec<crate::modifier::BoundBuffImmunity>,
        emp_tech_sources: Vec<crate::modifier::EmpTechSource>,
    ) {
        if !emp_tech_sources.is_empty() {
            self.buffs
                .emp_tech_sources
                .insert(unit_id, emp_tech_sources);
        }
        if !immunities.is_empty() {
            self.buffs.immunities.insert(unit_id, immunities);
        }
        if triggers.is_empty() {
            return;
        }
        let original_team = self.actors[&unit_id].original_team;
        let tech_disabled = self.is_tech_disabled(unit_id);
        for trigger in triggers {
            match trigger.trigger {
                BuffTriggerKind::OnHit => {
                    self.buffs
                        .hit_triggers
                        .entry(unit_id)
                        .or_default()
                        .push(trigger);
                }
                BuffTriggerKind::OnBeHit => {
                    self.buffs
                        .be_hit_triggers
                        .entry(unit_id)
                        .or_default()
                        .push(trigger);
                }
                BuffTriggerKind::OnDamaged => {
                    self.buffs
                        .damaged_triggers
                        .entry(unit_id)
                        .or_default()
                        .push(trigger);
                }
                BuffTriggerKind::OnBattleStart | BuffTriggerKind::Periodic => {
                    let phase = initial_periodic_phase(&trigger);
                    let enabled = !trigger.affected_by_emp() || !tech_disabled;
                    self.buffs.periodic_sources.push(super::PeriodicBuffSource {
                        owner_unit_id: unit_id,
                        original_team,
                        enabled,
                        trigger,
                        phase,
                    });
                }
            }
        }
    }

    /// Re-activates periodic/battle-start buff sources when a unit revives.
    pub(in crate::fight) fn on_buff_sources_unit_reborn(&mut self, unit_id: u64) {
        if self.buffs.periodic_sources.is_empty() {
            return;
        }
        let tech_disabled = self.is_tech_disabled(unit_id);
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id != unit_id {
                continue;
            }
            src.phase = initial_periodic_phase(&src.trigger);
            src.enabled = !src.trigger.affected_by_emp() || !tech_disabled;
        }
    }

    /// Activates periodic/battle-start buff sources for an arriving flank
    /// traveller (only if still on its original team).
    pub(in crate::fight) fn on_buff_sources_unit_arrived(&mut self, unit_id: u64) {
        if self.buffs.periodic_sources.is_empty() {
            return;
        }
        let Some(team) = self
            .actors
            .get(&unit_id)
            .filter(|a| a.alive())
            .map(|a| a.placement.team)
        else {
            return;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id != unit_id
                || !matches!(src.phase, PeriodicSourcePhase::WaitingArrival)
            {
                continue;
            }
            if team != src.original_team {
                src.phase = PeriodicSourcePhase::Done;
                src.enabled = false;
                continue;
            }
            src.phase = initial_periodic_phase(&src.trigger);
            src.enabled = !src.trigger.affected_by_emp() || !tech_disabled;
        }
    }

    /// Disables periodic buff sources owned by `unit_id` and drops pending
    /// queued buffs targeting it on death.
    pub(in crate::fight) fn on_buff_unit_dead(&mut self, unit_id: u64) {
        self.buffs.pending_unit_buffs.remove(&unit_id);
        self.buffs.move_trackers.remove(&unit_id);
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id == unit_id {
                src.enabled = false;
                src.phase = PeriodicSourcePhase::Done;
            }
        }
    }

    /// Toggles EMP-affected periodic buff sources owned by `unit_id`.
    pub(super) fn on_periodic_buff_sources_tech_disabled(&mut self, unit_id: u64, disabled: bool) {
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id != unit_id
                || !src.trigger.affected_by_emp()
                || matches!(
                    src.phase,
                    PeriodicSourcePhase::WaitingArrival | PeriodicSourcePhase::Done
                )
            {
                continue;
            }
            if disabled {
                src.enabled = false;
            } else {
                if !src.enabled {
                    match &mut src.phase {
                        PeriodicSourcePhase::Delay { elapsed_steps, .. }
                        | PeriodicSourcePhase::Repeat { elapsed_steps } => {
                            *elapsed_steps = 0;
                        }
                        _ => {}
                    }
                }
                src.enabled = true;
            }
        }
    }

    /// Removes `actor_id`'s movement-distance tracker once it no longer holds
    /// any active `distance_moved` stacking buff.
    pub(super) fn prune_move_tracker_if_unused(&mut self, actor_id: u64) {
        if !self.buffs.move_trackers.contains_key(&actor_id) {
            return;
        }
        let still_needed = self.actors.get(&actor_id).is_some_and(|actor| {
            actor.buffs.iter().any(|b| {
                matches!(
                    b.stacking,
                    Some(st)
                        if matches!(
                            st.condition,
                            CompiledBuffStackCondition::DistanceMoved { .. }
                        )
                )
            })
        });
        if !still_needed {
            self.buffs.move_trackers.remove(&actor_id);
        }
    }

    /// Accumulates 2D displacement for units carrying a `distance_moved`
    /// stacking buff on each movement update preceding an RVO solve.
    pub(in crate::fight) fn record_unit_moved_distance(&mut self, actor_id: u64) {
        if self.buffs.move_trackers.is_empty() {
            return;
        }
        let tech_disabled = self.is_tech_disabled(actor_id);
        let Some(actor) = self.actors.get(&actor_id).filter(|a| a.alive()) else {
            return;
        };
        let active_distance_buff = actor.buffs.iter().any(|b| {
            matches!(
                b.stacking,
                Some(st)
                    if matches!(
                        st.condition,
                        CompiledBuffStackCondition::DistanceMoved { .. }
                    )
            ) && (!b.clear_on_emp || !tech_disabled)
        });
        let cur = (actor.x_q32, actor.z_q32);
        let Some(tracker) = self.buffs.move_trackers.get_mut(&actor_id) else {
            return;
        };
        if active_distance_buff && let Some(prev) = tracker.prev_pos {
            let dx = cur.0.saturating_sub(prev.0);
            let dz = cur.1.saturating_sub(prev.1);
            if dx != 0 || dz != 0 {
                let step_dist = native_q32_magnitude_3d(dx, 0, dz);
                if step_dist > 0 {
                    tracker.moved_q32 = tracker.moved_q32.saturating_add(step_dist);
                }
            }
        }
        tracker.prev_pos = Some(cur);
    }
}
