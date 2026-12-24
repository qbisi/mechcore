//! Periodic terrain-clearing aura around units with a terrain-clear modifier.
//!
//! Active, alive, non-travelling units whose technologies are enabled clear
//! matching terrain types around themselves every `CLEAR_INTERVAL` ticks,
//! after wreckage recovery and before siege-mode updates. For each configured
//! terrain kind, cells of either team's terrain within a circle of radius
//! `(source.radius + floor(unit_collision_radius))` metres around the unit's
//! 2D position are removed, and any terrain left with no cells is dropped.
//! Removal is order-independent across clearing units.

use super::*;

/// Tick interval between terrain-clearing sweeps.
const CLEAR_INTERVAL: i32 = 2;

impl Simulation {
    /// Advances the shared sweep counter and clears matching terrain around
    /// all active clearing units when `CLEAR_INTERVAL` is reached.
    pub(in crate::fight) fn step_clear_range_items(&mut self) -> Result<()> {
        self.clear_range_item_time += 1;
        if self.clear_range_item_time < CLEAR_INTERVAL {
            return Ok(());
        }
        self.clear_range_item_time = 0;
        let clearing = self
            .actors
            .iter()
            .filter(|(_, actor)| {
                actor.placement.effects.single.clear_range_item.is_some()
                    && !actor.travelling
                    && actor.alive()
                    && !actor.technology_disabled()
            })
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for id in clearing {
            let actor = &self.actors[&id];
            let source = actor
                .placement
                .effects
                .single
                .clear_range_item
                .clone()
                .expect("a clearing unit has a source");
            // Clear cells inside the circle around the unit's 2D position with
            // radius equal to the source radius plus the integer part of the
            // unit's collision radius (in metres).
            let radius =
                i64::from(source.radius) + (space_to_q32(actor.rules.collision_radius()) >> 32);
            let circle = (actor.x_q32, actor.z_q32, radius << 32);
            for kind in source.kinds {
                self.clear_terrain(kind, circle)?;
            }
        }
        Ok(())
    }
}
