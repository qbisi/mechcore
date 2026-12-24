//! Percentage-of-remaining-life bonus hit effect.
//!
//! After a first hit (not a secondary damage hit) from any skill covered by
//! the technology, each surviving struck target receives an unattributed hit
//! from the unit's side equal to the integer part of the Q32.32 product of
//! `rate_q32` and the target's remaining life. This follow-up hit bypasses
//! damage-taken amplification and flat damage reduction: the target's own
//! shield absorbs it first, and any remainder reduces life directly. If the
//! source can be disabled, nothing triggers while the unit's technologies are
//! disabled.

use super::*;

impl Simulation {
    /// Applies the remaining-life bonus hit effect for `owner`'s skill at
    /// `slot` against `targets`, returning any resulting deaths and falls.
    pub(in crate::fight) fn take_life_share(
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
        let Some(source) = actor.placement.effects.single.additional_damage else {
            return Ok(ends);
        };
        if (source.can_disable && actor.technology_disabled())
            || !actor
                .technology_skill_slots(source.extra_skills)
                .contains(&usize::from(slot))
            || source.rate_q32 <= 0
        {
            return Ok(ends);
        }
        let team = actor.placement.team;
        for &target in targets {
            let life = match target {
                FightActorRef::Unit(id) => match self.actors.get(&id) {
                    Some(unit) if unit.alive() => unit.life,
                    _ => continue,
                },
                FightActorRef::Building(id) => match self
                    .buildings
                    .iter()
                    .find(|building| building.building_id == id)
                {
                    Some(building) if building_alive(building) => i64::from(building.life.current),
                    _ => continue,
                },
            };
            let amount = q32_mul(life << 32, source.rate_q32) >> 32;
            let stroke = match target {
                FightActorRef::Unit(id) => {
                    // Raises no hit event, so last-damage attribution still
                    // names the preceding hit.
                    self.land(id, None, (amount, amount, false), events)?
                }
                FightActorRef::Building(_) => self.strike_target(
                    target,
                    None,
                    team,
                    (amount, false),
                    (Provider::Other, false),
                    events,
                )?,
            };
            // Direct life deduction raises no hit event: nothing counts or
            // records the damage beyond the life it removed.
            let id = match target {
                FightActorRef::Unit(id) | FightActorRef::Building(id) => id,
            };
            if let Some(position) = stroke.death {
                ends.deaths.push((id, position));
                ends.ends.push((target, position));
            }
            if let Some(position) = stroke.fallen {
                ends.fallen.push((id, position));
                ends.ends.push((target, position));
            }
        }
        Ok(ends)
    }
}
