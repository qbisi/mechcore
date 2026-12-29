//! Unified main-slot preemption lease helpers, proximity-gated `AoE` strikes,
//! and self-destruct cast execution.

use super::*;
use crate::fight::{
    DamageHit, FightActorRef, SkillRef, SkillSlot,
    combat::damage::SkillDamage,
    math::{native_q32_magnitude_3d, space_to_q32},
    unit_height,
};
use mechcore_mcfr::{EventPayload, QVec3, UnitDeathReason};

/// Durability of a main-slot preemption lease held on [`SkillManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum PreemptionKind {
    /// Temporarily locks `main` while active and unlocks it on release.
    Transient,
    /// Permanently takes over `main`, superseding any running `Transient` lease.
    Permanent,
}

/// Exclusive owner of a main-slot preemption lease on [`SkillManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum PreemptionHolder {
    /// Extra skill at `actor.skills.extras[index]`.
    Extra(usize),
    /// Preemptive unit missile interceptor slot identified by its unique key.
    Interceptor(u64),
}

/// Active main-slot preemption lease stored on [`SkillManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct MainPreemption {
    pub(in crate::fight) holder: PreemptionHolder,
    pub(in crate::fight) kind: PreemptionKind,
}

/// Enters locked state on `skill`, clearing targets, pending blow, and performer.
pub(super) fn lock(skill: &mut Skill) {
    skill.drop_lock();
    skill.shield_target = None;
    skill.attack_target_left = None;
    skill.set_pending(None);
    skill.set_backswing_finish_step(None);
    skill.performer.stop();
    skill.idle = false;
    skill.enter(SkillState::Lock);
    skill.clear_slots();
}

/// Exits locked state into idle, clearing stale targets and resetting search time.
pub(super) fn unlock(skill: &mut Skill) {
    skill.enter(SkillState::Idle { ready_step: None });
    // Clear targets even if an external callback (e.g. team change) already
    // transitioned the skill to idle.
    skill.drop_lock();
    skill.shield_target = None;
    skill.attack_target_left = None;
    skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
}

impl Simulation {
    /// Checks start preconditions for a skill (FSM-gated `on_slot_start_check`,
    /// `SkillKind::Support` production gate, `SkillKind::Around` enemy-count
    /// gate, or any fast-path `transient_preemptive` slot); other skills pass
    /// unconditionally.
    pub(in crate::fight) fn may_start_attack(&mut self, skill_ref: SkillRef) -> Result<bool> {
        if self.behaviors_slot_has_start_check(skill_ref) {
            return self.on_behaviors_slot_start_check(skill_ref);
        }
        match (self.skill(skill_ref).kind, skill_ref.owner) {
            (SkillKind::Support, FightActorRef::Unit(actor_id)) => {
                Ok(self.support_gate(actor_id, skill_ref.slot))
            }
            (SkillKind::Support, FightActorRef::Building(_)) => Ok(false),
            (SkillKind::Around, _) => Ok(self.around_may_start(skill_ref)),
            _ if self.takes_main_place(skill_ref) => Ok(self.preemptive_may_start(skill_ref)),
            _ => Ok(true),
        }
    }

    /// Returns whether `skill_ref` currently holds the unit's main-slot
    /// preemption lease (transient or permanent).
    pub(in crate::fight) fn skill_is_preemptive(&self, skill_ref: SkillRef) -> bool {
        matches!(
            skill_ref.slot,
            SkillSlot::Extra(index)
                if self.skills(skill_ref.owner).active_preemptive_extra() == Some(index)
        )
    }

    /// Returns whether `skill_ref` is a fast-path `transient_preemptive` slot
    /// that temporarily locks `main` on leaving idle and releases it on return.
    pub(in crate::fight) fn takes_main_place(&self, skill_ref: SkillRef) -> bool {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(actor_id), SkillSlot::Extra(index)) => self
                .extra_skills
                .get(&actor_id)
                .and_then(|list| list.get(index))
                .is_some_and(|extra| extra.transient_preemptive),
            _ => false,
        }
    }

    /// Shared preemptive start check: no preemptor holds `main`, `main` is at
    /// rest, and this skill's own attack target lies within attack range.
    fn preemptive_may_start(&self, skill_ref: SkillRef) -> bool {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return false;
        };
        let actor = &self.actors[&actor_id];
        if !actor.skills.can_preempt() {
            return false;
        }
        self.main_skill_at_rest(actor_id)
            && self
                .skill(skill_ref)
                .attack_target()
                .is_some_and(|target| self.target_in_attack_range(skill_ref, target))
    }

    /// Proximity-AoE start check (`CadenceGate::AroundEnemyCount`): requires at
    /// least `target_count` visible live enemy units within `select_radius`.
    fn around_may_start(&self, skill_ref: SkillRef) -> bool {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return false;
        };
        if !self.preemptive_may_start(skill_ref) {
            return false;
        }
        let actor = &self.actors[&actor_id];
        let Some(attacker) = self.skill_attacker(skill_ref) else {
            return false;
        };
        let AttackPath::Around {
            select_radius,
            target_count,
        } = attacker.attack.path
        else {
            return false;
        };
        let Ok(radius_q32) = mechcore_modpack::pack_rules::decimal_to_q32_trunc(select_radius)
        else {
            return false;
        };
        let own_y = space_to_q32(unit_height(actor.domain));
        let found = self
            .mech_quadtrees
            .iter()
            .filter(|(team, _)| **team != actor.placement.team)
            .flat_map(|(_, tree)| tree.query_square(actor.x_q32, actor.z_q32, radius_q32))
            .collect::<Vec<_>>();
        let count = found
            .into_iter()
            .filter_map(FightActorRef::unit_id)
            .filter_map(|id| self.actors.get(&id))
            .filter(|enemy| {
                enemy.alive()
                    && enemy.visibility == Visibility::Normal
                    && attacker.targets.accepts(enemy.domain)
                    && native_q32_magnitude_3d(
                        enemy.x_q32.saturating_sub(actor.x_q32),
                        space_to_q32(unit_height(enemy.domain)).saturating_sub(own_y),
                        enemy.z_q32.saturating_sub(actor.z_q32),
                    )
                    .saturating_sub(space_to_q32(enemy.rules.collision_radius()))
                        <= radius_q32
            })
            .take(usize::try_from(target_count).unwrap_or(usize::MAX))
            .count();
        u32::try_from(count).is_ok_and(|count| count >= target_count)
    }

    /// Acquires a transient main-slot preemption lease when a fast-path
    /// preemptive extra skill leaves idle, then refreshes its target lock.
    pub(in crate::fight) fn preemptive_leaves_idle(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let (FightActorRef::Unit(actor_id), SkillSlot::Extra(index)) =
            (skill_ref.owner, skill_ref.slot)
        else {
            return Ok(());
        };
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let acquired = actor
            .skills
            .try_preempt(PreemptionHolder::Extra(index), PreemptionKind::Transient);
        debug_assert!(
            acquired,
            "transient preemptive left idle while another preemptor held the lock"
        );
        self.search_skill_lock_target(skill_ref, target_search_order)?;
        Ok(())
    }

    /// Releases a fast-path transient preemption lease when its owning extra
    /// skill returns to idle.
    pub(in crate::fight) fn preemptive_enters_idle(&mut self, actor_id: u64, index: usize) {
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            actor
                .skills
                .release_preemption(PreemptionHolder::Extra(index));
        }
    }

    /// Resolves a self-centered area-of-effect strike from the owner's position.
    pub(in crate::fight) fn around_effect(
        &mut self,
        skill_ref: SkillRef,
        target: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return Err(Error::new("a construction's around skill is not supported"));
        };
        let attacker = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("around skill owner is absent"))?;
        if attacker.attack.impact.origin != mechcore_modpack::skills::ImpactOrigin::SelfOrigin
            || attacker.splash_radius <= 0
        {
            return Err(Error::new(
                "an around skill that splashes about its target is not supported",
            ));
        }
        let (splash_radius, crosses_shields, targets) = (
            attacker.splash_radius,
            attacker.attack.crosses_shields,
            attacker.targets,
        );
        let amount = self.skill_damage_against(skill_ref, self.domain_of(target))?;
        let skill_slot = u16::try_from(self.skill_slot(skill_ref))
            .map_err(|_| Error::new("a skill slot is outside u16"))?;
        let (owner_ref, team, x_q32, y_q32, z_q32) = {
            let actor = &self.actors[&actor_id];
            (
                actor.object_ref(),
                actor.placement.team,
                actor.x_q32,
                space_to_q32(unit_height(actor.domain)),
                actor.z_q32,
            )
        };
        let hit = DamageHit {
            cause: None,
            source: Some(owner_ref),
            source_team: team,
            team,
            effect: EffectTarget::Opponent,
            amount,
            provider: Provider::Skill {
                melee: attacker.attack.melee,
            },
            projectile: None,
            skill_slot: Some(skill_slot),
            aimed: Some(target),
            center_q32: (x_q32, z_q32),
            center_y_q32: Some(y_q32),
            strikes_buildings: true,
            splash_radius,
            reach: Reach::Targets(targets),
            skill_damage: Some(SkillDamage::Skill {
                skill_ref,
                slot_offset: 0,
            }),
            kind: HitKind::Primary,
            shield: None,
            crosses_shields,
            shield_damage: None,
        };
        let struck = self.perform_damage(hit, events)?;
        self.extra_hit_effect(
            skill_ref,
            &struck.targets,
            (x_q32, y_q32, z_q32),
            team,
            events,
        )?;
        self.record_ends(struck.ends, events);
        Ok(())
    }

    /// Executes a `SkillKind::Suicide` cast: kills the owner with
    /// [`UnitDeathReason::Suicide`] (unattributed, awarding no loot XP) and
    /// records its pre-suicide HP for deferred death-effect detonation after
    /// final RVO movement.
    pub(in crate::fight) fn self_destruct_cast(
        &mut self,
        skill_ref: SkillRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return Err(Error::new("a construction cannot self-destruct"));
        };
        let (life, turned, team, subject, position) = {
            let unit = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            if !unit.alive() {
                return Ok(());
            }
            let life = unit.life;
            unit.life = 0;
            let turned = unit.placement.team != unit.original_team;
            let position = QVec3 {
                x: unit.x_q32,
                y: space_to_q32(unit_height(unit.domain)),
                z: unit.z_q32,
            };
            (
                life,
                turned,
                unit.placement.team,
                unit.object_ref(),
                position,
            )
        };
        self.dead_actors.push(FightActorRef::Unit(actor_id));
        if turned {
            self.turned_fallen.push(actor_id);
        }
        events.push(event(
            Some(subject),
            Some(subject),
            Some(team),
            None,
            EventPayload::UnitDied {
                position,
                reason: UnitDeathReason::Suicide,
            },
        ));
        self.record_suicide_remaining_life(actor_id, life);
        Ok(())
    }

    /// Returns whether `actor_id`'s main skill is at rest and may be preempted.
    pub(in crate::fight) fn main_skill_at_rest(&self, actor_id: u64) -> bool {
        let main = &self.actors[&actor_id].skills.main;
        match main.state {
            SkillState::Idle { .. } => true,
            SkillState::Attack(Blow::Waiting) => main.perform_count > 0 && main.performer.done(),
            SkillState::Attack(Blow::After { finish_step }) => finish_step <= self.step_now,
            _ => false,
        }
    }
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
        assert_eq!(manager.main.state, SkillState::Lock);
        assert_eq!(manager.active_preemptive_extra(), Some(0));
        assert_eq!(manager.permanent_preemptive_extra(), None);

        // Second transient contender (extra skill or interceptor) is rejected.
        assert!(!manager.try_preempt(PreemptionHolder::Extra(1), PreemptionKind::Transient));
        assert!(!manager.try_preempt(PreemptionHolder::Interceptor(7), PreemptionKind::Transient));

        // Non-holders cannot release the lock.
        assert!(!manager.release_preemption(PreemptionHolder::Extra(1)));
        assert!(!manager.release_preemption(PreemptionHolder::Interceptor(7)));
        assert_eq!(manager.main.state, SkillState::Lock);

        // Only the owning holder releases and unlocks `main`.
        assert!(manager.release_preemption(PreemptionHolder::Extra(0)));
        assert!(manager.can_preempt());
        assert_eq!(manager.active_preemptive_extra(), None);
        assert!(matches!(manager.main.state, SkillState::Idle { .. }));
    }

    #[test]
    fn permanent_preemption_supersedes_transient_and_refuses_release() {
        let mut manager = idle_manager();
        assert!(manager.try_preempt(PreemptionHolder::Interceptor(3), PreemptionKind::Transient));
        assert_eq!(manager.active_preemptive_extra(), None);

        // Permanent takeover supersedes the running transient holder.
        assert!(manager.try_preempt(PreemptionHolder::Extra(2), PreemptionKind::Permanent));
        assert!(manager.has_permanent_preemption());
        assert_eq!(manager.permanent_preemptive_extra(), Some(2));
        assert_eq!(manager.active_preemptive_extra(), Some(2));

        // Neither the superseded transient holder nor the permanent holder can
        // release a permanent takeover, and a second permanent takeover fails.
        assert!(!manager.release_preemption(PreemptionHolder::Interceptor(3)));
        assert!(!manager.release_preemption(PreemptionHolder::Extra(2)));
        assert!(!manager.try_preempt(PreemptionHolder::Extra(1), PreemptionKind::Permanent));
        assert_eq!(manager.main.state, SkillState::Lock);
    }
}
