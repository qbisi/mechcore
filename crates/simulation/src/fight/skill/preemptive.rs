//! Permanent preemptive skills (life-threshold and ammo-empty melee modes).
//!
//! A permanent preemptive skill starts locked at fight entry. Once its
//! trigger condition is satisfied, it permanently locks the main skill (and
//! any incompatible extra skills), applies its buff or transition modifiers,
//! and becomes the unit's primary target-searching and movement-driving skill.

use super::*;
use crate::data::{Channel, Correction, Entry, Index};

/// Overlay source tag for permanent preemptive buff entries.
const PREEMPTIVE_SOURCE: &str = "preemptive";

/// Q32.32 equality tolerance in raw units used by life-ratio threshold checks.
const FPOINT_EPSILON: i64 = 43;

impl Simulation {
    /// Installs a melee-mode skill on `actor_id` ready at its sampled interval;
    /// it begins updating on the following tick.
    pub(in crate::fight) fn add_melee_owner(&mut self, actor_id: u64) -> Result<()> {
        let Some(index) = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .add_melee_skill()
        else {
            return Ok(());
        };
        let skill_ref = SkillRef {
            owner: FightActorRef::Unit(actor_id),
            slot: SkillSlot::Extra(index),
        };
        let interval = self.draw_attack_interval(skill_ref)?;
        let step = i64::try_from(self.step_now).unwrap_or(i64::MAX);
        let skill = self.skill_mut(skill_ref);
        skill.current_attack_interval = interval;
        skill.attack_time_step = step;
        skill.attack_time_anchor = step - i64::try_from(interval).unwrap_or(i64::MAX);
        Ok(())
    }

    /// The unit's permanent preemptive skill, its index among its extra
    /// skills.
    pub(in crate::fight) fn permanent_preemptive(&self, actor_id: u64) -> Option<usize> {
        self.actors[&actor_id]
            .skills
            .extras
            .iter()
            .position(|extra| extra.rules.preemptive.is_some())
    }

    /// Triggers an immediate ammo-empty preemptive check when a pooled skill
    /// completes a blow cycle, before its weapon rotates.
    pub(in crate::fight) fn check_ammo_on_idle(
        &mut self,
        skill_ref: SkillRef,
        performed_before: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return Ok(());
        };
        if self.skill(skill_ref).perform_count <= performed_before {
            return Ok(());
        }
        let actor = &self.actors[&actor_id];
        let pooled = match skill_ref.slot {
            SkillSlot::Main => true,
            SkillSlot::Extra(index) => actor.skills.extras[index].rules.loading_type,
        };
        if !pooled || actor.ammo.is_none() {
            return Ok(());
        }
        self.update_preemptive(actor_id, events)
    }

    /// Evaluates an inactive permanent preemptive skill after the unit's
    /// skills update and activates it if its condition holds.
    pub(in crate::fight) fn update_preemptive(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = &self.actors[&actor_id];
        if actor.skills.has_permanent_preemption() || !actor.alive() {
            return Ok(());
        }
        let Some(index) = self.permanent_preemptive(actor_id) else {
            return Ok(());
        };
        let preemptive = actor.skills.extras[index]
            .rules
            .preemptive
            .clone()
            .expect("a permanent preemptive skill has its condition");
        // Ammo-empty melee mode cannot be disabled by EMP.
        if let Some(ammo_empty) = &preemptive.ammo_empty {
            if actor.ammo.is_none_or(|rounds| rounds > 0) {
                return Ok(());
            }
            return self.activate_melee(actor_id, index, ammo_empty, events);
        }
        // Life-threshold permanent preemptive skills are gated by technology disable.
        if actor.technology_disabled() {
            return Ok(());
        }
        let (Some(life_below), Some(buff)) = (preemptive.life_below, preemptive.buff) else {
            return Err(Error::new(format!(
                "unit {actor_id}'s permanent preemptive skill names no condition"
            )));
        };
        // Compare current life ratio against the configured threshold with Q32.32 tolerance.
        let max_life = actor.stats.max_life().max(1);
        let share_q32 = i64::try_from((i128::from(actor.life) << 32) / i128::from(max_life))
            .map_err(|_| Error::new("a unit's share of its life is outside i64"))?;
        let condition_q32 = crate::rules::metres_q32(life_below);
        if share_q32 > condition_q32 && share_q32 - condition_q32 > FPOINT_EPSILON {
            return Ok(());
        }
        let team = actor.placement.team;
        let object = actor.object_ref();
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        // Activate permanent preemptive skill and lock the main skill.
        let acquired = actor
            .skills
            .try_preempt(PreemptionHolder::Extra(index), PreemptionKind::Permanent);
        debug_assert!(
            acquired,
            "permanent preemptive activated while another permanent takeover is active"
        );
        // Replace any active waypoint command and point motion at this skill.
        actor.command = None;
        actor.motion.attacker = SkillSlot::Extra(index);
        // Transition through lock to idle immediately, resetting the search timer.
        let skill = &mut actor.skills.extras[index].skill;
        lock(skill);
        unlock(skill);
        self.enter_motion_idle(actor_id);
        // Apply the permanent preemptive skill's self-buff.
        let mut spec = buff;
        spec.disables_technology = false;
        spec.life_change_rate = 0;
        let row = super::super::tower::BuffRow::from_spec(
            spec,
            u32::try_from(seconds_q32_to_steps(spec.duration_q32)).unwrap_or(u32::MAX),
            u32::try_from(seconds_q32_to_steps(spec.step_q32)).unwrap_or(u32::MAX),
            PREEMPTIVE_SOURCE,
            [
                Correction::Value(
                    spec.move_speed_value * crate::rules::SPACE_UNITS_PER_METER_SCALE,
                ),
                super::super::tower::rate(spec.move_speed_rate),
            ]
            .into_iter()
            .filter(|correction| !correction.neutral())
            .map(|correction| Entry {
                index: Index::MoveSpeed,
                source: PREEMPTIVE_SOURCE.into(),
                correction,
            })
            .collect(),
        );
        self.write_buff(actor_id, Some(object), team, &row, events)?;
        Ok(())
    }
}

impl Simulation {
    /// Activates an ammo-empty melee mode: locks main and incompatible extra
    /// skills, restores life if configured, disables independent turret body
    /// rotation, stops motion, and schedules the transition timer.
    fn activate_melee(
        &mut self,
        actor_id: u64,
        index: usize,
        ammo_empty: &crate::rules::AmmoEmpty,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let step_now = self.step_now;
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let acquired = actor
            .skills
            .try_preempt(PreemptionHolder::Extra(index), PreemptionKind::Permanent);
        debug_assert!(
            acquired,
            "melee mode activated while another permanent takeover is active"
        );
        actor.motion.attacker = SkillSlot::Extra(index);
        lock(&mut actor.skills.extras[index].skill);
        for extra in &mut actor.skills.extras {
            if ammo_empty.incompatible.contains(&extra.rules.skill) {
                lock(&mut extra.skill);
            }
        }
        actor.melee_transition_at = Some(
            step_now
                + seconds_q32_to_steps(crate::rules::metres_q32(ammo_empty.transition))
                    .saturating_sub(u64::from(self.updating_timers)),
        );
        self.timers.stop(timers::Callback::Melee(actor_id));
        self.timers.start(timers::Callback::Melee(actor_id));
        // Lock independent turret body to current chassis heading; the unit
        // rotates and aims from its root thereafter.
        let body = actor.body_rotation_q32;
        if actor.has_body()
            && let Some(weapon) = actor.skills.main.weapon_rotations_q32.first_mut()
        {
            *weapon = body;
        }
        actor.body_disabled = true;
        actor.motion.state = MotionState::Stopped;
        let melee = actor.placement.effects.single.melee;
        if let Some(melee) = melee.filter(|melee| melee.recovers_life) {
            let actor = &self.actors[&actor_id];
            let max_life = actor.stats.max_life();
            if melee.recovery_ignores_disable {
                self.force_add_life(actor_id, max_life);
            } else {
                self.add_life(actor_id, max_life, events)?;
            }
        }
        Ok(())
    }

    /// Timer callback completing melee-mode transition: unlocks the melee
    /// skill, applies melee life/speed/damage overlays, and enters idle motion.
    pub(in crate::fight) fn finish_melee_transition(
        &mut self,
        actor_id: u64,
        step: u64,
    ) -> Result<bool> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("a timer's owner remains present");
        let Some(at) = actor.melee_transition_at else {
            return Ok(false);
        };
        if at > step {
            return Ok(true);
        }
        actor.melee_transition_at = None;
        if !actor.alive() {
            return Ok(false);
        }
        let Some(index) = actor.skills.permanent_preemptive_extra() else {
            return Ok(false);
        };
        unlock(&mut actor.skills.extras[index].skill);
        if let Some(melee) = actor.placement.effects.single.melee {
            for (channel, entry) in melee_entries(melee) {
                actor.stats.overlays.channel(channel).write(entry);
            }
            actor.melee_written = true;
            actor.refresh_life_data()?;
        }
        self.enter_motion_idle(actor_id);
        Ok(false)
    }
}

/// Overlay source tag for melee-mode stat modifiers.
const MELEE_SOURCE: &str = "melee mode";

/// Stat overlay entries written when a melee-mode transition completes:
/// max-life rate, flat move speed bonus, and attack-damage rate.
fn melee_entries(melee: crate::modifier::MeleeMode) -> [(Channel, Entry); 3] {
    [
        (
            Channel::Unit,
            Entry {
                index: Index::MaxLife,
                source: MELEE_SOURCE.into(),
                correction: super::super::tower::rate(melee.life_rate_q32),
            },
        ),
        (
            Channel::Unit,
            Entry {
                index: Index::MoveSpeed,
                source: MELEE_SOURCE.into(),
                correction: Correction::Value(
                    melee.speed_value * crate::rules::SPACE_UNITS_PER_METER_SCALE,
                ),
            },
        ),
        (
            Channel::Skill,
            Entry {
                index: Index::AttackDamage,
                source: MELEE_SOURCE.into(),
                correction: super::super::tower::rate(melee.damage_rate_q32),
            },
        ),
    ]
}

impl Actor {
    /// Withdraws melee-mode stat overlays on fight exit while preserving life ratio.
    pub(in crate::fight) fn exit_melee_mode(&mut self) -> Result<()> {
        let Some(melee) = self.placement.effects.single.melee else {
            return Ok(());
        };
        if !std::mem::take(&mut self.melee_written) {
            return Ok(());
        }
        for (channel, entry) in melee_entries(melee) {
            self.stats.overlays.channel(channel).remove(entry);
        }
        self.refresh_life_data()
    }
}

/// Enters locked state on a skill, clearing its lock, attack target, and performer.
pub(super) fn lock(skill: &mut Skill) {
    skill.drop_lock();
    skill.target_shield = None;
    skill.attack_target_left = None;
    skill.performer.stop();
    skill.idle = false;
    skill.enter(SkillState::Locked);
}

/// Exits locked state into idle, clearing stale targets and resetting the search timer.
pub(super) fn unlock(skill: &mut Skill) {
    skill.enter(SkillState::Idle { ready_step: None });
    // Clear targets even if an external callback already transitioned to idle.
    skill.drop_lock();
    skill.target_shield = None;
    skill.attack_target_left = None;
    skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_manager() -> SkillManager {
        SkillManager::new(Skill::new(vec![0], None, None, SkillKind::Strike))
    }

    #[test]
    fn transient_preemption_enforces_exclusive_holder_ownership() {
        let mut manager = idle_manager();
        assert!(manager.can_preempt());
        assert!(manager.try_preempt(PreemptionHolder::Extra(0), PreemptionKind::Transient));
        assert!(!manager.can_preempt());
        assert_eq!(manager.main.state, SkillState::Locked);
        assert_eq!(manager.active_preemptive_extra(), Some(0));
        assert_eq!(manager.permanent_preemptive_extra(), None);

        // Second transient contender (extra skill or interceptor) is rejected.
        assert!(!manager.try_preempt(PreemptionHolder::Extra(1), PreemptionKind::Transient));
        assert!(!manager.try_preempt(PreemptionHolder::Interceptor(7), PreemptionKind::Transient));

        // Non-holders cannot release the lock.
        assert!(!manager.release_preemption(PreemptionHolder::Extra(1)));
        assert!(!manager.release_preemption(PreemptionHolder::Interceptor(7)));
        assert_eq!(manager.main.state, SkillState::Locked);

        // Only the owning holder releases and unlocks `main`.
        assert!(manager.release_preemption(PreemptionHolder::Extra(0)));
        assert!(manager.can_preempt());
        assert!(matches!(
            manager.main.state,
            SkillState::Idle { ready_step: None }
        ));
    }

    #[test]
    fn permanent_preemption_supersedes_transient_and_blocks_releases() {
        let mut manager = idle_manager();
        assert!(manager.try_preempt(PreemptionHolder::Interceptor(3), PreemptionKind::Transient));
        assert_eq!(manager.active_preemptive_extra(), None);

        // Permanent takeover supersedes a running transient holder.
        assert!(manager.try_preempt(PreemptionHolder::Extra(2), PreemptionKind::Permanent));
        assert!(manager.has_permanent_preemption());
        assert_eq!(manager.permanent_preemptive_extra(), Some(2));
        assert_eq!(manager.active_preemptive_extra(), Some(2));

        // Superseded transient holder and permanent holder cannot unlock `main`.
        assert!(!manager.release_preemption(PreemptionHolder::Interceptor(3)));
        assert!(!manager.release_preemption(PreemptionHolder::Extra(2)));
        assert_eq!(manager.main.state, SkillState::Locked);

        // New transient or permanent contenders are rejected while permanent holds.
        assert!(!manager.try_preempt(PreemptionHolder::Interceptor(3), PreemptionKind::Transient));
        assert!(!manager.try_preempt(PreemptionHolder::Extra(0), PreemptionKind::Transient));
        assert!(!manager.try_preempt(PreemptionHolder::Extra(1), PreemptionKind::Permanent));
    }
}
