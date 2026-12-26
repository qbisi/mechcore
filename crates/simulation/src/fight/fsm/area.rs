//! Synchronous skill kill attribution and area damage in the struck unit's domain.
use super::*;
use mechcore_document::behaviors::AreaDamage;

pub(super) struct HitContext<'a> {
    target: u64,
    ends: &'a mut Struck,
    events: &'a mut Vec<Event>,
}

impl Simulation {
    pub(in crate::fight) fn fsm_lethal_hits(
        &mut self,
        owner: u64,
        slot: u16,
        targets: &[FightActorRef],
        ends: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(indices) = self.fsm.lethal_listeners.get(&owner).cloned() else {
            return Ok(());
        };
        let actor = &self.actors[&owner];
        if !actor.corrected_skill_slots().contains(&usize::from(slot)) {
            return Ok(());
        }
        let killer = Some(actor.object_ref());
        let disabled = actor.technology_disabled();
        // An earlier action can kill the next target in the same hit.
        for &target in targets {
            let FightActorRef::Unit(unit) = target else {
                continue;
            };
            let dead = &self.actors[&unit];
            if dead.alive() || dead.last_damage_source.and_then(|(source, _)| source) != killer {
                break;
            }
            let mut hit = HitContext {
                target: unit,
                ends,
                events,
            };
            for &idx in indices.iter() {
                if !disabled || !self.fsm_tech_switchable(owner, idx) {
                    self.dispatch_with_hit(idx, FsmEvent::LethalHit, 0, Some(&mut hit))?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn fsm_area_damage(
        &mut self,
        idx: usize,
        spec: AreaDamage<CompiledValue, CompiledValue>,
        context: &mut HitContext<'_>,
    ) -> Result<()> {
        let owner = self.fsm.instances[idx].unit;
        let value = |v| self.resolve_fsm_value(idx, v);
        let radius = crate::modifier::fixed_to_space(value(spec.radius_q32));
        let damage = value(spec.damage);
        if damage < 0 {
            return Err(Error::new("area_damage requires nonnegative damage"));
        }
        let include_allies = value(spec.include_allies) != 0;
        let scale = value(spec.scale_with_tower) != 0;
        let chain = value(spec.chain) != 0;
        let mut pending = Vec::new();
        let mut next = Some(context.target);
        while let Some(unit) = next {
            let actor = &self.actors[&owner];
            let amount = if scale {
                actor
                    .stats
                    .overlays
                    .scaled_by_buffs_of(tower::SOURCE, Index::AttackDamage, damage)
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
                effect: if include_allies {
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
                splash_radius: radius,
                fire: false,
                shield_damage: None,
                reach: Reach::Domain(dead.domain),
                skill_damage: None,
            };
            let struck = self.perform_damage(hit, context.events)?;
            if chain {
                // Traverse depth first. Only this blast's own leading kills can propagate.
                let start = pending.len();
                for &target in &struck.targets {
                    let FightActorRef::Unit(id) = target else {
                        continue;
                    };
                    if self.actors[&id].alive()
                        || !struck.deaths.iter().any(|&(dead, _)| dead == id)
                    {
                        break;
                    }
                    pending.push(id);
                }
                pending[start..].reverse();
            }
            context.ends.absorb_ends(struck);
            next = pending.pop();
        }
        Ok(())
    }
}
