//! Multi-weapon skill groups (`Each`, `Fusillade`, and `Standalone`), sibling
//! yielding, arc-clamped turret rotation, and per-slot blow execution.

use super::*;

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
            SkillState::Reloading { .. } | SkillState::Lock => {}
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
            (actor.skills.main.is_grouped()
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
            skill.weapon_rotations_q32[weapon_idx] = held_within_arc(turned, turret, arc, false);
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
}

/// Clamps `turned` within the weapon's left/right arc limits relative to
/// `parent + arc.default`; unconstrained mounts rotate freely.
pub(in crate::fight) fn held_within_arc(
    turned: i64,
    parent: i64,
    arc: &WeaponArc,
    is_side_arm: bool,
) -> i64 {
    match (arc.left, arc.right) {
        (Some(left), Some(right)) => {
            let full = 360_i64 << 32;
            let rest = clamp_rotation(parent.saturating_add(i64::from(arc.default) << 32));
            if left + right == 0 && !is_side_arm {
                return rest;
            }
            if left + right == 0 || left + right >= 360 {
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
