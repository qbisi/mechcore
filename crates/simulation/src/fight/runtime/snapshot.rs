//! MCFR world snapshot builders for live units, skills, projectiles,
//! buildings, statistics, and formations.

use super::*;

impl Simulation {
    /// Projects one unit's runtime state into its MCFR snapshot.
    pub(in crate::fight) fn unit_snapshot(&self, id: u64) -> LiveUnitState {
        let mut state = self.actors[&id].snapshot(self.skill_states(id));
        state.production_lines = self.production_line_states(id);
        state.rebirth_count = self.unit_rebirth_count(id);
        state.personal_shield = self.shields.personal_shield_state(id);
        state.siege_elapsed = self.behaviors.siege_elapsed(id);
        state.control = self
            .translations
            .iter()
            .find(|entry| entry.target == id)
            .map(|entry| ControlState {
                progress: entry.progress,
                sources: entry
                    .sources
                    .iter()
                    .map(|source| ObjectRef::new(ObjectKind::Unit, source.owner))
                    .collect(),
            });
        state
    }

    /// Serializes all skill slots of unit `id` for the MCFR world snapshot.
    fn skill_states(&self, id: u64) -> Vec<SkillState> {
        let actor = &self.actors[&id];
        let owner = FightActorRef::Unit(id);
        let slots = actor.skills.total_slots();
        let mut weapons = actor.slot_weapons(self.extra_skills.get(&id).map(Vec::as_slice));
        weapons.sort_by_key(|(slot, weapon)| (*slot, weapon.weapon_index));
        (0..slots)
            .map(|slot| {
                let (held_by, offset) = actor.skills.at_slot(slot);
                let holder = actor.skills.get(held_by);
                let skill = holder.group_skill(offset);
                let skill_ref = SkillRef {
                    owner,
                    slot: held_by,
                };
                let slot_enabled = !self.is_travelling(id) && !skill.disabled;
                let enabled = slot_enabled.then(|| EnabledSkill {
                    lock_target: skill.lock_target.map(FightActorRef::object_ref),
                    attack_target: actor
                        .slot_attack_target(slot)
                        .map(FightActorRef::object_ref),
                    state: recorded_machine_state(
                        &skill.state,
                        self.step_now,
                        math::native_time_units_to_steps(
                            self.skill_rules(skill_ref).cooling_time_units(),
                        ),
                    ),
                    attack_phase: recorded_attack_phase(skill, self.step_now),
                    attack_time: i32::try_from(
                        if self.has_stepped {
                            i64::try_from(self.step_now).unwrap_or(i64::MAX)
                        } else {
                            -1
                        } - skill.attack_time_anchor,
                    )
                    .unwrap_or(i32::MAX),
                    current_attack_interval: i32::try_from(skill.current_attack_interval)
                        .unwrap_or(i32::MAX),
                    attack_count: skill.started_attack_count(),
                    perform_count: i32::try_from(skill.performed_count(self.step_now))
                        .unwrap_or(i32::MAX),
                    attack_range: self.slot_attack_range_q32(skill_ref, offset),
                    splash_range: math::space_to_q32(
                        self.skill_attacker(skill_ref)
                            .expect("skill owner identity is stable")
                            .splash_radius,
                    ),
                    attack_damage: self.slot_normal_damage(actor, skill_ref),
                    weapons: weapons
                        .iter()
                        .filter(|(held, _)| *held == slot)
                        .map(|(_, weapon)| weapon.clone())
                        .collect(),
                });
                SkillState {
                    skill_slot: u16::try_from(slot).expect("skill slot fits u16"),
                    enabled,
                }
            })
            .collect()
    }

    /// Effective attack range for `skill_ref` at group `offset`, in Q32.32 metres.
    pub(in crate::fight) fn slot_attack_range_q32(
        &self,
        skill_ref: SkillRef,
        offset: usize,
    ) -> i64 {
        let FightActorRef::Unit(id) = skill_ref.owner else {
            unreachable!("only a unit records skills")
        };
        match skill_ref.slot {
            SkillSlot::Main => {
                let main = self.main_attack_range_q32(id);
                let addend = self.slot_attack_range(skill_ref, Some(offset))
                    - self.slot_attack_range(skill_ref, Some(0));
                main.saturating_add(math::space_to_q32(addend))
            }
            SkillSlot::Extra(idx) => {
                use mechcore_modpack::skills::{ModifierGroup, RangeChannelScope, RangeSource};
                let actor = &self.actors[&id];
                let extra = &self.extra_skills[&id][idx];
                match extra.policy.range_source {
                    RangeSource::MainPlusOffset { offset } => {
                        let offset_mm = crate::rules::quantize_signed_space(
                            offset,
                            "policy.range_source.offset",
                        )
                        .expect("validated slot range offset");
                        self.main_attack_range_q32(id)
                            .saturating_add(math::space_to_q32(offset_mm))
                    }
                    RangeSource::Own => {
                        if extra.attack.melee
                            || extra.policy.modifiers.range_channel == RangeChannelScope::None
                        {
                            math::space_to_q32(extra.attack.range())
                        } else {
                            let own = (extra.policy.modifiers.group != ModifierGroup::Main)
                                .then_some(extra.skill_corrections.as_slice());
                            actor
                                .stats
                                .extra_attack_range_q32(extra.attack.range(), own)
                                .expect("the layout verified the extra range corrections")
                        }
                    }
                }
            }
        }
    }

    /// Normal snapshot damage for `skill_ref` (always evaluated at ramp step 0
    /// for lasers and control beams).
    fn slot_normal_damage(&self, actor: &Actor, skill_ref: SkillRef) -> i32 {
        if let Some(damage) = self.beam_snapshot_damage(skill_ref) {
            return damage;
        }
        let damage = match skill_ref.slot {
            SkillSlot::Main => match &actor.rules.attack.path {
                // Laser snapshots always report ramp step 0 damage.
                crate::rules::AttackPath::Laser => actor.stats.laser_normal_damage(&actor.rules, 0),
                _ => super::damage::apply_damage_multiplier(
                    actor.stats.normal_damage(&actor.rules),
                    &actor.rules.attack.damage_multipliers,
                    0,
                ),
            },
            SkillSlot::Extra(idx) => {
                let extra = &self.extra_skills[&actor.placement.unit_id][idx];
                match (&extra.attack.path, &extra.damage_amount) {
                    (
                        crate::rules::AttackPath::Laser,
                        Some(mechcore_modpack::skills::DamageAmount::RateOfMain { rate }),
                    ) => self
                        .skill_damage_stats(skill_ref, 0)
                        .expect("the layout verified the extra damage corrections")
                        .ramped_laser_damage(
                            actor.rules.attack.base_damage,
                            &extra.attack.damage_multipliers,
                            (*rate, 0),
                            UnitDomain::Ground,
                            true,
                        ),
                    _ => super::damage::apply_damage_multiplier(
                        self.extra_skill_damage(actor, idx, skill_ref, 0, None)
                            .expect("the layout verified the extra damage corrections"),
                        &extra.attack.damage_multipliers,
                        0,
                    ),
                }
            }
        };
        i32::try_from(damage).unwrap_or(i32::MAX)
    }

    pub(in crate::fight) fn snapshot(&self) -> WorldSnapshot {
        WorldSnapshot {
            live_units: self
                .actors
                .values()
                .filter(|actor| actor.alive())
                .map(|actor| self.unit_snapshot(actor.placement.unit_id))
                .collect(),
            rebirths: self.rebirth_states(),
            projectiles: self.projectiles.iter().map(Projectile::snapshot).collect(),
            buildings: self
                .buildings
                .iter()
                .filter(|building| building_alive(building))
                .map(|building| BuildingState {
                    skill: self.building_skill(building.building_id),
                    ..building.clone()
                })
                .collect(),
            shields: self.shields.snapshots(),
            terrains: self.terrains.snapshots(),
            statistics: self.statistics.recorders.values().copied().collect(),
            formations: self.formation_states(),
        }
    }
}

/// Maps internal skill state to the MCFR [`SkillMachineState`] (reporting
/// `Idle` on the final step of cooling).
pub(in crate::fight) fn recorded_machine_state(
    state: &skill::SkillState,
    step: u64,
    cooling_steps: u64,
) -> SkillMachineState {
    match state {
        skill::SkillState::Cooling { started, .. }
            if step >= started.saturating_add(cooling_steps) =>
        {
            SkillMachineState::Idle
        }
        skill::SkillState::Idle { .. } => SkillMachineState::Idle,
        skill::SkillState::Prepare { .. } => SkillMachineState::Prepare,
        skill::SkillState::Attack(_) => SkillMachineState::Attack,
        skill::SkillState::Cooling { .. } => SkillMachineState::Cooling,
        skill::SkillState::Reloading => SkillMachineState::Reloading,
        skill::SkillState::Lock => SkillMachineState::Lock,
    }
}

/// Maps internal skill attack state to the MCFR [`AttackPhase`] (windup before
/// impact, active release/burst/sweep, or post-attack backswing).
fn recorded_attack_phase(skill: &Skill, step: u64) -> Option<AttackPhase> {
    match skill.state {
        skill::SkillState::Attack(skill::Blow::Before(pending)) => {
            Some(if step.saturating_add(1) >= pending.step {
                AttackPhase::Attacking
            } else {
                AttackPhase::Before
            })
        }
        skill::SkillState::Attack(skill::Blow::After { finish_step }) => {
            (step < finish_step).then_some(AttackPhase::After)
        }
        skill::SkillState::Attack(skill::Blow::Waiting) => match &skill.performer {
            skill::Performer::Projectile { .. } | skill::Performer::RestartProjectile { .. }
                if !skill.performer.done() =>
            {
                Some(AttackPhase::Attacking)
            }
            skill::Performer::Sweep(sweep) if !sweep.over() => Some(AttackPhase::Attacking),
            _ => None,
        },
        _ => None,
    }
}
