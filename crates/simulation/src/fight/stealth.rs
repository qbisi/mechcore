//! Threshold-triggered temporary stealth for units with a stealth technology.
//!
//! When a pending living unit's life ratio drops to or below its configured
//! threshold, its visibility switches to `Stealth` once per fight until its
//! stealth timer exceeds `duration_q32`. Stealthed units cannot be selected as
//! new targets, and incoming damage effects take no life from them.

use super::*;
use crate::modifier::Stealth;

/// Per-fight stealth tracking state.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct StealthSystem {
    /// Per-unit stealth config and elapsed stealth time in Q32.32 seconds.
    owners: BTreeMap<u64, (Stealth, i64)>,
    /// Units that have not yet triggered stealth.
    pending: Vec<u64>,
    /// Units that have triggered stealth or were suppressed by technology
    /// disable (retains duplicates on repeated disables).
    triggered: Vec<u64>,
}

/// Removes the first occurrence of `unit` from `list`.
fn remove_first(list: &mut Vec<u64>, unit: u64) -> bool {
    list.iter()
        .position(|&held| held == unit)
        .map(|index| list.remove(index))
        .is_some()
}

impl Simulation {
    /// Initializes pending stealth units at fight start. Travelling units
    /// register upon arrival via [`Self::add_stealth_unit`].
    pub(in crate::fight) fn enter_stealth_fight(&mut self) {
        let held = self
            .actors
            .iter()
            .filter(|(_, actor)| !actor.travelling)
            .filter_map(|(&id, actor)| {
                actor
                    .placement
                    .effects
                    .single
                    .stealth
                    .map(|source| (id, source))
            })
            .collect::<Vec<_>>();
        let system = &mut self.stealth;
        for (id, source) in held {
            system.owners.entry(id).or_insert((source, 0));
        }
        system.triggered.clear();
        system.pending = system.owners.keys().copied().collect();
        for (_, time) in system.owners.values_mut() {
            *time = 0;
        }
    }

    /// Registers a unit joining mid-fight and activates stealth immediately if
    /// its life is already at or below threshold.
    pub(in crate::fight) fn add_stealth_unit(&mut self, unit: u64) {
        let Some(source) = self.actors[&unit].placement.effects.single.stealth else {
            return;
        };
        let system = &mut self.stealth;
        if system.owners.contains_key(&unit) {
            return;
        }
        system.owners.insert(unit, (source, 0));
        if system.triggered.contains(&unit) || system.pending.contains(&unit) {
            return;
        }
        system.pending.push(unit);
        if self.stealth_due(unit) {
            self.go_into_stealth(unit);
        }
    }

    /// Checks stealth trigger threshold after a unit loses life.
    pub(in crate::fight) fn stealth_on_life_change(&mut self, unit: u64) {
        if self.stealth.owners.contains_key(&unit) && self.stealth_due(unit) {
            self.go_into_stealth(unit);
        }
    }

    /// Returns whether the unit's current life ratio is at or below the
    /// stealth trigger threshold using tolerant Q32.32 comparison.
    fn stealth_due(&self, unit: u64) -> bool {
        let (source, _) = self.stealth.owners[&unit];
        let actor = &self.actors[&unit];
        let share = math::q32_div(actor.life << 32, actor.stats.max_life() << 32);
        math::fpoint_less_or_equal(share, source.trigger_life_rate_q32)
    }

    /// Moves a pending living unit into stealth unless already more hidden.
    fn go_into_stealth(&mut self, unit: u64) {
        let system = &mut self.stealth;
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if !actor.alive() || system.triggered.contains(&unit) || !system.pending.contains(&unit) {
            return;
        }
        if matches!(actor.visibility, Visibility::Normal | Visibility::Disappear) {
            actor.visibility = Visibility::Stealth;
        }
        system.triggered.push(unit);
        remove_first(&mut system.pending, unit);
    }

    /// Restores normal visibility for a triggered stealth unit.
    fn end_stealth(&mut self, unit: u64) {
        if !self.stealth.triggered.contains(&unit) {
            return;
        }
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if actor.visibility != Visibility::Normal {
            actor.visibility = Visibility::Normal;
        }
    }

    /// Advances active stealth timers and reveals units once their elapsed time
    /// exceeds `duration_q32`.
    pub(in crate::fight) fn step_stealth(&mut self) {
        for unit in self.stealth.triggered.clone() {
            let Some(&(source, time)) = self.stealth.owners.get(&unit) else {
                continue;
            };
            if self.stealth.pending.contains(&unit) {
                continue;
            }
            if fpoint_greater_than(time, source.duration_q32) {
                self.end_stealth(unit);
            } else if let Some((_, time)) = self.stealth.owners.get_mut(&unit) {
                *time = time.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            }
        }
    }

    /// Suppresses or re-enables a disableable stealth technology.
    pub(in crate::fight) fn switch_stealth(&mut self, unit: u64, on: bool) {
        // A unit still travelling in is not held yet.
        if !self
            .stealth
            .owners
            .get(&unit)
            .is_some_and(|(source, _)| source.can_disable)
        {
            return;
        }
        if on {
            if self.stealth.pending.contains(&unit) {
                remove_first(&mut self.stealth.triggered, unit);
            }
            if self.stealth_due(unit) {
                self.go_into_stealth(unit);
            }
        } else {
            self.stealth.triggered.push(unit);
            self.end_stealth(unit);
        }
    }

    /// Reveals all triggered stealth units and resets stealth lists at fight end.
    pub(in crate::fight) fn end_stealth_as_the_fight_ends(&mut self) {
        for unit in self.stealth.triggered.clone() {
            self.end_stealth(unit);
        }
        let system = &mut self.stealth;
        system.pending.clear();
        system.triggered.clear();
        for (_, time) in system.owners.values_mut() {
            *time = 0;
        }
    }
}
