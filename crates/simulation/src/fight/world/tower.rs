//! Map tower strengthening levels and tower-destruction debuff application.
//!
//! When a map tower is destroyed, its loss debuff is applied via
//! [`super::buff`] to every living unit on the tower's side in active join
//! order, and its `buff_applied` events are deferred to follow
//! `building_destroyed`.

use std::collections::BTreeMap;

use crate::{
    Error, Result,
    data::{Entry, Index},
    rules::{BuffSpec, TowerLevel, TowerTypeConfig, TowersConfig},
};

use super::{
    FightActorRef, Simulation,
    buff::{BuffRow, SOURCE, rate},
};

/// Map tower configuration and per-tower destruction debuff descriptors.
pub(in crate::fight) struct TowerSystem {
    pub(in crate::fight) config: TowersConfig,
    /// Destruction debuff metadata keyed by tower building ID.
    pub(in crate::fight) losses: BTreeMap<u64, TowerLoss>,
}

/// Debuff written when a specific map tower falls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct TowerLoss {
    pub(in crate::fight) team: u32,
    pub(in crate::fight) building_type_id: u32,
    pub(in crate::fight) buff_id: u32,
    pub(in crate::fight) ticks: u32,
}

impl TowerTypeConfig {
    fn level(&self, level: u8) -> Result<&TowerLevel> {
        self.levels.get(usize::from(level)).ok_or_else(|| {
            Error::new(format!(
                "tower {:?} has no strengthen level {level}",
                self.name
            ))
        })
    }

    /// Cumulative bonus life added on top of base tower life up through `level`.
    pub(in crate::fight) fn life_added(&self, level: u8) -> Result<i64> {
        self.level(level)?;
        Ok(self.levels[..=usize::from(level)]
            .iter()
            .map(|row| row.life)
            .sum())
    }

    /// Tower-destruction debuff duration in logic ticks for `level`.
    pub(in crate::fight) fn loss_ticks(&self, level: u8) -> Result<u32> {
        Ok(self.level(level)?.duration_ticks)
    }

    /// Buff ID emitted when a tower of `level` is destroyed.
    pub(in crate::fight) fn loss_buff(&self, level: u8) -> Result<u32> {
        Ok(self.level(level)?.buff)
    }

    /// Whether the tower-destruction debuff reaches eligible fortification
    /// structures.
    pub(in crate::fight) const fn reaches_constructions(&self) -> bool {
        self.destroyed_buff.affects_structures
    }

    /// Overlay entries written into `Channel::Buff` by a tower's destruction.
    fn entries(&self) -> Vec<Entry> {
        [
            (Index::MoveSpeed, self.destroyed_buff.move_speed_rate),
            (Index::AttackDamage, self.destroyed_buff.damage_rate),
            (
                Index::AmplifyDamage,
                self.destroyed_buff.amplify_damage_rate,
            ),
        ]
        .into_iter()
        .filter(|(_, raw)| *raw != 0)
        .map(|(index, raw)| Entry {
            index,
            source: SOURCE.into(),
            correction: rate(raw),
        })
        .collect()
    }
}

impl Simulation {
    /// Returns whether `target` is one of the map's towers.
    pub(in crate::fight) fn is_tower(&self, target: FightActorRef) -> bool {
        matches!(target, FightActorRef::Building(id) if self.towers.losses.contains_key(&id))
    }

    /// Applies a destroyed tower's loss debuff to every live unit and eligible
    /// structure on its team in active join order and queues the resulting
    /// events to emit after `building_destroyed`.
    pub(in crate::fight) fn lose_tower(&mut self, building_id: u64) -> Result<()> {
        let Some(loss) = self.towers.losses.get(&building_id).copied() else {
            return Ok(());
        };
        let tower_type = self.towers.config.tower_type(loss.building_type_id)?;
        let row = BuffRow::from_spec(
            BuffSpec::from_destroyed_buff(loss.buff_id, &tower_type.destroyed_buff),
            loss.ticks,
            tower_type.entries(),
        )
        .into_tower_loss();
        let reaches_constructions = tower_type.reaches_constructions();
        let mut applied = Vec::new();
        let reached = self
            .active_actors
            .iter()
            .copied()
            .filter(|&actor| match actor {
                FightActorRef::Unit(id) => self
                    .actors
                    .get(&id)
                    .is_some_and(|a| a.placement.team == loss.team && a.alive()),
                FightActorRef::Building(id) => {
                    reaches_constructions
                        && self.constructions.tower_buffed.contains(&id)
                        && self.buildings.iter().any(|building| {
                            building.building_id == id
                                && building.team_id == loss.team
                                && building.life.current > 0
                        })
                }
            })
            .collect::<Vec<_>>();
        for actor in reached {
            match actor {
                FightActorRef::Unit(actor_id) => {
                    self.write_buff(actor_id, None, loss.team, &row, &mut applied)?;
                }
                FightActorRef::Building(construction_id) => {
                    self.write_building_buff(construction_id, loss.team, &row, &mut applied)?;
                }
            }
        }
        self.buffs.tower_events.insert(building_id, applied);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_level_chooses_the_loss_and_adds_the_life() {
        let catalog = crate::test_support::sandbox_catalog();
        let energy_id = catalog.document.ids.towers["energy_tower"];
        let tower = catalog.config.towers.tower_type(energy_id).unwrap();
        let ticks = (0..=4)
            .map(|level| tower.loss_ticks(level).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ticks, [180, 140, 100, 60, 20]);
        let life = (0..=4)
            .map(|level| 3400 + tower.life_added(level).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(life, [3_400, 23_400, 59_400, 131_400, 235_400]);
        assert!(tower.loss_ticks(5).is_err());
    }
}
