//! Buff-effect immunity flag (ignoring speed-change-rate buff effects).
//!
//! While `ignores_speed_rate` is active on a unit, newly applied, reset, or
//! refreshed buffs skip writing speed-rate multipliers; any speed-rate effect
//! already written before immunity took effect persists until its buff expires.
//! Non-travelling units activate at battle start, arriving/spawned units
//! activate immediately, and disabling technologies or dying clears the
//! technology-granted immunity (while equipment-granted immunity persists).

use super::*;

impl Simulation {
    /// Activates speed-rate buff immunity at battle start for all non-travelling
    /// units; travelling units activate on arrival ([`Self::add_ignore_buff_unit`]).
    pub(in crate::fight) fn enter_ignore_buff_fight(&mut self) {
        for actor in self.actors.values_mut() {
            if !actor.travelling
                && (actor.placement.effects.ignores_speed_rate
                    || actor.placement.effects.equipment_ignores_speed_rate)
            {
                actor.ignores_speed_rate = true;
            }
        }
    }

    /// Immediately activates speed-rate buff immunity for a unit arriving or
    /// spawning mid-battle.
    pub(in crate::fight) fn add_ignore_buff_unit(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if actor.placement.effects.ignores_speed_rate
            || actor.placement.effects.equipment_ignores_speed_rate
        {
            actor.ignores_speed_rate = true;
        }
    }

    /// Toggles technology-granted speed-rate buff immunity (preserving
    /// equipment-granted immunity if present).
    pub(in crate::fight) fn switch_ignore_buff(&mut self, unit: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if actor.placement.effects.ignores_speed_rate {
            actor.ignores_speed_rate = on || actor.placement.effects.equipment_ignores_speed_rate;
        }
    }
}
