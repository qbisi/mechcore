//! Skill-slot locking primitives and pooled-ammo / deferred melee-skill hooks.
//!
//! Permanent takeovers (life-threshold charge and ammo-empty melee mode) are
//! driven by declarative `behaviors_v1` machines through the unified
//! [`SkillManager`] preemption arbiter and slot-control actions.

use super::*;

impl Simulation {
    /// Installs any `deferred_on_travel` extra slots on `actor_id` ready at
    /// their sampled intervals; they begin updating on the following tick.
    pub(in crate::fight) fn activate_deferred_slots(&mut self, actor_id: u64) -> Result<()> {
        let added = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .add_deferred_slots();
        let step = i64::try_from(self.step_now).unwrap_or(i64::MAX);
        for index in added {
            let skill_ref = SkillRef {
                owner: FightActorRef::Unit(actor_id),
                slot: SkillSlot::Extra(index),
            };
            let interval = self.draw_attack_interval(skill_ref)?;
            let skill = self.skill_mut(skill_ref);
            skill.current_attack_interval = interval;
            skill.attack_time_step = step;
            skill.attack_time_anchor = step - i64::try_from(interval).unwrap_or(i64::MAX);
        }
        Ok(())
    }

    /// Triggers an immediate `slot_cycle_completed` check when a pooled skill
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
        let pool_id = match skill_ref.slot {
            SkillSlot::Main => actor.rules.main_policy.ammo_pool.as_deref(),
            SkillSlot::Extra(index) => actor.skills.extras[index].rules.policy.ammo_pool.as_deref(),
        };
        if pool_id.is_none_or(|id| !actor.ammo_pools.contains_key(id)) {
            return Ok(());
        }
        self.fsm_slot_cycle_completed(actor_id, events)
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
