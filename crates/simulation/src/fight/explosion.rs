//! On-death explosion skills and on-death explosion technologies.
//!
//! Units with an explosion skill register their death blast on entering combat
//! so they explode however they die. Triggering the suicide skill sets the
//! unit's life to zero while preserving `last_life_before_suicide`; during the
//! dead-effect phase, the blast damages targets within its splash radius (plus
//! the unit's collision radius), optionally including allies, and optionally
//! spawns fire terrain at the death position.
//!
//! On-death explosion technologies use the same dead-effect pipeline with
//! level-indexed range and damage multiplier (e.g. scaled from max life).

use super::*;

/// What sets off a unit's death: one of its skills, an explosion, by its
/// slot, or a technology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum DeadBlast {
    Skill(SkillSlot),
    Technology,
}

impl Simulation {
    /// The explosion a unit's death sets off, if one of its skills is an
    /// explosion or a technology makes its death one.
    pub(in crate::fight) fn explosion_of(&self, actor_id: u64) -> Option<DeadBlast> {
        let actor = &self.actors[&actor_id];
        let blast = if actor.rules.explosion.is_some() {
            Some(DeadBlast::Skill(SkillSlot::Main))
        } else {
            actor
                .skills
                .extras
                .iter()
                .position(|extra| extra.rules.explosion.is_some())
                .map(|index| DeadBlast::Skill(SkillSlot::Extra(index)))
                .or_else(|| {
                    actor
                        .placement
                        .effects
                        .single
                        .dead_explosion
                        .is_some()
                        .then_some(DeadBlast::Technology)
                })
        };
        blast.filter(|blast| match *blast {
            DeadBlast::Skill(slot) => actor.skills.get(slot).dead_explosion_enabled,
            DeadBlast::Technology => true,
        })
    }

    /// Returns whether `actor_id`'s death queues its explosion. Main-skill
    /// explosions always queue; technology and extra-skill explosions require
    /// either invincibility or technologies to be enabled at the moment of death.
    pub(in crate::fight) fn explodes_on_death(&self, actor_id: u64) -> bool {
        let actor = &self.actors[&actor_id];
        self.explosion_of(actor_id).is_some_and(|blast| {
            actor.invincible()
                || !actor.technology_disabled()
                || blast == DeadBlast::Skill(SkillSlot::Main)
        })
    }

    /// Executes a suicide skill attack: records remaining life and sets life
    /// to zero without overwriting prior damage attribution. The unit's RVO
    /// agent still completes its movement step for this tick, and the death
    /// position, explosion, and fire resolve where that movement ends.
    pub(in crate::fight) fn suicide(
        &mut self,
        skill_ref: SkillRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction's suicide is not supported"))?;
        let unit = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if !unit.alive() {
            return Ok(());
        }
        unit.last_life_before_suicide = unit.life;
        unit.life = 0;
        let turned = unit.placement.team != unit.original_team;
        let position = QVec3 {
            x: unit.x_q32,
            y: space_to_q32(unit_height(unit.domain)),
            z: unit.z_q32,
        };
        self.dead_explosions.push((actor_id, true));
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
        Ok(())
    }

    /// Whether a unit took its own life on this update, and still moves.
    pub(in crate::fight) fn suicided_this_tick(&self, actor_id: u64) -> bool {
        self.dead_explosions.contains(&(actor_id, true))
    }

    /// Steps all queued on-death explosions in death order; any exploding unit
    /// killed by an explosion chains on the same tick.
    pub(in crate::fight) fn step_dead_explosions(&mut self, events: &mut Vec<Event>) -> Result<()> {
        let mut next = 0;
        while next < self.dead_explosions.len() {
            let (actor_id, suicide) = self.dead_explosions[next];
            next += 1;
            self.explode(actor_id, suicide, events)?;
        }
        self.dead_explosions.clear();
        Ok(())
    }

    /// Executes one queued on-death explosion.
    fn explode(&mut self, actor_id: u64, suicide: bool, events: &mut Vec<Event>) -> Result<()> {
        // Keep admission before the suicide's death cleanup; an unregistered
        // suicide still takes its final movement and publishes its death.
        let blast = self.explosion_of(actor_id);
        if suicide {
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
        let Some(blast) = blast else {
            return Ok(());
        };
        let actor = &self.actors[&actor_id];
        // Recheck technology disable status at execution time (after post-hit
        // effects on the lethal hit); earlier queuing alone is not sufficient.
        if blast != DeadBlast::Skill(SkillSlot::Main) && actor.technology_disabled() {
            return Ok(());
        }
        let Blast {
            damage,
            multiplier_q32,
            friendly_fire,
            splash_radius,
            skill_ref,
            dead_fire,
        } = blast_numbers(actor, actor_id, blast);
        // Explosion splash radius is the unit's collision radius plus the blast range.
        let splash_radius = splash_radius.saturating_add(actor.rules.collision_radius());
        let reach = Reach::Targets(
            self.skill_attacker(skill_ref)
                .map_or(actor.rules.attack.targets, |attacker| attacker.targets),
        );
        // Blast damage uses the unit's original deployment team even if converted.
        let team = actor.original_team;
        let center_y_q32 = space_to_q32(unit_height(actor.domain));
        let (x_q32, z_q32) = (actor.x_q32, actor.z_q32);
        // Base damage source: pre-suicide life (0 if killed externally),
        // current max life, or the explosion skill's attack damage.
        let base = match damage {
            crate::rules::ExplosionDamage::CurrentLife if suicide => actor.last_life_before_suicide,
            crate::rules::ExplosionDamage::CurrentLife => 0,
            crate::rules::ExplosionDamage::MaxLife => actor.stats.max_life(),
            crate::rules::ExplosionDamage::Attack => self
                .skill_attacker(skill_ref)
                .map_or(0, |attacker| attacker.attack_damage),
        };
        let amount = q32_mul(base << 32, multiplier_q32) >> 32;
        if amount > 0 {
            let hit = DamageHit {
                cause: None,
                source: Some(actor.object_ref()),
                source_team: team,
                team,
                effect: if friendly_fire {
                    EffectTarget::Both
                } else {
                    EffectTarget::Opponent
                },
                amount,
                provider: Provider::Other,
                direct_hit: false,
                projectile: None,
                skill_slot: None,
                aimed: None,
                center_q32: (x_q32, z_q32),
                center_y_q32,
                shield: None,
                intercept_shields: true,
                crosses_shields: false,
                strikes_buildings: true,
                splash_radius,
                fire: false,
                shield_damage: None,
                reach,
                skill_damage: None,
            };
            let struck = self.perform_damage(hit, events)?;
            // Deaths and falls caused by dead-effect explosions are recorded
            // after projectile hits of the same tick.
            let mut ends = Vec::new();
            self.record_ends(struck.ends, &mut ends);
            self.fallen_buildings.extend(ends);
        }
        // Spawn on-death fire under the unit's current team at death (so a
        // converted unit leaves fire belonging to its new team).
        if let Some(fire) = dead_fire {
            // The terrain provider key is the shared explosion skill ID
            // (team-neutral key 0), while the spawned terrain belongs to the dying unit's team.
            let actor = &self.actors[&actor_id];
            let skill = match skill_ref.slot {
                SkillSlot::Main => actor.rules.main_skill,
                SkillSlot::Extra(index) => actor.skills.extras[index].rules.skill,
            };
            let origin = mechcore_mcfr::TerrainOrigin::Unit {
                owner: actor.object_ref(),
            };
            self.add_terrain(
                (0, &format!("explosion skill {skill}")),
                actor.placement.team,
                fire,
                (x_q32, center_y_q32, z_q32),
                origin,
            )?;
        }
        Ok(())
    }
}

/// An explosion skill's explosion, its attack and the fire its unit's death
/// leaves: a main skill's leaves none.
fn explosion_skill(
    actor: &Actor,
    slot: SkillSlot,
) -> (
    &crate::rules::ExplosionConfig,
    &crate::rules::AttackConfig,
    Option<crate::layout::TerrainSpec>,
) {
    let (explosion, attack, dead_fire) = match slot {
        SkillSlot::Main => (actor.rules.explosion.as_ref(), &actor.rules.attack, None),
        SkillSlot::Extra(index) => {
            let extra = &actor.skills.extras[index];
            (
                extra.rules.explosion.as_ref(),
                &extra.rules.attack,
                extra.dead_fire,
            )
        }
    };
    (
        explosion.expect("an explosion skill has its explosion"),
        attack,
        dead_fire,
    )
}

/// What a unit's blast strikes with.
struct Blast {
    damage: crate::rules::ExplosionDamage,
    multiplier_q32: i64,
    friendly_fire: bool,
    /// Metres beyond the unit's radius, in space units.
    splash_radius: i64,
    /// The skill whose attacker answers its targets and its attack damage.
    skill_ref: SkillRef,
    dead_fire: Option<crate::layout::TerrainSpec>,
}

/// The numbers of an explosion skill's blast or a technology's.
fn blast_numbers(actor: &Actor, actor_id: u64, blast: DeadBlast) -> Blast {
    let owner = FightActorRef::Unit(actor_id);
    match blast {
        DeadBlast::Skill(slot) => {
            let (explosion, attack, dead_fire) = explosion_skill(actor, slot);
            Blast {
                damage: explosion.damage,
                multiplier_q32: crate::rules::metres_q32(explosion.damage_multiplier),
                friendly_fire: explosion.friendly_fire,
                splash_radius: attack.splash_radius(),
                skill_ref: SkillRef { owner, slot },
                dead_fire,
            }
        }
        // Level-indexed range and damage multiplier, using the unit's main
        // skill target domains.
        DeadBlast::Technology => {
            let source = actor
                .placement
                .effects
                .single
                .dead_explosion
                .as_ref()
                .expect("a technology's blast has its source");
            let level = actor.placement.level;
            Blast {
                damage: source.damage,
                multiplier_q32: super::burrow::level_value(&source.multiplier, level),
                friendly_fire: source.hits_allies,
                splash_radius: q32_to_space_rounded(super::burrow::level_value(
                    &source.range,
                    level,
                )),
                skill_ref: SkillRef {
                    owner,
                    slot: SkillSlot::Main,
                },
                dead_fire: None,
            }
        }
    }
}
