//! Extra weapon skills added alongside a unit's main skill.
//!
//! All of a unit's skills execute in ascending skill-ID order through the same
//! state machine. Extra skills search during their own updates rather than in
//! deployment presearch, do not drive unit movement locks (unless preemptive),
//! and start and resolve attacks autonomously from their own idle/attack states.

use super::{group::held_within_arc, *};

impl Simulation {
    /// Partitions a unit's extra skills into those updating before vs. after
    /// its main skill, ordered by ascending slot `order`.
    pub(in crate::fight) fn extra_skills_around_main(
        &self,
        actor_id: u64,
    ) -> (Vec<usize>, Vec<usize>) {
        let actor = &self.actors[&actor_id];
        let main = actor.rules.main_order;
        (0..actor.skills.extras.len())
            .partition(|&index| actor.skills.extras[index].rules.order < main)
    }

    /// Some of a unit's extra skills' updates, in their order.
    pub(in crate::fight) fn step_extra_skills(
        &mut self,
        actor_id: u64,
        indices: &[usize],
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        for &index in indices {
            self.step_extra_skill(actor_id, index, step, target_search_order, events)?;
        }
        Ok(())
    }

    /// Steps one extra skill: runs its state machine, resolves attacks in
    /// reach, updates grouped siblings and preemptive hooks, and rotates its
    /// weapon mount toward its lock.
    pub(in crate::fight) fn step_extra_skill(
        &mut self,
        actor_id: u64,
        index: usize,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let skill_ref = SkillRef {
            owner: FightActorRef::Unit(actor_id),
            slot: SkillSlot::Extra(index),
        };
        // Locked skills skip updates.
        if self.skill(skill_ref).state == SkillState::Locked {
            return Ok(());
        }
        let parent = self.actors[&actor_id].body_rotation_q32;
        self.skill_mut(skill_ref).lock_written = false;
        let was_idle = matches!(self.skill(skill_ref).state, SkillState::Idle { .. });
        let was_attacking = self.skill(skill_ref).phase() == FightSkillPhase::Attack;
        let attack_state_before = matches!(self.skill(skill_ref).state, SkillState::Attack(_));
        let performed_before = self.skill(skill_ref).perform_count;
        if let Some(update) = self.update_skill(skill_ref, step, target_search_order, events)? {
            self.attack_in_reach(skill_ref, step, update, events)?;
        }
        self.notify_slot_cycle_completed(skill_ref, performed_before, events)?;
        // Stop updating if an FSM slot-cycle transition locked this skill.
        if self.skill(skill_ref).state == SkillState::Locked {
            return Ok(());
        }
        // Decrement the attack-state search timer on subsequent attack ticks
        // (not on the tick Attack state was entered).
        if attack_state_before && matches!(self.skill(skill_ref).state, SkillState::Attack(_)) {
            self.skill_mut(skill_ref).refresh_search_target_time();
        }
        // Update grouped sibling skills in ascending ID order.
        if self.skill(skill_ref).is_grouped() && self.actors[&actor_id].alive() {
            let core_entered_attack =
                !was_attacking && self.skill(skill_ref).phase() == FightSkillPhase::Attack;
            self.update_group_slots(
                skill_ref,
                step,
                core_entered_attack,
                parent,
                target_search_order,
                events,
            )?;
        }
        // Non-permanent preemptive hooks: take over main skill on leaving idle,
        // restore it on returning to idle (fast-path around/support or FSM-bound).
        let is_idle = matches!(self.skill(skill_ref).state, SkillState::Idle { .. });
        if self.takes_main_place(skill_ref) {
            if was_idle && !is_idle {
                self.preemptive_leaves_idle(skill_ref, target_search_order)?;
            } else if !was_idle && is_idle {
                self.preemptive_enters_idle(actor_id, index);
            }
        } else if was_idle && !is_idle {
            self.fsm_slot_leave_idle(skill_ref, target_search_order)?;
        } else if !was_idle && is_idle {
            self.fsm_slot_enter_idle(actor_id, skill_ref.slot)?;
        }
        if !self.actors[&actor_id].alive() {
            return Ok(());
        }
        self.turn_extra_weapon(actor_id, index, parent);
        Ok(())
    }

    /// Rotates an extra skill's independently mounted weapons toward its lock
    /// clamped within any configured firing arc relative to its parent mount.
    fn turn_extra_weapon(&mut self, actor_id: u64, index: usize, chassis: i64) {
        if self.ending.stop_step.is_some()
            || !self.actors[&actor_id].skills.extras[index].own_transform()
        {
            return;
        }
        let actor = &self.actors[&actor_id];
        let extra = &actor.skills.extras[index];
        let Some(view) = extra
            .skill
            .lock_target
            .and_then(|target| self.fight_actor(target))
        else {
            return;
        };
        let weapons = &extra.rules.attack.weapons;
        let turn = weapons.rotation_speed_mdeg_per_second().map_or_else(
            || actor.turn_q32(),
            |speed| q32_mul(mdeg_to_degrees_q32(speed), NATIVE_LOGIC_DELTA_Q32),
        );
        let parent = match (weapons.mount, actor.turret_rotation()) {
            (WeaponMount::MechBody, Some(turret)) => turret,
            _ => chassis,
        };
        let arcs = (0..extra.skill.weapon_rotations_q32.len())
            .map(|offset| extra.arc(offset).copied())
            .collect::<Vec<_>>();
        let is_side_arm = weapons.is_side_arm;
        let bearing = turn_direction_q32(
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        );
        let skill = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .extras[index]
            .skill;
        // Turn each weapon mount belonging to this extra skill.
        for (rotation, arc) in skill.weapon_rotations_q32.iter_mut().zip(arcs) {
            let turned = bearing.map_or(*rotation, |bearing| {
                rotate_towards_q32(*rotation, bearing, turn)
            });
            *rotation = arc.map_or(turned, |arc| {
                held_within_arc(turned, parent, &arc, is_side_arm)
            });
        }
    }
}
