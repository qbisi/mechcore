//! Shared fixed-point healing, target selection and life settlement.

use super::*;

impl Simulation {
    /// Apply flat life plus a fraction of each target's maximum life in search order.
    pub(in crate::fight) fn heal_area(
        &mut self,
        owner: u64,
        radius_q32: i64,
        flat: i64,
        rate_q32: i64,
        include_air: bool,
        include_enemies: bool,
    ) -> Result<()> {
        if radius_q32 < 0 || !(0..=i64::from(i32::MAX)).contains(&flat) || rate_q32 < 0 {
            return Err(Error::new("invalid area healing radius or amount"));
        }
        let actor = &self.actors[&owner];
        let team = actor.placement.team;
        let targets = self.units_in_range(
            (actor.x_q32, actor.z_q32),
            radius_q32,
            (
                crate::rules::AttackTargets {
                    ground: true,
                    air: true,
                },
                true,
            ),
            &self.target_search_order(),
        );
        for id in targets {
            let target = &self.actors[&id];
            if (include_enemies || target.placement.team == team)
                && (include_air || target.domain != crate::rules::UnitDomain::Air)
            {
                self.heal_unit(id, flat, rate_q32)?;
            }
        }
        Ok(())
    }

    pub(in crate::fight) fn heal_unit(&mut self, id: u64, flat: i64, rate_q32: i64) -> Result<()> {
        if !(0..=i64::from(i32::MAX)).contains(&flat) || rate_q32 < 0 {
            return Err(Error::new("invalid healing amount"));
        }
        let max_life = self.actors[&id].stats.max_life();
        let amount = q32_mul(max_life << 32, rate_q32).saturating_add(flat << 32);
        let mut events = std::mem::take(&mut self.healing_events);
        let result = self.add_life(id, amount >> 32, &mut events);
        self.healing_events = events;
        result
    }

    /// Unconditionally adds life capped at maximum without emitting a healing
    /// event or checking recovery-disable buffs.
    pub(in crate::fight) fn force_add_life(&mut self, id: u64, value: i64) {
        let actor = self.actors.get_mut(&id).expect("actor identity is stable");
        actor.life = (actor.life + value).min(actor.stats.max_life());
    }

    /// Adds life capped at maximum and emits a `healing` event for the net
    /// gain, unless a buff currently disables recovery on the unit.
    pub(in crate::fight) fn add_life(
        &mut self,
        id: u64,
        value: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = self.actors.get_mut(&id).expect("actor identity is stable");
        if actor.recover_disabled() {
            return Ok(());
        }
        let before = actor.life;
        actor.life = (actor.life + value).min(actor.stats.max_life());
        if actor.life > before {
            events.push(event(
                None,
                None,
                None,
                Some(actor.object_ref()),
                EventPayload::Healing {
                    amount: i32::try_from(actor.life - before)
                        .map_err(|_| Error::new("healing exceeds i32"))?,
                },
            ));
        }
        Ok(())
    }
}
