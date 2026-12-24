//! Hit-triggered temporary battlefield shields spawned at the attacking unit's
//! position.
//!
//! Each primary main-skill hit increments the unit's hit counter while the
//! technology is enabled and below its maximum shield count. When the counter
//! reaches `attacks + increment * spawned_shields`, it subtracts the threshold
//! and spawns an active temporary shield centered on the unit. Hit counters
//! persist across temporary technology disable, and spawned shields persist
//! independently of the spawning unit until depleted or the round ends.

use super::*;

impl Simulation {
    /// Counts a primary hit from `owner`'s skill at `slot` and spawns a
    /// temporary shield when the threshold is reached.
    pub(in crate::fight) fn count_shield_hit(&mut self, owner: u64, slot: u16) {
        let Some(actor) = self.actors.get_mut(&owner) else {
            return;
        };
        let Some(source) = actor.placement.effects.single.spawn_shield.clone() else {
            return;
        };
        if (source.can_disable && actor.technology_disabled())
            || usize::from(slot) >= actor.skills.main_slots()
            || actor.spawned_shields >= source.max
        {
            return;
        }
        actor.shield_hits += 1;
        let threshold = source.attacks + source.increment * actor.spawned_shields;
        if actor.shield_hits < threshold {
            return;
        }
        actor.shield_hits -= threshold;
        actor.spawned_shields += 1;
        let level = actor.placement.level;
        let (team, x_q32, z_q32) = (actor.placement.team, actor.x_q32, actor.z_q32);
        let radius_q32 = super::burrow::level_value(&source.radius, level);
        let energy = super::burrow::level_value(&source.energy, level);
        self.create_shield(
            (
                team,
                mechcore_mcfr::ShieldSourceKind::SpawnedTemporary,
                ObjectRef::new(ObjectKind::Unit, owner),
            ),
            x_q32,
            z_q32,
            radius_q32,
            energy,
        );
    }
}
