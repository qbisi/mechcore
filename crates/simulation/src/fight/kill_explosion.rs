//! On-kill explosion hit effect.
//!
//! After a hit from an eligible skill on a unit with a kill-explosion modifier
//! (unless technologies are disabled and the source can be disabled), iterates
//! struck targets in hit order, skipping non-units. While each visited unit is
//! dead and its last damage source is the skill owner, it explodes; the first
//! surviving unit or unit killed by another source terminates the walk, so
//! later targets do not explode.
//!
//! Each explosion deals the level-indexed explosion damage (optionally scaled
//! by tower attack-damage buffs) in the dead unit's domain within `source.range`
//! around its death position, hitting enemies (or both sides if `hits_allies`
//! is set). If `chains` is enabled, units struck by an explosion are walked in
//! hit order and explode in turn while dead and killed by that explosion.

use super::*;
use crate::{data::Index, modifier::KillExplosion};

impl Simulation {
    /// Triggers kill explosions for targets killed by `owner`'s skill in
    /// `slot`, returning all resulting deaths and building falls.
    pub(in crate::fight) fn explode_kills(
        &mut self,
        owner: u64,
        slot: u16,
        targets: &[FightActorRef],
        events: &mut Vec<Event>,
    ) -> Result<Struck> {
        let mut ends = Struck::default();
        let Some(actor) = self.actors.get(&owner) else {
            return Ok(ends);
        };
        let Some(source) = actor.placement.effects.single.kill_explosion.clone() else {
            return Ok(ends);
        };
        if (source.can_disable && actor.technology_disabled())
            || !actor.corrected_skill_slots().contains(&usize::from(slot))
        {
            return Ok(ends);
        }
        let killer = Some(actor.object_ref());
        for &target in targets {
            let FightActorRef::Unit(unit) = target else {
                continue;
            };
            let dead = &self.actors[&unit];
            if dead.alive() || dead.last_damage_source.and_then(|(source, _)| source) != killer {
                break;
            }
            self.explode_kill(owner, &source, unit, &mut ends, events)?;
        }
        Ok(ends)
    }

    /// Resolves a single kill explosion around `unit`, recursively chaining
    /// explosions if `source.chains` is enabled.
    fn explode_kill(
        &mut self,
        owner: u64,
        source: &KillExplosion,
        unit: u64,
        ends: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = &self.actors[&owner];
        // Level-indexed damage (1-based), clamping to the last entry if above range.
        let damage = usize::try_from(actor.placement.level - 1)
            .ok()
            .and_then(|index| source.damage.get(index))
            .or_else(|| source.damage.last())
            .copied()
            .unwrap_or_default();
        let amount = if source.buffed {
            actor.stats.overlays.scaled_by_buffs_of(
                super::tower::SOURCE,
                Index::AttackDamage,
                damage,
            )
        } else {
            damage
        };
        let team = actor.placement.team;
        let dead = &self.actors[&unit];
        let hit = DamageHit {
            cause: None,
            source: Some(actor.object_ref()),
            source_team: team,
            team,
            effect: if source.hits_allies {
                EffectTarget::Both
            } else {
                EffectTarget::Opponent
            },
            amount,
            provider: Provider::Other,
            direct_hit: false,
            projectile: None,
            skill_slot: None,
            aimed: Some(FightActorRef::Unit(unit)),
            center_q32: (dead.x_q32, dead.z_q32),
            center_y_q32: space_to_q32(unit_height(dead.domain)),
            shield: None,
            intercept_shields: true,
            crosses_shields: false,
            strikes_buildings: true,
            splash_radius: source.range,
            fire: false,
            shield_damage: None,
            reach: Reach::Domain(dead.domain),
            skill_damage: None,
        };
        let struck = self.perform_damage(hit, events)?;
        let targets = struck.targets.clone();
        let deaths = struck
            .deaths
            .iter()
            .map(|&(dead, _)| dead)
            .collect::<Vec<_>>();
        ends.absorb_ends(struck);
        if !source.chains {
            return Ok(());
        }
        for target in targets {
            let FightActorRef::Unit(unit) = target else {
                continue;
            };
            if self.actors[&unit].alive() || !deaths.contains(&unit) {
                break;
            }
            self.explode_kill(owner, source, unit, ends, events)?;
        }
        Ok(())
    }
}
