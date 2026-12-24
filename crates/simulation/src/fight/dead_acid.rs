//! On-death acid terrain placement.
//!
//! Runs as the second phase of the dead-effect step (ordering: buff, acid,
//! explosion, summon, rebirth). For each unit that died this tick with an
//! active on-death acid modifier, places an acid terrain patch at the unit's
//! death position belonging to its team.

use super::*;

impl Simulation {
    /// Returns whether `unit`'s technology-granted on-death effect is active:
    /// active effects must be initialized, the unit must not be travelling,
    /// and its technologies must not be disabled.
    pub(in crate::fight) fn technology_dead_effect_held(&self, unit: u64) -> bool {
        let actor = &self.actors[&unit];
        actor.dead_effects_active && !actor.travelling && !actor.technology_disabled()
    }

    /// Spawns on-death acid terrain for every eligible unit that died this
    /// tick, in death order.
    pub(in crate::fight) fn step_dead_acids(&mut self) -> Result<()> {
        for unit in self.dead_exits.clone() {
            let actor = &self.actors[&unit];
            let Some(spec) = actor.placement.effects.single.dead_acid else {
                continue;
            };
            if !self.technology_dead_effect_held(unit) {
                continue;
            }
            let position = (
                actor.x_q32,
                space_to_q32(unit_height(actor.domain)),
                actor.z_q32,
            );
            let team = actor.placement.team;
            self.add_terrain(
                (team, &format!("unit {unit}")),
                team,
                spec,
                position,
                mechcore_mcfr::TerrainOrigin::Unit {
                    owner: ObjectRef::new(ObjectKind::Unit, unit),
                },
            )?;
        }
        Ok(())
    }
}
