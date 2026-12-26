//! Shared area damage centered on a lethal hit or a dying owner.
use super::*;
use mechcore_document::behaviors::{AreaDamage, DamageAmount};

pub(super) enum Center {
    Target(u64),
    Owner { remaining_life: i64 },
}

pub(super) enum ActionContext<'a> {
    SkillRelease(&'a mut Vec<Event>),
    Hit(HitContext<'a>),
}

pub(super) struct HitContext<'a> {
    pub(super) center: Center,
    pub(super) ends: &'a mut Struck,
    pub(super) events: &'a mut Vec<Event>,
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
            let mut hit = ActionContext::Hit(HitContext {
                center: Center::Target(unit),
                ends,
                events,
            });
            for &idx in indices.iter() {
                if !disabled || !self.fsm_tech_switchable(owner, idx) {
                    self.dispatch_with_context(idx, FsmEvent::LethalHit, 0, Some(&mut hit))?;
                }
            }
        }
        Ok(())
    }

    fn area_amount(
        &self,
        idx: usize,
        spec: DamageAmount<CompiledValue>,
        life: Option<i64>,
    ) -> Result<i64> {
        let value = |v| self.resolve_fsm_value(idx, v);
        let inst = &self.fsm.instances[idx];
        match spec {
            DamageAmount::Flat(v) => Ok(value(v)),
            DamageAmount::Scaled {
                basis,
                multiplier_q32,
            } => {
                let base = match value(basis) {
                    0 => self
                        .skill_attacker(SkillRef {
                            owner: FightActorRef::Unit(inst.unit),
                            slot: inst.binding.slot(),
                        })
                        .map_or(0, |a| a.attack_damage),
                    1 => self.actors[&inst.unit].stats.max_life(),
                    2 => life.unwrap_or(0),
                    _ => return Err(Error::new("invalid area_damage basis")),
                };
                Ok(q32_mul(base << 32, value(multiplier_q32)) >> 32)
            }
        }
    }

    pub(super) fn exec_context_action(
        &mut self,
        idx: usize,
        action: CompiledAction,
        context: &mut ActionContext<'_>,
    ) -> Result<()> {
        match (action, context) {
            (CompiledAction::SelfDestruct, ActionContext::SkillRelease(events)) => {
                self.self_destruct(idx, events);
                Ok(())
            }
            (CompiledAction::AreaDamage(spec), ActionContext::Hit(hit)) => {
                self.fsm_area_damage(idx, spec, hit)
            }
            _ => unreachable!("validated event and action"),
        }
    }

    fn fsm_area_damage(
        &mut self,
        idx: usize,
        spec: AreaDamage<CompiledValue, CompiledValue>,
        context: &mut HitContext<'_>,
    ) -> Result<()> {
        let owner = self.fsm.instances[idx].unit;
        let value = |v| self.resolve_fsm_value(idx, v);
        let (center, life) = match context.center {
            Center::Target(unit) => (unit, None),
            Center::Owner { remaining_life } => (owner, Some(remaining_life)),
        };
        let damage = self.area_amount(idx, spec.damage, life)?;
        let death = life.is_some();
        if death && damage <= 0 {
            return Ok(());
        }
        let radius = if death {
            q32_to_space_rounded(value(spec.radius_q32))
                .saturating_add(self.actors[&owner].rules.collision_radius())
        } else {
            crate::modifier::fixed_to_space(value(spec.radius_q32))
        };
        if damage < 0 {
            return Err(Error::new("area_damage requires nonnegative damage"));
        }
        let include_allies = value(spec.include_allies) != 0;
        let scale = value(spec.scale_with_tower) != 0;
        let chain = value(spec.chain) != 0;
        let mut pending = Vec::new();
        let mut next = Some(center);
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
            let dead = &self.actors[&unit];
            let (team, aimed, reach) = if death {
                let skill = SkillRef {
                    owner: FightActorRef::Unit(owner),
                    slot: self.fsm.instances[idx].binding.slot(),
                };
                let targets = self
                    .skill_attacker(skill)
                    .map_or(actor.rules.attack.targets, |a| a.targets);
                (actor.original_team, None, Reach::Targets(targets))
            } else {
                (
                    actor.placement.team,
                    Some(FightActorRef::Unit(unit)),
                    Reach::Domain(dead.domain),
                )
            };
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
                aimed,
                center_q32: (dead.x_q32, dead.z_q32),
                center_y_q32: space_to_q32(unit_height(dead.domain)),
                shield: None,
                intercept_shields: true,
                crosses_shields: false,
                strikes_buildings: true,
                splash_radius: radius,
                fire: false,
                shield_damage: None,
                reach,
                skill_damage: None,
            };
            let struck = self.perform_damage(hit, context.events)?;
            if chain {
                self.push_chain_targets(&struck, &mut pending);
            }
            context.ends.absorb_ends(struck);
            next = pending.pop();
        }
        Ok(())
    }

    fn push_chain_targets(&self, struck: &Struck, pending: &mut Vec<u64>) {
        // Traverse depth first. Only this blast's own leading kills can propagate.
        let start = pending.len();
        for &target in &struck.targets {
            let FightActorRef::Unit(id) = target else {
                continue;
            };
            if self.actors[&id].alive() || !struck.deaths.iter().any(|&(dead, _)| dead == id) {
                break;
            }
            pending.push(id);
        }
        pending[start..].reverse();
    }
}
