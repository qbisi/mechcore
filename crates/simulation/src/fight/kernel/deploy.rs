//! Formation deployment grid generation, initial facing, map tower and neutral
//! crystal initialization, initial actor ordering, and pre-battle target
//! presearch.

use super::*;
use crate::layout::{CompiledInterceptorContraption, StructureBlock};
use crate::rules::CONSTRUCTION_BUILDING_TYPE;

/// Initial map towers, deployed fortification structures, and deployed
/// interceptor contraptions plus their normalized side-table registrations.
pub(in crate::fight) struct InitialBuildings {
    pub(in crate::fight) states: Vec<BuildingState>,
    /// Buildings excluded from normal target selection (passive walls).
    pub(in crate::fight) unsearchable: BTreeSet<u64>,
    /// RVO collider priority of each deployed fortification structure, keyed by building ID.
    pub(in crate::fight) colliders: BTreeMap<u64, i32>,
    /// RVO collider priority of each deployed interceptor contraption, keyed by building ID.
    pub(in crate::fight) interceptor_colliders: BTreeMap<u64, i32>,
    /// Fortification blocks that obstruct enemy line of fire and let friendly
    /// units pass through in RVO.
    pub(in crate::fight) passable_constructions: BTreeSet<u64>,
    /// Destruction debuff metadata keyed by tower building ID.
    pub(in crate::fight) tower_losses: BTreeMap<u64, TowerLoss>,
    /// Structures eligible for tower-destruction debuffs.
    pub(in crate::fight) tower_buffed_constructions: BTreeSet<u64>,
    /// All deployed fortification block IDs.
    pub(in crate::fight) construction_blocks: BTreeSet<u64>,
    /// Mapping from construction block building ID to `(team_id, placement_group)`.
    pub(in crate::fight) construction_groups: BTreeMap<u64, (u32, usize)>,
    /// Experience awarded when each building is destroyed.
    pub(in crate::fight) building_exp: BTreeMap<u64, i64>,
}

/// Prior-round recorded member positions keyed by unit ID for battle-start
/// structure facing.
pub(in crate::fight) type RecordPositions = BTreeMap<u64, (i64, i64)>;

/// Raw map tower or deployed structure block before normalized ID assignment.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent building catalog property"
)]
struct RawBuilding {
    team_id: u32,
    building_type_id: u32,
    x: i64,
    z: i64,
    radius: i64,
    life: i64,
    collision_enabled: bool,
    searchable: bool,
    collider_priority: Option<i32>,
    interceptor_collider_priority: Option<i32>,
    loss: Option<(u32, u32)>,
    tower_buff: bool,
    enable_block: bool,
    group: Option<usize>,
    exp: i64,
}

pub(in crate::fight) fn generate_formation_positions(
    placement: &Placement,
    rules: &UnitConfig,
    seed: i32,
) -> Result<Vec<(i64, i64)>> {
    let members = i64::from(rules.formation.members);
    let (width, depth) = rules.formation_footprint_meters()?;
    let slot_size = rules.formation_slot_size_meters()?;
    let max_columns = width / slot_size;
    if max_columns <= 0 {
        return Err(Error::new(format!(
            "unit {:?} formation slot size exceeds its footprint width",
            rules.type_name
        )));
    }
    let rows = members.saturating_add(max_columns - 1) / max_columns;
    if rows <= 0 {
        return Err(Error::new(format!(
            "unit {:?} formation has no member rows",
            rules.type_name
        )));
    }
    // Compute row/column counts once on the unrotated footprint, then swap
    // `(width, depth)` and `(rows, max_columns)` when the formation is rotated.
    let (width, depth, rows, max_columns) = if placement.rotated {
        (depth, width, max_columns, rows)
    } else {
        (width, depth, rows, max_columns)
    };
    let row_step = depth / rows;
    let column_step = width / max_columns;
    if row_step <= 0 || column_step <= 0 {
        return Err(Error::new(format!(
            "unit {:?} formation grid has a nonpositive step",
            rules.type_name
        )));
    }

    let formation_seed = seed.wrapping_add(placement.formation_index);
    let mut layout_random = GrRandom::new(i64::from(formation_seed).cast_unsigned());
    // Build local grid coordinates facing `+Z`, then rotate by the formation facing.
    let turn = |x: i64, z: i64| -> Result<(i64, i64)> {
        match placement.rotation {
            0 => Ok((x, z)),
            90_000 => Ok((z, x.saturating_neg())),
            180_000 => Ok((x.saturating_neg(), z.saturating_neg())),
            270_000 => Ok((z.saturating_neg(), x)),
            other => Err(Error::new(format!(
                "unit {:?} formation faces {other} millidegrees, which is no \
                 deployment facing",
                rules.type_name
            ))),
        }
    };
    let center_x_q32 = placement.world_x.saturating_mul(Q32_ONE);
    let center_z_q32 = placement.world_z.saturating_mul(Q32_ONE);
    let mut positions = Vec::with_capacity(usize::try_from(members).unwrap_or(usize::MAX));
    for row in 0..rows {
        let remaining = members.saturating_sub(i64::try_from(positions.len()).unwrap_or(i64::MAX));
        let columns = max_columns.min(remaining);
        let local_z_q32 = depth.saturating_mul(Q32_ONE) / 2
            - (row.saturating_mul(row_step).saturating_mul(Q32_ONE)
                + row_step.saturating_mul(Q32_ONE) / 2);
        let occupied_width = columns.saturating_mul(column_step);
        for column in 0..columns {
            let local_x_q32 = column.saturating_mul(column_step).saturating_mul(Q32_ONE)
                + column_step.saturating_mul(Q32_ONE) / 2
                - occupied_width.saturating_mul(Q32_ONE) / 2;
            let jitter_x = i64::from(layout_random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
                .saturating_mul(C0_1_RAW);
            let jitter_z = i64::from(layout_random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
                .saturating_mul(C0_1_RAW);
            let (offset_x, offset_z) = turn(
                local_x_q32.saturating_add(jitter_x),
                local_z_q32.saturating_add(jitter_z),
            )?;
            positions.push((
                center_x_q32.saturating_add(offset_x),
                center_z_q32.saturating_add(offset_z),
            ));
        }
    }
    if positions.len() != usize::try_from(rules.formation.members).unwrap_or(usize::MAX) {
        return Err(Error::new(format!(
            "unit {:?} formation generation produced the wrong member count",
            rules.type_name
        )));
    }
    Ok(positions)
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn initialize_actors(
    layout: &CompiledLayout,
    configs: &UnitConfigs,
    document: &mechcore_document::CompiledCatalog,
    seed: i32,
) -> Result<ActorMap> {
    let map = if layout.map.is_empty() {
        document.resolve_1v1_map(Some(layout.map_id))
    } else {
        document.resolve_1v1_map_by_slug(&layout.map, None)
    }
    .map_err(Error::new)?;
    initialize_actors_with_record_positions(layout, configs, &map, seed)
        .map(|(actors, _, _)| actors)
}

pub(in crate::fight) fn initialize_actors_with_record_positions(
    layout: &CompiledLayout,
    configs: &UnitConfigs,
    map: &mechcore_document::territory::Standard1v1Map,
    seed: i32,
) -> Result<(
    ActorMap,
    RecordPositions,
    BTreeMap<u64, crate::modifier::UnitRuntimeTraits>,
)> {
    let flanked = flanked_sides(&layout.placements, map);
    let mut initial = Vec::new();
    for (placement_index, placement) in layout.placements.iter().enumerate() {
        let rules = configs.get(placement.type_name.as_str()).ok_or_else(|| {
            Error::new(format!(
                "unit type {:?} has no configuration",
                placement.type_name
            ))
        })?;
        let traits = layout.placement_traits.get(&placement_index).copied();
        let positions = generate_formation_positions(placement, rules, seed)?;
        let record_positions = if let Some((x, z, rotation, rotated)) = placement.record_origin {
            let mut recorded = placement.clone();
            recorded.world_x = x;
            recorded.world_z = z;
            recorded.rotation = rotation;
            recorded.rotated = rotated;
            generate_formation_positions(&recorded, rules, seed)?
        } else {
            positions.clone()
        };
        for ((x_q32, z_q32), record_position) in positions.into_iter().zip(record_positions) {
            let mut actor =
                Actor::at_generated_position(placement.clone(), rules.clone(), x_q32, z_q32);
            let facing = attack_facing(placement, x_q32, z_q32, &flanked, map);
            if facing != placement.rotation {
                actor.face(mdeg_to_degrees_q32(facing));
            }
            actor.preparation_order = initial.len();
            initial.push((actor, record_position, traits));
        }
    }
    // Assign initial identities strictly in ascending `(team, z_q32, x_q32)`.
    initial.sort_by_key(|(actor, _, _)| (actor.placement.team, actor.z_q32, actor.x_q32));
    for pair in initial.windows(2) {
        if pair[0].0.placement.team == pair[1].0.placement.team
            && pair[0].0.x_q32 == pair[1].0.x_q32
            && pair[0].0.z_q32 == pair[1].0.z_q32
        {
            return Err(Error::new(
                "two initial same-team units have equal world coordinates",
            ));
        }
    }

    let mut identities = IdentityAllocator::new();
    let mut formation_ids = BTreeMap::new();
    let mut actors = ActorMap::new();
    let mut record_positions = BTreeMap::new();
    let mut unit_traits = BTreeMap::new();
    for (mut actor, record_position, traits) in initial {
        let unit_id = identities.allocate_object(ObjectKind::Unit)?.id;
        let formation_key = (actor.placement.team, actor.placement.formation_index);
        let formation_id = if let Some(id) = formation_ids.get(&formation_key) {
            *id
        } else {
            let id = identities.allocate_formation()?;
            formation_ids.insert(formation_key, id);
            id
        };
        actor.placement.unit_id = unit_id;
        actor.placement.formation_id = formation_id;
        actor.original_formation = formation_id;
        actors.insert(unit_id, actor);
        record_positions.insert(unit_id, record_position);
        if let Some(traits) = traits {
            unit_traits.insert(unit_id, traits);
        }
    }
    Ok((actors, record_positions, unit_traits))
}

const DEFENSE_AREA_HEIGHT_OFFSET: i64 = 150;

/// Returns the set of `(team, is_left_defense_area)` flags where the opposing
/// team has deployed at least one formation on the adjacent flank.
fn flanked_sides(
    placements: &[Placement],
    map: &mechcore_document::territory::Standard1v1Map,
) -> BTreeSet<(u32, bool)> {
    let mut flanked = BTreeSet::new();
    for placement in placements {
        let (x, z) = if placement.team == 0 {
            (placement.world_x, placement.world_z)
        } else {
            (-placement.world_x, -placement.world_z)
        };
        let position = mechcore_document::Position {
            x: i32::try_from(x).unwrap_or(i32::MAX),
            y: i32::try_from(z).unwrap_or(i32::MAX),
        };
        let other = u32::from(placement.team == 0);
        match map.region_of(placement.team != 0, position) {
            mechcore_document::Region::Main => {}
            mechcore_document::Region::LeftFlank => {
                flanked.insert((other, false));
            }
            mechcore_document::Region::RightFlank => {
                flanked.insert((other, true));
            }
        }
    }
    flanked
}

/// Computes initial battle-start facing for a unit based on flank occupancy and
/// this map's side deployment bounds and tower positions.
fn attack_facing(
    placement: &Placement,
    x_q32: i64,
    z_q32: i64,
    flanked: &BTreeSet<(u32, bool)>,
    map: &mechcore_document::territory::Standard1v1Map,
) -> i64 {
    let main_heading = if placement.team == 0 { 0 } else { 180_000 };
    if placement.rotation != main_heading {
        return placement.rotation;
    }
    let red = placement.team != 0;
    let main = map.side_territory(red).main;
    let (world_x, world_z) = (x_q32 >> 32, z_q32 >> 32);
    let (x, y) = if red {
        (-world_x, -world_z)
    } else {
        (world_x, world_z)
    };
    let (min_wx, max_wx, min_wz, max_wz) = if red {
        (-main.max_x, -main.min_x, -main.max_y, -main.min_y)
    } else {
        (main.min_x, main.max_x, main.min_y, main.max_y)
    };
    if !(min_wx..max_wx).contains(&world_x) || !(min_wz..max_wz).contains(&world_z) {
        return main_heading;
    }
    let back = main.min_y;
    let front = back + (main.max_y - main.min_y) - DEFENSE_AREA_HEIGHT_OFFSET;
    if !(back..front).contains(&y) {
        return main_heading;
    }
    let own_towers = map.own_towers_local(red);
    let left_tower = own_towers.first().copied();
    let right_tower = own_towers.last().copied();
    if let Some(((tx, ty), (tw, th))) = left_tower
        && y <= ty + th / 2
        && (main.min_x..(tx + tw / 2)).contains(&x)
        && flanked.contains(&(placement.team, true))
    {
        return (main_heading - 90_000).rem_euclid(360_000);
    }
    if let Some(((tx, ty), (tw, th))) = right_tower
        && y <= ty + th / 2
        && ((tx - tw / 2)..main.max_x).contains(&x)
        && flanked.contains(&(placement.team, false))
    {
        return (main_heading + 90_000).rem_euclid(360_000);
    }
    main_heading
}

fn map_buildings(
    map_towers: &[crate::rules::BuildingConfig],
    towers: &TowersConfig,
    structure_levels: &BTreeMap<String, u8>,
) -> Result<Vec<RawBuilding>> {
    map_towers
        .iter()
        .map(|building| {
            let level = structure_levels
                .get(&building.instance_id)
                .copied()
                .unwrap_or(0);
            let tower_type = towers.tower_type(building.building_type_id)?;
            Ok(RawBuilding {
                team_id: building.team_id,
                building_type_id: building.building_type_id,
                x: building.x(),
                z: building.z(),
                radius: building.radius(),
                life: building.life + tower_type.life_added(level)?,
                collision_enabled: building.collision_enabled,
                searchable: true,
                collider_priority: None,
                interceptor_collider_priority: None,
                loss: Some((tower_type.loss_buff(level)?, tower_type.loss_ticks(level)?)),
                tower_buff: false,
                enable_block: false,
                group: None,
                exp: building.exp,
            })
        })
        .collect()
}

fn structure_building(block: &StructureBlock) -> RawBuilding {
    RawBuilding {
        team_id: block.team,
        building_type_id: block.building_type_id,
        x: block.x,
        z: block.z,
        radius: block.radius,
        life: block.life,
        // Fortifications report collision enabled in MCFR snapshots; RVO
        // obstacle participation routes through `RvoState::construction_colliders`.
        collision_enabled: true,
        searchable: block.searchable,
        collider_priority: Some(block.collider_priority),
        interceptor_collider_priority: None,
        loss: None,
        tower_buff: block.tower_buff,
        enable_block: block.enable_block,
        group: Some(block.group),
        exp: block.exp,
    }
}

fn interceptor_building(interceptor: &CompiledInterceptorContraption) -> RawBuilding {
    RawBuilding {
        team_id: interceptor.team,
        building_type_id: interceptor.building_type_id,
        x: interceptor.x,
        z: interceptor.z,
        radius: interceptor.radius,
        life: interceptor.life,
        collision_enabled: true,
        searchable: true,
        collider_priority: None,
        interceptor_collider_priority: Some(interceptor.collider_priority),
        loss: None,
        tower_buff: false,
        enable_block: false,
        group: None,
        exp: interceptor.exp,
    }
}

/// A neutral map crystal. Priority-1 crystals stay outside RVO while still
/// participating in ground crushing, projectile hits, and the crystal death queue.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct MapCrystal {
    pub(in crate::fight) life: i64,
    pub(in crate::fight) strength: i32,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    pub(in crate::fight) radius_q32: i64,
    pub(in crate::fight) collider_priority: i32,
    pub(in crate::fight) alive: bool,
    pub(in crate::fight) destroyed: bool,
}

/// Minimum collider priority for a neutral crystal to enter the RVO obstacle tree.
pub(in crate::fight) const CRYSTAL_MIN_COLLIDER_PRIORITY: i32 = 2;

/// Floors a Q32.32 coordinate to whole metres.
const fn whole_metres(raw: i64) -> i64 {
    raw & !0xFFFF_FFFF
}

/// Formation ground bounding box `(x_min, x_max, z_min, z_max)` in Q32.32.
pub(in crate::fight) fn formation_ground(
    placement: &Placement,
    rules: &UnitConfig,
) -> Result<(i64, i64, i64, i64)> {
    let (width, depth) = rules.formation_footprint_meters()?;
    let across = placement.rotated != matches!(placement.rotation, 90_000 | 270_000);
    let (width, depth) = if across {
        (depth, width)
    } else {
        (width, depth)
    };
    let (x, z) = (
        placement.world_x.saturating_mul(Q32_ONE),
        placement.world_z.saturating_mul(Q32_ONE),
    );
    let (half_width, half_depth) = (
        width.saturating_mul(Q32_ONE) / 2,
        depth.saturating_mul(Q32_ONE) / 2,
    );
    Ok((
        x.saturating_sub(half_width),
        x.saturating_add(half_width),
        z.saturating_sub(half_depth),
        z.saturating_add(half_depth),
    ))
}

pub(in crate::fight) fn formation_grounds(
    layout: &CompiledLayout,
    configs: &UnitConfigs,
) -> Result<Vec<(i64, i64, i64, i64)>> {
    layout
        .placements
        .iter()
        .map(|placement| {
            let rules = configs.get(&placement.type_name).ok_or_else(|| {
                Error::new(format!(
                    "unit type {:?} has no configuration",
                    placement.type_name
                ))
            })?;
            formation_ground(placement, rules)
        })
        .collect()
}

/// Neutral map crystals in map listing order, excluding crystals strictly
/// overlapped by any deployed formation's ground footprint.
pub(in crate::fight) fn map_crystals(
    crystals: &[MapCrystalConfig],
    grounds: &[(i64, i64, i64, i64)],
) -> Vec<MapCrystal> {
    let stood_on = |x: i64, z: i64, radius: i64| {
        grounds.iter().any(|&(x_min, x_max, z_min, z_max)| {
            let dx = x.clamp(x_min, x_max).saturating_sub(x);
            let dz = z.clamp(z_min, z_max).saturating_sub(z);
            i128::from(dx) * i128::from(dx) + i128::from(dz) * i128::from(dz)
                < i128::from(radius) * i128::from(radius)
        })
    };
    crystals
        .iter()
        .filter_map(|crystal| {
            let x_q32 = whole_metres(crystal.x);
            let z_q32 = whole_metres(crystal.z);
            (!stood_on(x_q32, z_q32, crystal.radius)).then_some(MapCrystal {
                life: crystal.life,
                strength: crystal.strength,
                x_q32,
                z_q32,
                radius_q32: crystal.radius,
                collider_priority: crystal.collider_priority,
                alive: true,
                destroyed: false,
            })
        })
        .collect()
}

fn building_state(building: &RawBuilding, building_id: u64) -> Result<BuildingState> {
    let life = i32::try_from(building.life).map_err(|_| Error::new("building life exceeds i32"))?;
    Ok(BuildingState {
        building_id,
        team_id: building.team_id,
        building_type_id: building.building_type_id,
        position: point(building.x, building.z),
        bounds_width: space_to_q32(building.radius.saturating_mul(2)),
        bounds_height: space_to_q32(building.radius.saturating_mul(2)),
        life: GaugeI32 {
            current: life,
            maximum: life,
        },
        available: true,
        targetable: building.life > 0,
        collision_enabled: building.collision_enabled,
        skill: None,
    })
}

pub(in crate::fight) fn initialize_buildings(
    map_towers: &[crate::rules::BuildingConfig],
    towers: &TowersConfig,
    structures: &[StructureBlock],
    interceptors: &[CompiledInterceptorContraption],
    structure_levels: &BTreeMap<String, u8>,
) -> Result<InitialBuildings> {
    let mut raw = map_buildings(map_towers, towers, structure_levels)?;
    let tower_count = raw.len();
    raw.extend(structures.iter().map(structure_building));
    let structure_end = raw.len();
    raw.extend(interceptors.iter().map(interceptor_building));

    let building_key = |building: &RawBuilding| {
        (
            building.team_id,
            building.building_type_id,
            building.x,
            building.z,
        )
    };
    let mut ordered = raw.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|building| building_key(building));
    let mut normalized_ids = BTreeMap::new();
    for (index, building) in ordered.into_iter().enumerate() {
        let id = u64::try_from(index)
            .map_err(|_| Error::new("building index overflow"))?
            .saturating_add(1);
        if normalized_ids.insert(building_key(building), id).is_some() {
            return Err(Error::new("two buildings stand in the same place"));
        }
    }
    let id_of = |building: &RawBuilding| normalized_ids[&building_key(building)];
    let unsearchable = raw
        .iter()
        .filter(|building| !building.searchable)
        .map(id_of)
        .collect::<BTreeSet<_>>();
    let colliders = raw
        .iter()
        .filter_map(|building| {
            building
                .collider_priority
                .map(|priority| (id_of(building), priority))
        })
        .collect::<BTreeMap<_, _>>();
    let interceptor_colliders = raw
        .iter()
        .filter_map(|building| {
            building
                .interceptor_collider_priority
                .map(|priority| (id_of(building), priority))
        })
        .collect::<BTreeMap<_, _>>();
    let passable_constructions = raw
        .iter()
        .filter(|building| building.enable_block)
        .map(id_of)
        .collect::<BTreeSet<_>>();
    let states = raw
        .iter()
        .map(|building| building_state(building, id_of(building)))
        .collect::<Result<Vec<_>>>()?;
    let tower_losses = raw
        .iter()
        .filter_map(|building| {
            building.loss.map(|(buff_id, ticks)| {
                (
                    id_of(building),
                    TowerLoss {
                        team: building.team_id,
                        building_type_id: building.building_type_id,
                        buff_id,
                        ticks,
                    },
                )
            })
        })
        .collect();
    let construction_blocks = raw[tower_count..structure_end]
        .iter()
        .map(id_of)
        .collect::<BTreeSet<_>>();
    let construction_groups = raw
        .iter()
        .filter_map(|building| Some((id_of(building), (building.team_id, building.group?))))
        .collect();
    let building_exp = raw
        .iter()
        .map(|building| (id_of(building), building.exp))
        .collect();
    let tower_buffed_constructions = raw
        .iter()
        .filter(|building| building.tower_buff)
        .map(id_of)
        .collect();
    Ok(InitialBuildings {
        states,
        unsearchable,
        colliders,
        interceptor_colliders,
        passable_constructions,
        tower_losses,
        tower_buffed_constructions,
        construction_blocks,
        construction_groups,
        building_exp,
    })
}

/// Returns whether a building participates in RVO as a tower obstacle.
///
/// Fortification structures (`CONSTRUCTION_BUILDING_TYPE`) enter RVO via
/// `RvoState::construction_colliders` and `RvoState::passable_constructions`.
pub(in crate::fight) const fn rvo_collides(building: &BuildingState) -> bool {
    building.collision_enabled && building.building_type_id != CONSTRUCTION_BUILDING_TYPE
}

impl Simulation {
    pub(in crate::fight) fn initialize_presearch_targets(&mut self) -> Result<()> {
        for actor in self.actors.values_mut() {
            actor.target_query_domain = actor.domain;
        }
        let actor_ids = self.units_in_update_order();
        let count_per_time = actor_ids.len().div_ceil(10).max(1);
        let target_search_order = self.target_search_order();
        self.search_scratch.presearch_units = (0..=self.actors.len() as u64)
            .map(|id| self.fight_actor(FightActorRef::Unit(id)))
            .collect();
        let selections = actor_ids
            .iter()
            .map(|&actor_id| {
                Ok((
                    actor_id,
                    self.select_normal_target_with_order(
                        SkillRef::main(FightActorRef::Unit(actor_id)),
                        &target_search_order,
                        false,
                    )?,
                ))
            })
            .collect::<Result<Vec<_>>>();
        self.search_scratch.presearch_units = Vec::new();
        for (ordinal, (actor_id, target)) in selections?.into_iter().enumerate() {
            self.actors
                .get_mut(&actor_id)
                .expect("initial actor identity is stable")
                .skills
                .main
                .search_target_time = i32::try_from(ordinal / count_per_time)
                .expect("presearch batch ordinal is at most nine");
            let Some(target) = target else {
                continue;
            };
            let view = self
                .fight_actor(target)
                .ok_or_else(|| Error::new("presearch chose a target that is not on the board"))?;
            let target_rotation_q32 = direction_degrees_q32_raw(
                view.x_q32.saturating_sub(self.actors[&actor_id].x_q32),
                view.z_q32.saturating_sub(self.actors[&actor_id].z_q32),
            );
            let has_command = self.has_waypoint_command(actor_id);
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("initial actor identity is stable");
            actor.skills.main.lock_target = Some(target);
            actor.skills.main.set_mech_lock(Some(target));
            // A unit with a waypoint command faces its path's first segment rather than its lock.
            if !has_command {
                actor.set_body_rotation(target_rotation_q32);
                actor.aim_rotation = actor.body_rotation;
                actor.set_weapon_rotation(target_rotation_q32);
            }
        }
        // Body-fixed weapons inherit body rotation at start; arc-limited extra
        // weapons start at their mount rotation plus their default rest angle.
        for actor in self.actors.values_mut() {
            let rotation_q32 = actor.body_rotation_q32;
            if let Some(group) = &mut actor.skills.main.group {
                group.sibling_weapon_rotations_q32.fill(rotation_q32);
            }
            let turret = actor.turret_rotation();
            if let Some(extra_cfgs) = self.extra_skills.get(&actor.placement.unit_id) {
                for (extra, cfg) in actor.skills.extras.iter_mut().zip(extra_cfgs) {
                    let weapons = &cfg.attack.weapons;
                    let parent = match (weapons.mount, turret) {
                        (WeaponMount::MechBody, Some(turret)) => turret,
                        _ => rotation_q32,
                    };
                    for (offset, rotation) in extra.weapon_rotations_q32.iter_mut().enumerate() {
                        let default = weapons
                            .arcs
                            .as_ref()
                            .and_then(|arcs| arcs.get(cfg.weapon + offset))
                            .map_or(0, |arc| i64::from(arc.default) << 32);
                        *rotation = parent.saturating_add(default).rem_euclid(360_i64 << 32);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Orients searchable constructions at battle start toward their highest-
/// scoring opposing target among enemy towers, targetable searchable enemy
/// buildings, legacy formations (using prior-round recorded positions), and
/// officer-delivered formations (scored at `(0, 0)`). Newly joined current-
/// round formations are excluded.
impl Simulation {
    pub(in crate::fight) fn face_constructions_at_fight_start(
        &mut self,
        legacy: &BTreeSet<(u32, i32)>,
        delivered: &BTreeSet<(u32, i32)>,
        record_positions: &BTreeMap<u64, (i64, i64)>,
    ) {
        let ids = self
            .constructions
            .active
            .iter()
            .filter(|(_, construction)| construction.searches)
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for id in ids {
            let Some(source) = self.attacker(FightActorRef::Building(id)) else {
                continue;
            };
            let mut best: Option<(i64, i64, i64)> = None;
            let scorer = TargetScorer::new(
                source.x_q32,
                source.z_q32,
                source.radius,
                source.query_rotation_q32,
                source.min_range,
                source.attack_range,
                source.rotation_window_q32,
            );
            let mut consider = |x_q32: i64, z_q32: i64, radius: i64| {
                if let (_, Some(score)) =
                    scorer.score(x_q32, z_q32, radius, 0, best.map(|(score, _, _)| score))
                {
                    best = Some((score, x_q32, z_q32));
                }
            };
            for building in &self.buildings {
                let found = self.is_tower(FightActorRef::Building(building.building_id))
                    || (building.targetable
                        && !self
                            .constructions
                            .unsearchable
                            .contains(&building.building_id));
                if building.team_id != source.team
                    && found
                    && building_alive(building)
                    && source.targets.accepts(UnitDomain::Ground)
                {
                    consider(
                        building.position.x,
                        building.position.z,
                        building_radius(building),
                    );
                }
            }
            for (&unit_id, actor) in &self.actors {
                let formation = (actor.placement.team, actor.placement.formation_index);
                let delivered_squad = delivered.contains(&formation);
                let old = delivered_squad || legacy.contains(&formation);
                if actor.placement.team != source.team
                    && old
                    && actor.alive()
                    && source.targets.accepts(actor.domain)
                {
                    let (x_q32, z_q32) = if delivered_squad {
                        (0, 0)
                    } else {
                        record_positions
                            .get(&unit_id)
                            .copied()
                            .unwrap_or((actor.x_q32, actor.z_q32))
                    };
                    consider(x_q32, z_q32, actor.rules.collision_radius());
                }
            }
            let Some((_, tx, tz)) = best else {
                continue;
            };
            let bearing = direction_degrees_q32_raw(
                tx.saturating_sub(source.x_q32),
                tz.saturating_sub(source.z_q32),
            );
            self.skill_mut(SkillRef::main(FightActorRef::Building(id)))
                .weapon_rotations_q32
                .fill(bearing);
        }
    }
}

/// Builds the initial active-actor ordering per team: units followed by
/// interceptor buildings and then other deployed fortification structures,
/// each sorted by [`sort_by_actor_comparer`].
pub(in crate::fight) fn prepare_actors(
    actors: &ActorMap,
    buildings: &[BuildingState],
    interceptors: &BTreeMap<u64, i32>,
) -> Vec<FightActorRef> {
    let units = sort_by_actor_comparer(actors, |(_, actor)| {
        (actor.placement.team, actor.z_q32, actor.x_q32)
    })
    .into_iter()
    .map(|(&id, _)| FightActorRef::Unit(id));
    let placed = |crystals: bool| {
        sort_by_actor_comparer(
            buildings.iter().filter(move |building| {
                building.building_type_id == CONSTRUCTION_BUILDING_TYPE
                    && interceptors.contains_key(&building.building_id) == crystals
            }),
            |building| (building.team_id, building.position.z, building.position.x),
        )
        .into_iter()
        .map(|building| FightActorRef::Building(building.building_id))
    };
    units.chain(placed(true)).chain(placed(false)).collect()
}

/// Stable insertion sort ordered by `(leading_key, z, x)` where `z` values
/// within 43 raw Q32.32 units compare equal and tie-break by `x`. Insertion
/// sort is used because the tolerant comparison is non-transitive.
pub(in crate::fight) fn sort_by_actor_comparer<T: Copy, K: Ord>(
    items: impl IntoIterator<Item = T>,
    key: impl Fn(T) -> (K, i64, i64),
) -> Vec<T> {
    const TOLERANCE: u64 = 43;
    let order = |left: T, right: T| {
        let ((left_key, left_z, left_x), (right_key, right_z, right_x)) = (key(left), key(right));
        left_key.cmp(&right_key).then_with(|| {
            if left_z.abs_diff(right_z) > TOLERANCE {
                left_z.cmp(&right_z)
            } else {
                left_x.cmp(&right_x)
            }
        })
    };
    let mut sorted: Vec<T> = Vec::new();
    for item in items {
        let at = sorted
            .iter()
            .rposition(|&placed| order(placed, item) != Ordering::Greater)
            .map_or(0, |index| index + 1);
        sorted.insert(at, item);
    }
    sorted
}
