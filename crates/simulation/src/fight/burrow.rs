//! Distance-triggered defensive burrowing system.
//!
//! Units with a burrow modifier are registered per side and ordered at battle
//! start by `(team, z_q32, x_q32)`. Each tick, after wreckage recovery, a
//! registered active unit surfaces if its main skill's search has no nearest
//! enemy or if either that nearest enemy or its current attack target is
//! strictly closer than the configured relieve distance; otherwise it burrows.
//! Burrowing writes the damage-amplification rate onto the unit overlay
//! channel, and surfacing withdraws it. Units travelling in start deactive
//! until arrival; disabling technologies or dying forces the unit up and marks
//! it deactive until re-enabled. Sources that move the unit underground are
//! rejected when loading technology configuration.

use super::tower::rate;
use super::*;
use crate::data::{Channel, Entry, Index};
use crate::modifier::Burrow;

const SOURCE: &str = "BurrowTech";

/// Per-battle state tracking units with distance-triggered burrowing.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct BurrowSystem {
    /// Deterministic update order: sorted at battle start by `(team, z_q32, x_q32)`,
    /// with units spawned later appended in creation order.
    order: Vec<u64>,
    /// Units currently burrowed; all other active units are surfaced.
    burrowed: BTreeSet<u64>,
    /// Units currently deactivated (travelling, dead, or technologies disabled).
    deactive: BTreeSet<u64>,
}

impl Simulation {
    /// Registers all initial units with a burrow modifier, ordered by
    /// `(team, z_q32, x_q32)`. Travelling units stay deactive until they land
    /// ([`Self::add_burrow_unit`]).
    pub(in crate::fight) fn enter_burrow_fight(&mut self) {
        let mut held = self
            .actors
            .iter()
            .filter(|(_, actor)| actor.placement.effects.single.burrow.is_some())
            .map(|(&id, actor)| ((actor.placement.team, actor.z_q32, actor.x_q32), id))
            .collect::<Vec<_>>();
        held.sort_unstable();
        self.burrow.order = held.iter().map(|(_, id)| *id).collect();
        self.burrow.deactive = held
            .into_iter()
            .map(|(_, id)| id)
            .filter(|id| self.actors[id].travelling)
            .collect();
    }

    /// Activates burrowing for a unit that lands, spawns, or revives; newly
    /// created units are appended after the initial ordering.
    pub(in crate::fight) fn add_burrow_unit(&mut self, unit: u64) {
        if self.actors[&unit].placement.effects.single.burrow.is_none() {
            return;
        }
        if !self.burrow.order.contains(&unit) {
            self.burrow.order.push(unit);
        }
        self.burrow.deactive.remove(&unit);
    }

    /// Enables or disables burrowing for `unit`. Disabling surfaces the unit
    /// (withdrawing its rate) and marks it deactive so updates skip it.
    pub(in crate::fight) fn switch_burrow(&mut self, unit: u64, on: bool) -> Result<()> {
        if !self.burrow.order.contains(&unit) {
            return Ok(());
        }
        if on {
            self.burrow.deactive.remove(&unit);
            return Ok(());
        }
        self.burrow_up(unit)?;
        self.burrow.deactive.insert(unit);
        Ok(())
    }

    /// Updates burrowing for every active registered unit: surfaces if no
    /// nearest enemy is known or if either the nearest enemy or current attack
    /// target is strictly within `relieve_distance`, and burrows otherwise.
    pub(in crate::fight) fn step_burrows(&mut self) -> Result<()> {
        for unit in self.burrow.order.clone() {
            if self.burrow.deactive.contains(&unit) {
                continue;
            }
            let actor = &self.actors[&unit];
            let source = actor
                .placement
                .effects
                .single
                .burrow
                .clone()
                .expect("a held unit has a source");
            let skill = &actor.skills.main;
            if skill.is_grouped() {
                return Err(Error::new(format!(
                    "unit {unit} burrows with a grouped main skill or a batch of standalone \
                     weapons, whose nearest enemy is not measured"
                )));
            }
            let relieve_q32 = level_value(&source.relieve_distance, actor.placement.level);
            let near = |target: Option<FightActorRef>| {
                target.is_some_and(|target| {
                    fpoint_less_than(self.burrow_distance(unit, target), relieve_q32)
                })
            };
            let nearest = skill.nearest_actor;
            let up = if nearest.is_none() {
                true
            } else {
                // Only evaluate when the main skill holds an attack target: a
                // newly landed unit before its first search, or one whose
                // attack ended, retains its current state.
                let Some(target) = actor.slot_attack_target(0) else {
                    continue;
                };
                near(nearest) || near(Some(target))
            };
            if up {
                self.burrow_up(unit)?;
            } else {
                self.burrow_down(unit, &source)?;
            }
        }
        Ok(())
    }

    /// Deactivates burrowing on unit death, surfacing it and withdrawing its rate.
    pub(in crate::fight) fn remove_burrow_unit(&mut self, unit: u64) -> Result<()> {
        if self.burrow.order.contains(&unit) {
            self.burrow_up(unit)?;
            self.burrow.deactive.insert(unit);
        }
        Ok(())
    }

    /// Surfaces every registered unit when the battle ends.
    pub(in crate::fight) fn end_burrows_as_the_fight_ends(&mut self) -> Result<()> {
        for unit in self.burrow.order.clone() {
            self.burrow_up(unit)?;
        }
        Ok(())
    }

    /// Edge-to-edge 2D distance from `unit` to `target` (3D magnitude with
    /// zero Y minus both collision radii, not clamped at zero).
    fn burrow_distance(&self, unit: u64, target: FightActorRef) -> i64 {
        let actor = &self.actors[&unit];
        let Some(view) = self.fight_actor(target) else {
            return i64::MAX;
        };
        math::native_q32_magnitude_3d(
            view.x_q32.saturating_sub(actor.x_q32),
            0,
            view.z_q32.saturating_sub(actor.z_q32),
        )
        .saturating_sub(space_to_q32(actor.rules.collision_radius()))
        .saturating_sub(space_to_q32(view.radius))
    }

    /// Enters the burrowed state and writes the damage-amplification rate overlay.
    fn burrow_down(&mut self, unit: u64, source: &Burrow) -> Result<()> {
        if !self.burrow.burrowed.insert(unit) {
            return Ok(());
        }
        let actor = self.actors.get_mut(&unit).expect("a held unit exists");
        let rate_q32 = level_value(&source.amplify_damage_rate, actor.placement.level);
        actor.stats.overlays.channel(Channel::Unit).write(Entry {
            index: Index::AmplifyDamage,
            source: SOURCE.into(),
            correction: rate(rate_q32),
        });
        actor.stats.refresh(&actor.rules)
    }

    /// Exits the burrowed state and withdraws the damage-amplification rate overlay.
    fn burrow_up(&mut self, unit: u64) -> Result<()> {
        if !self.burrow.burrowed.remove(&unit) {
            return Ok(());
        }
        let actor = self.actors.get_mut(&unit).expect("a held unit exists");
        actor.stats.overlays.channel(Channel::Unit).withdraw(SOURCE);
        actor.stats.refresh(&actor.rules)
    }
}

/// Returns the 1-indexed level value, clamping to the last entry when `level`
/// exceeds the slice length, or 0 for an empty slice.
pub(in crate::fight) fn level_value(values: &[i64], level: i64) -> i64 {
    let index = usize::try_from(level - 1).unwrap_or_default();
    values
        .get(index)
        .or_else(|| values.last())
        .copied()
        .unwrap_or_default()
}
