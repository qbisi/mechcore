//! Skill attackability checks, slot range/angle tests, lock replacement, and
//! attack exit / cooling transitions.

use super::*;

impl Simulation {
    /// Checks whether a skill can continue attacking, re-evaluating its lock
    /// as needed.
    ///
    /// A live lock is retained; a dead lock triggers a replacement search
    /// (failing if the skill cannot quick-switch and its target changes).
    /// Targets closer than minimum range trigger a re-search; targets beyond
    /// maximum range fail the check even for quick-switching skills.
    pub(in crate::fight) fn check_attackable(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let slot = self.skill(skill_ref).is_grouped().then_some(0);
        self.check_attackable_slot(skill_ref, slot, true, target_search_order)
    }

    pub(in crate::fight) fn check_attackable_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        attacking_check: bool,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let lock = self.slot_lock_target(skill_ref, slot);
        let before = lock;
        if lock.is_some_and(|lock| {
            self.fight_actor(lock).is_some_and(|target| {
                target.alive
                    && self
                        .skill_targets(skill_ref)
                        .is_some_and(|targets| targets.accepts(target.domain))
            })
        }) {
            if let Some(slot) = slot.filter(|&slot| slot > 0)
                && attacking_check
                && !self.skill(skill_ref).standalone()
                && self.sibling_yields(skill_ref, slot, target_search_order)?
            {
                return Ok(false);
            }
        } else {
            if !self.search_lock_target(skill_ref, slot, target_search_order)? {
                return Ok(false);
            }
            if !self.quick_switch_target(skill_ref)
                && self.slot_lock_target(skill_ref, slot) != before
            {
                return Ok(false);
            }
        }
        let Some(target) = self.slot_attack_target(skill_ref, slot) else {
            return Ok(false);
        };
        if self.slot_target_in_attack_area(skill_ref, slot, target) {
            return Ok(true);
        }
        if self.slot_target_in_attack_range(skill_ref, slot, target) {
            // A weapon clamped at the edge of its firing arc re-searches once
            // its search cooldown expires.
            if !(self.weapon_at_arc_edge(skill_ref, slot)
                && self
                    .skill(skill_ref)
                    .group_skill(slot.unwrap_or(0))
                    .search_target_time
                    < 1)
            {
                return Ok(false);
            }
        } else if !self.target_inside_min_range(skill_ref, target) {
            return Ok(false);
        }
        if !self.search_lock_target(skill_ref, slot, target_search_order)? {
            return Ok(false);
        }
        let attackable = self
            .skill(skill_ref)
            .group_skill(slot.unwrap_or(0))
            .checked_attack_target()
            .is_some_and(|target| self.slot_target_in_attack_area(skill_ref, slot, target));
        if attacking_check && slot.is_none_or(|slot| slot == 0) {
            self.reset_attack_data_on_losing_target(skill_ref, attackable)?;
        }
        Ok(attackable && !self.skill(skill_ref).group_skill(slot.unwrap_or(0)).idle)
    }

    /// Resets the main searcher's attack interval when losing a target during
    /// an active blow, restoring the full wait if no blow in this attack cycle
    /// has completed (unless still winding up on an attackable target).
    fn reset_attack_data_on_losing_target(
        &mut self,
        skill_ref: SkillRef,
        attackable: bool,
    ) -> Result<()> {
        let skill = self.skill(skill_ref);
        let SkillState::Attack(blow) = skill.state else {
            return Ok(());
        };
        if blow == Blow::Waiting && skill.performer.done() {
            return Ok(());
        }
        let winding_up = matches!(blow, Blow::Before(pending) if self.step_now < pending.step);
        let refresh = skill.performed_count(self.step_now) == 0 && !(winding_up && attackable);
        let started = skill
            .next_attack_step
            .saturating_sub(skill.current_attack_interval);
        let interval = self.draw_attack_interval(skill_ref)?;
        let now = i64::try_from(self.step_now).unwrap_or(i64::MAX);
        let skill = self.skill_mut(skill_ref);
        skill.current_attack_interval = interval;
        if refresh {
            skill.attack_time_anchor = now - i64::try_from(interval).unwrap_or(i64::MAX);
        }
        skill.next_attack_step = if refresh {
            0
        } else {
            started.saturating_add(interval)
        };
        Ok(())
    }

    /// Effective attack range for a skill slot: non-standalone main-skill
    /// sibling slots add [`MAIN_SLOT_RANGE_ADDEND`] (10 m) over slot 0's range.
    pub(in crate::fight) fn slot_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> i64 {
        let range = self
            .skill_attack_range(skill_ref)
            .expect("skill owner identity is stable");
        range.saturating_add(match (slot, skill_ref.slot) {
            (Some(slot), SkillSlot::Main) if slot > 0 && !self.skill(skill_ref).standalone() => {
                super::MAIN_SLOT_RANGE_ADDEND
            }
            _ => 0,
        })
    }

    pub(in crate::fight) fn slot_target_in_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> bool {
        if slot.is_none_or(|slot| slot == 0) {
            return self.target_in_attack_range(skill_ref, target);
        }
        self.slot_actor_in_attack_range(skill_ref, slot, target)
    }

    /// Edge-to-edge range and visibility test for `slot` against `target`.
    pub(in crate::fight) fn slot_actor_in_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> bool {
        let (Some(source), Some(target)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        let distance =
            native_q32_magnitude(target.x_q32 - source.x_q32, target.z_q32 - source.z_q32)
                .saturating_sub(space_to_q32(source.radius))
                .saturating_sub(space_to_q32(target.radius))
                .max(0);
        self.skill_reaches_hidden(skill_ref, target.visibility)
            && distance >= space_to_q32(source.min_range)
            && distance <= space_to_q32(self.slot_attack_range(skill_ref, slot))
    }

    /// Returns whether `target` stands strictly closer than `skill_ref`'s minimum range.
    fn target_inside_min_range(&self, skill_ref: SkillRef, target: FightActorRef) -> bool {
        let (Some(source), Some(target)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        let distance =
            native_q32_magnitude(target.x_q32 - source.x_q32, target.z_q32 - source.z_q32)
                .saturating_sub(space_to_q32(source.radius))
                .saturating_sub(space_to_q32(target.radius))
                .max(0);
        distance < space_to_q32(source.min_range)
    }

    pub(in crate::fight) fn slot_target_in_attack_area(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> bool {
        if slot.is_none_or(|slot| slot == 0) {
            return self.target_in_attack_area(skill_ref, target);
        }
        let actor_id = skill_ref
            .owner
            .unit_id()
            .expect("only a unit's skill is grouped");
        let actor = &self.actors[&actor_id];
        let skill = self.skill(skill_ref);
        let attack = self.skill_rules(skill_ref);
        let slot = slot.unwrap_or(0);
        let half_angle = attack.attack_half_angle_mdeg();
        let rotation = if skill.standalone() {
            skill.weapon_rotations_q32[slot]
        } else {
            actor.slot_main_rotation_q32(attack, skill, slot)
        };
        self.slot_target_in_attack_range(skill_ref, Some(slot), target)
            && self.fight_actor(target).is_some_and(|view| {
                view.alive
                    && calculate_angle_q32(
                        rotation,
                        view.x_q32.saturating_sub(actor.x_q32),
                        view.z_q32.saturating_sub(actor.z_q32),
                    )
                    .0 <= mdeg_to_degrees_q32(half_angle)
            })
    }

    fn slot_lock_target(&self, skill_ref: SkillRef, slot: Option<usize>) -> Option<FightActorRef> {
        self.skill(skill_ref).slot_lock(slot.unwrap_or(0))
    }

    fn slot_attack_target(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> Option<FightActorRef> {
        self.skill(skill_ref).group_attack_target(slot.unwrap_or(0))
    }

    fn search_lock_target(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let Some(slot) = slot else {
            return self.search_normal_lock_target(skill_ref, target_search_order);
        };
        let selected = self.select_group_lock_replacement(skill_ref, slot, target_search_order)?;
        if slot == 0 {
            self.take_from_siblings(skill_ref, selected);
        }
        let idle = selected.is_none();
        let selected = if idle {
            self.select_alive_target(skill_ref, Some(slot))?
        } else {
            selected
        };
        if slot == 0 {
            let skill = self.skill_mut(skill_ref);
            skill.idle = idle;
            skill.write_lock(selected);
            if idle {
                skill.attack_target_left = None;
            }
            self.hand_motion_after_lock_search(skill_ref);
        } else {
            let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
            sibling.idle = idle;
            sibling.lock_target = selected;
            sibling.attack_target_left = None;
            self.hand_standalone_motion(skill_ref, slot);
        }
        Ok(selected.is_some())
    }

    /// Returns whether attack state runs an attackability check on this tick:
    /// true between blows, during attack-point windup, and on the landing tick
    /// before release; false mid-burst or during backswing.
    pub(in crate::fight) fn between_blows(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        step: u64,
    ) -> bool {
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        let waiting = skill.pending().is_none()
            && skill.performer.pending().is_empty()
            && !skill.performer.sweeping()
            && skill
                .backswing_finish_step()
                .is_none_or(|finish| finish < step);
        let winding_up = skill.pending().is_some_and(|pending| step <= pending.step)
            && self.skill_rules(skill_ref).impact.windup_interrupt
                != mechcore_document::skills::WindupInterrupt::Uninterruptible;
        skill.phase() == FightSkillPhase::Attack && (waiting || winding_up)
    }

    /// Returns whether an uninterruptible-windup skill is currently winding up its blow.
    pub(in crate::fight) fn self_splash_winding_up(&self, skill_ref: SkillRef, step: u64) -> bool {
        self.skill_attack_rules(skill_ref).is_some_and(|attack| {
            attack.impact.windup_interrupt
                == mechcore_document::skills::WindupInterrupt::Uninterruptible
        }) && self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| step <= pending.step)
    }

    /// Returns whether the first perform of a blow is interrupted because the
    /// lock is no longer normally visible (projectiles interrupt on non-Normal
    /// visibility; direct skills interrupt on `Hide`; sweeps never interrupt).
    pub(in crate::fight) fn attack_start_interrupted(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> bool {
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        skill.kind != SkillKind::Sweep
            && (skill.kind == SkillKind::Projectile
                || self.skill_rules(skill_ref).impact.windup_interrupt
                    != mechcore_document::skills::WindupInterrupt::Uninterruptible)
            && if skill.kind == SkillKind::Projectile {
                skill.lock_target.is_none_or(|lock| {
                    self.fight_actor(lock).is_none_or(|target| {
                        !target.alive || target.visibility != Visibility::Normal
                    })
                })
            } else {
                skill.lock_target.is_some_and(|lock| {
                    self.fight_actor(lock)
                        .is_some_and(|target| target.visibility == Visibility::Hide)
                })
            }
    }

    /// Attack-state attackability check delegating to [`Self::check_attackable_slot`].
    pub(in crate::fight) fn attack_state_check_attackable(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        match slot {
            Some(slot) => {
                self.check_attackable_slot(skill_ref, Some(slot), true, target_search_order)
            }
            None => self.check_attackable(skill_ref, target_search_order),
        }
    }

    /// Returns whether an arc-constrained weapon is currently clamped at
    /// either boundary of its firing arc.
    fn weapon_at_arc_edge(&self, skill_ref: SkillRef, slot: Option<usize>) -> bool {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return false;
        };
        let actor = &self.actors[&actor_id];
        let slot = slot.unwrap_or(0);
        let arc = actor
            .rules
            .attack
            .weapons
            .arcs
            .as_ref()
            .and_then(|arcs| arcs.get(slot));
        let rotation = actor.skills.main.weapon_rotations_q32.get(slot);
        let mount = actor.rules.attack.weapons.mount;
        let (Some(arc), Some(&rotation)) = (arc, rotation) else {
            return false;
        };
        let (Some(left), Some(right)) = (arc.left, arc.right) else {
            return false;
        };
        let parent = match (mount, actor.turret_rotation()) {
            (crate::rules::WeaponMount::MechBody, Some(turret)) => turret,
            _ => actor.body_rotation_q32,
        };
        let rest = parent.saturating_add(i64::from(arc.default) << 32);
        let min = clamp_rotation(rest.saturating_sub(i64::from(left) << 32));
        let max = clamp_rotation(rest.saturating_add(i64::from(right) << 32));
        !fpoint_equal(min, 0)
            && !fpoint_equal(max, 360_i64 << 32)
            && (fpoint_equal(rotation, min) || fpoint_equal(rotation, max))
    }

    /// Ends an active attack: drops the lock while preserving cooling aim,
    /// then enters cooling (or idle immediately when cooling duration is zero).
    pub(in crate::fight) fn finish_attack(&mut self, skill_ref: SkillRef, step: u64) {
        let cooling_steps = native_time_units_to_steps(
            self.skill_attack_rules(skill_ref)
                .expect("skill owner identity is stable")
                .cooling_time_units(),
        );
        if cooling_steps == 0 {
            self.enter_idle_clearing_targets(skill_ref);
            return;
        }
        let skill = self.skill_mut(skill_ref);
        let fired_at = skill.lock_target;
        skill.drop_lock();
        skill.set_phase(FightSkillPhase::Idle);
        skill.set_backswing_finish_step(None);
        skill.set_pending(None);
        skill.set_cooling(Some((step, fired_at)));
        if skill.standalone() {
            return;
        }
        self.cool_motion(skill_ref);
    }

    /// Transitions unit motion to idle when a skill cools without a lock.
    pub(in crate::fight) fn cool_motion(&mut self, skill_ref: SkillRef) {
        if let Some(actor) = self.moving_mut(skill_ref) {
            if actor.motion.state == MotionState::Transitioning {
                return;
            }
            let entered_idle = actor.motion.state != MotionState::Idle;
            actor.lose_target_motion(entered_idle);
        }
    }

    /// Resolves a mid-tick lock replacement search using prepared tick-start
    /// scores when eligible, or live positions otherwise.
    pub(in crate::fight) fn select_lock_replacement(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Option<FightActorRef>> {
        let prepared = self.prepared_at_tick_start(skill_ref);
        self.select_normal_target_with_order(skill_ref, target_search_order, !prepared)
    }

    /// Updates a skill's lock target and forwards it to unit motion.
    pub(in crate::fight) fn search_normal_lock_target(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let selected = self.select_lock_replacement(skill_ref, target_search_order)?;
        let idle = selected.is_none();
        let selected = if idle {
            self.select_alive_target(skill_ref, None)?
        } else {
            selected
        };
        let skill = self.skill_mut(skill_ref);
        skill.idle = idle;
        let Some(selected) = selected else {
            skill.drop_lock();
            self.hand_motion_after_lock_search(skill_ref);
            return Ok(false);
        };
        skill.write_lock(Some(selected));
        self.hand_motion_after_lock_search(skill_ref);
        Ok(true)
    }

    /// Enters idle state clearing targets and cooling motion.
    pub(in crate::fight) fn enter_idle_clearing_targets(&mut self, skill_ref: SkillRef) {
        let skill = self.skill_mut(skill_ref);
        skill.drop_lock();
        skill.set_phase(FightSkillPhase::Idle);
        skill.search_target_time = 0;
        skill.set_backswing_finish_step(None);
        skill.set_pending(None);
        if skill.standalone() {
            return;
        }
        self.cool_motion(skill_ref);
    }
}
