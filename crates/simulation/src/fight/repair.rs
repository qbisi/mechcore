//! Periodic area-of-effect repair aura for units carrying a repair technology.
//!
//! Active owners are sorted by `(z, x)` on fight start (with later arrivals
//! appended). Each tick after late FSM updates, enabled owners advance their
//! interval timer and, upon reaching the source's interval, heal eligible
//! nearby units by the truncated sum of level-scaled flat life and max-life
//! rate. Disabled clocks stay reset at zero until re-enabled.

use super::*;
use crate::modifier::Repair;

/// Per-owner area repair timer state.
#[derive(Debug, Clone, Copy)]
struct Info {
    owner: u64,
    /// Elapsed interval time in Q32.32 seconds.
    time_q32: i64,
    enabled: bool,
}

/// Registered area-repair owners in insertion order, sorted by `(z, x)` at
/// fight start.
#[derive(Debug, Default)]
pub(in crate::fight) struct RepairSystem {
    entries: Vec<Info>,
    /// Healing events buffered for emission after death events on the same tick.
    events: Vec<Event>,
}

impl RepairSystem {
    fn position(&self, owner: u64) -> Option<usize> {
        self.entries.iter().position(|info| info.owner == owner)
    }

    /// Registers an owner if not already present.
    fn add(&mut self, owner: u64, enabled: bool) {
        if self.position(owner).is_some() {
            return;
        }
        self.entries.push(Info {
            owner,
            time_q32: 0,
            enabled,
        });
    }
}

impl Simulation {
    /// Registers non-travelling repair owners sorted by `(z, x)` at fight start.
    pub(in crate::fight) fn enter_repair_fight(&mut self) {
        let mut owners = self
            .actors
            .iter()
            .filter(|(_, actor)| {
                actor.placement.effects.single.repair.is_some() && !actor.travelling
            })
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        owners.sort_by_key(|id| {
            let actor = &self.actors[id];
            (actor.z_q32, actor.x_q32, actor.preparation_order)
        });
        for owner in owners {
            self.repair.add(owner, true);
        }
    }

    /// Registers a unit's area repair timer mid-fight.
    pub(in crate::fight) fn add_repair_unit(&mut self, unit: u64) {
        if self.actors[&unit].placement.effects.single.repair.is_some() {
            self.repair.add(unit, true);
        }
    }

    /// Unregisters a unit's area repair timer on deactivation or death.
    pub(in crate::fight) fn remove_repair_unit(&mut self, unit: u64) {
        self.repair.entries.retain(|info| info.owner != unit);
    }

    /// Enables or disables a unit's area repair timer.
    pub(in crate::fight) fn switch_repair(&mut self, unit: u64, on: bool) {
        if let Some(slot) = self.repair.position(unit) {
            self.repair.entries[slot].enabled = on;
        }
    }

    /// Steps all active area-repair timers for the current tick.
    pub(in crate::fight) fn step_repair(&mut self) -> Result<()> {
        let mut events = Vec::new();
        for slot in 0..self.repair.entries.len() {
            let info = &mut self.repair.entries[slot];
            let owner = info.owner;
            let source = self.actors[&owner]
                .placement
                .effects
                .single
                .repair
                .clone()
                .expect("a repairing unit has a source");
            if !info.enabled {
                info.time_q32 = 0;
                continue;
            }
            info.time_q32 = info.time_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            if !fpoint_less_or_equal(source.interval_q32, info.time_q32) {
                continue;
            }
            info.time_q32 = 0;
            self.repair_about(owner, &source, &mut events)?;
        }
        self.repair.events = events;
        Ok(())
    }

    /// Drains the healing events produced by [`Self::step_repair`].
    pub(in crate::fight) fn take_repair_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.repair.events)
    }

    fn repair_about(&mut self, owner: u64, source: &Repair, events: &mut Vec<Event>) -> Result<()> {
        let actor = &self.actors[&owner];
        let (position, team, level) = (
            (actor.x_q32, actor.z_q32),
            actor.placement.team,
            actor.placement.level,
        );
        let order = self.target_search_order();
        let targets = self
            .units_in_range(
                position,
                source.range_q32,
                (
                    crate::rules::AttackTargets {
                        ground: true,
                        air: true,
                    },
                    true,
                ),
                &order,
            )
            .into_iter()
            .filter(|target| {
                let target = &self.actors[target];
                (source.enemies || target.placement.team == team)
                    && (source.air || target.domain != crate::rules::UnitDomain::Air)
            })
            .collect::<Vec<_>>();
        // Level-indexed flat repair value, clamping to the last entry for higher levels.
        let life = usize::try_from(level - 1)
            .ok()
            .and_then(|index| source.life.get(index))
            .or_else(|| source.life.last())
            .copied()
            .unwrap_or_default();
        for target in targets {
            let max_life = self.actors[&target].stats.max_life();
            let repair_q32 =
                q32_mul(max_life << 32, source.max_life_rate_q32).saturating_add(life << 32);
            self.add_life(target, repair_q32 >> 32, events)?;
        }
        Ok(())
    }
}
