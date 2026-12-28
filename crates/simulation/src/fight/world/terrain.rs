//! L1 battlefield terrain side-table (`TerrainSystem`).
//!
//! Manages circular battlefield terrains (`fire`, `oil`, `fog`, `fog_sand`, and
//! `acid`) using one spatial [`FightQuadtree<u64>`] (`max_depth = 7`) per
//! active [`TerrainType`] controller:
//! - Deterministic controller iteration in fixed effect order.
//! - Per-`TerrainType` unit-claim deduplication so each ground unit is owned by
//!   at most one terrain per type at a time.
//! - Batched, depth-first chain oil ignition (`TerrainOrigin::IgnitedOil`) when
//!   fire terrains, oil terrains, or `fire_damage` splash hits overlap oil.
//! - Per-owner cached direct ground-fire `(radius, lifetime)` from unit stats.
//! - Active sandstorm (`FogSand`) remote damage reduction lookup for `first_hit`.
//! - End-of-tick sorted emission of `TerrainCreated` followed by `TerrainRemoved`.
//!
//! Zero per-unit fields are added to [`Actor`]; all terrain lifetimes, quadtrees,
//! and per-unit application clocks live in this side-table.

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{
    Event, EventPayload, ObjectKind, ObjectRef, OilOrigin, QVec3, TerrainApplicationState,
    TerrainEffectClock, TerrainGridState as McfrTerrainGridState, TerrainIdentity,
    TerrainLogicLifetime, TerrainOrigin, TerrainRemovedReason, TerrainState, TerrainType,
    Visibility,
};
use mechcore_modpack::pack_rules::TerrainKind;

use crate::{
    Error, Result,
    layout::CompiledLayout,
    modifier::CompiledBuff,
    rules::{GroundFireConfig, UnitDomain},
};

use super::{
    FightActorRef, Provider, Simulation, event,
    math::{
        fpoint_equal, fpoint_less_or_equal, native_q32_magnitude, seconds_q32_to_steps,
        space_to_q32,
    },
    search::{FightQuadtree, TargetActorRect},
};

const TERRAIN_TICK_ORDER: [TerrainType; 5] = [
    TerrainType::Fire,
    TerrainType::Oil,
    TerrainType::Fog,
    TerrainType::FogSand,
    TerrainType::Acid,
];

/// Maximum quadtree subdivision depth for terrain controllers.
const TERRAIN_QUADTREE_MAX_DEPTH: u8 = 7;

/// Five-metre cell pitch of quantized terrain grids (`5 << 32`).
const TERRAIN_GRID_CELL_Q32: i64 = 5 << 32;

/// Quantized 5m-lattice terrain bitmask (max `32 x 32` cells).
///
/// `rows[col_x]` holds bit `row_y` for cell `(origin_x + col_x * 5m, origin_y + row_y * 5m)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct TerrainGridState {
    origin_x: i64,
    origin_y: i64,
    size_x: u32,
    size_y: u32,
    rows: Vec<u32>,
}

impl TerrainGridState {
    fn from_circle(cx: i64, cz: i64, radius_q32: i64) -> Result<Self> {
        let (origin_x, origin_y, _count) =
            mechcore_document::skill_effects::grid_data((cx, cz, radius_q32));
        let tpl = mechcore_document::skill_effects::circle_grid_template(radius_q32)
            .map_err(Error::new)?;
        let rows = tpl.recorded_rows();
        Ok(Self {
            origin_x,
            origin_y,
            size_x: tpl.size.0,
            size_y: tpl.size.1,
            rows,
        })
    }

    fn from_recorded_rows(cx: i64, cz: i64, radius_q32: i64, rows: Vec<u32>) -> Self {
        let (origin_x, origin_y, _) =
            mechcore_document::skill_effects::grid_data((cx, cz, radius_q32));
        let size = u32::try_from(rows.len()).unwrap_or(0);
        Self {
            origin_x,
            origin_y,
            size_x: size,
            size_y: size,
            rows,
        }
    }

    fn overlaps_circle(&self, x: i64, z: i64, radius: i64) -> bool {
        let touches = |center: i64, origin: i64, size: u32| {
            center.saturating_add(radius) > origin
                && center.saturating_sub(radius)
                    < origin.saturating_add(i64::from(size) * TERRAIN_GRID_CELL_Q32)
        };
        touches(x, self.origin_x, self.size_x)
            && touches(z, self.origin_y, self.size_y)
            && Self::from_circle(x, z, radius).is_ok_and(|other| self.overlaps(&other))
    }

    fn cut_with(&mut self, other: &Self) {
        let dx = other.origin_x.saturating_sub(self.origin_x) / TERRAIN_GRID_CELL_Q32;
        let dy = other.origin_y.saturating_sub(self.origin_y) / TERRAIN_GRID_CELL_Q32;
        for (x, col) in self.rows.iter_mut().enumerate() {
            let ox = i64::try_from(x).unwrap_or(i64::MAX).saturating_sub(dx);
            if ox < 0 || ox >= i64::from(other.size_x) {
                continue;
            }
            let other_col = other.rows[usize::try_from(ox).expect("non-negative")];
            *col &= !shift_row_bits(other_col, dy);
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        let dx = other.origin_x.saturating_sub(self.origin_x) / TERRAIN_GRID_CELL_Q32;
        let dy = other.origin_y.saturating_sub(self.origin_y) / TERRAIN_GRID_CELL_Q32;
        if dx >= i64::from(self.size_x)
            || dy >= i64::from(self.size_y)
            || dx.saturating_add(i64::from(other.size_x)) <= 0
            || dy.saturating_add(i64::from(other.size_y)) <= 0
        {
            return false;
        }
        for (x, &col) in self.rows.iter().enumerate() {
            if col == 0 {
                continue;
            }
            let ox = i64::try_from(x).unwrap_or(i64::MAX).saturating_sub(dx);
            if ox < 0 || ox >= i64::from(other.size_x) {
                continue;
            }
            let other_col = other.rows[usize::try_from(ox).expect("non-negative")];
            if (col & shift_row_bits(other_col, dy)) != 0 {
                return true;
            }
        }
        false
    }

    fn is_empty(&self) -> bool {
        self.rows.iter().all(|&row| row == 0)
    }

    fn to_mcfr(&self) -> McfrTerrainGridState {
        McfrTerrainGridState {
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            size_x: self.size_x,
            size_y: self.size_y,
            rows: self.rows.clone(),
        }
    }
}

#[inline]
fn shift_row_bits(row: u32, dx: i64) -> u32 {
    if dx >= 0 {
        let shift = u32::try_from(dx).unwrap_or(32);
        if shift >= 32 { 0 } else { row << shift }
    } else {
        let shift = u32::try_from(dx.saturating_neg()).unwrap_or(32);
        if shift >= 32 { 0 } else { row >> shift }
    }
}

/// Circle or quantized 5m-grid footprint of a terrain for overlap tests.
#[derive(Debug, Clone)]
struct TerrainFootprint {
    x_q32: i64,
    z_q32: i64,
    radius_q32: i64,
    grid: Option<TerrainGridState>,
}

impl TerrainFootprint {
    fn query_bounds(&self, padding: i64) -> TargetActorRect {
        let reach = self.radius_q32.saturating_add(padding);
        TargetActorRect {
            min_x: self.x_q32.saturating_sub(reach),
            min_z: self.z_q32.saturating_sub(reach),
            max_x: self.x_q32.saturating_add(reach),
            max_z: self.z_q32.saturating_add(reach),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        match (&self.grid, &other.grid) {
            (None, None) => {
                let dist = native_q32_magnitude(
                    self.x_q32.saturating_sub(other.x_q32),
                    self.z_q32.saturating_sub(other.z_q32),
                );
                fpoint_less_or_equal(dist, self.radius_q32.saturating_add(other.radius_q32))
            }
            (Some(ga), Some(gb)) => ga.overlaps(gb),
            (Some(ga), None) => {
                TerrainGridState::from_circle(other.x_q32, other.z_q32, other.radius_q32)
                    .is_ok_and(|gb| ga.overlaps(&gb))
            }
            (None, Some(gb)) => {
                TerrainGridState::from_circle(self.x_q32, self.z_q32, self.radius_q32)
                    .is_ok_and(|ga| ga.overlaps(gb))
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveTerrainApplication {
    terrain_id: u64,
    team_id: u32,
    terrain_type: TerrainType,
    remote_damage_reduction_q32: i64,
    buff: Option<CompiledBuff>,
    unit_id: u64,
    elapsed: u32,
    duration: u32,
}

#[derive(Debug, Clone)]
struct ActiveTerrain {
    id: u64,
    team_id: u32,
    origin: TerrainOrigin,
    terrain_type: TerrainType,
    x_q32: i64,
    y_q32: i64,
    z_q32: i64,
    radius_q32: i64,
    /// `Some((elapsed, limit))` for timed terrains (`fire`, `fog_sand`, timed
    /// `acid`), or `None` for round-scoped terrains (`oil`, `fog`, death `acid`).
    logic_lifetime: Option<(u32, u32)>,
    /// Burn duration in Q32.32 seconds when this `Oil` terrain ignites.
    fire_life_time_q32: Option<i64>,
    /// Negative Q32.32 remote damage reduction rate for `FogSand` terrains.
    remote_damage_reduction_q32: i64,
    /// Periodic buff applied to ground units inside (`oil`, `fog`, `fog_sand`, `acid`).
    buff: Option<CompiledBuff>,
    /// Optional shield-cut or extinguisher-cut 5m grid mask (`None` = uncut circle).
    grid: Option<TerrainGridState>,
    /// Total round persistence configured for this terrain (`2` for oil powers, `1` otherwise).
    spec_rounds: u32,
    /// Rounds already elapsed (`1` for opening standing oil, `0` for newly spawned terrains).
    elapsed_rounds: u32,
    /// True when this fire was converted from an ignited oil patch.
    converted: bool,
}

impl ActiveTerrain {
    const fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Terrain, self.id)
    }

    const fn position_qvec3(&self) -> QVec3 {
        QVec3 {
            x: self.x_q32,
            y: self.y_q32,
            z: self.z_q32,
        }
    }

    fn footprint(&self) -> TerrainFootprint {
        TerrainFootprint {
            x_q32: self.x_q32,
            z_q32: self.z_q32,
            radius_q32: self.radius_q32,
            grid: self.grid.clone(),
        }
    }

    fn bounds(&self) -> TargetActorRect {
        let low = self.radius_q32 / 2;
        let high = self.radius_q32 - low;
        TargetActorRect {
            min_x: self.x_q32.saturating_sub(low),
            min_z: self.z_q32.saturating_sub(low),
            max_x: self.x_q32.saturating_add(high),
            max_z: self.z_q32.saturating_add(high),
        }
    }

    fn snapshot(&self, controller_apps: &[ActiveTerrainApplication]) -> TerrainState {
        let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let mut applications: Vec<TerrainApplicationState> = controller_apps
            .iter()
            .filter(|app| app.terrain_id == self.id)
            .map(|app| TerrainApplicationState {
                unit_id: app.unit_id,
                periodic_clock: Some(TerrainEffectClock {
                    elapsed: to_i32(app.elapsed),
                    duration: to_i32(app.duration),
                }),
            })
            .collect();
        applications.sort_by_key(|app| app.unit_id);
        TerrainState {
            terrain_id: self.id,
            team_id: Some(self.team_id),
            terrain_type: self.terrain_type,
            position: self.position_qvec3(),
            radius: self.radius_q32,
            grid: self.grid.as_ref().map(TerrainGridState::to_mcfr),
            remaining_rounds: (self.spec_rounds > 1)
                .then(|| self.spec_rounds.saturating_sub(self.elapsed_rounds)),
            logic_lifetime: self
                .logic_lifetime
                .map(|(elapsed, limit)| TerrainLogicLifetime {
                    elapsed: to_i32(elapsed),
                    limit: to_i32(limit),
                }),
            applications,
        }
    }
}

/// Per-[`TerrainType`] spatial controller holding active terrains, quadtree
/// indexing, flat controller-wide unit applications in insertion order, and
/// per-unit ownership deduplication.
#[derive(Debug)]
struct TerrainController {
    terrain_type: TerrainType,
    quadtree: FightQuadtree<u64>,
    /// Conservative high-water mark of the reach beyond indexed boxes.
    query_padding: i64,
    terrains: Vec<ActiveTerrain>,
    /// Controller-wide active unit applications in exact claim order (stepped
    /// in reverse order for periodic ticks).
    applications: Vec<ActiveTerrainApplication>,
    /// `unit_id -> owning terrain_id` within this `TerrainType`.
    claimed_units: BTreeMap<u64, u64>,
}

impl TerrainController {
    fn new(terrain_type: TerrainType) -> Self {
        Self {
            terrain_type,
            quadtree: FightQuadtree::with_max_depth(TERRAIN_QUADTREE_MAX_DEPTH),
            query_padding: 0,
            terrains: Vec::new(),
            applications: Vec::new(),
            claimed_units: BTreeMap::new(),
        }
    }

    fn insert(&mut self, terrain: ActiveTerrain) {
        let id = terrain.id;
        let bounds = terrain.bounds();
        let reach = terrain.radius_q32 - terrain.radius_q32 / 2;
        self.query_padding = self.query_padding.max(reach.saturating_add(1));
        self.terrains.push(terrain);
        self.quadtree.insert_range(id, bounds);
    }

    // Only half a radius is indexed on each side of an item. Expand the
    // broad phase to reach across a split, including tangent circles.
    fn candidates(&self, footprint: &TerrainFootprint) -> Vec<u64> {
        self.quadtree
            .query_rect(footprint.query_bounds(self.query_padding))
    }

    fn remove_by_index(&mut self, index: usize) -> ActiveTerrain {
        let removed = self.terrains.remove(index);
        self.quadtree.remove(removed.id);
        removed
    }

    fn find_index(&self, terrain_id: u64) -> Option<usize> {
        self.terrains.iter().position(|t| t.id == terrain_id)
    }
}

/// Side-table tracking active battlefield terrains across per-type controllers
/// and deferred end-of-tick creation/removal events.
#[derive(Debug)]
pub(in crate::fight) struct TerrainSystem {
    ground_fire: GroundFireConfig,
    controllers: Vec<TerrainController>,
    /// Cached `(radius_q32, life_time_q32)` per unit owner the first time it
    /// spawns direct ground fire from unit-level fire stats.
    owner_fire_cache: BTreeMap<u64, (i64, i64)>,
    created_events: Vec<Event>,
    removed_events: Vec<Event>,
}

impl TerrainSystem {
    pub(in crate::fight) const fn new(ground_fire: GroundFireConfig) -> Self {
        Self {
            ground_fire,
            controllers: Vec::new(),
            owner_fire_cache: BTreeMap::new(),
            created_events: Vec::new(),
            removed_events: Vec::new(),
        }
    }

    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.controllers.iter().all(|c| c.terrains.is_empty())
    }

    fn controller_index(&self, terrain_type: TerrainType) -> Option<usize> {
        self.controllers
            .iter()
            .position(|c| c.terrain_type == terrain_type)
    }

    fn take_oil_for_ignition(&mut self, controller: usize, index: usize) -> ActiveTerrain {
        let oil = self.controllers[controller].remove_by_index(index);
        self.removed_events.push(event(
            Some(oil.object_ref()),
            None,
            None,
            None,
            EventPayload::TerrainRemoved {
                position: oil.position_qvec3(),
                reason: TerrainRemovedReason::Unknown,
            },
        ));
        oil
    }

    fn controller_index_or_create(&mut self, terrain_type: TerrainType) -> usize {
        if let Some(idx) = self.controller_index(terrain_type) {
            return idx;
        }
        let idx = self.controllers.len();
        self.controllers.push(TerrainController::new(terrain_type));
        idx
    }

    /// Returns the active sandstorm (`FogSand`) remote damage reduction rate
    /// (negative Q32.32, e.g. `-0.3`) currently covering `unit_id`, or `0`.
    #[inline]
    pub(in crate::fight) fn remote_damage_reduction_q32(&self, unit_id: u64) -> i64 {
        let Some(ctrl) = self
            .controllers
            .iter()
            .find(|c| c.terrain_type == TerrainType::FogSand)
        else {
            return 0;
        };
        if ctrl.terrains.is_empty() {
            return 0;
        }
        ctrl.applications
            .iter()
            .find(|app| app.unit_id == unit_id)
            .map_or(0, |app| app.remote_damage_reduction_q32)
    }

    pub(in crate::fight) fn snapshots(&self) -> Vec<TerrainState> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<TerrainState> = self
            .controllers
            .iter()
            .flat_map(|c| c.terrains.iter().map(|t| t.snapshot(&c.applications)))
            .collect();
        out.sort_by_key(|t| t.terrain_id);
        out
    }
}

pub(in crate::fight) const fn map_terrain_type(kind: TerrainKind) -> TerrainType {
    match kind {
        TerrainKind::Fire => TerrainType::Fire,
        TerrainKind::Oil => TerrainType::Oil,
        TerrainKind::Fog => TerrainType::Fog,
        TerrainKind::Acid => TerrainType::Acid,
        TerrainKind::Sandstorm => TerrainType::FogSand,
    }
}

/// Parameters for creating one circular or gridded battlefield terrain.
pub(in crate::fight) struct TerrainSpawn {
    pub(in crate::fight) source: ObjectRef,
    pub(in crate::fight) origin: TerrainOrigin,
    pub(in crate::fight) team_id: u32,
    pub(in crate::fight) terrain_type: TerrainType,
    pub(in crate::fight) position_q32: (i64, i64, i64),
    pub(in crate::fight) radius_q32: i64,
    pub(in crate::fight) life_time_q32: Option<i64>,
    pub(in crate::fight) fire_life_time_q32: Option<i64>,
    pub(in crate::fight) remote_damage_reduction_q32: i64,
    pub(in crate::fight) buff: Option<CompiledBuff>,
    pub(in crate::fight) spec_rounds: u32,
    pub(in crate::fight) elapsed_rounds: u32,
    pub(in crate::fight) cut_by_shields: bool,
    pub(in crate::fight) converted: bool,
    pub(in crate::fight) initial_grid: Option<TerrainGridState>,
}

impl Simulation {
    /// Restores prior-round standing oil fields before battle start (`S(0)`),
    /// assigning dense terrain IDs without emitting `terrain_created` events.
    pub(in crate::fight) fn start_standing_oils(&mut self, layout: &CompiledLayout) -> Result<()> {
        if layout.standing_oil.is_empty() {
            return Ok(());
        }
        for oil in &layout.standing_oil {
            let p0 = oil.control_points[0];
            let p1 = oil.control_points[1];
            let count_i64 = i64::from(oil.count);
            for sub_index in 0..oil.count {
                let (x_q32, z_q32) = mechcore_document::skill_effects::line_point(
                    (p0.x, p0.z),
                    (p1.x, p1.z),
                    count_i64,
                    i64::from(sub_index),
                );
                let initial_grid = if oil.grid_rows.is_empty() {
                    None
                } else {
                    let Some(rows) = oil.grid_rows.get(&sub_index) else {
                        continue;
                    };
                    if rows.is_empty() {
                        None
                    } else {
                        Some(TerrainGridState::from_recorded_rows(
                            x_q32,
                            z_q32,
                            oil.radius_q32,
                            rows.clone(),
                        ))
                    }
                };
                let _id = self.insert_terrain_raw(TerrainSpawn {
                    source: ObjectRef::new(ObjectKind::Terrain, 0),
                    origin: TerrainOrigin::StandingOil {
                        layout_ordinal: oil.layout_ordinal,
                        sub_index,
                    },
                    team_id: oil.team,
                    terrain_type: TerrainType::Oil,
                    position_q32: (x_q32, 0, z_q32),
                    radius_q32: oil.radius_q32,
                    life_time_q32: None,
                    fire_life_time_q32: oil.fire_life_time_q32,
                    remote_damage_reduction_q32: 0,
                    buff: oil.buff.clone(),
                    spec_rounds: oil.rounds,
                    elapsed_rounds: 1,
                    cut_by_shields: false,
                    converted: false,
                    initial_grid,
                })?;
            }
        }
        // Opening standing oils appear in S(0) without emitting TerrainCreated events.
        self.terrains.created_events.clear();
        Ok(())
    }
    /// Resolves and caches direct ground-fire `(radius_q32, life_time_q32)`
    /// for `unit_id` from its unit-level fire stat modifiers, falling back to
    /// `fallback` if the unit carries no unit-level fire modifiers.
    pub(in crate::fight) fn resolve_unit_ground_fire_params(
        &mut self,
        unit_id: u64,
        respect_emp: bool,
        fallback: Option<(i64, i64)>,
    ) -> Option<(i64, i64)> {
        if let Some(&cached) = self.terrains.owner_fire_cache.get(&unit_id) {
            return Some(cached);
        }
        let tech_disabled = respect_emp && self.is_tech_disabled(unit_id);
        let (range_q32, life_time_q32) = self
            .actors
            .get(&unit_id)
            .map_or((0, 0), |a| a.stats.ground_fire_stats(tech_disabled));
        if range_q32 > 0 && life_time_q32 > 0 {
            self.terrains
                .owner_fire_cache
                .insert(unit_id, (range_q32, life_time_q32));
            return Some((range_q32, life_time_q32));
        }
        fallback.filter(|&(r, lt)| r > 0 && lt > 0)
    }

    /// Spawns a circular unit-sourced buff-zone terrain at `(x_q32, 0, z_q32)`
    /// with explicit lifetime and queues `TerrainCreated` for end-of-tick
    /// emission (used by `on_hit` `BuffTerrainSpec`).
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
    ) -> Result<Option<u64>> {
        self.spawn_terrain(TerrainSpawn {
            source: owner,
            origin: TerrainOrigin::Unit { owner },
            team_id,
            terrain_type: map_terrain_type(kind),
            position_q32: (x_q32, 0, z_q32),
            radius_q32,
            life_time_q32: Some(life_time_q32),
            fire_life_time_q32: None,
            remote_damage_reduction_q32: 0,
            buff: Some(buff),
            spec_rounds: 1,
            elapsed_rounds: 0,
            cut_by_shields: false,
            converted: false,
            initial_grid: None,
        })
    }

    /// Spawns any circular terrain (optionally shield-cut into a 5m grid on
    /// landing), registers its MCFR identity and end-of-tick creation event,
    /// and triggers immediate + recursive oil ignition whenever fire and oil
    /// overlap. Refreshes the existing fire's lifetime if an identical-provider
    /// fire already stands at the same `(x_q32, z_q32)`.
    pub(in crate::fight) fn spawn_terrain(
        &mut self,
        mut spawn: TerrainSpawn,
    ) -> Result<Option<u64>> {
        if spawn.terrain_type == TerrainType::Fire
            && let Some(ctrl_idx) = self.terrains.controller_index(TerrainType::Fire)
            && let Some(existing) = self.terrains.controllers[ctrl_idx]
                .terrains
                .iter_mut()
                .find(|t| {
                    t.team_id == spawn.team_id
                        && same_fire_provider(&t.origin, &spawn.origin)
                        && fpoint_equal(t.x_q32, spawn.position_q32.0)
                        && fpoint_equal(t.z_q32, spawn.position_q32.2)
                })
        {
            if let Some(lt) = spawn.life_time_q32 {
                let limit_ticks = u32::try_from(seconds_q32_to_steps(lt).max(1))
                    .map_err(|_| Error::new("terrain lifetime exceeds u32"))?;
                existing.logic_lifetime = Some((0_u32, limit_ticks));
            } else if let Some((elapsed, _)) = &mut existing.logic_lifetime {
                *elapsed = 0;
            }
            return Ok(None);
        }
        if spawn.cut_by_shields && spawn.initial_grid.is_none() && self.shields.has_battle_shields()
        {
            let shields = self.shields.active_shields_overlapping_2d(
                spawn.position_q32.0,
                spawn.position_q32.2,
                spawn.radius_q32,
            );
            if !shields.is_empty() {
                let mut grid = TerrainGridState::from_circle(
                    spawn.position_q32.0,
                    spawn.position_q32.2,
                    spawn.radius_q32,
                )?;
                for (sx, sz, sr) in shields {
                    if let Ok(shield_grid) = TerrainGridState::from_circle(sx, sz, sr) {
                        grid.cut_with(&shield_grid);
                    }
                }
                if grid.is_empty() {
                    return Ok(None);
                }
                spawn.initial_grid = Some(grid);
            }
        }
        let spawn_team = spawn.team_id;
        let terrain_id = self.insert_terrain_raw(spawn)?;
        let (terrain_type, footprint) = {
            let terrain = self
                .terrains
                .controllers
                .iter()
                .find_map(|c| c.terrains.iter().find(|t| t.id == terrain_id))
                .expect("just-inserted terrain exists");
            (terrain.terrain_type, terrain.footprint())
        };
        match terrain_type {
            TerrainType::Fire => {
                let fire_ref = ObjectRef::new(ObjectKind::Terrain, terrain_id);
                self.ignite_oils_overlapping_footprint(fire_ref, spawn_team, &footprint)?;
            }
            TerrainType::Oil => {
                if let Some(fire_ref) = self.first_overlapping_fire(&footprint) {
                    self.ignite_single_oil_and_chain(terrain_id, fire_ref, spawn_team)?;
                }
            }
            TerrainType::Fog
            | TerrainType::FogSand
            | TerrainType::Acid
            | TerrainType::RecoveryZone => {}
        }
        Ok(Some(terrain_id))
    }

    /// Low-level insertion into the matching per-type controller, MCFR terrain
    /// identity manifest, and end-of-tick `created_events` queue.
    fn insert_terrain_raw(&mut self, spawn: TerrainSpawn) -> Result<u64> {
        let terrain_id = self.ids.objects.allocate_object(ObjectKind::Terrain)?.id;
        let logic_lifetime = match spawn.life_time_q32 {
            Some(lt) => {
                let limit_ticks = u32::try_from(seconds_q32_to_steps(lt).max(1))
                    .map_err(|_| Error::new("terrain lifetime exceeds u32"))?;
                Some((0_u32, limit_ticks))
            }
            None => None,
        };
        let (x_q32, y_q32, z_q32) = spawn.position_q32;
        let terrain = ActiveTerrain {
            id: terrain_id,
            team_id: spawn.team_id,
            origin: spawn.origin,
            terrain_type: spawn.terrain_type,
            x_q32,
            y_q32,
            z_q32,
            radius_q32: spawn.radius_q32,
            logic_lifetime,
            fire_life_time_q32: spawn.fire_life_time_q32,
            remote_damage_reduction_q32: spawn.remote_damage_reduction_q32,
            buff: spawn.buff,
            grid: spawn.initial_grid,
            spec_rounds: spawn.spec_rounds.max(1),
            elapsed_rounds: spawn.elapsed_rounds,
            converted: spawn.converted,
        };
        let position = terrain.position_qvec3();
        let ctrl_idx = self.terrains.controller_index_or_create(spawn.terrain_type);
        self.terrains.controllers[ctrl_idx].insert(terrain);
        self.manifest.terrains.push(TerrainIdentity {
            origin: spawn.origin,
            team_id: Some(spawn.team_id),
            terrain_id,
            terrain_type: spawn.terrain_type,
        });
        self.manifest.terrains.sort_by_key(|t| t.terrain_id);
        self.terrains.created_events.push(event(
            Some(ObjectRef::new(ObjectKind::Terrain, terrain_id)),
            Some(spawn.source),
            Some(spawn.team_id),
            None,
            EventPayload::TerrainCreated {
                team_id: Some(spawn.team_id),
                terrain_type: spawn.terrain_type,
                position,
                radius: spawn.radius_q32,
            },
        ));
        Ok(terrain_id)
    }

    fn first_overlapping_fire(&self, oil_fp: &TerrainFootprint) -> Option<ObjectRef> {
        let ctrl = self
            .terrains
            .controllers
            .iter()
            .find(|c| c.terrain_type == TerrainType::Fire)?;
        let candidates = ctrl.candidates(oil_fp);
        for fire_id in candidates {
            if let Some(t_idx) = ctrl.find_index(fire_id) {
                let fire = &ctrl.terrains[t_idx];
                if fire.footprint().overlaps(oil_fp) {
                    return Some(fire.object_ref());
                }
            }
        }
        None
    }

    /// Ignites all live `Oil` terrains overlapping `(center_xz, radius_q32)`
    /// and recursively chain-ignites adjacent oils via DFS.
    pub(in crate::fight) fn ignite_oils_in_circle(
        &mut self,
        igniter: ObjectRef,
        igniter_team: u32,
        center_xz: (i64, i64),
        radius_q32: i64,
    ) -> Result<()> {
        let fp = TerrainFootprint {
            x_q32: center_xz.0,
            z_q32: center_xz.1,
            radius_q32,
            grid: None,
        };
        self.ignite_oils_overlapping_footprint(igniter, igniter_team, &fp)
    }

    fn ignite_oils_overlapping_footprint(
        &mut self,
        igniter: ObjectRef,
        igniter_team: u32,
        igniter_fp: &TerrainFootprint,
    ) -> Result<()> {
        let Some(oil_ctrl_idx) = self.terrains.controller_index(TerrainType::Oil) else {
            return Ok(());
        };
        let candidates = self.terrains.controllers[oil_ctrl_idx].candidates(igniter_fp);
        // Claim and remove all oils overlapped by `igniter` first so recursive
        // children cannot steal sibling oils already reached by `igniter`.
        let mut claimed = Vec::new();
        for oil_id in candidates {
            let ctrl = &self.terrains.controllers[oil_ctrl_idx];
            if let Some(index) = ctrl.find_index(oil_id)
                && ctrl.terrains[index].footprint().overlaps(igniter_fp)
            {
                claimed.push(self.terrains.take_oil_for_ignition(oil_ctrl_idx, index));
            }
        }
        for oil in claimed {
            let (new_fire_ref, new_fp) = self.ignite_removed_oil(oil, igniter, igniter_team)?;
            self.ignite_oils_overlapping_footprint(new_fire_ref, igniter_team, &new_fp)?;
        }
        Ok(())
    }

    fn ignite_single_oil_and_chain(
        &mut self,
        oil_id: u64,
        ignited_by: ObjectRef,
        igniter_team: u32,
    ) -> Result<()> {
        let Some(oil_ctrl_idx) = self.terrains.controller_index(TerrainType::Oil) else {
            return Ok(());
        };
        let Some(index) = self.terrains.controllers[oil_ctrl_idx].find_index(oil_id) else {
            return Ok(());
        };
        let oil = self.terrains.take_oil_for_ignition(oil_ctrl_idx, index);
        let (new_fire_ref, new_fp) = self.ignite_removed_oil(oil, ignited_by, igniter_team)?;
        self.ignite_oils_overlapping_footprint(new_fire_ref, igniter_team, &new_fp)
    }

    /// Convert a claimed oil patch, preserving its grid and configured rounds.
    fn ignite_removed_oil(
        &mut self,
        oil: ActiveTerrain,
        ignited_by: ObjectRef,
        igniter_team: u32,
    ) -> Result<(ObjectRef, TerrainFootprint)> {
        let oil_origin = match oil.origin {
            TerrainOrigin::Unit { owner } => OilOrigin::Unit { owner },
            TerrainOrigin::BattleSkill {
                skill_id,
                sub_index,
            } => OilOrigin::BattleSkill {
                skill_id,
                sub_index,
            },
            TerrainOrigin::StandingOil {
                layout_ordinal,
                sub_index,
            } => OilOrigin::StandingOil {
                layout_ordinal,
                sub_index,
                team_id: oil.team_id,
            },
            TerrainOrigin::IgnitedOil { oil_origin, .. } => oil_origin,
        };
        let fire_life_time_q32 = oil
            .fire_life_time_q32
            .ok_or_else(|| Error::new("oil terrain is missing fire_life_time_q32 for ignition"))?;
        let next_fp = TerrainFootprint {
            x_q32: oil.x_q32,
            z_q32: oil.z_q32,
            radius_q32: oil.radius_q32,
            grid: oil.grid.clone(),
        };
        let new_fire_id = self.insert_terrain_raw(TerrainSpawn {
            source: ignited_by,
            origin: TerrainOrigin::IgnitedOil {
                oil_origin,
                ignited_by,
            },
            team_id: igniter_team,
            terrain_type: TerrainType::Fire,
            position_q32: (oil.x_q32, oil.y_q32, oil.z_q32),
            radius_q32: oil.radius_q32,
            life_time_q32: Some(fire_life_time_q32),
            fire_life_time_q32: None,
            remote_damage_reduction_q32: 0,
            buff: None,
            spec_rounds: oil.spec_rounds,
            elapsed_rounds: 0,
            cut_by_shields: false,
            converted: true,
            initial_grid: oil.grid,
        })?;
        Ok((ObjectRef::new(ObjectKind::Terrain, new_fire_id), next_fp))
    }

    /// Cuts all standing terrains of `kinds` intersecting `(center_xz, radius_q32)`
    /// against the quantized 5m clear grid (lazily converting uncut circles and
    /// cutting active shields when `!converted`), removing depleted terrains
    /// with `TerrainRemovedReason::GridDepleted`.
    pub(in crate::fight) fn clear_terrains_in_radius(
        &mut self,
        (cx, cz): (i64, i64),
        radius_q32: i64,
        kinds: &[TerrainKind],
    ) {
        if self.terrains.is_empty() || kinds.is_empty() {
            return;
        }
        let clear_grid = TerrainGridState::from_circle(cx, cz, radius_q32).ok();
        let target_types: Vec<TerrainType> = kinds.iter().copied().map(map_terrain_type).collect();
        for c_idx in 0..self.terrains.controllers.len() {
            if !target_types.contains(&self.terrains.controllers[c_idx].terrain_type)
                || self.terrains.controllers[c_idx].terrains.is_empty()
            {
                continue;
            }
            let mut idx = 0;
            while idx < self.terrains.controllers[c_idx].terrains.len() {
                let (tx, tz, tr, has_grid, converted) = {
                    let t = &self.terrains.controllers[c_idx].terrains[idx];
                    (
                        t.x_q32,
                        t.z_q32,
                        t.radius_q32,
                        t.grid.is_some(),
                        t.converted,
                    )
                };
                let dist = native_q32_magnitude(tx.saturating_sub(cx), tz.saturating_sub(cz));
                if !fpoint_less_or_equal(dist, tr.saturating_add(radius_q32)) {
                    idx += 1;
                    continue;
                }
                let Some(clear_grid_ref) = clear_grid.as_ref() else {
                    if fpoint_less_or_equal(dist.saturating_sub(tr), radius_q32) {
                        let removed = self.terrains.controllers[c_idx].remove_by_index(idx);
                        self.terrains.removed_events.push(event(
                            Some(removed.object_ref()),
                            None,
                            None,
                            None,
                            EventPayload::TerrainRemoved {
                                position: removed.position_qvec3(),
                                reason: TerrainRemovedReason::Cleared,
                            },
                        ));
                    } else {
                        idx += 1;
                    }
                    continue;
                };
                let mut grid = if has_grid {
                    self.terrains.controllers[c_idx].terrains[idx]
                        .grid
                        .take()
                        .expect("has_grid checked")
                } else {
                    let Ok(mut g) = TerrainGridState::from_circle(tx, tz, tr) else {
                        idx += 1;
                        continue;
                    };
                    if !converted && self.shields.has_battle_shields() {
                        for (sx, sz, sr) in self.shields.active_shields_overlapping_2d(tx, tz, tr) {
                            if let Ok(sg) = TerrainGridState::from_circle(sx, sz, sr) {
                                g.cut_with(&sg);
                            }
                        }
                    }
                    g
                };
                grid.cut_with(clear_grid_ref);
                if grid.is_empty() {
                    let removed = self.terrains.controllers[c_idx].remove_by_index(idx);
                    self.terrains.removed_events.push(event(
                        Some(removed.object_ref()),
                        None,
                        None,
                        None,
                        EventPayload::TerrainRemoved {
                            position: removed.position_qvec3(),
                            reason: TerrainRemovedReason::GridDepleted,
                        },
                    ));
                } else {
                    self.terrains.controllers[c_idx].terrains[idx].grid = Some(grid);
                    idx += 1;
                }
            }
        }
    }

    /// Removes `unit_id` from all terrain controllers' active applications and
    /// unit claims when `unit_id` dies during the tick.
    pub(in crate::fight) fn on_terrain_unit_dead(&mut self, unit_id: u64) {
        if self.terrains.is_empty() {
            return;
        }
        for ctrl in &mut self.terrains.controllers {
            if ctrl.claimed_units.remove(&unit_id).is_some() {
                ctrl.applications.retain(|app| app.unit_id != unit_id);
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn step_terrains(&mut self, events: &mut Vec<Event>) -> Result<()> {
        // Look up each rank as it becomes due. Effects can create controllers
        // during the tick, so keep insertion indices stable.
        for kind in TERRAIN_TICK_ORDER {
            let Some(c_idx) = self.terrains.controller_index(kind) else {
                continue;
            };
            if self.terrains.controllers[c_idx].terrains.is_empty() {
                self.terrains.controllers[c_idx].applications.clear();
                self.terrains.controllers[c_idx].claimed_units.clear();
                continue;
            }
            // 1. Advance `logic_lifetime` and remove elapsed terrains (`TimeExpired`).
            //    Controller-wide applications are kept for units still overlapping
            //    another active terrain of the same type and pruned below if not.
            {
                let ctrl = &mut self.terrains.controllers[c_idx];
                let mut t_idx = 0;
                while t_idx < ctrl.terrains.len() {
                    let expired =
                        if let Some((elapsed, limit)) = &mut ctrl.terrains[t_idx].logic_lifetime {
                            *elapsed = elapsed.saturating_add(1);
                            *elapsed >= *limit
                        } else {
                            false
                        };
                    if expired {
                        let removed = ctrl.remove_by_index(t_idx);
                        self.terrains.removed_events.push(event(
                            Some(removed.object_ref()),
                            None,
                            None,
                            None,
                            EventPayload::TerrainRemoved {
                                position: removed.position_qvec3(),
                                reason: TerrainRemovedReason::TimeExpired,
                            },
                        ));
                    } else {
                        t_idx += 1;
                    }
                }
            }
            if self.terrains.controllers[c_idx].terrains.is_empty() {
                self.terrains.controllers[c_idx].applications.clear();
                self.terrains.controllers[c_idx].claimed_units.clear();
                continue;
            }

            // 2. `UpdateAffectedActorChange`: snapshot pre-existing controller-wide
            //    applications, then walk `team in [0, 1]` -> quadtree nodes ->
            //    `mech_quadtrees[team].query_rect(node.rect)` to find every
            //    ground unit touching ANY active terrain of this type.
            //    - Already-claimed units keep their original owning terrain as
            //      long as they still overlap at least one terrain of this type.
            //    - Unclaimed units are claimed by the first overlapping terrain.
            //    - Claimed units touching NO terrain of this type are removed.
            let prev_apps: Vec<(u64, u64)> = self.terrains.controllers[c_idx]
                .applications
                .iter()
                .map(|app| (app.terrain_id, app.unit_id))
                .collect();

            let nodes: Vec<(TargetActorRect, Vec<u64>)> = self.terrains.controllers[c_idx]
                .quadtree
                .all_interactable_nodes()
                .into_iter()
                .map(|node| (node.rect, node.elements.clone()))
                .collect();
            let mut still_touched = BTreeSet::<u64>::new();
            let mut newly_added: Vec<(u64, u64)> = Vec::new();
            for team in [0_u32, 1_u32] {
                for (rect, terrain_ids) in &nodes {
                    let candidates = self
                        .mech_quadtrees
                        .get(&team)
                        .map(|tree| tree.query_rect(*rect))
                        .unwrap_or_default();
                    if candidates.is_empty() {
                        continue;
                    }
                    for &terrain_id in terrain_ids {
                        let Some(t_idx) = self.terrains.controllers[c_idx].find_index(terrain_id)
                        else {
                            continue;
                        };
                        let (tx, tz, tr, period, team_id, terrain_type, remote_red, buff, grid) = {
                            let t = &self.terrains.controllers[c_idx].terrains[t_idx];
                            (
                                t.x_q32,
                                t.z_q32,
                                t.radius_q32,
                                terrain_period_ticks(t, self.terrains.ground_fire),
                                t.team_id,
                                t.terrain_type,
                                t.remote_damage_reduction_q32,
                                t.buff.clone(),
                                t.grid.clone(),
                            )
                        };
                        for &candidate in &candidates {
                            let FightActorRef::Unit(unit_id) = candidate else {
                                continue;
                            };
                            if !unit_inside_terrain(
                                &self.actors,
                                unit_id,
                                tx,
                                tz,
                                tr,
                                grid.as_ref(),
                            ) {
                                continue;
                            }
                            still_touched.insert(unit_id);
                            if self.terrains.controllers[c_idx]
                                .claimed_units
                                .contains_key(&unit_id)
                            {
                                continue;
                            }
                            self.terrains.controllers[c_idx]
                                .claimed_units
                                .insert(unit_id, terrain_id);
                            self.terrains.controllers[c_idx].applications.push(
                                ActiveTerrainApplication {
                                    terrain_id,
                                    team_id,
                                    terrain_type,
                                    remote_damage_reduction_q32: remote_red,
                                    buff: buff.clone(),
                                    unit_id,
                                    elapsed: 1,
                                    duration: period,
                                },
                            );
                            newly_added.push((terrain_id, unit_id));
                        }
                    }
                }
            }

            // Drop units that are no longer touching any active terrain of this type.
            {
                let ctrl = &mut self.terrains.controllers[c_idx];
                for index in (0..ctrl.applications.len()).rev() {
                    let unit_id = ctrl.applications[index].unit_id;
                    if !still_touched.contains(&unit_id) {
                        ctrl.claimed_units.remove(&unit_id);
                        ctrl.applications.remove(index);
                    }
                }
            }

            // Apply immediate effect for newly claimed units in exact discovery order.
            for (terrain_id, unit_id) in newly_added {
                self.apply_terrain_effect(c_idx, terrain_id, unit_id, events)?;
                if !self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
                    self.remove_dead_terrain_application(c_idx, terrain_id, unit_id);
                }
            }

            // 3. Advance periodic clocks for pre-existing controller-wide unit
            //    applications in reverse claim order.
            for (terrain_id, unit_id) in prev_apps.into_iter().rev() {
                if !still_touched.contains(&unit_id) {
                    continue;
                }
                let triggered = {
                    let Some(app) = self.terrains.controllers[c_idx]
                        .applications
                        .iter_mut()
                        .find(|a| a.terrain_id == terrain_id && a.unit_id == unit_id)
                    else {
                        continue;
                    };
                    app.elapsed = app.elapsed.saturating_add(1);
                    if app.elapsed >= app.duration {
                        app.elapsed = app.elapsed.saturating_sub(app.duration);
                        true
                    } else {
                        false
                    }
                };
                if triggered {
                    self.apply_terrain_effect(c_idx, terrain_id, unit_id, events)?;
                    if !self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
                        self.remove_dead_terrain_application(c_idx, terrain_id, unit_id);
                    }
                }
            }
        }
        Ok(())
    }

    fn remove_dead_terrain_application(&mut self, c_idx: usize, terrain_id: u64, unit_id: u64) {
        let ctrl = &mut self.terrains.controllers[c_idx];
        ctrl.applications
            .retain(|app| !(app.terrain_id == terrain_id && app.unit_id == unit_id));
        if ctrl.claimed_units.get(&unit_id) == Some(&terrain_id) {
            ctrl.claimed_units.remove(&unit_id);
        }
    }

    fn apply_terrain_effect(
        &mut self,
        c_idx: usize,
        terrain_id: u64,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let (terrain_ref, team_id, terrain_type, buff) = {
            let Some(app) = self.terrains.controllers[c_idx]
                .applications
                .iter()
                .find(|a| a.terrain_id == terrain_id && a.unit_id == unit_id)
            else {
                return Ok(());
            };
            (
                ObjectRef::new(ObjectKind::Terrain, app.terrain_id),
                app.team_id,
                app.terrain_type,
                app.buff.clone(),
            )
        };
        if terrain_type == TerrainType::Fire {
            return self.apply_fire_terrain_damage(terrain_ref, team_id, unit_id, events);
        }
        if let Some(buff) = buff {
            self.try_apply_compiled_buff(
                unit_id,
                Some(terrain_ref),
                team_id,
                &buff,
                super::Q32_ONE,
                events,
            )?;
        }
        Ok(())
    }

    /// Applies one ground-fire tick to `unit_id` (including friendlies),
    /// crediting target `damage_taken` without crediting attacker stats.
    fn apply_fire_terrain_damage(
        &mut self,
        terrain_ref: ObjectRef,
        terrain_team_id: u32,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let target = FightActorRef::Unit(unit_id);
        let damage = self.terrains.ground_fire.damage;
        let strokes = self.strike(
            target,
            Some(terrain_ref),
            terrain_team_id,
            (damage, true),
            Provider::Skill { melee: true },
        )?;
        let mut ends = Vec::new();
        for (reached, stroke) in strokes {
            // Fire terrain credits victim damage_taken and kill experience without
            // crediting attacker damage_real/kills.
            self.count_hit(None, terrain_team_id, reached, &stroke)?;
            self.turned_unit_fell(reached, &stroke);
            if stroke.actual > 0 {
                self.trace_cause(reached, Some(terrain_ref), terrain_team_id, &stroke);
                events.push(event(
                    None,
                    Some(terrain_ref),
                    Some(terrain_team_id),
                    Some(reached.object_ref()),
                    EventPayload::Damage {
                        amount: i32::try_from(stroke.actual)
                            .map_err(|_| Error::new("fire terrain damage exceeds i32"))?,
                        skill_slot: None,
                    },
                ));
            }
            if let Some(position) = stroke.death {
                ends.push((reached, position));
            }
        }
        if !ends.is_empty() {
            self.record_ends(ends, events);
        }
        Ok(())
    }

    /// Flushes deferred `TerrainCreated` events (sorted ascending by `terrain_id`),
    /// followed by deferred `TerrainRemoved` events (sorted ascending by `terrain_id`).
    pub(in crate::fight) fn flush_terrain_events(&mut self, events: &mut Vec<Event>) {
        if !self.terrains.created_events.is_empty() {
            let mut created = std::mem::take(&mut self.terrains.created_events);
            created.sort_by_key(|ev| ev.subject.map_or(0, |s| s.id));
            events.extend(created);
        }
        if !self.terrains.removed_events.is_empty() {
            let mut removed = std::mem::take(&mut self.terrains.removed_events);
            removed.sort_by_key(|ev| ev.subject.map_or(0, |s| s.id));
            events.extend(removed);
        }
    }

    /// Settles remaining terrains at fight end: exits all affected unit
    /// applications, increments each terrain's round counter, queues
    /// `TerrainRemoved { reason: RoundExpired }` for fires and round-expired
    /// terrains (merged and sorted with same-tick removals on flush), and
    /// retains multi-round oils (`remaining_rounds >= 1`) in the terminal snapshot.
    pub(in crate::fight) fn clear_terrains_as_the_fight_ends(&mut self) {
        if self.terrains.is_empty() {
            return;
        }
        let mut removed = Vec::new();
        for ctrl in &mut self.terrains.controllers {
            ctrl.applications.clear();
            ctrl.claimed_units.clear();
            let mut idx = 0;
            while idx < ctrl.terrains.len() {
                ctrl.terrains[idx].elapsed_rounds =
                    ctrl.terrains[idx].elapsed_rounds.saturating_add(1);
                let expires = ctrl.terrains[idx].terrain_type == TerrainType::Fire
                    || ctrl.terrains[idx].elapsed_rounds >= ctrl.terrains[idx].spec_rounds;
                if expires {
                    removed.push(ctrl.remove_by_index(idx));
                } else {
                    idx += 1;
                }
            }
        }
        for terrain in removed {
            self.terrains.removed_events.push(event(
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

fn same_fire_provider(a: &TerrainOrigin, b: &TerrainOrigin) -> bool {
    match (a, b) {
        (TerrainOrigin::Unit { owner: oa }, TerrainOrigin::Unit { owner: ob }) => oa == ob,
        (
            TerrainOrigin::BattleSkill { skill_id: sa, .. },
            TerrainOrigin::BattleSkill { skill_id: sb, .. },
        ) => sa == sb,
        _ => false,
    }
}

fn terrain_period_ticks(terrain: &ActiveTerrain, ground_fire: GroundFireConfig) -> u32 {
    if terrain.terrain_type == TerrainType::Fire {
        return ground_fire.interval_steps.max(1);
    }
    if let Some(buff) = &terrain.buff {
        let buff_ticks =
            u32::try_from(seconds_q32_to_steps(buff.duration_q32).max(1)).unwrap_or(u32::MAX);
        return buff_ticks.saturating_sub(1).max(1);
    }
    1
}

fn unit_inside_terrain(
    actors: &super::ActorMap,
    unit_id: u64,
    tx: i64,
    tz: i64,
    tr: i64,
    grid: Option<&TerrainGridState>,
) -> bool {
    let Some(actor) = actors.get(&unit_id) else {
        return false;
    };
    if !actor.alive() || actor.domain != UnitDomain::Ground || actor.visibility == Visibility::Hide
    {
        return false;
    }
    let unit_radius_q32 = space_to_q32(actor.rules.collision_radius());
    let center_dist = native_q32_magnitude(
        actor.x_q32.saturating_sub(tx),
        actor.z_q32.saturating_sub(tz),
    );
    let edge_dist = center_dist.saturating_sub(unit_radius_q32);
    // Quantization can extend a boundary cell past the original circle.
    center_dist >= 0
        && fpoint_less_or_equal(edge_dist, tr)
        && grid.is_none_or(|mask| mask.overlaps_circle(actor.x_q32, actor.z_q32, unit_radius_q32))
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use super::*;
    use crate::{
        SimulationCatalog,
        fight::{Q32_ONE as M, SkillRef, SkillSlot},
        layout::prepare,
    };

    // A two-unit field with one persistent line and one falling zone.
    fn field() -> Simulation {
        static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
        let catalog = CATALOG.get_or_init(|| {
            let pack = mechcore_modpack::ModPack::from_json(None, r#"{
              "world":{
                "tick_rate":20,"max_fight_ticks":200,"default_research_limit":1,
                "super_deployment":{"travel_time":1,"life_rate":1},
                "core_score_rates":{"support":1,"rebirth":1,"team_changed":1},
                "ground_fire":{"damage":3,"interval":0.2},
                "experience":{"assist_kill_exp_rate":1,"assist_exp_range":10},
                "tower_slots":["post","gate"],"tower_levels":[{"life":0,"loss_buff":"loss","duration":1}],
                "tower_destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,
                    "move_speed_rate":0,"damage_rate":0,"amplify_damage_rate":0},
                "territories":[
                  {"main_region":1,"regions":[{"id":1,"x_min":-200,"y_min":-200,"width":400,"height":200},
                    {"id":3,"x_min":-250,"y_min":0,"width":50,"height":200},
                    {"id":4,"x_min":200,"y_min":0,"width":50,"height":200}]},
                  {"main_region":2,"regions":[{"id":2,"x_min":-200,"y_min":0,"width":400,"height":200},
                    {"id":3,"x_min":-250,"y_min":-200,"width":50,"height":200},
                    {"id":4,"x_min":200,"y_min":-200,"width":50,"height":200}]}],
                "towers":[{"team":0,"structure":"gate","x":-100,"z":-100},
                          {"team":1,"structure":"gate","x":100,"z":100},
                          {"team":0,"structure":"post","x":100,"z":-100},
                          {"team":1,"structure":"post","x":-100,"z":100}]
              },
              "maps":{"plain":{}},
              "modes":{"duel":{
                "economy":{"technology_repeat_step":1,"reinforce_decline":1,
                  "round_supply":{"first":10,"increase":10,"max":100}},
                "opening":{"default_scenario":"plain","starters":{},"specialist_groups":{},
                  "scenarios":{"plain":{"map":"plain","centers":[{"x":0,"y":-50},{"x":0,"y":-50}],
                    "core_hp":[100],"max_round":10}}},
                "reinforcements":{"ordinary_count":0,"unit_count":0,"cards":{},"unit_cards":[],"pools":{},"weights":{}}
              }},
              "structures":{"gate":{"kind":"tower","footprint":{"width":20,"depth":20},
                  "max_life":100,"exp":1,"radius":10,"collision_enabled":true},"post":{"kind":"tower","footprint":{"width":20,"depth":20},
                  "max_life":100,"exp":1,"radius":10,"collision_enabled":true}},
              "units":{"probe":{
                "deployable":true,"formation":{"members":1,"slot_size":20,"footprint":{"width":20,"depth":20}},
                "domain":"ground","size":"huge","max_life":100,"collision_radius":4,
                "move_speed":5,"rotate_speed":90,"has_body":true,"core_score":1,
                "rvo":{"outer_radius":5,"inner_radius":3,"size":"l","collider_priority":1,"priority":0.1},
                "experience":{"upgrade_exp":[10,20,30,40,50,60,70,80],"loot_exp":[1,2,3,4,5,6,7,8,9]},
                "skill_slots":{"main":{"order":0,"scheduling":{"kind":"primary"},
                  "topology":{"layout":"single","indices":[0]},"skill":{
                    "targeting":{"targets":{"ground":true,"air":false},"range":50,"attack_half_angle":90,"lock_target":true,"quick_switch_target":true},
                    "cadence":{"timing":{"interval":1}},"delivery":{"type":"projectile","speed":100},
                    "impact":{},"effects":{"on_hit":[{"type":"damage","amount":{"kind":"flat","value":1}}]}
                }}}
              }},
              "powers":{
                "trail":{"cooldown":{"initial":0,"spent":1},
                  "deployment":{"positions":2,"shape":{"type":"line","width":30,"length":60},"map_rule":"overlap"},
                  "effect":{"category":"terrain","kind":"oil","count":3,"rounds":2,"start_time":0,"fire_life_time":3}},
                "mist":{"cooldown":{"initial":0,"spent":1},
                  "deployment":{"positions":1,"shape":{"type":"circle","radius":50},"map_rule":"overlap"},
                  "effect":{"category":"terrain","kind":"fog","count":1,"start_time":1,"move_speed":100,
                    "move_time":1,"buff":{"slug":"slow","duration":1,"move_speed_rate":-0.2}}}
              }
            }"#,None).unwrap();
            SimulationCatalog::from_pack(&pack).unwrap()
        });
        let input = catalog
            .document
            .parse_layout_yaml(
                br"kind: layout
round: 2
blue:
  units: [{name: probe, index: 0, position: {x: 0, y: -20}}]
  battle_skills: [{name: mist, positions: [{x: 0, y: 20}]}]
red:
  units: [{name: probe, index: 0, position: {x: 0, y: -20}}]
  battle_skills:
    - name: trail
      standing:
        control_points: [{x: 80, y: -60}, {x: 140, y: -60}]
        grid_rows: {0: [0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0], 2: []}
",
            )
            .unwrap();
        let (_, layout, _) = prepare(input, catalog).unwrap();
        let mut sim = Simulation::new_unprepared_with_catalog(&layout, catalog, 7).unwrap();
        sim.prepare_and_enter_fight().unwrap();
        sim
    }

    fn patch(kind: TerrainType, x: i64, z: i64) -> TerrainSpawn {
        let owner = ObjectRef::new(ObjectKind::Unit, 1);
        TerrainSpawn {
            source: owner,
            origin: TerrainOrigin::Unit { owner },
            team_id: 0,
            terrain_type: kind,
            position_q32: (x * M, 0, z * M),
            radius_q32: 5 * M,
            life_time_q32: None,
            fire_life_time_q32: Some(3 * M),
            remote_damage_reduction_q32: 0,
            buff: None,
            spec_rounds: 2,
            elapsed_rounds: 0,
            cut_by_shields: false,
            converted: false,
            initial_grid: None,
        }
    }

    #[test]
    fn standing_oil_rotates_sparse_rows_and_settles_by_age() {
        let mut sim = field();
        let initial = sim.terrains.snapshots();
        assert_eq!(initial.len(), 2);
        assert_eq!(sim.terrains.created_events, []);
        assert_eq!(
            (initial[0].position.x, initial[0].position.z),
            (-80 * M, 60 * M)
        );
        assert_eq!(initial[0].grid.as_ref().unwrap().rows[7], 1 << 10);
        assert_eq!(initial[0].remaining_rounds, Some(1));
        assert!(initial[1].grid.is_none());
        let fresh = sim
            .insert_terrain_raw(patch(TerrainType::Oil, 0, 0))
            .unwrap();
        assert_eq!(sim.terrains.snapshots()[2].remaining_rounds, Some(2));
        sim.clear_terrains_as_the_fight_ends();
        let end = sim.terrains.snapshots();
        assert_eq!(end.len(), 1);
        assert_eq!(
            (end[0].terrain_id, end[0].remaining_rounds),
            (fresh, Some(1))
        );
    }

    #[test]
    fn falling_terrain_splashes_only_exposed_units_when_intercepted() {
        let mut sim = field();
        let shield = sim.spawn_temporary_shield(2, 15 * M, 100).unwrap();
        let mut events = Vec::new();
        for step in 0..25 {
            sim.step_powers(step, &mut events).unwrap();
        }
        assert!(
            matches!(events[0].payload, EventPayload::BattleSkillResolved {
            interrupted_by: Some(id), position, ..
        } if id == ObjectRef::new(ObjectKind::Shield,shield) && position.y > 15*M)
        );
        assert_eq!(events[1].source, events[0].subject);
        assert_eq!(events[1].target, Some(ObjectRef::new(ObjectKind::Unit, 1)));
        assert_eq!(sim.actors[&1].buffs.len(), 1);
        assert_eq!(sim.actors[&2].buffs.len(), 0);
        assert!(sim.terrains.controller_index(TerrainType::Fog).is_none());
    }

    #[test]
    fn extra_lock_yields_motion_to_main_lock() {
        let mut sim = field();
        let owner = FightActorRef::Unit(1);
        let skills = &mut sim.actors.get_mut(&1).unwrap().skills;
        skills.extras.push(skills.main.clone());
        skills.extras[0].lock_target = Some(FightActorRef::Unit(2));
        skills.main.lock_target = None;
        sim.hand_motion_after_lock_search(SkillRef::extra(owner, 0));
        assert_eq!(sim.actors[&1].skills.motion_attacker, SkillSlot::Extra(0));
        sim.actors.get_mut(&1).unwrap().skills.main.lock_target = Some(FightActorRef::Unit(2));
        sim.hand_motion_after_lock_search(SkillRef::main(owner));
        sim.hand_motion_after_lock_search(SkillRef::extra(owner, 0));
        assert_eq!(sim.actors[&1].skills.motion_attacker, SkillSlot::Main);
    }

    #[test]
    fn controllers_expire_in_effect_order_before_event_sorting() {
        use TerrainType::{Acid, Fire, Fog, FogSand, Oil};
        let mut sim = field();
        for kind in [Acid, FogSand, Fog, Oil, Fire] {
            let mut spawn = patch(kind, 0, 0);
            spawn.life_time_q32 = Some(crate::fight::NATIVE_LOGIC_DELTA_Q32);
            sim.insert_terrain_raw(spawn).unwrap();
        }
        sim.step_terrains(&mut Vec::new()).unwrap();
        let expired: Vec<_> = sim
            .terrains
            .removed_events
            .iter()
            .map(|ev| {
                sim.manifest
                    .terrains
                    .iter()
                    .find(|t| t.terrain_id == ev.subject.unwrap().id)
                    .unwrap()
                    .terrain_type
            })
            .collect();
        assert_eq!(expired, [Fire, Oil, Fog, FogSand, Acid]);
    }

    #[test]
    fn grid_cuts_shift_cells_and_remove_only_depleted_terrain() {
        let mut sim = field();
        let mut fire = patch(TerrainType::Fire, 0, 0);
        fire.radius_q32 = 10 * M;
        let id = sim.insert_terrain_raw(fire).unwrap();
        sim.clear_terrains_in_radius((0, 5 * M), 5 * M, &[TerrainKind::Fire]);
        let grid = sim.terrains.snapshots().pop().unwrap().grid.unwrap();
        assert_eq!((grid.origin_x, grid.origin_y), (-15 * M / 2, -15 * M / 2));
        let mask = TerrainGridState::from_recorded_rows(0, 0, 10 * M, grid.rows);
        assert!(!mask.overlaps_circle(0, 5 * M, 5 * M));
        assert!(mask.overlaps_circle(0, -5 * M, 5 * M));
        assert!(!mask.overlaps_circle(0, mask.origin_y - 4 * M, 4 * M));
        sim.clear_terrains_in_radius((0, 0), 10 * M, &[TerrainKind::Fire]);
        let removed = &sim.terrains.removed_events[0];
        assert_eq!(removed.subject.unwrap().id, id);
        assert!(matches!(
            removed.payload,
            EventPayload::TerrainRemoved {
                reason: TerrainRemovedReason::GridDepleted,
                ..
            }
        ));
    }

    #[test]
    fn ignition_reserves_siblings_before_depth_first_conversion() {
        let mut sim = field();
        let oils = [-4, 4, -13, 13].map(|x| {
            sim.insert_terrain_raw(patch(TerrainType::Oil, x, 0))
                .unwrap()
        });
        let source = ObjectRef::new(ObjectKind::Unit, 1);
        sim.ignite_oils_in_circle(source, 0, (0, 0), M).unwrap();
        let removed: Vec<_> = sim
            .terrains
            .removed_events
            .iter()
            .map(|ev| ev.subject.unwrap().id)
            .collect();
        assert_eq!(removed, oils);
        let fires: Vec<_> = sim
            .terrains
            .snapshots()
            .into_iter()
            .filter(|t| t.terrain_type == TerrainType::Fire)
            .collect();
        assert_eq!(
            fires.iter().map(|f| f.position.x / M).collect::<Vec<_>>(),
            [-4, -13, 4, 13]
        );
        let igniters: Vec<_> = sim
            .manifest
            .terrains
            .iter()
            .filter_map(|t| match t.origin {
                TerrainOrigin::IgnitedOil { ignited_by, .. } => Some(ignited_by),
                _ => None,
            })
            .collect();
        assert_eq!(
            igniters,
            [
                source,
                ObjectRef::new(ObjectKind::Terrain, fires[0].terrain_id),
                source,
                ObjectRef::new(ObjectKind::Terrain, fires[2].terrain_id)
            ]
        );
    }

    #[test]
    fn half_range_index_still_reaches_oil_across_quadrants() {
        let mut sim = field();
        for x in 0..17 {
            sim.insert_terrain_raw(patch(TerrainType::Oil, 100 + x, 100))
                .unwrap();
        }
        let mut oil = patch(TerrainType::Oil, 3, 30);
        oil.radius_q32 += 1;
        let id = sim.insert_terrain_raw(oil).unwrap();
        let ctrl =
            &sim.terrains.controllers[sim.terrains.controller_index(TerrainType::Oil).unwrap()];
        let bounds = ctrl.terrains.last().unwrap().bounds();
        assert_eq!((bounds.min_x, bounds.max_x), (M / 2, 11 * M / 2 + 1));
        assert!(
            !ctrl
                .quadtree
                .query_rect(TargetActorRect {
                    min_x: -3 * M,
                    max_x: -M,
                    min_z: 29 * M,
                    max_z: 31 * M
                })
                .contains(&id)
        );
        sim.ignite_oils_in_circle(ObjectRef::new(ObjectKind::Unit, 1), 0, (-2 * M, 30 * M), M)
            .unwrap();
        assert_eq!(
            sim.terrains.snapshots().last().unwrap().terrain_type,
            TerrainType::Fire
        );
    }

    #[test]
    fn extra_skill_projectile_impact_preserves_multi_round_oil() {
        let mut sim = field();
        let owner = FightActorRef::Unit(1);
        let base_attack = sim.actors[&1].rules.attack.clone();
        sim.extra_skills.insert(
            1,
            vec![crate::rules::ExtraSkillConfig {
                slot_id: "oil_launcher".to_owned(),
                order: 1,
                tech_id: None,
                emp_immune: false,
                attack: base_attack,
                direct_buff: None,
                spawn_terrain: Some(crate::rules::CompiledSkillTerrain {
                    kind: TerrainKind::Oil,
                    radius_q32: 5 * M,
                    life_time_q32: None,
                    fire_life_time_q32: Some(3 * M),
                    rounds: 2,
                    buff: None,
                }),
            }],
        );
        let skills = &mut sim.actors.get_mut(&1).unwrap().skills;
        skills.extras.push(skills.main.clone());
        let proj = crate::fight::combat::projectile::Projectile {
            hit_buildings: Vec::new(),
            id: 99,
            team: 0,
            owner: crate::fight::combat::projectile::ProjectileOwner::Actor {
                owner,
                skill_slot: 1,
            },
            target_kind: ObjectKind::Unit,
            target: 2,
            target_reach: crate::fight::Reach::Domain(UnitDomain::Ground),
            targetless: false,
            x: 0,
            y: 0,
            z: 0,
            x_q32: 0,
            y_q32: 0,
            z_q32: 0,
            cached_target_x: 0,
            cached_target_y: 0,
            cached_target_z: 0,
            cached_target_x_q32: 0,
            cached_target_y_q32: 0,
            cached_target_z_q32: 0,
            cached_target_radius: 0,
            speed: 100,
            life: 10,
            max_life: 10,
            interceptible: false,
            lock_target: false,
            offset_x_q32: 0,
            offset_z_q32: 0,
            climb_to_q32: None,
            move_range_q32: 50 * M,
            spawn_containing_shields: Vec::new(),
            last_step_q32: (0, 0, 0),
        };
        let mut events = Vec::new();
        sim.apply_extra_projectile_effects(
            &proj,
            SkillRef::extra(owner, 0),
            &crate::fight::combat::damage::Struck::default(),
            &mut events,
        )
        .unwrap();
        let spawned = sim
            .terrains
            .snapshots()
            .into_iter()
            .find(|t| t.position.x == 0 && t.position.z == 0)
            .expect("extra skill spawned oil");
        assert_eq!(spawned.terrain_type, TerrainType::Oil);
        assert_eq!(spawned.remaining_rounds, Some(2));
        sim.clear_terrains_as_the_fight_ends();
        let retained = sim
            .terrains
            .snapshots()
            .into_iter()
            .find(|t| t.terrain_id == spawned.terrain_id)
            .expect("multi-round extra-skill oil survives first fight end");
        assert_eq!(retained.remaining_rounds, Some(1));
    }

    #[test]
    fn extra_skill_slot_refuses_unsupported_modifier_policies() {
        use mechcore_modpack::skills::{
            AttributeChannelScope, ModifierPolicyPatch, ModifierPolicySpec, ModifierPreset,
            RangeChannelScope, RangeSource, SlotPolicySpec, SlotScheduling,
        };
        let sim = field();
        let mut slot = sim.document.rules.units["probe"].skill_slots["main"].clone();
        slot.order = 1;
        slot.scheduling = SlotScheduling::Independent;

        // Default (`policy: None`) and explicit `Extra` preset both compile cleanly.
        slot.policy = None;
        crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
            .unwrap();
        slot.policy = Some(SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Extra)),
            range_source: Some(RangeSource::Own),
        });
        crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
            .unwrap();

        // Unsupported presets and explicit patches fail closed.
        for bad_policy in [
            SlotPolicySpec {
                modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Main)),
                range_source: None,
            },
            SlotPolicySpec {
                modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Isolated)),
                range_source: None,
            },
            SlotPolicySpec {
                modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                    attributes: Some(AttributeChannelScope::Main),
                    ..Default::default()
                })),
                range_source: None,
            },
            SlotPolicySpec {
                modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                    range_channel: Some(RangeChannelScope::Main),
                    ..Default::default()
                })),
                range_source: None,
            },
        ] {
            slot.policy = Some(bad_policy);
            assert!(
                crate::rules::compile_extra_skill_slot(
                    &sim.document,
                    "probe",
                    "aux",
                    &slot,
                    None,
                    false
                )
                .is_err()
            );
        }
    }
}
