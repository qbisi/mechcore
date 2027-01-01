//! Incremental per-entity outcome evidence shared by offline MCFR readers and
//! streaming battle observers.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Event, EventPayload, Identities, ObjectKind, ObjectRef, QVec3, Settlement, ShieldState,
    WorldSnapshot,
};

/// One unit created mid-fight (`UnitCreated` event in canonical MCFR numbering).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatedUnitEvidence {
    pub unit_id: u64,
    pub team_id: u32,
    pub unit_type_id: u32,
    pub tick: u32,
    pub position: QVec3,
}

/// Lifecycle, target, and combat statistics for one triggered missile contraption projectile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissileEvidence {
    pub projectile_id: u64,
    pub triggered_tick: u32,
    pub resolved_tick: Option<u32>,
    pub target: Option<ObjectRef>,
    pub damage_real: i64,
    pub kills: i32,
    pub intercepted: bool,
    pub absorbed_by: Option<ObjectRef>,
}

/// Incremental per-entity outcome evidence collected alongside `first`/`last` snapshots
/// so offline `.mcfr` reading and streaming observation produce identical expanded outcomes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExpandedEvidence {
    /// First observed state of each shield.
    pub shields: BTreeMap<u64, ShieldState>,
    pub units_seen_live: BTreeSet<u64>,
    pub units_seen_reborn_on_orig: BTreeSet<u64>,
    pub unit_max_life: BTreeMap<u64, i32>,
    pub unit_deaths: BTreeMap<u64, Vec<u32>>,
    pub unit_team_changes: BTreeMap<u64, Vec<(u32, u32, u32)>>,
    pub unit_created: Vec<CreatedUnitEvidence>,
    pub building_max_life: BTreeMap<u64, i32>,
    pub building_destroyed_tick: BTreeMap<u64, u32>,
    pub shield_destroyed_tick: BTreeMap<u64, u32>,
    pub missiles: Vec<MissileEvidence>,
}

impl ExpandedEvidence {
    /// Accumulate one complete recorded tick. The streaming observer visits
    /// only changes to live actors, but consumes exactly the same events.
    pub fn record_tick(
        &mut self,
        tick: u32,
        state: &WorldSnapshot,
        events: &[Event],
        missiles: &[crate::MissileIdentity],
    ) {
        self.record_events(tick, events, missiles, std::convert::identity);
        for shield in &state.shields {
            self.shields
                .entry(shield.shield_id)
                .or_insert_with(|| shield.clone());
        }
        for unit in &state.live_units {
            self.units_seen_live.insert(unit.unit_id);
            if unit.rebirth_count > 0 && unit.team_id == unit.original_team_id {
                self.units_seen_reborn_on_orig.insert(unit.unit_id);
            }
            self.unit_max_life.insert(unit.unit_id, unit.life.maximum);
        }
        for building in &state.buildings {
            self.building_max_life
                .insert(building.building_id, building.life.maximum);
        }
    }

    /// Accumulate events from a single tick, mapping object references through
    /// `recorded` into canonical MCFR numbering.
    pub fn record_events(
        &mut self,
        tick: u32,
        events: &[Event],
        missiles: &[crate::MissileIdentity],
        recorded: impl Fn(ObjectRef) -> ObjectRef,
    ) {
        for event in events {
            let subject = event.subject.map(&recorded);
            match event.payload {
                EventPayload::UnitCreated {
                    position,
                    team_id,
                    unit_type_id,
                } => {
                    if let Some(unit) = subject {
                        self.unit_created.push(CreatedUnitEvidence {
                            unit_id: unit.id,
                            team_id,
                            unit_type_id,
                            tick,
                            position,
                        });
                    }
                }
                EventPayload::UnitTeamChanged {
                    previous_team_id,
                    new_team_id,
                } => {
                    if let Some(unit) = subject {
                        self.unit_team_changes.entry(unit.id).or_default().push((
                            tick,
                            previous_team_id,
                            new_team_id,
                        ));
                    }
                }
                EventPayload::BuildingDestroyed { .. } => {
                    if let Some(building) = subject {
                        self.building_destroyed_tick
                            .entry(building.id)
                            .or_insert(tick);
                    }
                }
                EventPayload::ShieldDestroyed { .. } => {
                    if let Some(shield) = subject {
                        self.shield_destroyed_tick.entry(shield.id).or_insert(tick);
                    }
                }
                EventPayload::UnitDied { .. } => {
                    if let Some(unit) = subject {
                        self.unit_deaths.entry(unit.id).or_default().push(tick);
                    }
                    if let Some(missile) = self.missile(event.source) {
                        missile.kills += 1;
                    }
                }
                EventPayload::ProjectileReleased { .. } => {
                    // Same-tick removal leaves no position or projectile row.
                    // The manifest identifies the exact triggered contraption.
                    if let Some(projectile) = subject
                        && missiles
                            .binary_search_by_key(&projectile.id, |missile| missile.projectile_id)
                            .is_ok()
                    {
                        self.missiles.push(MissileEvidence {
                            projectile_id: projectile.id,
                            triggered_tick: tick,
                            resolved_tick: None,
                            target: event.target.map(&recorded),
                            damage_real: 0,
                            kills: 0,
                            intercepted: false,
                            absorbed_by: None,
                        });
                    }
                }
                EventPayload::Damage { amount, .. } => {
                    if let Some(missile) = self.missile(event.source) {
                        missile.damage_real += i64::from(amount);
                    }
                }
                EventPayload::ProjectileRemoved {
                    absorbed_by,
                    intercepted,
                    ..
                } => {
                    if let Some(missile) = self.missile(subject) {
                        missile.resolved_tick = Some(tick);
                        missile.intercepted = intercepted;
                        missile.absorbed_by = absorbed_by.map(&recorded);
                    }
                }
                _ => {}
            }
        }
    }

    fn missile(&mut self, reference: Option<ObjectRef>) -> Option<&mut MissileEvidence> {
        let projectile = reference.filter(|o| o.kind == ObjectKind::Projectile)?;
        self.missiles
            .iter_mut()
            .find(|m| m.projectile_id == projectile.id)
    }
}

/// The bounded evidence needed to read a fight into a match settlement.
pub struct SettlementEvidence {
    pub identities: Identities,
    pub first: WorldSnapshot,
    pub last: WorldSnapshot,
    pub settlement: Settlement,
    /// Absent when only compact settlement was requested.
    pub expanded: Option<ExpandedEvidence>,
}
