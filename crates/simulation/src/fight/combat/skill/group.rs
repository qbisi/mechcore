//! Multi-weapon skill groups (`Each`, `Fusillade`, `Standalone`, and
//! `Alternating`), sibling yielding, arc-clamped turret rotation, and per-slot
//! blow execution.

use super::*;
use crate::fight::search::{Scoring, TargetScorer, target_edge_distance_q32};
use crate::rules::AttackTargets;

/// Returns whether an idle sibling slot may start attacking: standalone slots
/// start independently, fusillade slots start while slot 0 prepares or attacks,
/// and standard groups start while any slot is attacking.
fn may_start_group_slot(fusillade: bool, skill: &Skill) -> bool {
    if skill.standalone() {
        return true;
    }
    if fusillade {
        matches!(
            skill.phase(),
            FightSkillPhase::Prepare { .. } | FightSkillPhase::Attack
        )
    } else {
        skill.phase() == FightSkillPhase::Attack
            || skill
                .siblings()
                .iter()
                .any(|slot| matches!(slot.state, SkillState::Attack(_)))
    }
}

impl Simulation {
    /// Refreshes a sibling slot's obstructing-wall target.
    pub(in crate::fight) fn refresh_group_walls(&mut self, skill_ref: SkillRef, slot: usize) {
        let lock = self.skill(skill_ref).sibling(slot).lock_target;
        let lock_shield = lock.and_then(|lock| {
            self.blocking_shield_for_skill(skill_ref, Some(slot), lock)
                .map(|shield_id| (shield_id, lock))
        });
        let found = lock.and_then(|lock| {
            let aimed_pos = if let Some((shield_id, _)) = lock_shield {
                let s = self.shields.get(shield_id)?;
                (s.x_q32, s.z_q32)
            } else {
                let aimed = self.fight_actor(lock)?;
                (aimed.x_q32, aimed.z_q32)
            };
            self.wall_in_the_way_at(skill_ref, Some(slot), aimed_pos)
                .map(|building| (building, lock))
        });
        let (wall, shield) = if let Some((wall_id, lock)) = found {
            if let Some(wall_shield) = self.blocking_shield_for_skill(
                skill_ref,
                Some(slot),
                FightActorRef::Building(wall_id),
            ) {
                (None, Some((wall_shield, lock)))
            } else {
                (Some((wall_id, lock)), None)
            }
        } else {
            (None, lock_shield)
        };
        let replace_lock =
            self.skill(skill_ref).standalone() && self.skill_owner_mech_search_enabled(skill_ref);
        let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
        sibling.in_the_way = wall;
        sibling.shield_target = shield;
        if replace_lock && let Some((wall, _)) = wall {
            sibling.lock_target = Some(FightActorRef::Building(wall));
            sibling.attack_target_left = None;
        }
    }

    /// Checks whether an attacking sibling slot should yield a target shared
    /// with another slot in its group so it returns to idle and acquires a
    /// distinct target on the next tick.
    pub(in crate::fight) fn sibling_yields(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let skill = self.skill(skill_ref);
        let Some(locks) = skill.slot_locks().into_iter().collect::<Option<Vec<_>>>() else {
            return Ok(false);
        };
        let mut holders: Vec<(FightActorRef, Vec<usize>)> = Vec::new();
        for (index, &lock) in locks.iter().enumerate() {
            match holders.iter_mut().find(|(held, _)| *held == lock) {
                Some((_, skills)) => skills.push(index),
                None => holders.push((lock, vec![index])),
            }
        }
        if holders.len() == locks.len()
            || holders
                .iter()
                .any(|(held, skills)| *held == locks[slot] && skills.len() == 1)
        {
            return Ok(false);
        }
        let others = holders
            .iter()
            .filter(|(_, skills)| skills.len() >= 2)
            .flat_map(|(_, skills)| skills.iter().copied())
            .filter(|&other| other != slot && (other != 0 || skill_ref.slot != SkillSlot::Main))
            .collect::<Vec<_>>();
        let own = skill.group_skill(slot).started_attack_count();
        let blows = |other: usize| skill.group_skill(other).started_attack_count();
        if others.iter().any(|&other| blows(other) <= own)
            || skill.group_skill(slot).search_target_time > 0
        {
            return Ok(false);
        }
        let found = self.select_group_lock_replacement(skill_ref, slot, order)?;
        self.skill_mut(skill_ref)
            .group_skill_mut(slot)
            .search_target_time = SEARCH_TARGET_RESET_TICKS;
        Ok(found.is_some_and(|found| holders.iter().all(|(held, _)| *held != found)))
    }

    /// Updates all sibling slots of a grouped skill after slot 0.
    pub(in crate::fight) fn update_group_slots(
        &mut self,
        main: SkillRef,
        step: u64,
        core_entered_attack: bool,
        body_rotation_q32: i64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.ending.stop_step.is_some() {
            for sibling in self.skill_mut(main).siblings_mut() {
                if sibling.lock_target.is_some() {
                    sibling.drop_lock();
                    sibling.attack_target_left = None;
                    sibling.enter(SkillState::Idle { ready_step: None });
                    sibling.performer.stop();
                }
            }
            return Ok(());
        }
        let prepare_steps = native_time_units_to_steps(self.skill_rules(main).prepare_time_units());
        let fusillade = self.skill(main).fusillade();
        let cooling_steps = native_time_units_to_steps(self.skill_rules(main).cooling_time_units());
        let core_blew = self
            .skill(main)
            .group
            .as_ref()
            .is_some_and(|group| group.core_blow_step == Some(step));
        if fusillade && core_entered_attack {
            self.skill_mut(main).align_slots_to_core(true);
        }
        for slot in 1..self.skill(main).group_size() {
            self.update_group_slot(
                main,
                slot,
                step,
                (prepare_steps, cooling_steps, fusillade, core_blew),
                body_rotation_q32,
                target_search_order,
                events,
            )?;
        }
        if fusillade && core_blew {
            self.skill_mut(main).align_slots_to_core(false);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn update_group_slot(
        &mut self,
        main: SkillRef,
        slot: usize,
        step: u64,
        (prepare_steps, cooling_steps, fusillade, core_blew): (u64, u64, bool, bool),
        body_rotation_q32: i64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let performed_before = self.skill(main).sibling(slot).perform_count;
        let backswing_just_finished = self
            .skill(main)
            .sibling(slot)
            .backswing_finish_step()
            .is_some_and(|finish_step| finish_step < step);
        if backswing_just_finished {
            self.skill_mut(main)
                .sibling_mut(slot)
                .set_backswing_finish_step(None);
        }
        self.skill_mut(main).sibling_mut(slot).attack_time_step =
            i64::try_from(step).unwrap_or(i64::MAX);
        let before = self.skill(main).sibling(slot).lock_target;
        let state = self.skill(main).sibling(slot).state;
        match state {
            SkillState::Idle { .. } => {
                if !self.skill(main).sibling(slot).disabled
                    && may_start_group_slot(fusillade, self.skill(main))
                {
                    self.start_group_slot(main, slot, step, prepare_steps, target_search_order)?;
                }
            }
            SkillState::Prepare { finish_step } => {
                if !self.check_attackable_slot(main, Some(slot), false, target_search_order)? {
                    self.idle_group_slot(main, slot);
                } else if step >= finish_step {
                    let sibling = self.skill_mut(main).sibling_mut(slot);
                    sibling.enter(SkillState::Attack(Blow::Waiting));
                    sibling.next_attack_step = sibling.next_attack_step.max(step.saturating_add(1));
                }
            }
            SkillState::Attack(_)
                if self.group_slot_burst_lost_target(main, slot, step, events)? => {}
            SkillState::Attack(blow) => {
                if self.between_blows(main, Some(slot), step)
                    && !self.attack_state_check_attackable(main, Some(slot), target_search_order)?
                {
                    self.finish_group_slot(main, slot, step, cooling_steps);
                } else if let Blow::Before(pending) = blow {
                    if step >= pending.step {
                        let _ = self.release_member(main, slot, events)?;
                    }
                } else if matches!(blow, Blow::Waiting)
                    && self.skill(main).sibling(slot).performer.done()
                    && (!fusillade || core_blew)
                    && step >= self.skill(main).sibling(slot).next_attack_step
                    && let Some(target) = self.skill(main).group_attack_target(slot)
                {
                    self.start_group_slot_blow(main, slot, target, step, events)?;
                }
                if let SkillState::Attack(_) = self.skill(main).sibling(slot).state {
                    self.perform_projectile_burst(main, slot, step, events)?;
                    self.finish_member_attacking(main, slot);
                }
                if let SkillState::Attack(_) = self.skill(main).sibling(slot).state {
                    let sibling = self.skill_mut(main).sibling_mut(slot);
                    sibling.refresh_search_target_time();
                }
            }
            SkillState::Cooling { started, .. } => {
                if step >= started.saturating_add(cooling_steps) {
                    self.skill_mut(main)
                        .sibling_mut(slot)
                        .enter(SkillState::Idle { ready_step: None });
                }
            }
            SkillState::Reloading | SkillState::Lock => {}
        }
        self.notify_slot_cycle_completed(main, slot, performed_before, events)?;
        self.settle_group_slot(main, slot, before, step, body_rotation_q32);
        Ok(())
    }

    /// Handles a sibling burst whose target died mid-burst.
    fn group_slot_burst_lost_target(
        &mut self,
        main: SkillRef,
        slot: usize,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let sibling = self.skill(main).sibling(slot);
        let lost = sibling.performer.burst_active()
            && sibling
                .attack_target()
                .is_some_and(|target| !self.fight_actor_is_alive(target));
        if !lost {
            return Ok(false);
        }
        let team = self
            .skill_attacker(main)
            .expect("skill owner identity is stable")
            .team;
        if !self.enemy_left(team) {
            self.skill_mut(main).sibling_mut(slot).performer.stop();
            return Ok(true);
        }
        self.perform_projectile_burst(main, slot, step, events)?;
        self.finish_member_attacking(main, slot);
        Ok(true)
    }

    /// Propagates lock changes to the unit and syncs body-fixed weapon rotations.
    fn settle_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        before: Option<FightActorRef>,
        step: u64,
        body_rotation_q32: i64,
    ) {
        let fixed_to_body = self.skill_rules(skill_ref).weapons.fixed_to_body;
        let stopping = self.ending.stop_step == Some(step);
        let is_main_group =
            skill_ref.slot == SkillSlot::Main && self.skill(skill_ref).joined(slot).is_none();
        let skill = self.skill_mut(skill_ref);
        let after = skill.sibling(slot).lock_target;
        if is_main_group && after != before {
            skill.set_mech_lock(after);
        }
        if fixed_to_body
            && after.is_some()
            && !stopping
            && let Some(group) = &mut skill.group
        {
            group.sibling_weapon_rotations_q32[slot - 1] = body_rotation_q32;
        }
    }

    /// Ends a sibling slot's attack after its attackable check fails.
    fn finish_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        step: u64,
        cooling_steps: u64,
    ) {
        let is_main_group =
            skill_ref.slot == SkillSlot::Main && self.skill(skill_ref).joined(slot).is_none();
        let sibling = self.skill(skill_ref).group_skill(slot);
        let held_lock = sibling.lock_target.is_some();
        let candidate = if sibling.active_shield_target().is_some() {
            None
        } else {
            sibling
                .checked_attack_target()
                .or(sibling.attack_target_left)
        };
        self.idle_group_slot(skill_ref, slot);
        if held_lock && is_main_group {
            self.skill_mut(skill_ref).set_mech_lock(None);
        }
        if cooling_steps > 0 {
            self.skill_mut(skill_ref)
                .sibling_mut(slot)
                .enter(SkillState::Cooling {
                    started: step,
                    candidate,
                });
        }
    }

    /// Runs an idle sibling slot's lock search and attack-start check.
    fn start_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        step: u64,
        prepare_steps: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let held_alive = self
            .skill(skill_ref)
            .sibling(slot)
            .lock_target
            .is_some_and(|lock| self.fight_actor_is_alive(lock));
        let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
        if held_alive && sibling.search_target_time > 0 {
            sibling.refresh_search_target_time();
        } else {
            let selected =
                self.select_group_lock_replacement(skill_ref, slot, target_search_order)?;
            let idle = selected.is_none();
            let selected = if idle {
                self.select_alive_target(skill_ref, Some(slot))?
            } else {
                selected
            };
            let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
            sibling.idle = idle;
            sibling.lock_target = selected;
            sibling.attack_target_left = None;
            sibling.search_target_time = SEARCH_TARGET_RESET_TICKS;
            self.hand_standalone_motion(skill_ref, slot);
        }
        if self.skill(skill_ref).sibling(slot).idle {
            return Ok(());
        }
        self.refresh_group_walls(skill_ref, slot);
        self.try_start_group_slot(skill_ref, slot, step, prepare_steps);
        Ok(())
    }

    fn try_start_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        step: u64,
        prepare_steps: u64,
    ) {
        if skill_ref.slot == SkillSlot::Main
            && let FightActorRef::Unit(actor_id) = skill_ref.owner
            && self.actors[&actor_id].movement_suppresses_main_attack_start()
        {
            return;
        }
        if let Some(target) = self.skill(skill_ref).group_attack_target(slot)
            && self.slot_target_in_attack_area(skill_ref, Some(slot), target)
        {
            let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
            sibling.search_target_time = SEARCH_TARGET_RESET_TICKS;
            let state = if prepare_steps == 0 {
                sibling.next_attack_step = sibling.next_attack_step.max(step.saturating_add(1));
                SkillState::Attack(Blow::Waiting)
            } else {
                SkillState::Prepare {
                    finish_step: step.saturating_add(prepare_steps),
                }
            };
            sibling.enter(state);
        }
    }

    /// Starts idle standalone sibling weapons alongside slot 0 when motion attacks.
    pub(in crate::fight) fn start_standalone_slots(&mut self, actor_id: u64, step: u64) {
        if !self.actors[&actor_id].skills.main.standalone() {
            return;
        }
        let prepare_steps =
            native_time_units_to_steps(self.actors[&actor_id].rules.attack.prepare_time_units());
        for slot in 1..self.actors[&actor_id].skills.main.group_size() {
            if matches!(
                self.actors[&actor_id].skills.main.sibling(slot).state,
                SkillState::Idle { .. }
            ) {
                self.try_start_group_slot(
                    SkillRef::main(FightActorRef::Unit(actor_id)),
                    slot,
                    step,
                    prepare_steps,
                );
            }
        }
    }

    /// Resets a sibling slot to idle while preserving its interval clock,
    /// disabled state, and beam binding.
    fn idle_group_slot(&mut self, skill_ref: SkillRef, slot: usize) {
        let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
        *sibling = Skill {
            disabled: sibling.disabled,
            next_attack_step: sibling.next_attack_step,
            current_attack_interval: sibling.current_attack_interval,
            attack_time_anchor: sibling.attack_time_anchor,
            attack_time_step: sibling.attack_time_step,
            beam: sibling.beam,
            ..Skill::sibling_entering(sibling.kind)
        };
    }

    /// Executes slot 0's blow for a grouped skill once its interval elapses.
    pub(in crate::fight) fn perform_group_blows(
        &mut self,
        actor_id: u64,
        step: u64,
        entered_attack: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let group_core_target = {
            let actor = &self.actors[&actor_id];
            (actor.skills.main.is_multi_target_group()
                && !entered_attack
                && actor.motion.state == MotionState::Attacking
                && !actor.motion.attack_hold_fire
                && actor.skills.main.pending().is_none()
                && actor.skills.main.backswing_finish_step().is_none()
                && actor.skills.main.phase() == FightSkillPhase::Attack
                && step >= actor.skills.main.next_attack_step)
                .then(|| actor.skills.main.attack_target())
                .flatten()
        };
        let main_ref = SkillRef::main(FightActorRef::Unit(actor_id));
        if let Some(target_id) = group_core_target
            && self.target_in_attack_area(main_ref, target_id)
        {
            let attack = self.skill_rules(main_ref);
            let attack_point_steps = native_time_units_to_steps(attack.attack_point_time_units());
            let backswing_steps = native_time_units_to_steps(attack.backswing_time_units());
            let interval = self.draw_attack_interval(main_ref)?;
            let timing = fitted_attack_timing(attack_point_steps, backswing_steps, interval);
            self.on_behaviors_slot_attack_started(actor_id, SkillSlot::Main, 0)?;
            self.skill_mut(main_ref)
                .schedule_blow(step, interval, timing, target_id);
            if timing.0 == 0 {
                let _attack_point_rejected = self.release_member(main_ref, 0, events)?;
            }
        }
        Ok(())
    }

    /// Schedules and (when attack point is zero) immediately releases a sibling
    /// slot's blow through the shared [`Simulation::release_member`] pipeline.
    fn start_group_slot_blow(
        &mut self,
        skill_ref: SkillRef,
        skill_index: usize,
        target: FightActorRef,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.fight_actor_is_alive(target) {
            return Ok(());
        }
        let attack = self.skill_rules(skill_ref);
        let attack_point_steps = native_time_units_to_steps(attack.attack_point_time_units());
        let backswing_steps = native_time_units_to_steps(attack.backswing_time_units());
        let interval = self.draw_attack_interval(skill_ref)?;
        let timing = fitted_attack_timing(attack_point_steps, backswing_steps, interval);
        if let FightActorRef::Unit(actor_id) = skill_ref.owner {
            self.on_behaviors_slot_attack_started(actor_id, skill_ref.slot, skill_index)?;
        }
        self.skill_mut(skill_ref)
            .sibling_mut(skill_index)
            .schedule_blow(step, interval, timing, target);
        if timing.0 == 0 {
            let _ = self.release_member(skill_ref, skill_index, events)?;
        }
        Ok(())
    }

    /// Rotates arc-limited weapon mounts toward each slot's lock, clamped
    /// relative to the pre-motion turret rotation plus each weapon's rest angle.
    pub(in crate::fight) fn turn_arc_weapons(&mut self, actor_id: u64, turret: Option<i64>) {
        let actor = &self.actors[&actor_id];
        let (Some(arcs), Some(turret)) = (actor.rules.attack.weapons.arcs.clone(), turret) else {
            return;
        };
        if self.ending.stop_step.is_some() {
            return;
        }
        let turn = actor.arc_weapon_turn_q32();
        let (x, z) = (actor.x_q32, actor.z_q32);
        let weapons_per_member = actor.rules.attack.weapons.weapons_per_member();
        for (weapon_idx, arc) in arcs.iter().enumerate() {
            let member = weapon_idx / weapons_per_member;
            let Some(target) = self.actors[&actor_id].skills.main.slot_lock(member) else {
                continue;
            };
            let Some(view) = self.fight_actor(target) else {
                continue;
            };
            let bearing =
                turn_direction_q32(view.x_q32.saturating_sub(x), view.z_q32.saturating_sub(z));
            let skill = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills
                .main;
            let current = skill.weapon_rotations_q32[weapon_idx];
            let turned = bearing.map_or(current, |bearing| {
                rotate_towards_q32(current, bearing, turn)
            });
            skill.weapon_rotations_q32[weapon_idx] = held_within_arc(turned, turret, arc);
        }
    }

    /// Updates turret aim for standalone weapon groups from the primary active target direction.
    pub(in crate::fight) fn aim_standalone_turret(&mut self, actor_id: u64) {
        let actor = &self.actors[&actor_id];
        if !actor.skills.main.standalone() || actor.turret_q32.is_none() {
            return;
        }
        let (dx, dz) = self.calculate_target_direction(actor_id);
        let aim = turn_direction_q32(dx, dz);
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .turret_aim_q32 = aim;
    }

    // ------------------------------------------------------------------------
    // Alternating group policy (two-member turn-taking + around_main_target)
    // ------------------------------------------------------------------------

    /// Decrements the alternating fire delay on `skill_ref` before updating its state.
    pub(in crate::fight) fn tick_alternating_fire_delay(&mut self, skill_ref: SkillRef) {
        if let Some(group) = &mut self.skill_mut(skill_ref).group
            && matches!(group.behaviour, GroupBehaviour::Alternating { .. })
        {
            group.alternating_fire_delay = group.alternating_fire_delay.saturating_sub(1);
        }
    }

    /// Returns whether `member` (`0` = core, `1` = secondary) may start a blow
    /// under alternating turn-taking.
    pub(in crate::fight) fn can_fire_by_take_turns(
        &self,
        skill_ref: SkillRef,
        member: usize,
    ) -> bool {
        let Some(group) = &self.skill(skill_ref).group else {
            return true;
        };
        if !matches!(group.behaviour, GroupBehaviour::Alternating { .. }) {
            return true;
        }
        if member == 0 {
            !group.alternating_secondary_turn
        } else {
            group.alternating_secondary_turn && group.alternating_fire_delay == 0
        }
    }

    /// Hands off the firing turn after `member` starts a blow in an alternating group.
    pub(in crate::fight) fn handoff_alternating_turn(
        &mut self,
        skill_ref: SkillRef,
        member: usize,
    ) {
        let Some(group) = &mut self.skill_mut(skill_ref).group else {
            return;
        };
        let GroupBehaviour::Alternating {
            fire_delay_steps, ..
        } = group.behaviour
        else {
            return;
        };
        if member == 0 {
            group.alternating_secondary_turn = true;
            group.alternating_fire_delay = fire_delay_steps;
        } else {
            group.alternating_secondary_turn = false;
            group.alternating_fire_delay = 0;
        }
    }

    fn force_alternating_end_turn(&mut self, skill_ref: SkillRef) {
        if let Some(group) = &mut self.skill_mut(skill_ref).group
            && matches!(group.behaviour, GroupBehaviour::Alternating { .. })
        {
            group.alternating_secondary_turn = false;
            group.alternating_fire_delay = 0;
        }
    }

    /// Allows core member 0 whose own lock died to inherit the alternating
    /// secondary member's live lock instead of re-searching.
    pub(in crate::fight) fn alternating_lock_for_main(
        &self,
        skill_ref: SkillRef,
    ) -> Option<FightActorRef> {
        if skill_ref.slot != SkillSlot::Main {
            return None;
        }
        let main = self.skill(skill_ref);
        if !main.is_alternating() {
            return None;
        }
        let lock = main.lock_target;
        if lock.is_some_and(|lock| self.fight_actor_is_alive(lock)) {
            return None;
        }
        main.sibling(1)
            .lock_target
            .filter(|&side| self.fight_actor_is_alive(side) && Some(side) != lock)
    }

    fn alternating_search_range_mm(&self, main_ref: SkillRef) -> i64 {
        self.skill(main_ref)
            .group
            .as_ref()
            .map_or(0, |group| match group.behaviour {
                GroupBehaviour::Alternating {
                    search_range_mm, ..
                } => search_range_mm,
                _ => 0,
            })
    }

    /// Releases the secondary member's firing turn back to core if it cannot fire.
    fn try_alternating_reset_fire_mark(&mut self, main_ref: SkillRef) {
        let Some(group) = &self.skill(main_ref).group else {
            return;
        };
        if !matches!(group.behaviour, GroupBehaviour::Alternating { .. })
            || !group.alternating_secondary_turn
        {
            return;
        }
        let delay = group.alternating_fire_delay;
        let sibling = self.skill(main_ref).sibling(1);
        let lock = sibling
            .lock_target
            .filter(|&lock| self.fight_actor_is_alive(lock));
        let able = !sibling.disabled
            && !matches!(
                sibling.state,
                SkillState::Cooling { .. } | SkillState::Reloading | SkillState::Lock
            );
        if able && let Some(lock) = lock {
            if delay > 0 {
                return;
            }
            if self.slot_actor_in_attack_area(main_ref, 1, lock) {
                let sibling = self.skill(main_ref).sibling(1);
                if sibling.active_shield_target().is_some() {
                    if self.slot_target_in_attack_range(main_ref, Some(1), lock) {
                        return;
                    }
                } else {
                    match sibling.attack_target() {
                        None => return,
                        Some(target)
                            if self.slot_target_in_attack_area(main_ref, Some(1), target) =>
                        {
                            return;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        self.force_alternating_end_turn(main_ref);
    }

    fn need_refresh_alternating_target(&self, main_ref: SkillRef) -> bool {
        let main = self.skill(main_ref);
        let lock = main.sibling(1).lock_target;
        let anchor = main
            .lock_target
            .filter(|&anchor| self.fight_actor_is_alive(anchor));
        let Some(anchor) = anchor else {
            return lock.is_some();
        };
        let Some(lock) = lock.filter(|&lock| self.fight_actor_is_alive(lock)) else {
            return true;
        };
        if !self.slot_actor_in_attack_area(main_ref, 1, lock) {
            return true;
        }
        let range = self.alternating_search_range_mm(main_ref);
        lock != anchor && (range <= 0 || !self.within_edge_range(lock, anchor, range))
    }

    fn select_alternating_target(
        &self,
        main_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Option<FightActorRef> {
        let main = self.skill(main_ref);
        let prev_anchor = main
            .group
            .as_ref()
            .and_then(|g| g.alternating_prev_core_lock);
        let anchor = main.lock_target.or(prev_anchor)?;
        let anchor_view = self.fight_actor(anchor)?;
        let anchor_alive = self.fight_actor_is_alive(anchor);
        let range = self.alternating_search_range_mm(main_ref);
        let in_area = |target: FightActorRef| self.slot_actor_in_attack_area(main_ref, 1, target);
        if let Some(lock) = main.sibling(1).lock_target
            && lock != anchor
            && self.fight_actor_is_alive(lock)
            && range > 0
            && self.within_edge_range(lock, anchor, range)
            && in_area(lock)
        {
            return Some(lock);
        }
        if range <= 0 {
            return anchor_alive.then_some(anchor);
        }
        let source = self.skill_attacker(main_ref)?;
        let attack = self.skill_rules(main_ref);
        let member_rotation_q32 =
            main.weapon_rotations_q32[attack.weapons.first_weapon_for_member(1)];
        let fly = anchor_view.domain == crate::rules::UnitDomain::Air;
        let domains = AttackTargets {
            ground: !fly,
            air: fly,
        };
        let candidates = self
            .actors_in_range(
                (anchor_view.x_q32, anchor_view.z_q32),
                space_to_q32(range),
                (domains, true),
                target_search_order,
            )
            .into_iter()
            .filter(|&candidate| {
                candidate != anchor
                    && !matches!(candidate, FightActorRef::Building(id)
                        if self.constructions.unsearchable.contains(&id))
                    && self
                        .fight_actor(candidate)
                        .is_some_and(|view| view.team != source.team && view.searchable(false))
                    && in_area(candidate)
            });
        let scorer = TargetScorer::new(
            source.query_x_q32,
            source.query_z_q32,
            source.radius,
            member_rotation_q32,
            source.min_range,
            source.attack_range,
            None,
        );
        let mut scoring = Scoring::default();
        for candidate in candidates {
            let target = self.fight_actor(candidate)?;
            scoring.consider_target(&scorer, candidate, target, true);
        }
        scoring
            .chosen(|next| self.slot_target_in_attack_range(main_ref, Some(1), next))
            .filter(|&chosen| self.fight_actor_is_alive(chosen))
            .or(anchor_alive.then_some(anchor))
    }

    fn within_edge_range(&self, left: FightActorRef, right: FightActorRef, range: i64) -> bool {
        let (Some(left), Some(right)) = (self.fight_actor(left), self.fight_actor(right)) else {
            return false;
        };
        fpoint_less_or_equal(
            target_edge_distance_q32(
                left.x_q32,
                left.z_q32,
                left.radius,
                right.x_q32,
                right.z_q32,
                right.radius,
            ),
            space_to_q32(range),
        )
    }

    /// Runs the full per-tick lifecycle for the secondary member (member 1) of
    /// an [`GroupBehaviour::Alternating`] main weapon group.
    pub(in crate::fight) fn update_alternating_group_slot(
        &mut self,
        actor_id: u64,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let main_ref = SkillRef::main(FightActorRef::Unit(actor_id));
        if self.skill(main_ref).sibling(1).state == SkillState::Lock {
            self.try_alternating_reset_fire_mark(main_ref);
            return Ok(());
        }
        let attack_state_before =
            matches!(self.skill(main_ref).sibling(1).state, SkillState::Attack(_));
        let performed_before = self.skill(main_ref).sibling(1).perform_count;
        if let Some(prepare_finished) = self.step_alternating_member_state(
            actor_id,
            main_ref,
            step,
            target_search_order,
            events,
        )? {
            self.try_start_alternating_attack(actor_id, main_ref, step, prepare_finished, events)?;
        }
        if self.skill(main_ref).sibling(1).state == SkillState::Lock {
            return Ok(());
        }
        self.notify_slot_cycle_completed(main_ref, 1, performed_before, events)?;
        if self.skill(main_ref).sibling(1).state == SkillState::Lock {
            return Ok(());
        }
        if attack_state_before
            && matches!(self.skill(main_ref).sibling(1).state, SkillState::Attack(_))
        {
            self.skill_mut(main_ref)
                .sibling_mut(1)
                .refresh_search_target_time();
        }
        self.turn_alternating_weapon(actor_id);
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn step_alternating_member_state(
        &mut self,
        actor_id: u64,
        main_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<Option<bool>> {
        let sibling = self.skill_mut(main_ref).sibling_mut(1);
        sibling.nearest_wall = None;
        sibling.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
        let backswing_just_finished = sibling
            .backswing_finish_step()
            .is_some_and(|finish_step| finish_step < step);
        sibling.burst_releasing = sibling.performer.burst_active();

        if self.ending.stop_step.is_some() {
            if self.skill(main_ref).sibling(1).lock_target.is_some() {
                let clear_velocity = self.ending.terminal_drain_pending;
                let sibling = self.skill_mut(main_ref).sibling_mut(1);
                sibling.shield_target = None;
                sibling.drop_lock();
                sibling.enter(SkillState::Idle { ready_step: None });
                sibling.performer.stop();
                sibling.total_attack_count = 0;
                self.on_behaviors_slot_reset(actor_id, SkillSlot::Main, 1)?;
                let has_command = self.has_waypoint_command(actor_id);
                let mut need_vis_sync = false;
                let mut interrupted_timed = false;
                if let Some(actor) = self.actors.get_mut(&actor_id)
                    && actor.skills.alternating_member_drives_motion()
                {
                    if clear_velocity {
                        actor.motion.current_velocity_x_q32 = 0;
                        actor.motion.current_velocity_z_q32 = 0;
                    }
                    let was_moving = actor.motion.state == MotionState::Moving;
                    let entered_idle = actor.motion.state != MotionState::Idle;
                    actor.lose_target_motion(entered_idle, has_command);
                    actor.skills.reset_alternating_motion_slot();
                    if was_moving
                        && actor.motion.state == MotionState::Idle
                        && actor.movement_ability_is_active()
                    {
                        interrupted_timed = actor.clear_movement_ability_on_fight_exit();
                        need_vis_sync = true;
                    }
                }
                if interrupted_timed && let Some(ann) = self.tick_annotations.as_mut() {
                    ann.locomotion
                        .push(mechcore_frame::annotations::LocomotionAnnotation::Ended {
                            unit_id: actor_id,
                            reason: mechcore_frame::annotations::LocomotionEndReason::Interrupted,
                        });
                }
                if need_vis_sync {
                    self.sync_actor_visibility(actor_id);
                }
            }
            return Ok(None);
        }

        let cooling_steps =
            native_time_units_to_steps(self.skill_rules(main_ref).cooling_time_units());
        if let Some((started, held)) = self.skill(main_ref).sibling(1).cooling() {
            if step > started.saturating_add(cooling_steps) {
                self.skill_mut(main_ref).sibling_mut(1).set_cooling(None);
            } else {
                self.try_alternating_reset_fire_mark(main_ref);
                let candidate = held.filter(|_| step < started.saturating_add(cooling_steps));
                let sibling = self.skill_mut(main_ref).sibling_mut(1);
                if sibling.lock_target.is_some() {
                    sibling.drop_lock();
                }
                sibling.set_cooling(Some((started, candidate)));
                if step == started.saturating_add(cooling_steps) {
                    sibling.set_cooling(None);
                }
                return Ok(None);
            }
        }
        if matches!(
            self.skill(main_ref).sibling(1).phase(),
            FightSkillPhase::Prepare { .. }
        ) && !self.check_attackable_slot(main_ref, Some(1), false, target_search_order)?
        {
            self.force_alternating_end_turn(main_ref);
            let sibling = self.skill_mut(main_ref).sibling_mut(1);
            sibling.drop_lock();
            sibling.shield_target = None;
            sibling.set_phase(FightSkillPhase::Idle);
            sibling.search_target_time = 0;
            sibling.set_backswing_finish_step(None);
            sibling.set_pending(None);
            return Ok(None);
        }
        if matches!(self.skill(main_ref).sibling(1).state, SkillState::Attack(_))
            && self.need_refresh_alternating_target(main_ref)
        {
            let _ = self.search_alternating_lock(main_ref, target_search_order)?;
        }
        if self.between_blows(main_ref, Some(1), step) {
            if !self.attack_state_check_attackable(main_ref, Some(1), target_search_order)? {
                self.finish_alternating_member(main_ref, step, cooling_steps);
                return Ok(None);
            }
            let sibling = self.skill_mut(main_ref).sibling_mut(1);
            if let Some(target) = sibling.attack_target()
                && let Some(pending) = sibling.pending_mut()
            {
                pending.target = target;
            }
        }
        let quick_switch = self.skill_rules(main_ref).quick_switch_target;
        let sibling = self.skill(main_ref).sibling(1);
        let dead_target = !quick_switch
            && matches!(sibling.state, SkillState::Attack(_))
            && sibling.pending().is_none()
            && sibling.backswing_finish_step().is_none()
            && !sibling.performer.burst_active()
            && sibling
                .attack_target()
                .is_some_and(|target| !self.fight_actor_is_alive(target));
        if dead_target {
            self.finish_alternating_member(main_ref, step, cooling_steps);
            return Ok(None);
        }
        if self.group_slot_burst_lost_target(main_ref, 1, step, events)? {
            return Ok(None);
        }
        if self.skill(main_ref).sibling(1).disabled
            && matches!(
                self.skill(main_ref).sibling(1).state,
                SkillState::Idle { .. }
            )
        {
            self.try_alternating_reset_fire_mark(main_ref);
            return Ok(None);
        }
        if self.skill(main_ref).sibling(1).phase() == FightSkillPhase::Idle {
            if self.need_refresh_alternating_target(main_ref) {
                self.skill_mut(main_ref).sibling_mut(1).searched_this_tick = true;
                let _ = self.search_alternating_lock(main_ref, target_search_order)?;
                self.skill_mut(main_ref).sibling_mut(1).search_target_time =
                    SEARCH_TARGET_RESET_TICKS;
            } else {
                self.skill_mut(main_ref)
                    .sibling_mut(1)
                    .refresh_search_target_time();
            }
            self.try_alternating_reset_fire_mark(main_ref);
            let sibling = self.skill(main_ref).sibling(1);
            if !sibling.idle && sibling.lock_target.is_some() {
                self.refresh_alternating_walls(main_ref);
            }
        }
        let sibling = self.skill_mut(main_ref).sibling_mut(1);
        if backswing_just_finished {
            sibling.set_backswing_finish_step(None);
        }
        let prepare_finished = matches!(
            sibling.phase(),
            FightSkillPhase::Prepare { finish_step } if finish_step <= step
        );
        if prepare_finished {
            sibling.set_phase(FightSkillPhase::Attack);
        }
        let follows =
            self.actors[&actor_id].has_body() && self.skill_rules(main_ref).quick_switch_target;
        let retarget = (follows && self.skill(main_ref).sibling(1).pending().is_some())
            .then(|| self.skill(main_ref).sibling(1).attack_target())
            .flatten()
            .filter(|&target| self.slot_target_in_attack_area(main_ref, Some(1), target));
        if let Some(target) = retarget
            && let Some(pending) = self.skill_mut(main_ref).sibling_mut(1).pending_mut()
        {
            pending.target = target;
        }
        if self
            .skill(main_ref)
            .sibling(1)
            .pending()
            .is_some_and(|pending| pending.step <= step)
            && self.release_member(main_ref, 1, events)?
        {
            return Ok(None);
        }
        self.perform_projectile_burst(main_ref, 1, step, events)?;
        self.finish_member_attacking(main_ref, 1);
        Ok(Some(prepare_finished))
    }

    /// Refreshes obstructing wall and blocking shield for alternating member 1,
    /// mirroring [`Simulation::search_attack_target`].
    pub(in crate::fight) fn refresh_alternating_walls(&mut self, main_ref: SkillRef) {
        let lock = self.skill(main_ref).sibling(1).lock_target;
        let lock_shield = lock.and_then(|target| {
            self.blocking_shield_for_skill(main_ref, Some(1), target)
                .map(|shield_id| (shield_id, target))
        });
        let found = lock.and_then(|target| {
            let wall = if let Some(wall) = self.skill(main_ref).sibling(1).nearest_wall {
                Some(wall)
            } else {
                let aimed_pos = if let Some((shield_id, _)) = lock_shield {
                    let s = self.shields.get(shield_id)?;
                    (s.x_q32, s.z_q32)
                } else {
                    let aimed = self.fight_actor(target)?;
                    (aimed.x_q32, aimed.z_q32)
                };
                let wall = self.wall_in_the_way_at(main_ref, Some(1), aimed_pos);
                self.skill_mut(main_ref).sibling_mut(1).nearest_wall = wall;
                wall
            };
            wall.map(|building| (building, target))
        });
        let found = found.filter(|&(wall, _)| {
            lock_shield.is_none_or(|(shield_id, _)| {
                let Some(shield) = self.shields.get(shield_id) else {
                    return true;
                };
                let Some(actor) = self.fight_actor(FightActorRef::Building(wall)) else {
                    return true;
                };
                !shield.contains_3d(actor.x_q32, 0, actor.z_q32)
            })
        });
        let (in_the_way, shield_target) = if found.is_some() {
            (found, None)
        } else {
            (None, lock_shield)
        };
        let sibling = self.skill_mut(main_ref).sibling_mut(1);
        sibling.in_the_way = in_the_way;
        sibling.shield_target = shield_target;
        sibling.kept_attack_target = None;
    }

    pub(in crate::fight) fn search_alternating_lock(
        &mut self,
        main_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let selected = self.select_alternating_target(main_ref, target_search_order);
        let idle = selected.is_none();
        let selected = if idle {
            self.select_alive_target(main_ref, Some(1))?
        } else {
            selected
        };
        let firing_at = self.skill(main_ref).sibling(1).checked_actor_target();
        let sibling = self.skill_mut(main_ref).sibling_mut(1);
        sibling.idle = idle;
        let Some(selected) = selected else {
            sibling.drop_lock();
            self.hand_alternating_motion_after_lock_search(main_ref);
            return Ok(false);
        };
        sibling.lock_target = Some(selected);
        sibling.attack_target_left = None;
        sibling.kept_attack_target =
            (!idle && firing_at != Some(selected)).then_some((firing_at, selected));
        self.hand_alternating_motion_after_lock_search(main_ref);
        Ok(true)
    }

    fn hand_alternating_motion_after_lock_search(&mut self, main_ref: SkillRef) {
        let FightActorRef::Unit(actor_id) = main_ref.owner else {
            return;
        };
        let Some(actor) = self.actors.get_mut(&actor_id) else {
            return;
        };
        if actor.skills.main.mech_searches() {
            return;
        }
        if let Some(searcher) = actor.skills.permanent_preemptive_extra() {
            if actor.skills.extras[searcher].lock_target.is_none() {
                actor.skills.motion_attacker = SkillSlot::Main;
                if let Some(group) = &mut actor.skills.main.group {
                    group.motion_slot = 1;
                }
            }
            return;
        }
        if actor.skills.main.lock_target.is_none() {
            actor.skills.motion_attacker = SkillSlot::Main;
            if let Some(group) = &mut actor.skills.main.group {
                group.motion_slot = 1;
            }
        }
    }

    fn finish_alternating_member(&mut self, main_ref: SkillRef, step: u64, cooling_steps: u64) {
        let sibling = self.skill(main_ref).sibling(1);
        if sibling.pending().is_none()
            && sibling
                .backswing_finish_step()
                .is_none_or(|finish| finish < step)
            && self.can_fire_by_take_turns(main_ref, 1)
        {
            self.force_alternating_end_turn(main_ref);
        }
        let sibling = self.skill(main_ref).sibling(1);
        let candidate = if sibling.active_shield_target().is_some() {
            None
        } else {
            sibling
                .checked_attack_target()
                .or(sibling.attack_target_left)
        };
        let sibling = self.skill_mut(main_ref).sibling_mut(1);
        sibling.drop_lock();
        sibling.shield_target = None;
        sibling.set_phase(FightSkillPhase::Idle);
        sibling.search_target_time = 0;
        sibling.set_backswing_finish_step(None);
        sibling.set_pending(None);
        if cooling_steps > 0 {
            sibling.set_cooling(Some((step, candidate)));
        }
    }

    fn try_start_alternating_attack(
        &mut self,
        actor_id: u64,
        main_ref: SkillRef,
        step: u64,
        prepare_finished: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let sibling = self.skill(main_ref).sibling(1);
        let Some(target) = sibling
            .attack_target()
            .or_else(|| sibling.active_shield_target().and(sibling.lock_target))
        else {
            return Ok(());
        };
        if !self.slot_target_in_attack_range(main_ref, Some(1), target) {
            return Ok(());
        }
        let in_attack_angle = self.slot_target_in_attack_area(main_ref, Some(1), target);
        let attack = self.skill_rules(main_ref);
        let prepare_steps = native_time_units_to_steps(attack.prepare_time_units());
        let attack_point_steps = native_time_units_to_steps(attack.attack_point_time_units());
        let backswing_steps = native_time_units_to_steps(attack.backswing_time_units());
        let in_turn = self.can_fire_by_take_turns(main_ref, 1);
        let sibling = self.skill_mut(main_ref).sibling_mut(1);
        let mut entered_skill_phase = false;
        if in_turn
            && in_attack_angle
            && sibling.pending().is_none()
            && sibling.backswing_finish_step().is_none()
            && sibling.phase() == FightSkillPhase::Idle
        {
            let from_idle_state = matches!(sibling.state, SkillState::Idle { ready_step: None });
            sibling.set_phase(if prepare_steps == 0 {
                FightSkillPhase::Attack
            } else {
                FightSkillPhase::Prepare {
                    finish_step: step.saturating_add(prepare_steps),
                }
            });
            entered_skill_phase = prepare_steps > 0 || from_idle_state;
        }
        let sibling = self.skill(main_ref).sibling(1);
        let blow_due = in_turn
            && sibling.pending().is_none()
            && sibling.backswing_finish_step().is_none()
            && sibling.performer.done()
            && !sibling.burst_releasing
            && sibling.phase() == FightSkillPhase::Attack
            && !entered_skill_phase
            && sibling.started_from_idle != Some(step)
            && !prepare_finished
            && step >= sibling.next_attack_step;
        if blow_due && !in_attack_angle {
            self.force_alternating_end_turn(main_ref);
        }
        if blow_due && in_attack_angle {
            let interval = self.draw_attack_interval(main_ref)?;
            let timing = fitted_attack_timing(attack_point_steps, backswing_steps, interval);
            self.on_behaviors_slot_attack_started(actor_id, SkillSlot::Main, 1)?;
            self.skill_mut(main_ref)
                .sibling_mut(1)
                .schedule_blow(step, interval, timing, target);
            self.handoff_alternating_turn(main_ref, 1);
            if timing.0 == 0 {
                let _ = self.release_member(main_ref, 1, events)?;
            }
        }
        Ok(())
    }

    fn turn_alternating_weapon(&mut self, actor_id: u64) {
        if self.ending.stop_step.is_some() {
            return;
        }
        let actor = &self.actors[&actor_id];
        let Some(view) = actor
            .skills
            .main
            .sibling(1)
            .lock_target
            .and_then(|target| self.fight_actor(target))
        else {
            return;
        };
        let turn = actor.turn_q32();
        let bearing = turn_direction_q32(
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        );
        let weapon_idx = actor.rules.attack.weapons.first_weapon_for_member(1);
        let skill = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main;
        if let Some(rotation) = skill.weapon_rotations_q32.get_mut(weapon_idx) {
            *rotation = bearing.map_or(*rotation, |bearing| {
                rotate_towards_q32(*rotation, bearing, turn)
            });
        }
    }
}

/// Clamps `turned` within the weapon's left/right arc limits relative to
/// `parent + arc.default`; unconstrained mounts rotate freely.
pub(in crate::fight) fn held_within_arc(turned: i64, parent: i64, arc: &WeaponArc) -> i64 {
    match (arc.left, arc.right) {
        (Some(left), Some(right)) => {
            let full = 360_i64 << 32;
            let rest = clamp_rotation(parent.saturating_add(i64::from(arc.default) << 32));
            if left + right == 0 {
                return rest;
            }
            if left + right >= 360 {
                return turned;
            }
            let min = clamp_rotation(rest.saturating_sub(i64::from(left) << 32));
            let max = clamp_rotation(rest.saturating_add(i64::from(right) << 32));
            if is_in_range_rotation(turned, min, max) {
                return turned;
            }
            let to_min = (min - turned).rem_euclid(full);
            let from_max = (turned - max).rem_euclid(full);
            if fpoint_less_than(from_max, to_min) {
                max
            } else {
                min
            }
        }
        _ => turned,
    }
}
