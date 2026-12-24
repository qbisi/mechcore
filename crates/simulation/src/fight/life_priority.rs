//! Highest-current-life target priority modifier for a unit's main skill.
//!
//! When active on a unit, its main skill switches from score-based target
//! selection to highest-current-life priority ([`Simulation::life_priority`]).
//! Deactivation or disabling technologies restores normal selection, and
//! re-enabling switches back. Unlike score-rating selectors, life-priority
//! selection is not precomputed at tick start and evaluates directly during
//! each target search.

use super::*;

impl Simulation {
    /// Activates highest-life target selection at battle start for all
    /// non-travelling units; travelling units activate upon arrival.
    pub(in crate::fight) fn enter_life_priority_fight(&mut self) {
        for actor in self.actors.values_mut() {
            if !actor.travelling && actor.placement.effects.single.life_priority {
                actor.life_priority = true;
            }
        }
    }

    /// Toggles highest-life target selection on or off for `unit`'s main skill.
    pub(in crate::fight) fn switch_life_priority(&mut self, unit: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if actor.placement.effects.single.life_priority {
            actor.life_priority = on;
        }
    }
}
