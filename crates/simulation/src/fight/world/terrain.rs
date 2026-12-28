//! L1 battlefield terrain side-table (`TerrainSystem`).
//!
//! Manages circular buff-zone terrains spawned during combat (beginning with
//! `TerrainKind::Acid` zones from hit-triggered `BuffTerrainSpec`, designed to
//! extend cleanly to fire, oil, fog, and sandstorm terrains).
//!
//! Zero per-unit fields are added to [`Actor`]; all terrain lifetimes and
//! per-unit re-application clocks live in this side-table.

use mechcore_mcfr::{
    Event, EventPayload, ObjectKind, ObjectRef, QVec3, TerrainApplicationState, TerrainEffectClock,
    TerrainIdentity, TerrainLogicLifetime, TerrainOrigin, TerrainRemovedReason, TerrainState,
    TerrainType, Visibility,
};
use mechcore_modpack::pack_rules::TerrainKind;

use crate::{Error, Result, modifier::CompiledBuff, rules::UnitDomain};

use super::{
    Simulation, event,
    math::{fpoint_less_or_equal, native_q32_magnitude, seconds_q32_to_steps, space_to_q32},
};

#[derive(Debug, Clone, Copy)]
struct ActiveTerrainApplication {
    unit_id: u64,
    elapsed: u32,
    duration: u32,
}

#[derive(Debug, Clone)]
struct ActiveTerrain {
    id: u64,
    team_id: u32,
    terrain_type: TerrainType,
    x_q32: i64,
    z_q32: i64,
    radius_q32: i64,
    elapsed_ticks: u32,
    limit_ticks: u32,
    buff: CompiledBuff,
    applications: Vec<ActiveTerrainApplication>,
}

impl ActiveTerrain {
    const fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Terrain, self.id)
    }

    const fn position_qvec3(&self) -> QVec3 {
        QVec3 {
            x: self.x_q32,
            y: 0,
            z: self.z_q32,
        }
    }

    fn snapshot(&self) -> TerrainState {
        let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        TerrainState {
            terrain_id: self.id,
            team_id: Some(self.team_id),
            terrain_type: self.terrain_type,
            position: self.position_qvec3(),
            radius: self.radius_q32,
            grid: None,
            remaining_rounds: None,
            logic_lifetime: Some(TerrainLogicLifetime {
                elapsed: to_i32(self.elapsed_ticks),
                limit: to_i32(self.limit_ticks),
            }),
            applications: self
                .applications
                .iter()
                .map(|app| TerrainApplicationState {
                    unit_id: app.unit_id,
                    periodic_clock: Some(TerrainEffectClock {
                        elapsed: to_i32(app.elapsed),
                        duration: to_i32(app.duration),
                    }),
                })
                .collect(),
        }
    }
}

/// Side-table tracking active battlefield terrains and deferred creation events.
#[derive(Debug, Default)]
pub(in crate::fight) struct TerrainSystem {
    terrains: Vec<ActiveTerrain>,
    created_events: Vec<Event>,
}

impl TerrainSystem {
    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.terrains.is_empty()
    }

    pub(in crate::fight) fn snapshots(&self) -> Vec<TerrainState> {
        if self.terrains.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<TerrainState> =
            self.terrains.iter().map(ActiveTerrain::snapshot).collect();
        out.sort_by_key(|t| t.terrain_id);
        out
    }
}

const fn map_terrain_type(kind: TerrainKind) -> TerrainType {
    match kind {
        TerrainKind::Fire => TerrainType::Fire,
        TerrainKind::Oil => TerrainType::Oil,
        TerrainKind::Fog => TerrainType::Fog,
        TerrainKind::Acid => TerrainType::Acid,
        TerrainKind::Sandstorm => TerrainType::FogSand,
    }
}

impl Simulation {
    /// Spawns a circular unit-sourced buff-zone terrain at `(x_q32, z_q32)`
    /// and queues `TerrainCreated` for end-of-tick emission.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::fight) fn spawn_buff_terrain(
        &mut self,
        owner: ObjectRef,
        team_id: u32,
        kind: TerrainKind,
        (x_q32, z_q32): (i64, i64),
        radius_q32: i64,
        life_time_q32: i64,
        buff: CompiledBuff,
    ) -> Result<u64> {
        let terrain_id = self.ids.objects.allocate_object(ObjectKind::Terrain)?.id;
        let terrain_type = map_terrain_type(kind);
        let limit_ticks = u32::try_from(seconds_q32_to_steps(life_time_q32).max(1))
            .map_err(|_| Error::new("terrain lifetime exceeds u32"))?;
        let terrain = ActiveTerrain {
            id: terrain_id,
            team_id,
            terrain_type,
            x_q32,
            z_q32,
            radius_q32,
            elapsed_ticks: 0,
            limit_ticks,
            buff,
            applications: Vec::new(),
        };
        let position = terrain.position_qvec3();
        self.terrains.terrains.push(terrain);
        self.manifest.terrains.push(TerrainIdentity {
            origin: TerrainOrigin::Unit { owner },
            team_id: Some(team_id),
            terrain_id,
            terrain_type,
        });
        self.manifest.terrains.sort_by_key(|t| t.terrain_id);
        self.terrains.created_events.push(event(
            Some(ObjectRef::new(ObjectKind::Terrain, terrain_id)),
            Some(owner),
            Some(team_id),
            None,
            EventPayload::TerrainCreated {
                team_id: Some(team_id),
                terrain_type,
                position,
                radius: radius_q32,
            },
        ));
        Ok(terrain_id)
    }

    /// Pre-unit tick update for active battlefield terrains: advances
    /// lifetimes, expires elapsed zones, and applies/refreshes terrain buffs
    /// for standing ground units within each zone.
    pub(in crate::fight) fn step_terrains(&mut self, events: &mut Vec<Event>) -> Result<()> {
        if self.terrains.is_empty() || self.ending.stop_step.is_some() {
            return Ok(());
        }
        let unit_order = self.units_in_update_order();
        let mut idx = 0;
        while idx < self.terrains.terrains.len() {
            self.terrains.terrains[idx].elapsed_ticks =
                self.terrains.terrains[idx].elapsed_ticks.saturating_add(1);
            if self.terrains.terrains[idx].elapsed_ticks >= self.terrains.terrains[idx].limit_ticks
            {
                let removed = self.terrains.terrains.remove(idx);
                events.push(event(
                    Some(removed.object_ref()),
                    None,
                    None,
                    None,
                    EventPayload::TerrainRemoved {
                        position: removed.position_qvec3(),
                        reason: TerrainRemovedReason::TimeExpired,
                    },
                ));
                continue;
            }
            let (terrain_ref, team_id, x_q32, z_q32, radius_q32, buff) = {
                let t = &self.terrains.terrains[idx];
                (
                    t.object_ref(),
                    t.team_id,
                    t.x_q32,
                    t.z_q32,
                    t.radius_q32,
                    t.buff.clone(),
                )
            };
            let buff_ticks =
                u32::try_from(seconds_q32_to_steps(buff.duration_q32).max(1)).unwrap_or(u32::MAX);
            let period_ticks = buff_ticks.saturating_sub(1).max(1);

            let inside: Vec<u64> = unit_order
                .iter()
                .copied()
                .filter(|&uid| {
                    let actor = &self.actors[&uid];
                    if !actor.alive()
                        || self.is_travelling(uid)
                        || actor.domain != UnitDomain::Ground
                        || actor.visibility == Visibility::Hide
                    {
                        return false;
                    }
                    let center_dist = native_q32_magnitude(
                        actor.x_q32.saturating_sub(x_q32),
                        actor.z_q32.saturating_sub(z_q32),
                    );
                    let edge_dist =
                        center_dist.saturating_sub(space_to_q32(actor.rules.collision_radius()));
                    center_dist >= 0 && fpoint_less_or_equal(edge_dist, radius_q32)
                })
                .collect();

            // Drop units that left the zone or died.
            self.terrains.terrains[idx]
                .applications
                .retain(|app| inside.contains(&app.unit_id));

            let mut to_apply = Vec::new();
            for unit_id in inside {
                if let Some(app) = self.terrains.terrains[idx]
                    .applications
                    .iter_mut()
                    .find(|app| app.unit_id == unit_id)
                {
                    app.elapsed = app.elapsed.saturating_add(1);
                    if app.elapsed >= app.duration {
                        app.elapsed = 0;
                        to_apply.push(unit_id);
                    }
                } else {
                    self.terrains.terrains[idx]
                        .applications
                        .push(ActiveTerrainApplication {
                            unit_id,
                            elapsed: 1,
                            duration: period_ticks,
                        });
                    to_apply.push(unit_id);
                }
            }

            for unit_id in to_apply {
                self.try_apply_compiled_buff(
                    unit_id,
                    Some(terrain_ref),
                    team_id,
                    &buff,
                    super::Q32_ONE,
                    events,
                )?;
            }
            idx += 1;
        }
        Ok(())
    }

    /// Flushes deferred `TerrainCreated` events sorted ascending by `terrain_id`.
    pub(in crate::fight) fn flush_terrain_events(&mut self, events: &mut Vec<Event>) {
        if !self.terrains.created_events.is_empty() {
            let mut created = std::mem::take(&mut self.terrains.created_events);
            created.sort_by_key(|ev| ev.subject.map_or(0, |s| s.id));
            events.extend(created);
        }
    }

    /// Clears all remaining terrains at fight end in ascending `terrain_id` order.
    pub(in crate::fight) fn clear_terrains_as_the_fight_ends(&mut self, events: &mut Vec<Event>) {
        if self.terrains.terrains.is_empty() {
            return;
        }
        let mut remaining = std::mem::take(&mut self.terrains.terrains);
        remaining.sort_by_key(|t| t.id);
        for terrain in remaining {
            events.push(event(
                Some(terrain.object_ref()),
                None,
                None,
                None,
                EventPayload::TerrainRemoved {
                    position: terrain.position_qvec3(),
                    reason: TerrainRemovedReason::RoundExpired,
                },
            ));
        }
    }
}
