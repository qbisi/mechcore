//! Skill bindings and ordered deferred death effects.
use super::*;
use mechcore_document::behaviors::SkillEffect;

#[derive(Debug, Clone, Copy)]
pub(super) struct DeferredDeath {
    idx: usize,
    /// Only a self-destructing actor finishes its movement before cleanup.
    remaining_life: Option<i64>,
}

impl Actor {
    pub(super) fn effect_slot(&self, effect: SkillEffect) -> Option<SkillSlot> {
        match effect {
            SkillEffect::Explosion if self.rules.explosion.is_some() => Some(SkillSlot::Main),
            SkillEffect::Explosion => self
                .skills
                .extras
                .iter()
                .position(|s| s.rules.explosion.is_some())
                .map(SkillSlot::Extra),
        }
    }
}

impl FsmMatch {
    pub(super) fn slot(self) -> SkillSlot {
        match self {
            Self::Skill(slot) => slot,
            _ => SkillSlot::Main,
        }
    }
}

impl Simulation {
    pub(super) fn skill_value(&self, idx: usize, val: CompiledValue) -> i64 {
        use crate::rules::ExplosionDamage;
        let inst = &self.fsm.instances[idx];
        let actor = &self.actors[&inst.unit];
        let (config, attack) = match inst.binding.slot() {
            SkillSlot::Main => (actor.rules.explosion.as_ref(), &actor.rules.attack),
            SkillSlot::Extra(i) => {
                let extra = &actor.skills.extras[i];
                (extra.rules.explosion.as_ref(), &extra.rules.attack)
            }
        };
        let config = config.expect("bound skill effect");
        match val {
            CompiledValue::SkillDamageBasis => match config.damage {
                ExplosionDamage::Attack => 0,
                ExplosionDamage::MaxLife => 1,
                ExplosionDamage::CurrentLife => 2,
            },
            CompiledValue::SkillMultiplier => crate::rules::metres_q32(config.damage_multiplier),
            CompiledValue::SkillSplash => space_to_q32(attack.splash_radius()),
            CompiledValue::SkillFriendlyFire => i64::from(config.friendly_fire),
            _ => unreachable!("skill field"),
        }
    }

    pub(in crate::fight) fn fsm_release_skill(
        &mut self,
        skill: SkillRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let unit = skill
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction cannot self-destruct"))?;
        let mut matched = false;
        if let Some(indices) = self.fsm.by_unit.get(&unit).cloned() {
            for &idx in indices.iter() {
                let binding = self.fsm.instances[idx].binding;
                if matches!(binding, FsmMatch::Skill(slot) if slot == skill.slot) {
                    matched = true;
                    self.dispatch_with_context(
                        idx,
                        FsmEvent::SkillRelease,
                        0,
                        Some(&mut area::ActionContext::SkillRelease(events)),
                    )?;
                }
            }
        }
        if !matched {
            return Err(Error::new("missing skill_release binding"));
        }
        Ok(())
    }

    pub(super) fn queue_death_effect(&mut self, idx: usize, remaining_life: Option<i64>) {
        self.fsm.pending_deaths.push(DeferredDeath {
            idx,
            remaining_life,
        });
    }

    pub(super) fn self_destruct(&mut self, idx: usize, events: &mut Vec<Event>) {
        let actor_id = self.fsm.instances[idx].unit;
        let unit = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if !unit.alive() {
            return;
        }
        let life = unit.life;
        unit.life = 0;
        let turned = unit.placement.team != unit.original_team;
        let position = QVec3 {
            x: unit.x_q32,
            y: space_to_q32(unit_height(unit.domain)),
            z: unit.z_q32,
        };

        // Queue every death (including suicide) for deferred death cleanup,
        // which runs after the explosion and clears buffs before deactivating effects.
        self.dead_actors.push(FightActorRef::Unit(actor_id));
        // Converted units return to their original side on death regardless of cause.
        if turned {
            self.turned_fallen.push(actor_id);
        }
        // Unattributed suicide awards no experience.
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        events.push(event(
            Some(subject),
            Some(subject),
            Some(unit.placement.team),
            None,
            EventPayload::UnitDied {
                position,
                reason: mechcore_mcfr::UnitDeathReason::Suicide,
            },
        ));
        self.queue_death_effect(idx, Some(life));
    }

    pub(in crate::fight) fn suicided_this_tick(&self, id: u64) -> bool {
        self.fsm
            .pending_deaths
            .iter()
            .any(|d| d.remaining_life.is_some() && self.fsm.instances[d.idx].unit == id)
    }

    pub(in crate::fight) fn drop_queued_death_effects(&mut self, id: u64) {
        self.fsm
            .pending_deaths
            .retain(|d| self.fsm.instances[d.idx].unit != id);
    }

    /// New deaths append to the same queue, behind all earlier deaths.
    pub(in crate::fight) fn step_death_effects(&mut self, events: &mut Vec<Event>) -> Result<()> {
        let mut next = 0;
        while let Some(&DeferredDeath {
            idx,
            remaining_life,
        }) = self.fsm.pending_deaths.get(next)
        {
            next += 1;
            let actor_id = self.fsm.instances[idx].unit;
            if remaining_life.is_some() {
                // It died where its last move left it.
                let unit = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                unit.exit_fight_on_death();
                for event in &mut *events {
                    if event.subject == Some(unit.object_ref())
                        && let EventPayload::UnitDied { position, .. } = &mut event.payload
                    {
                        position.x = unit.x_q32;
                        position.z = unit.z_q32;
                    }
                }
            }

            let mut struck = Struck::default();
            self.dispatch_with_context(
                idx,
                FsmEvent::DeathEffect,
                0,
                Some(&mut area::ActionContext::Hit(area::HitContext {
                    center: area::Center::Owner {
                        remaining_life: remaining_life.unwrap_or(0),
                    },
                    events,
                    ends: &mut struck,
                })),
            )?;
            let mut ends = Vec::new();
            self.record_ends(struck.ends, &mut ends);
            self.fallen_buildings.extend(ends);
        }
        self.fsm.pending_deaths.clear();
        Ok(())
    }

    pub(super) fn create_skill_terrain(&mut self, idx: usize) -> Result<()> {
        let inst = &self.fsm.instances[idx];
        let actor = &self.actors[&inst.unit];
        if let SkillSlot::Extra(i) = inst.binding.slot()
            && let Some(fire) = actor.skills.extras[i].dead_fire
        {
            let skill = actor.skills.extras[i].rules.skill;
            self.add_terrain(
                (0, &format!("explosion skill {skill}")),
                actor.placement.team,
                fire,
                (
                    actor.x_q32,
                    space_to_q32(unit_height(actor.domain)),
                    actor.z_q32,
                ),
                mechcore_mcfr::TerrainOrigin::Unit {
                    owner: actor.object_ref(),
                },
            )?;
        }
        Ok(())
    }
}
