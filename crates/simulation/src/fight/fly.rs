//! Domain-toggling modifier (ground-to-air or air-to-ground transition).
//!
//! When active, the modifier flips a unit's effective domain relative to its
//! base unit configuration (`Ground` <-> `Air`). Activating effects at battle
//! start, arrival, spawn, or revival switches both conditional domain modifiers
//! and the unit's physical domain immediately; deactivating on death reverts
//! both immediately.
//!
//! Switching technologies off mid-battle schedules a timer of `landing_q32`
//! duration before reverting the physical domain; switching back on while
//! reverted applies the flipped domain immediately and replaces the timer with
//! a callback targeting that same domain. Deactivation on death does not cancel
//! an already scheduled timer callback, so a pending transition callback may
//! still update a dead unit's physical domain.

use super::*;
use crate::data::Index;

impl Actor {
    /// Whether this unit's base configuration is airborne.
    fn type_flies(&self) -> bool {
        self.rules.domain == UnitDomain::Air
    }

    /// Updates the unit's physical domain (and placed height/layer domain)
    /// independently of its conditional modifier domain.
    fn set_tech_fly(&mut self, fly: bool) {
        let before = self.domain;
        self.domain = if fly {
            UnitDomain::Air
        } else {
            UnitDomain::Ground
        };
        if before == self.domain {
            return;
        }
        // Refreshing physical domain updates height/layer immediately.
        self.placed_domain = self.domain;
    }

    /// Updates domain-conditional stat overlays immediately when the domain
    /// modifier toggles, even if a physical landing/takeoff timer is still
    /// pending.
    pub(in crate::fight) fn refresh_domain_effects(&mut self, on: bool, step: u64) {
        let domain = if on {
            match self.rules.domain {
                UnitDomain::Air => UnitDomain::Ground,
                UnitDomain::Ground => UnitDomain::Air,
            }
        } else {
            self.rules.domain
        };
        let before = self.modifier_domain;
        if before == domain {
            return;
        }
        self.modifier_domain = domain;
        if self.placement.effects.domain_corrections.is_empty() {
            return;
        }
        for (held_in, channel, entry) in self.placement.effects.domain_corrections.clone() {
            let overlay = self.stats.overlays.channel(channel);
            if held_in == before {
                overlay.remove(entry);
            } else if held_in == domain {
                overlay.write(entry);
            }
            if entry.index == Index::MaxLife {
                self.refresh_life_data()
                    .expect("the layout verified the officers' corrections");
            }
        }
        self.refresh_life_data()
            .expect("the layout verified the officers' corrections");
        self.refresh_common_skill_data(step, true)
            .expect("the layout verified the skills' corrections");
    }
}

impl Simulation {
    /// Activates domain-toggle modifiers at battle start for all non-travelling
    /// units; travelling units retain their base domain until arrival
    /// ([`Self::add_fly_unit`]).
    pub(in crate::fight) fn enter_fly_fight(&mut self) {
        let held = self
            .actors
            .iter()
            .filter(|(_, actor)| !actor.travelling && actor.placement.effects.single.fly.is_some())
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for unit in held {
            self.add_fly_unit(unit);
        }
    }

    /// Immediately activates the unit's domain-toggle modifier on spawn,
    /// arrival, or revival.
    pub(in crate::fight) fn add_fly_unit(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if actor.placement.effects.single.fly.is_some() {
            let fly = !actor.type_flies();
            actor.refresh_domain_effects(true, self.step_now);
            actor.set_tech_fly(fly);
        }
    }

    /// Immediately reverts the unit's domain on death without cancelling any
    /// already scheduled transition timer.
    pub(in crate::fight) fn remove_fly_unit(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if actor.placement.effects.single.fly.is_some() {
            let fly = actor.type_flies();
            actor.refresh_domain_effects(false, self.step_now);
            actor.set_tech_fly(fly);
        }
    }

    /// Handles enabling or disabling the domain-toggle technology mid-battle.
    /// Does nothing if the physical domain already matches the requested state.
    /// Disabling schedules a timer of `landing_q32` to revert the physical
    /// domain; re-enabling applies the flipped domain immediately and replaces
    /// the timer with a callback targeting that same domain.
    pub(in crate::fight) fn switch_fly(&mut self, unit: u64, on: bool) {
        let step_now = self.step_now;
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let Some(source) = actor.placement.effects.single.fly else {
            return;
        };
        let turned = actor.domain != actor.rules.domain;
        if on != turned {
            let fly = if on {
                !actor.type_flies()
            } else {
                actor.type_flies()
            };
            if on {
                actor.set_tech_fly(fly);
            }
            let delay = math::seconds_q32_to_steps(source.landing_q32)
                .saturating_sub(u64::from(self.updating_timers));
            actor.fly_transition = Some((step_now + delay, fly));
            self.timers.stop(timers::Callback::Fly(unit));
            self.timers.start(timers::Callback::Fly(unit));
        }
    }

    /// Executes a scheduled domain-transition timer when due on `step` without
    /// checking whether the unit is still alive.
    pub(in crate::fight) fn finish_fly_transition(&mut self, unit: u64, step: u64) -> bool {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("a timer's owner remains present");
        let Some((at, fly)) = actor.fly_transition else {
            return false;
        };
        if at > step {
            return true;
        }
        actor.fly_transition = None;
        actor.set_tech_fly(fly);
        false
    }
}
