//! Preemptive proximity/trigger skills (self-centered area-of-effect, support, rocket punch).
//!
//! A non-permanent preemptive skill starts only when no preemptive skill is
//! already running, the main skill is at rest, its own target is in range, and
//! any kind-specific condition (enemy count within radius, life threshold, or
//! production gate) is met. Upon leaving idle it temporarily locks the main
//! skill, takes control of movement/search, performs its attack, and restores
//! the main skill upon returning to idle.

use super::*;

impl Simulation {
    /// Checks kind-specific start preconditions for a skill (around, rocket
    /// punch, or support); all other skills pass unconditionally.
    pub(in crate::fight) fn may_start_attack(&mut self, skill_ref: SkillRef) -> bool {
        match (self.skill(skill_ref).kind, skill_ref.owner) {
            (SkillKind::Around, _) => self.around_may_start(skill_ref),
            _ if self.rocket_punch(skill_ref).is_some() => self.rocket_punch_may_start(skill_ref),
            (SkillKind::Support, FightActorRef::Unit(actor_id)) => self.support_gate(actor_id),
            (SkillKind::Support, FightActorRef::Building(_)) => false,
            _ => true,
        }
    }

    /// Returns whether `skill_ref` is any preemptive skill (around, support,
    /// rocket punch, or permanent preemptive).
    pub(in crate::fight) fn skill_is_preemptive(&self, skill_ref: SkillRef) -> bool {
        let SkillSlot::Extra(index) = skill_ref.slot else {
            return false;
        };
        let extra = &self.skills(skill_ref.owner).extras[index];
        matches!(extra.skill.kind, SkillKind::Around | SkillKind::Support)
            || extra.rules.preemptive.is_some()
            || extra.rules.rocket_punch.is_some()
    }

    /// Returns whether a non-permanent preemptive skill temporarily replaces
    /// the main skill while active and restores it on returning to idle.
    pub(in crate::fight) fn takes_main_place(&self, skill_ref: SkillRef) -> bool {
        matches!(
            self.skill(skill_ref).kind,
            SkillKind::Around | SkillKind::Support
        ) || self.rocket_punch(skill_ref).is_some()
    }

    /// Returns the rocket-punch config if `skill_ref` is a rocket-punch skill.
    fn rocket_punch(&self, skill_ref: SkillRef) -> Option<&crate::rules::RocketPunch> {
        let SkillSlot::Extra(index) = skill_ref.slot else {
            return None;
        };
        self.skills(skill_ref.owner).extras[index]
            .rules
            .rocket_punch
            .as_ref()
    }

    /// Shared preemptive start check: no preemptive skill active, main skill
    /// at rest, and the skill's own target within attack range.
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

    /// Rocket-punch start check: shared preemptive check, remaining trigger
    /// charges, and current life ratio at or below this trigger's threshold.
    fn rocket_punch_may_start(&self, skill_ref: SkillRef) -> bool {
        let (FightActorRef::Unit(actor_id), SkillSlot::Extra(index)) =
            (skill_ref.owner, skill_ref.slot)
        else {
            return false;
        };
        if !self.preemptive_may_start(skill_ref) {
            return false;
        }
        let actor = &self.actors[&actor_id];
        let extra = &actor.skills.extras[index];
        let Some(punch) = &extra.rules.rocket_punch else {
            return false;
        };
        if extra.punches >= punch.trigger_count {
            return false;
        }
        let max_life = actor.stats.max_life();
        if max_life <= 0 {
            return false;
        }
        let Ok(share_q32) = i64::try_from((i128::from(actor.life) << 32) / i128::from(max_life))
        else {
            return false;
        };
        let condition_q32 = usize::try_from(extra.punches)
            .ok()
            .and_then(|punch_index| punch.life_conditions.get(punch_index))
            .map_or(0, |&condition| crate::rules::readable_q32(condition));
        fpoint_less_or_equal(share_q32, condition_q32)
    }

    /// Proximity-AoE start check: requires at least `target_count` eligible
    /// enemies within `select_radius` of the unit.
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
        // Query enemy unit quadtrees in a square of `select_radius` and count
        // visible live targets whose 3D edge distance is within `select_radius`.
        let radius_q32 = crate::rules::metres_q32(select_radius);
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

    /// Activates a non-permanent preemptive skill upon leaving idle: locks the
    /// main skill and searches a fresh lock for the preemptive skill.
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

    /// Restores the main skill to idle when the owning non-permanent
    /// preemptive skill finishes and re-enters idle.
    pub(in crate::fight) fn preemptive_enters_idle(&mut self, actor_id: u64, index: usize) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        actor
            .skills
            .release_preemption(PreemptionHolder::Extra(index));
    }

    /// Resolves a self-centered area-of-effect splash hit from the owner's position.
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
        if !attacker.attack.self_splash || attacker.splash_radius <= 0 {
            return Err(Error::new(
                "an around skill that splashes about its target is not measured",
            ));
        }
        let (splash_radius, crosses_shields) =
            (attacker.splash_radius, attacker.attack.crosses_shields);
        let amount = self.skill_damage_against(skill_ref, self.domain_of(target))?;
        let skill_slot = u16::try_from(self.skill_slot(skill_ref))
            .map_err(|_| Error::new("a skill slot is outside u16"))?;
        let actor = &self.actors[&actor_id];
        let hit = DamageHit {
            center_q32: (actor.x_q32, actor.z_q32),
            center_y_q32: space_to_q32(unit_height(actor.domain)),
            splash_radius,
            crosses_shields,
            skill_damage: Some(super::super::damage::SkillDamage::Skill { skill_ref }),
            ..DamageHit::of_skill(actor, skill_slot, (target, self.domain_of(target)), amount)
        };
        let struck = self.perform_damage(hit, events)?;
        self.record_ends(struck.ends, events);
        Ok(())
    }
}

/// Returns whether the main skill is at rest for starting a non-permanent
/// preemptive skill: idle, waiting between blows after completing at least one
/// cycle with its performer finished, or finishing backswing on this tick.
impl Simulation {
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
