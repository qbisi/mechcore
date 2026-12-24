//! Hit-counted reactive armor damage-amplification modifier.
//!
//! Units with a reactive armor technology register their hit count on effect
//! activation. Deployed non-travelling units activate their rate on fight
//! entry; late arrivals, summons, and produced units activate immediately upon
//! joining. Each hit dealing positive actual life loss consumes one charge,
//! and the modifier is withdrawn once the remaining count reaches zero.

use super::*;
use crate::data::{Channel, Entry, Index};
use crate::modifier::ReactiveArmor;

/// Overlay source tag for reactive armor modifiers.
const SOURCE: &str = "ReactiveArmorSystem";

/// Per-unit reactive armor tracking state.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct ReactiveArmorState {
    source: ReactiveArmor,
    /// Whether this unit is currently registered with reactive armor.
    listed: bool,
    /// Remaining hits covered by the reactive armor modifier.
    remaining: i32,
    /// Whether the amplify-damage modifier is currently applied to the unit.
    active: bool,
}

impl ReactiveArmorState {
    /// Creates an unregistered reactive armor state from a unit's placement effects.
    pub(in crate::fight) fn of(placement: &crate::layout::Placement) -> Option<Self> {
        placement.effects.reactive_armor.map(|source| Self {
            source,
            listed: false,
            remaining: source.count,
            active: false,
        })
    }
}

impl Simulation {
    /// Registers and activates reactive armor for all non-travelling units at fight start.
    pub(in crate::fight) fn enter_reactive_armor_fight(&mut self) {
        for actor in self.actors.values_mut() {
            if actor.travelling {
                continue;
            }
            actor.list_reactive_armor();
            actor.enter_reactive_armor();
        }
    }

    /// Registers and activates reactive armor for a unit joining mid-fight.
    pub(in crate::fight) fn activate_reactive_armor(&mut self, unit: u64) {
        let Some(actor) = self.actors.get_mut(&unit) else {
            return;
        };
        if !actor.list_reactive_armor() {
            return;
        }
        let Some(state) = actor.reactive_armor.as_mut() else {
            return;
        };
        if state.active {
            return;
        }
        state.active = true;
        actor.add_reactive_armor_effect();
    }

    /// Removes reactive armor state and withdraws its modifier so a later
    /// reactivation (such as after rebirth) starts with a full count.
    pub(in crate::fight) fn remove_reactive_armor(&mut self, unit: u64) {
        let Some(actor) = self.actors.get_mut(&unit) else {
            return;
        };
        let Some(state) = actor.reactive_armor.as_mut() else {
            return;
        };
        if !state.listed {
            return;
        }
        let active = state.active;
        state.listed = false;
        state.remaining = 0;
        state.active = false;
        if active {
            actor.remove_reactive_armor_effect();
        }
    }
}

impl Actor {
    /// Registers the unit's reactive armor with a full count if not already listed.
    fn list_reactive_armor(&mut self) -> bool {
        let Some(state) = self.reactive_armor.as_mut() else {
            return false;
        };
        if state.listed {
            return false;
        }
        state.listed = true;
        state.remaining = state.source.count;
        true
    }

    /// Activates a listed unit's reactive armor with its full count on fight entry.
    fn enter_reactive_armor(&mut self) {
        let Some(state) = self.reactive_armor.as_mut() else {
            return;
        };
        if !state.listed {
            return;
        }
        state.remaining = state.source.count;
        state.active = true;
        self.add_reactive_armor_effect();
    }

    /// Consumes one charge on a hit that dealt positive actual damage,
    /// withdrawing the modifier when the count reaches zero.
    pub(in crate::fight) fn reactive_armor_hit(&mut self, actual: i64) {
        let Some(state) = self.reactive_armor.as_mut() else {
            return;
        };
        if actual <= 0 || !state.active || state.remaining == 0 {
            return;
        }
        state.remaining -= 1;
        if state.remaining == 0 {
            state.active = false;
            self.remove_reactive_armor_effect();
        }
    }

    /// Temporarily disables or re-enables reactive armor without resetting its
    /// remaining hit count.
    pub(in crate::fight) fn switch_reactive_armor(&mut self, on: bool) {
        let Some(state) = self.reactive_armor.as_mut() else {
            return;
        };
        if !state.listed {
            return;
        }
        if on {
            if state.remaining < 1 || state.active {
                return;
            }
            state.active = true;
            self.add_reactive_armor_effect();
        } else if state.active {
            state.active = false;
            self.remove_reactive_armor_effect();
        }
    }

    /// Writes the reactive armor damage-amplification rate into the unit channel.
    fn add_reactive_armor_effect(&mut self) {
        let Some(state) = self.reactive_armor else {
            return;
        };
        self.stats.overlays.channel(Channel::Unit).write(Entry {
            index: Index::AmplifyDamage,
            source: SOURCE,
            correction: super::tower::rate(state.source.rate_q32),
        });
        self.stats
            .refresh(&self.rules)
            .expect("a rate on damage taken resolves");
    }

    /// Withdraws the reactive armor rate from the unit channel.
    fn remove_reactive_armor_effect(&mut self) {
        self.stats.overlays.channel(Channel::Unit).withdraw(SOURCE);
        self.stats
            .refresh(&self.rules)
            .expect("the numbers resolved before the rate was written");
    }
}
