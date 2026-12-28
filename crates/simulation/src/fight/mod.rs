// Paired fixed-point components are named `x_q32` / `z_q32` throughout, which
// `similar_names` flags on every coordinate pair.
#![allow(clippy::similar_names)]
// The files under `fight/` split the combat kernel by subsystem (search,
// motion, damage, skills, etc.) and share internal symbols via `use super::*`.
#![allow(clippy::wildcard_imports)]

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use mechcore_mcfr::{
    AbortReason, AttackPhase, BuildingState, ControlState, DamageStatistics, Domain,
    DurableContext, EnabledSkill, Event, EventPayload, FormationState, FrameHeader, FrameSink,
    GaugeI32, HashSink, Hashes, IdentityAllocator, LiveUnitState, MemoryRecording, MemorySink,
    MotionState, ObjectKind, ObjectRef, PersonalShieldState, Producer, ProjectileState, QPlanar,
    QPose, QVec3, Rational, RecorderKind, Recording, SkillMachineState, SkillState, TickSlice,
    TransitionEvents, Visibility, WeaponState, WorldSnapshot,
};
#[cfg(feature = "archive")]
use mechcore_mcfr::{McfrReader, McfrWriter, Settlement};

use serde::Serialize;

#[cfg(all(test, feature = "mechabellum-tests"))]
use crate::rules::SimulationConfig;
use crate::{
    Error, Record, Result,
    layout::{CompiledLayout, Placement},
    rules::{
        AttackConfig, AttackPath, AttackTargets, MapBuilding, MapsConfig, RvoSize,
        SPACE_UNITS_PER_METER_SCALE as SPACE_UNITS_PER_METER, TowersConfig, UnitConfig,
        UnitConfigs, UnitDomain, WeaponArc, WeaponLayout, WeaponMount,
    },
};

mod attacker;
mod behavior;
mod buff;
mod building_collide;
mod building_damage;
mod construction;
mod control;
mod damage;
mod damage_rules;
mod deploy;
mod experience;
mod identities;
mod line_range;
mod math;
mod mech;
mod motion;
pub(crate) mod observe;
mod path_finding;
mod preview;
mod projectile;
mod run;
mod rvo;
mod search;
mod skill;
mod squad_link;
mod statistics;
mod super_deployment;
mod sweep;
#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests;
mod timers;
mod tower;
mod underground;

#[cfg(all(test, feature = "mechabellum-tests"))]
use attacker::Facing;
use buff::RunningBuff;
use damage::*;
use deploy::*;
pub(crate) use math::*;
use mechcore_document::fixed::{C0_1_RAW, LOGIC_DELTA_RAW as NATIVE_LOGIC_DELTA_Q32, Q32_ONE};
use mechcore_document::random::GrRandom;
use motion::*;
pub(crate) use preview::preview;
use projectile::*;
pub(crate) use run::*;
pub use run::{
    DivergentTick, Phases, SimulationComparison, SimulationProfile, SimulationResult, SlowestStep,
    StreamSimulationResult, TimelineSummary,
};
use rvo::{AgentInput as RvoAgentInput, AgentKey as RvoAgentKey, AgentSizeType, FixedVec2};
use search::*;
#[cfg(all(test, feature = "mechabellum-tests"))]
use skill::{ATTACK_COUNT_RESET, Performer};
use skill::{
    FightSkillPhase, GroupBehaviour, Launch, Skill, SkillKind, SkillManager, SkillRef, SkillSlot,
    SkillUpdate,
};
use tower::TowerLoss;

const AIR_UNIT_HEIGHT: i64 = 70_000;

const TIME_UNITS_PER_SECOND: u64 = crate::rules::TIME_UNITS_PER_SECOND_SCALE.cast_unsigned();

const LOGIC_TICK_TIME_UNITS: u64 = 100;

/// Active round combat duration in seconds (120 s total minus 2 s pre-battle
/// preparation, ending surviving rounds at tick 2360).
const FIGHT_TIME_SECONDS: u64 = 118;

pub(crate) use experience::ExperienceTable;

const FORMATION_JITTER_RANGE_TENTHS: i32 = 8;

const C0_01_RAW: i64 = 0x028F_5C28;

const TARGET_SCORE_MIN_DISTANCE_Q32: i64 = 3_i64 << 32;

const TARGET_SCORE_ANGLE_LIMIT_Q32: i64 = 100_i64 << 32;

const TARGET_SCORE_ANGLE_FACTOR_Q32: i64 = 0x9999_9999;

const TARGET_SCORE_BASE_Q32: i64 = 100_i64 << 32;

const TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32: i64 = 200_000_i64 << 32;

const TARGET_QUADTREE_MAX_DEPTH: u8 = 6;

const TARGET_QUADTREE_MAX_ELEMENTS: usize = 20;

const TARGET_QUADTREE_HALF_WIDTH_Q32: i64 = 400 * Q32_ONE;

const TARGET_QUADTREE_HALF_HEIGHT_Q32: i64 = 350 * Q32_ONE;

const RVO_SIMULATOR_ORIGIN_OFFSET_Q32: i64 = 400 * Q32_ONE;

const TOWER_RVO_COLLIDER_PRIORITY: i32 = 10;

/// Neutral RVO collision group shared by map crystals (impassable to both teams).
const NEUTRAL_RVO_GROUP: i32 = -1;

const SEARCH_TARGET_RESET_TICKS: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FightActorRef {
    Unit(u64),
    Building(u64),
}

impl FightActorRef {
    const fn id(self) -> u64 {
        match self {
            Self::Unit(id) | Self::Building(id) => id,
        }
    }

    const fn kind(self) -> ObjectKind {
        match self {
            Self::Unit(_) => ObjectKind::Unit,
            Self::Building(_) => ObjectKind::Building,
        }
    }

    const fn object_ref(self) -> ObjectRef {
        ObjectRef::new(self.kind(), self.id())
    }

    const fn unit_id(self) -> Option<u64> {
        match self {
            Self::Unit(id) => Some(id),
            Self::Building(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "actor view exposes independent live and tick-start query flags"
)]
struct FightActorView {
    team: u32,
    x_q32: i64,
    z_q32: i64,
    query_x_q32: i64,
    query_z_q32: i64,
    radius: i64,
    life: i64,
    alive: bool,
    query_alive: bool,
    /// Whether the tick-start search snapshot saw this actor as visible.
    query_visible: bool,
    /// Visibility captured in the tick-start search snapshot.
    query_visibility: Visibility,
    targetable: bool,
    /// Whether this actor was targetable at tick start (used by prepared
    /// target searches even if a building falls later in the same tick).
    query_targetable: bool,
    /// Current normal visibility (`Visibility::Normal`); checked by target
    /// selection and range checks, while an existing lock persists across burrowing.
    visible: bool,
    /// Current visibility state; splash damage excludes only `Visibility::Hide`.
    visibility: Visibility,
    query_domain: UnitDomain,
    domain: UnitDomain,
}

impl FightActorView {
    /// Visibility filter for target selection: excludes `Visibility::Stealth`
    /// (reading tick-start snapshot visibility when `prepared` is true).
    fn searchable(&self, prepared: bool) -> bool {
        let visibility = if prepared {
            self.query_visibility
        } else {
            self.visibility
        };
        visibility != Visibility::Stealth
    }
}

#[derive(Debug, Clone)]
struct Actor {
    placement: Placement,
    /// Creation order before initial active-actor sorting.
    preparation_order: usize,
    rules: UnitConfig,
    /// Effective runtime stats (base `rules` with active overlay channels);
    /// combat logic reads derived numeric values from here rather than `rules`.
    stats: crate::data::Stats,
    x: i64,
    z: i64,
    x_q32: i64,
    z_q32: i64,
    target_query_x_q32: i64,
    target_query_z_q32: i64,
    target_query_source_rotation_q32: i64,
    target_query_alive: bool,
    target_query_visibility: Visibility,
    /// Domain captured at tick-start target-search preparation.
    target_query_domain: UnitDomain,
    /// Main skill `(attack_range, min_range)` captured at search preparation, in space units.
    target_query_ranges: (i64, i64),
    target_query_targets: crate::rules::AttackTargets,
    body_rotation: i64,
    body_rotation_q32: i64,
    aim_rotation: i64,
    /// Shared turret rotation for units whose weapons turn within independent
    /// arcs: motion rotates the turret while each weapon turns in its skill update.
    turret_q32: Option<i64>,
    /// Turret aim target for a standalone weapon batch ([`Simulation::aim_standalone_turret`]),
    /// which may differ from the unit lock driving motion.
    turret_aim_q32: Option<i64>,
    life: i64,
    /// Last traced hit for MCFR death provenance; untraced life loss leaves it
    /// unchanged, independent of experience attribution.
    last_damage_source: Option<(Option<ObjectRef>, u32)>,
    /// Whether the unit has run an attack-target search (true after presearch
    /// or its first active tick).
    searched_attack: bool,
    /// Active timed buffs running on this unit.
    buffs: Vec<RunningBuff>,
    /// Current physical combat domain (`Ground` or `Air`).
    pub(in crate::fight) domain: UnitDomain,
    /// Domain used for the unit's current altitude placement.
    pub(in crate::fight) placed_domain: UnitDomain,
    /// Initial RVO max speed captured on activation (used as the speed cap
    /// published on stop; later speed buffs only affect moving publishes).
    rvo_max_speed_q32: i64,
    /// Current unit visibility (hidden units cannot be targeted).
    visibility: Visibility,
    /// Whether skill updates are active (paused during burrow/surface transitions).
    skills_active: bool,
    /// Underground movement ability state, if present.
    underground: Option<underground::Underground>,
    /// Deployment team ID (preserved across control-beam team conversions).
    original_team: u32,
    /// Team recorded at the most recent live snapshot, retained after death
    /// for projectile event attribution.
    last_snapshot_team: u32,
    /// Deployment formation ID (cleared on team conversion, restored on death).
    original_formation: u64,
    pub(in crate::fight) motion: Motion,
    pub(in crate::fight) skills: SkillManager,
}

/// Runtime object ID allocator for MCFR-tracked projectiles and dynamic entities.
struct Identities {
    objects: IdentityAllocator,
}

/// Battle termination state: stop tick, torn-down buildings awaiting events, and final scores.
#[derive(Default)]
struct Ending {
    /// Step on which core combat stopped (one side won and skills no longer update).
    stop_step: Option<u64>,
    terminal_drain_pending: bool,
    late_building_events_pending: bool,
    /// Buildings torn down on team defeat whose destruction events emit on the next tick.
    torn_down_buildings: Vec<u64>,
    /// Whether final team scores have been computed.
    scored: bool,
    scores: [i32; 2],
}

/// Dense `u64 -> Actor` map with O(1) indexed lookup for small actor IDs and
/// exact `BTreeMap` ascending key iteration order.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct ActorMap {
    slots: Vec<Option<(u64, Actor)>>,
    overflow: BTreeMap<u64, Actor>,
    dense_len: usize,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "preserves BTreeMap<&u64> lookup ergonomics across fight call sites"
)]
impl ActorMap {
    const DENSE_LIMIT: u64 = 65_536;

    pub(in crate::fight) fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub(in crate::fight) fn len(&self) -> usize {
        self.dense_len + self.overflow.len()
    }

    #[inline]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "checked against DENSE_LIMIT (65536)"
    )]
    pub(in crate::fight) fn get(&self, id: &u64) -> Option<&Actor> {
        let key = *id;
        if key < Self::DENSE_LIMIT {
            return self
                .slots
                .get(key as usize)
                .and_then(Option::as_ref)
                .map(|(_, actor)| actor);
        }
        if self.overflow.is_empty() {
            None
        } else {
            self.overflow.get(id)
        }
    }

    #[inline]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "checked against DENSE_LIMIT (65536)"
    )]
    pub(in crate::fight) fn get_mut(&mut self, id: &u64) -> Option<&mut Actor> {
        let key = *id;
        if key < Self::DENSE_LIMIT {
            return self
                .slots
                .get_mut(key as usize)
                .and_then(Option::as_mut)
                .map(|(_, actor)| actor);
        }
        if self.overflow.is_empty() {
            None
        } else {
            self.overflow.get_mut(id)
        }
    }

    #[inline]
    pub(in crate::fight) fn contains_key(&self, id: &u64) -> bool {
        self.get(id).is_some()
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "checked against DENSE_LIMIT (65536)"
    )]
    pub(in crate::fight) fn insert(&mut self, id: u64, actor: Actor) -> Option<Actor> {
        if id < Self::DENSE_LIMIT {
            let idx = id as usize;
            if idx >= self.slots.len() {
                self.slots.resize_with(idx + 1, || None);
            }
            let prev = self.slots[idx].replace((id, actor)).map(|(_, old)| old);
            if prev.is_none() {
                self.dense_len += 1;
            }
            return prev;
        }
        self.overflow.insert(id, actor)
    }

    pub(in crate::fight) fn iter(&self) -> impl Iterator<Item = (&u64, &Actor)> {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|(id, actor)| (id, actor)))
            .chain(self.overflow.iter())
    }

    pub(in crate::fight) fn keys(&self) -> impl Iterator<Item = &u64> {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|(id, _)| id))
            .chain(self.overflow.keys())
    }

    pub(in crate::fight) fn values(&self) -> impl DoubleEndedIterator<Item = &Actor> {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|(_, actor)| actor))
            .chain(self.overflow.values())
    }

    pub(in crate::fight) fn values_mut(&mut self) -> impl Iterator<Item = &mut Actor> {
        self.slots
            .iter_mut()
            .filter_map(|slot| slot.as_mut().map(|(_, actor)| actor))
            .chain(self.overflow.values_mut())
    }
}

impl std::ops::Index<&u64> for ActorMap {
    type Output = Actor;

    #[inline]
    fn index(&self, id: &u64) -> &Actor {
        self.get(id).expect("actor id exists in ActorMap")
    }
}

impl std::ops::IndexMut<&u64> for ActorMap {
    #[inline]
    fn index_mut(&mut self, id: &u64) -> &mut Actor {
        self.get_mut(id).expect("actor id exists in ActorMap")
    }
}

pub(in crate::fight) struct ActorMapIter<'a> {
    slots: std::slice::Iter<'a, Option<(u64, Actor)>>,
    overflow: std::collections::btree_map::Iter<'a, u64, Actor>,
}

impl<'a> Iterator for ActorMapIter<'a> {
    type Item = (&'a u64, &'a Actor);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        for slot in self.slots.by_ref() {
            if let Some((id, actor)) = slot.as_ref() {
                return Some((id, actor));
            }
        }
        self.overflow.next()
    }
}

impl<'a> IntoIterator for &'a ActorMap {
    type Item = (&'a u64, &'a Actor);
    type IntoIter = ActorMapIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        ActorMapIter {
            slots: self.slots.iter(),
            overflow: self.overflow.iter(),
        }
    }
}

impl FromIterator<(u64, Actor)> for ActorMap {
    fn from_iter<T: IntoIterator<Item = (u64, Actor)>>(iter: T) -> Self {
        let mut map = Self::new();
        for (id, actor) in iter {
            map.insert(id, actor);
        }
        map
    }
}

struct Simulation {
    manifest: mechcore_mcfr::Identities,
    fallen_sources: BTreeMap<u64, (Option<ObjectRef>, u32)>,
    actors: ActorMap,
    /// Active control-beam translation entries in deterministic target-ID order.
    translations: Vec<control::Translation>,
    /// Converted units returned to their deployment side's trees on death
    /// (retained in those trees rather than pruned after death).
    returned_dead: BTreeSet<u64>,
    /// Converted units killed this tick in death order, awaiting end-of-tick
    /// team restoration.
    turned_fallen: Vec<u64>,
    /// Units and buildings killed this tick in death order.
    dead_actors: Vec<FightActorRef>,
    /// Current logic tick index.
    step_now: u64,
    /// `false` at `S(0)` (before the first logic tick runs), `true` once tick 1 begins.
    has_stepped: bool,
    timers: timers::Timers,
    /// Shared active-actor update order across teams (see [`deploy::prepare_actors`]).
    active_actors: Vec<FightActorRef>,
    team_random: BTreeMap<u32, GrRandom>,
    projectiles: Vec<Projectile>,
    buildings: Vec<BuildingState>,
    /// Full-team actor lists refreshed at tick start, separate from spatial tree order.
    opponent_actors: BTreeMap<u32, Vec<FightActorRef>>,
    opponent_ground_actors: BTreeMap<u32, Vec<FightActorRef>>,
    opponent_air_actors: BTreeMap<u32, Vec<FightActorRef>>,
    target_quadtrees: BTreeMap<u32, TargetActorQuadtree>,
    /// Snapshot of `target_quadtrees` taken at tick start for prepared searches.
    prepared_target_quadtrees: BTreeMap<u32, TargetActorQuadtree>,
    prepared_team_change_epoch: u64,
    /// Per-team unit-only spatial quadtrees used for assist experience and crystal collisions.
    mech_quadtrees: BTreeMap<u32, TargetActorQuadtree>,
    /// Building destruction events deferred until after all projectile hits resolve.
    fallen_buildings: Vec<Event>,
    /// Buildings alive at tick-start target-query preparation.
    buildings_query_alive: BTreeSet<u64>,
    /// Per-unit and per-formation battle statistics counters.
    statistics: statistics::StatisticsSystem,
    /// Formation experience state, per-target attacker lists, and building bounties.
    exp: experience::ExpSystem,
    /// Document catalog used for reactor damage scoring without thread-local lookups.
    document: std::sync::Arc<mechcore_document::CompiledCatalog>,
    /// RVO steering simulator and static obstacle state.
    rvo: RvoState,
    parallelism: crate::Parallelism,
    building_collisions: building_collide::BuildingCollisions,
    /// Deferred buff removal and tower-debuff events.
    buffs: buff::BuffState,
    /// Map towers and tower-destruction debuff configuration.
    towers: tower::TowerSystem,
    /// Deployed fortification structures (walls and armed turrets).
    constructions: construction::ConstructionSystem,
    /// Runtime entity ID allocators.
    ids: Identities,
    /// Battle termination and settlement state.
    ending: Ending,
    /// Side-table tracking flank/ambush travelling units.
    super_deployment: super_deployment::SuperDeploymentSystem,
    /// Sparse side-table of non-default per-unit target selection priority policies.
    #[allow(
        clippy::zero_sized_map_values,
        reason = "TargetPriority is an extensible targeting-policy enum"
    )]
    target_priorities: BTreeMap<u64, mechcore_document::pack_rules::TargetPriority>,
    /// Sparse side-table of active per-unit sweep corridor overrides.
    sweep_overrides: BTreeMap<u64, crate::modifier::SweepOverrideSpec>,
    /// Sparse side-table running declarative L3 combat behavior state machines.
    behaviors: behavior::BehaviorSystem,
    /// Side-table running declarative reactive damage-pipeline rules.
    damage_rules: damage_rules::DamageRuleSystem,
    /// Side-table managing proximity squad-link groups and overlays.
    squad_links: squad_link::SquadLinkSystem,
    /// Monotonic counter incremented whenever an actor changes side mid-fight,
    /// invalidating tick-start precomputed prepared searches.
    team_change_epoch: u64,
    /// Reusable per-search scratch buffers for serial target selection.
    search_scratch: SearchScratch,
    /// Optional tick-start batch cache of parallelized `search_prepared` results.
    prepared_search_cache: PreparedSearchCache,
}

const _: fn() = || {
    fn assert_sync<T: Sync>() {}
    assert_sync::<Simulation>();
};

impl Simulation {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    fn new(
        layout: &CompiledLayout,
        configs: &UnitConfigs,
        towers: &TowersConfig,
        maps: &MapsConfig,
        seed: i32,
    ) -> Result<Self> {
        let mut simulation = Self::new_unprepared(layout, configs, towers, maps, seed)?;
        simulation.prepare_and_enter_fight()?;
        Ok(simulation)
    }

    fn new_unprepared_with_catalog(
        layout: &CompiledLayout,
        catalog: &crate::SimulationCatalog,
        seed: i32,
    ) -> Result<Self> {
        Self::new_unprepared_parts(
            layout,
            &catalog.config.units,
            &catalog.config.towers,
            &catalog.config.maps,
            catalog,
            seed,
        )
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    fn new_unprepared(
        layout: &CompiledLayout,
        configs: &UnitConfigs,
        towers: &TowersConfig,
        maps: &MapsConfig,
        seed: i32,
    ) -> Result<Self> {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        Self::new_unprepared_parts(layout, configs, towers, maps, catalog, seed)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "wires all initial combat registries and subsystem state tables"
    )]
    fn new_unprepared_parts(
        layout: &CompiledLayout,
        configs: &UnitConfigs,
        towers: &TowersConfig,
        maps: &MapsConfig,
        catalog: &crate::SimulationCatalog,
        seed: i32,
    ) -> Result<Self> {
        let document = std::sync::Arc::clone(&catalog.document);
        let experience = std::sync::Arc::clone(&catalog.experience);
        for placement in &layout.placements {
            configs.get(&placement.type_name).ok_or_else(|| {
                Error::new(format!(
                    "unit type {:?} has no configuration",
                    placement.type_name
                ))
            })?;
        }
        let (mut actors, record_positions, unit_traits) =
            initialize_actors_with_record_positions(layout, configs, &document, seed)?;
        #[allow(
            clippy::zero_sized_map_values,
            reason = "TargetPriority is an extensible targeting-policy enum"
        )]
        let mut target_priorities = BTreeMap::new();
        let mut sweep_overrides = BTreeMap::new();
        let mut rvo_team_groups = BTreeMap::new();
        for (&unit_id, traits) in &unit_traits {
            if let Some(priority) = traits.target_priority {
                target_priorities.insert(unit_id, priority);
            }
            if let Some(sweep) = traits.sweep_override {
                sweep_overrides.insert(unit_id, sweep);
            }
            if traits.rvo_team_group
                && let Some(actor) = actors.get(&unit_id)
                && !actor.placement.travelling
                && let Ok(team_id) = i32::try_from(actor.rules.unit_type_id)
                && team_id > 0
            {
                rvo_team_groups.insert(unit_id, team_id);
            }
        }
        let behaviors = behavior::BehaviorSystem::enter(&actors, &layout.behaviors);
        let super_deployment = super_deployment::SuperDeploymentSystem::enter(
            &mut actors,
            &layout.travel_time_rates,
            catalog.config.super_deployment,
        );
        let damage_rules = damage_rules::DamageRuleSystem::enter(&actors, &layout.damage_rules);
        let squad_links = squad_link::SquadLinkSystem::enter(&actors, &layout.squad_links);
        let InitialBuildings {
            states: buildings,
            unsearchable,
            colliders,
            passable_constructions,
            tower_losses,
            tower_buffed_constructions,
            construction_blocks,
            construction_groups,
            building_exp,
        } = initialize_buildings(towers, &layout.structures, &layout.tower_levels)?;
        let active_constructions =
            construction::initialize_constructions(&buildings, &layout.structures)?;
        let active_actors = deploy::prepare_actors(&actors, &buildings);
        let initial_rvo_units = active_actors
            .iter()
            .filter_map(|actor| match *actor {
                FightActorRef::Unit(id) => Some(id),
                FightActorRef::Building(_) => None,
            })
            .collect();
        let grounds = formation_grounds(layout, configs)?;
        let map_crystals = map_crystals(maps.buildings(layout.map_id)?, &grounds);
        let building_collisions = building_collide::BuildingCollisions::new(&map_crystals);
        let target_quadtrees = initialize_target_quadtrees(&actors, &buildings, &active_actors);
        let mech_quadtrees = initialize_mech_quadtrees(&actors, &active_actors);
        let buildings_query_alive = standing_buildings(&buildings);
        let mut simulation = Self {
            actors,
            manifest: mechcore_mcfr::Identities::default(),
            fallen_sources: BTreeMap::new(),
            translations: Vec::new(),
            turned_fallen: Vec::new(),
            returned_dead: BTreeSet::new(),
            dead_actors: Vec::new(),
            step_now: 0,
            has_stepped: false,
            timers: timers::Timers::default(),
            active_actors,
            team_random: BTreeMap::new(),
            projectiles: Vec::new(),
            ids: Identities {
                objects: IdentityAllocator::new(),
            },
            ending: Ending::default(),
            super_deployment,
            target_priorities,
            sweep_overrides,
            behaviors,
            damage_rules,
            squad_links,
            buildings,
            opponent_actors: BTreeMap::new(),
            opponent_ground_actors: BTreeMap::new(),
            opponent_air_actors: BTreeMap::new(),
            prepared_target_quadtrees: target_quadtrees.clone(),
            prepared_team_change_epoch: 0,
            target_quadtrees,
            mech_quadtrees,
            parallelism: crate::Parallelism::Serial,
            rvo: RvoState::new(
                initial_rvo_units,
                rvo_team_groups,
                colliders,
                passable_constructions,
                map_crystals,
            ),
            building_collisions,
            fallen_buildings: Vec::new(),
            buildings_query_alive,
            towers: tower::TowerSystem {
                config: towers.clone(),
                losses: tower_losses,
            },
            constructions: construction::ConstructionSystem {
                active: active_constructions,
                blocks: construction_blocks,
                unsearchable,
                tower_buffed: tower_buffed_constructions,
            },
            buffs: buff::BuffState::default(),
            statistics: statistics::StatisticsSystem::default(),
            exp: experience::ExpSystem::new(experience, building_exp),
            document,
            team_change_epoch: 0,
            search_scratch: SearchScratch::default(),
            prepared_search_cache: PreparedSearchCache::default(),
        };
        simulation.seed_identities(layout);
        simulation.seed_statistics(&construction_groups);
        simulation.seed_experience()?;
        simulation.start_side_streams(layout.round);
        simulation.deploy_attack_intervals()?;
        simulation.refresh_opponent_actor_lists();
        simulation.face_constructions_at_fight_start(
            &layout.legacy,
            &layout.delivered,
            &record_positions,
        );
        simulation.snapshot_search_ranges(false);
        Ok(simulation)
    }

    /// Runs pre-battle target presearch with deployed stats and captures the
    /// initial search-range snapshot for `S(0)`.
    pub(in crate::fight) fn prepare_and_enter_fight(&mut self) -> Result<()> {
        self.initialize_presearch_targets()?;
        self.start_squad_links()?;
        self.start_behaviors()?;
        // Future hook: interception sorting, shield IDs.
        self.snapshot_search_ranges(false);
        Ok(())
    }

    /// Projects one unit's runtime state into its MCFR snapshot.
    pub(in crate::fight) fn unit_snapshot(&self, id: u64) -> LiveUnitState {
        let mut state = self.actors[&id].snapshot(self.skill_states(id));
        state.control = self
            .translations
            .iter()
            .find(|entry| entry.target == id)
            .map(|entry| ControlState {
                progress: entry.progress,
                sources: entry
                    .sources
                    .iter()
                    .map(|source| ObjectRef::new(ObjectKind::Unit, source.owner))
                    .collect(),
            });
        state
    }

    /// Serializes all skill slots of unit `id` for the MCFR world snapshot.
    fn skill_states(&self, id: u64) -> Vec<SkillState> {
        let actor = &self.actors[&id];
        let owner = FightActorRef::Unit(id);
        let slots = actor.skills.main_slots();
        let mut weapons = actor.slot_weapons();
        weapons.sort_by_key(|(slot, weapon)| (*slot, weapon.weapon_index));
        (0..slots)
            .map(|slot| {
                let (held_by, offset) = actor.skills.at_slot(slot);
                let holder = actor.skills.get(held_by);
                let skill = holder.group_skill(offset);
                let skill_ref = SkillRef {
                    owner,
                    slot: held_by,
                };
                let enabled = (!self.is_travelling(id)).then(|| EnabledSkill {
                    lock_target: skill.lock_target.map(FightActorRef::object_ref),
                    attack_target: actor
                        .slot_attack_target(slot)
                        .map(FightActorRef::object_ref),
                    state: recorded_machine_state(
                        &skill.state,
                        self.step_now,
                        math::native_time_units_to_steps(
                            self.skill_rules(skill_ref).cooling_time_units(),
                        ),
                    ),
                    attack_phase: recorded_attack_phase(skill, self.step_now),
                    attack_time: i32::try_from(
                        if self.has_stepped {
                            i64::try_from(self.step_now).unwrap_or(i64::MAX)
                        } else {
                            -1
                        } - skill.attack_time_anchor,
                    )
                    .unwrap_or(i32::MAX),
                    current_attack_interval: i32::try_from(skill.current_attack_interval)
                        .unwrap_or(i32::MAX),
                    attack_count: skill.started_attack_count(),
                    perform_count: i32::try_from(skill.performed_count(self.step_now))
                        .unwrap_or(i32::MAX),
                    attack_range: self.slot_attack_range_q32(skill_ref, offset),
                    splash_range: math::space_to_q32(
                        self.skill_attacker(skill_ref)
                            .expect("skill owner identity is stable")
                            .splash_radius,
                    ),
                    attack_damage: self.slot_normal_damage(actor, skill_ref),
                    weapons: weapons
                        .iter()
                        .filter(|(held, _)| *held == slot)
                        .map(|(_, weapon)| weapon.clone())
                        .collect(),
                });
                SkillState {
                    skill_slot: u16::try_from(slot).expect("skill slot fits u16"),
                    enabled,
                }
            })
            .collect()
    }

    /// Effective attack range for `skill_ref` at group `offset`, in Q32.32 metres.
    pub(in crate::fight) fn slot_attack_range_q32(
        &self,
        skill_ref: SkillRef,
        offset: usize,
    ) -> i64 {
        let FightActorRef::Unit(id) = skill_ref.owner else {
            unreachable!("only a unit records skills")
        };
        match skill_ref.slot {
            SkillSlot::Main => {
                let main = self.main_attack_range_q32(id);
                let addend = self.slot_attack_range(skill_ref, Some(offset))
                    - self.slot_attack_range(skill_ref, Some(0));
                main.saturating_add(math::space_to_q32(addend))
            }
        }
    }

    /// Normal snapshot damage for `skill_ref` (always evaluated at ramp step 0
    /// for lasers and control beams).
    fn slot_normal_damage(&self, actor: &Actor, skill_ref: SkillRef) -> i32 {
        if let Some(damage) = self.beam_snapshot_damage(skill_ref) {
            return damage;
        }
        let damage = match skill_ref.slot {
            SkillSlot::Main => match &actor.rules.attack.path {
                // Laser snapshots always report ramp step 0 damage.
                crate::rules::AttackPath::Laser { .. } => {
                    actor.stats.laser_normal_damage(&actor.rules, 0)
                }
                _ => actor.stats.normal_damage(&actor.rules),
            },
        };
        i32::try_from(damage).unwrap_or(i32::MAX)
    }

    fn snapshot(&self) -> WorldSnapshot {
        WorldSnapshot {
            live_units: self
                .actors
                .values()
                .filter(|actor| actor.alive())
                .map(|actor| self.unit_snapshot(actor.placement.unit_id))
                .collect(),
            rebirths: Vec::new(),
            projectiles: self.projectiles.iter().map(Projectile::snapshot).collect(),
            buildings: self
                .buildings
                .iter()
                .filter(|building| building_alive(building))
                .map(|building| BuildingState {
                    skill: self.building_skill(building.building_id),
                    ..building.clone()
                })
                .collect(),
            shields: Vec::new(),
            terrains: Vec::new(),
            statistics: self.statistics.recorders.values().copied().collect(),
            formations: self.formation_states(),
        }
    }

    /// Resets attack intervals to their un-staggered composed values once no
    /// opposing living units remain.
    ///
    /// When `every_unit` is false, resets only skills still holding a lock;
    /// when `every_unit` is true (on the battle's final tick), resets every
    /// unit's skills.
    fn settle_intervals(&mut self, every_unit: bool, step: u64) {
        let alive_teams = self
            .actors
            .values()
            .filter(|actor| actor.alive())
            .map(|actor| actor.placement.team)
            .collect::<BTreeSet<_>>();
        let mut settled = self
            .actors
            .values()
            .filter(|actor| {
                actor.alive()
                    && (every_unit
                        || (actor.skills_active
                            && !self.is_travelling(actor.placement.unit_id)
                            && !actor
                                .underground
                                .as_ref()
                                .is_some_and(|underground| underground.below)))
                    && alive_teams
                        .iter()
                        .all(|&other| other == actor.placement.team)
            })
            .map(|actor| {
                (
                    FightActorRef::Unit(actor.placement.unit_id),
                    seconds_q32_to_steps(actor.stats.attack_interval_q32()),
                )
            })
            .collect::<Vec<_>>();
        if alive_teams.len() < 2 {
            settled.extend(self.constructions.active.keys().filter_map(|&id| {
                let owner = FightActorRef::Building(id);
                self.fight_actor_is_alive(owner).then(|| {
                    let interval = self.attacker(owner).unwrap().attack_interval_q32;
                    (owner, seconds_q32_to_steps(interval))
                })
            }));
        }
        let refresh = |skill: &mut Skill, interval: u64| {
            let anchor = i64::try_from(step).unwrap_or(i64::MAX)
                - i64::try_from(interval).unwrap_or(i64::MAX);
            let held = skill.lock_target.is_some();
            if every_unit || held {
                skill.current_attack_interval = interval;
                skill.attack_time_anchor = anchor;
                skill.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
                skill.next_attack_step = step;
            }
            for sibling in skill.siblings_mut() {
                if every_unit || sibling.lock_target.is_some() {
                    sibling.current_attack_interval = interval;
                    sibling.attack_time_anchor = anchor;
                    sibling.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
                    sibling.next_attack_step = step;
                }
            }
        };
        for (owner, main) in settled {
            refresh(self.skill_mut(SkillRef::main(owner)), main);
        }
    }

    /// Resets every surviving unit's interval on the fight's final tick before
    /// its snapshot is written.
    fn settle_intervals_if_finishing(&mut self) {
        if self.ready_to_finish() {
            self.settle_intervals(true, self.step_now);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn step(&mut self, step: u64) -> Result<TransitionEvents> {
        if self.core_step_finished() {
            // Once core combat finishes, pause attack clocks on active,
            // non-travelling, non-burrowed units (burrowed units holding fire
            // continue updating their main skill until final exit).
            let super_deployment = &self.super_deployment;
            for actor in self.actors.values_mut() {
                if actor.skills_active
                    && !super_deployment.is_travelling(actor.placement.unit_id)
                    && !actor
                        .underground
                        .as_ref()
                        .is_some_and(|underground| underground.below)
                {
                    actor.skills.hold_attack_clocks();
                }
            }
        }
        self.settle_intervals(false, step);
        let publish_late_building_events = self.ending.late_building_events_pending;
        self.ending.late_building_events_pending = false;
        if self.ending.terminal_drain_pending {
            self.ending.terminal_drain_pending = false;
        }
        self.has_stepped = true;
        self.step_now = step;
        let fight_was_finished = self.naturally_finished();
        let winner_was_decided = self.winner().is_some();
        let core_step_was_finished = self.core_step_finished();
        self.ending.stop_step = core_step_was_finished.then_some(step);
        self.refresh_target_query_snapshot();
        let mut events = Vec::new();
        let mut torn_down = Vec::new();
        if publish_late_building_events {
            // Emit destruction events for buildings torn down on team defeat
            // on the preceding tick.
            for building_id in std::mem::take(&mut self.ending.torn_down_buildings) {
                let position = self
                    .buildings
                    .iter()
                    .find(|building| building.building_id == building_id)
                    .map(|building| building.position)
                    .ok_or_else(|| Error::new("a torn-down building is absent"))?;
                torn_down.push(event(
                    Some(ObjectRef::new(ObjectKind::Building, building_id)),
                    None,
                    None,
                    None,
                    EventPayload::BuildingDestroyed {
                        position,
                        reason: mechcore_mcfr::BuildingDestroyedReason::TeamDefeated,
                    },
                ));
            }
        }
        // Step registered timers before any combat module in registration order.
        self.update_timers(step, &mut events)?;
        self.refresh_opponent_actor_lists();
        // Capture tick-start target-quadtree snapshots for prepared searches.
        let target_search_order = self.target_search_order();
        self.prepared_team_change_epoch = self.team_change_epoch;
        self.prepared_target_quadtrees
            .retain(|team, _| self.target_quadtrees.contains_key(team));
        for (&team, tree) in &self.target_quadtrees {
            self.prepared_target_quadtrees
                .entry(team)
                .and_modify(|prepared| prepared.copy_for_query_from(tree))
                .or_insert_with(|| {
                    let mut prepared = TargetActorQuadtree::with_max_depth(tree.max_depth());
                    prepared.copy_for_query_from(tree);
                    prepared
                });
        }
        // Pre-core subsystems in deterministic tick order:
        self.step_pre_step_behaviors()?;
        // Future hooks: periodic buff sources, commander powers, mines.
        self.update_translations(step, &mut events)?;
        // Future hook: carried shield recovery.
        self.update_squad_links()?;
        // Future hook: ground terrains.
        #[cfg(feature = "parallel")]
        self.precompute_prepared_searches(&target_search_order);
        // Count every side that deployed units even if every unit was converted,
        // so its towers tear down when wiped out.
        let team_ids = self
            .actors
            .values()
            .flat_map(|actor| [actor.placement.team, actor.original_team])
            .collect::<BTreeSet<_>>();
        let mut team_alive_counts = BTreeMap::new();
        let mut inactive_skill_managers = BTreeSet::new();
        for team_id in team_ids {
            team_alive_counts.insert(
                team_id,
                self.actors
                    .values()
                    .filter(|actor| actor.placement.team == team_id && actor.alive())
                    .count(),
            );
            let actor_ids = self
                .units_in_update_order()
                .into_iter()
                .filter(|actor_id| self.actors[actor_id].placement.team == team_id)
                .collect::<Vec<_>>();
            for actor_id in actor_ids {
                if self.is_travelling(actor_id) {
                    // A travelling unit updates no skill or motion until arrival.
                    self.actors
                        .get_mut(&actor_id)
                        .expect("actor identity is stable")
                        .skills
                        .hold_attack_clocks();
                    continue;
                }
                self.actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable")
                    .searched_attack = true;
                if !self.actors[&actor_id].skills_active {
                    inactive_skill_managers.insert(actor_id);
                }
                let buffs_due = self.step_actor_before_buffs(
                    actor_id,
                    step,
                    &target_search_order,
                    &mut events,
                )?;
                self.step_post_move_behaviors(actor_id)?;
                self.step_actor_rvo_position(actor_id);
                if buffs_due {
                    self.step_actor_buffs(actor_id, &mut events)?;
                }
            }
            // Step armed structures and structure buffs in ascending building ID order.
            let building_ids = self
                .buildings
                .iter()
                .filter(|building| {
                    building.team_id == team_id
                        && (self
                            .constructions
                            .active
                            .contains_key(&building.building_id)
                            || self
                                .buffs
                                .building_buffs
                                .contains_key(&building.building_id))
                })
                .map(|building| building.building_id)
                .collect::<BTreeSet<_>>();
            for building_id in building_ids {
                if self.constructions.active.contains_key(&building_id) {
                    self.step_construction(building_id, step, &target_search_order, &mut events)?;
                }
                if self.ending.stop_step.is_none() {
                    self.update_construction_buffs(building_id, &mut events)?;
                }
            }
        }
        let naturally_finished_before_projectiles = self.naturally_finished();
        self.step_projectiles(&mut events)?;
        // Post-projectile arrivals and deferred lifecycle hooks:
        // Future hook: interceptors before arrival, then post-deployment
        // behaviors, support-unit production, death explosions/summons, rebirths.
        self.step_super_deployment()?;
        self.finish_crystal_deaths();
        // Run per-actor death cleanup in shared death order (including towers).
        let mut dead_index = 0;
        while dead_index < self.dead_actors.len() {
            let dead_actor = self.dead_actors[dead_index];
            dead_index += 1;
            if let Some(team) = self.fight_actor(dead_actor).map(|actor| actor.team) {
                for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
                    if let Some(tree) = trees.get_mut(&team) {
                        tree.remove(dead_actor);
                    }
                }
            }
            match dead_actor {
                FightActorRef::Building(building_id) => {
                    self.lose_tower(building_id)?;
                }
                FightActorRef::Unit(unit_id) => {
                    let actor = &self.actors[&unit_id];
                    for event in events.iter_mut().chain(self.fallen_buildings.iter_mut()) {
                        if event.subject == Some(actor.object_ref())
                            && let EventPayload::UnitDied { position, .. } = &mut event.payload
                        {
                            *position = actor.recorded_position();
                        }
                    }
                    self.drop_buffs_of_the_dead(unit_id)?;
                    if self.actors[&unit_id].motion.state == MotionState::Transitioning {
                        self.exit_transition(unit_id);
                    }
                    self.actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable")
                        .exit_fight_on_death();
                    self.on_damage_rules_unit_dead(unit_id);
                    self.on_squad_link_unit_dead(unit_id)?;
                    self.on_behaviors_unit_dead(unit_id)?;
                    self.super_deployment_on_dead(unit_id);
                    // Stop control beams owned by the dead unit so targets
                    // release their translation entries on this tick.
                    self.sync_beam(unit_id);
                }
            }
        }
        self.dead_actors.clear();
        for unit_id in std::mem::take(&mut self.turned_fallen) {
            self.turned_unit_died(unit_id);
        }
        // Post-death subsystems: neutral crystal collisions.
        // Future hooks: hit history expiry, reactive defenses, terrain clear, late healing.
        self.step_building_collisions();
        // Tear down the defeated team's towers when its last standing unit dies
        // or converts this tick (skipped during pure projectile drain).
        let unit_died_this_tick = events
            .iter()
            .any(|event| matches!(&event.payload, EventPayload::UnitDied { .. }));
        let projectile_finished_fight = !naturally_finished_before_projectiles
            && core_step_was_finished
            && !unit_died_this_tick
            && self.naturally_finished();
        // Mutual elimination with no remaining projectiles tears down both sides' towers.
        let wiped_out = [0_u32, 1]
            .into_iter()
            .all(|team| team_alive_counts.get(&team).is_none_or(|alive| *alive == 0))
            && !team_alive_counts.is_empty()
            && self.projectiles.is_empty();
        let towers_fall = !fight_was_finished
            && !winner_was_decided
            && !projectile_finished_fight
            && (self.winner().is_some() || wiped_out);
        let mut queued_late_building_events = false;
        for building in self.buildings.iter_mut().filter(|building| {
            towers_fall
                && building_alive(building)
                && team_alive_counts
                    .get(&building.team_id)
                    .is_some_and(|alive_count| *alive_count == 0)
        }) {
            building.life.current = 0;
            building.targetable = false;
            queued_late_building_events = true;
            self.ending.torn_down_buildings.push(building.building_id);
        }
        // Order torn-down buildings per team: towers first (`None`), then
        // deployed structures in `active_actors` spatial order.
        let order = |building_id: u64| {
            self.active_actors
                .iter()
                .position(|&actor| actor == FightActorRef::Building(building_id))
        };
        let mut falling = std::mem::take(&mut self.ending.torn_down_buildings);
        falling.sort_by_key(|&building_id| {
            let team = self
                .buildings
                .iter()
                .find(|building| building.building_id == building_id)
                .map_or(0, |building| building.team_id);
            (team, order(building_id))
        });
        self.ending.torn_down_buildings = falling;
        if queued_late_building_events {
            self.ending.terminal_drain_pending = true;
            self.ending.late_building_events_pending = true;
        }
        let ready_to_finish = self.ready_to_finish();
        let stop_fight = ready_to_finish || core_step_was_finished;
        if stop_fight {
            let super_deployment = &self.super_deployment;
            for actor in self.actors.values_mut() {
                // While draining, skip travelling units and units whose skills
                // were inactive at tick start; final exit cleans up all units.
                if !ready_to_finish
                    && (super_deployment.is_travelling(actor.placement.unit_id)
                        || inactive_skill_managers.contains(&actor.placement.unit_id))
                {
                    continue;
                }
                let entered_idle = actor.motion.state != MotionState::Idle;
                // Burrowed units holding fire keep updating their main skill
                // and lock until final exit.
                let holding_fire = !ready_to_finish
                    && actor
                        .underground
                        .as_ref()
                        .is_some_and(|underground| underground.below);
                if ready_to_finish {
                    actor.exit_fight();
                    if let Some(group) = &mut actor.skills.main.group {
                        group.mech_lock = None;
                    }
                } else if !holding_fire && entered_idle {
                    actor.lose_target_motion(entered_idle);
                }
                actor.skills.main.clear_slots_cooling_before(
                    (!ready_to_finish).then_some(step),
                    core_step_was_finished,
                );
                if !holding_fire {
                    let skill = &mut actor.skills.main;
                    skill.drop_lock();
                    if ready_to_finish || !matches!(skill.state, skill::SkillState::Idle { .. }) {
                        skill.attack_target_left = None;
                    }
                    let cooling_before = skill
                        .cooling()
                        .is_some_and(|(started, _)| core_step_was_finished || started < step);
                    if ready_to_finish || !cooling_before {
                        skill.set_cooling(None);
                        skill.set_phase(FightSkillPhase::Idle);
                    }
                }
            }
            for construction in self.constructions.active.values_mut() {
                construction.skills.main.drop_lock();
                construction.skills.main.set_phase(FightSkillPhase::Idle);
            }
        }
        if !ready_to_finish {
            self.step_rvo();
        }
        // Order tick events so unit deaths and building destructions follow
        // non-death events (torn-down buildings from the prior tick first,
        // then combat deaths, then projectile-caused building destructions),
        // each wrapped with its associated buff events.
        let (rest, ends): (Vec<_>, Vec<_>) =
            std::mem::take(&mut events).into_iter().partition(|event| {
                !matches!(
                    &event.payload,
                    EventPayload::UnitDied { .. } | EventPayload::BuildingDestroyed { .. }
                )
            });
        events.extend(rest);
        if publish_late_building_events {
            for end in torn_down {
                let (precedes, follows) = self.around_an_end(&end);
                events.extend(precedes);
                events.push(end);
                events.extend(follows);
            }
        }
        for end in ends {
            let (precedes, follows) = self.around_an_end(&end);
            events.extend(precedes);
            events.push(end);
            events.extend(follows);
        }
        for fallen in std::mem::take(&mut self.fallen_buildings) {
            let (precedes, follows) = self.around_an_end(&fallen);
            events.extend(precedes);
            events.push(fallen);
            events.extend(follows);
        }
        self.buffs.dropped.clear();
        // Run battle-end teardown after all tick death callbacks have emitted.
        if self.ready_to_finish() {
            self.on_behaviors_fight_ending()?;
            self.clear_buffs_as_the_fight_ends(&mut events)?;
            self.score_the_fight()?;
        }
        if !self.buffs.tower_events.is_empty() {
            return Err(Error::new(
                "a tower's loss wrote its buff on a tick that records no building_destroyed for it",
            ));
        }
        // Remove dead units (except converted units returned on death) from
        // spatial quadtrees so subsequent splits match live membership.
        let dead = self
            .actors
            .iter()
            .filter(|(actor_id, actor)| !actor.alive() && !self.returned_dead.contains(actor_id))
            .map(|(&actor_id, actor)| (actor.placement.team, actor_id))
            .collect::<Vec<_>>();
        for (team, actor_id) in dead {
            if let Some(tree) = self.target_quadtrees.get_mut(&team) {
                tree.remove(FightActorRef::Unit(actor_id));
            }
            if let Some(tree) = self.mech_quadtrees.get_mut(&team) {
                tree.remove(FightActorRef::Unit(actor_id));
            }
        }
        // Remove destroyed buildings from spatial quadtrees as well.
        let fallen = self
            .buildings
            .iter()
            .filter(|building| !building_alive(building))
            .map(|building| (building.team_id, building.building_id))
            .collect::<Vec<_>>();
        for (team, building_id) in fallen {
            if let Some(tree) = self.target_quadtrees.get_mut(&team) {
                tree.remove(FightActorRef::Building(building_id));
            }
        }
        // Update live-snapshot team attribution; dead owners retain their last
        // observed team for projectile events even if death returned them to
        // their original team.
        for actor in self.actors.values_mut().filter(|actor| actor.alive()) {
            actor.last_snapshot_team = actor.placement.team;
        }
        for event in &mut events {
            if matches!(
                event.payload,
                EventPayload::ProjectileReleased { .. } | EventPayload::ProjectileRemoved { .. }
            ) && let Some(source) = event
                .source
                .filter(|source| source.kind == ObjectKind::Unit)
                && let Some(actor) = self.actors.get(&source.id)
            {
                event.source_team_id = Some(actor.last_snapshot_team);
            }
        }
        Ok(TransitionEvents { events })
    }

    /// Collects events that precede and follow a unit death or tower fall:
    /// a dead unit's cleared buffs follow its death, and a fallen tower's
    /// debuff applications follow its destruction.
    fn around_an_end(&mut self, end: &Event) -> (Vec<Event>, Vec<Event>) {
        match (end.subject, &end.payload) {
            (Some(subject), EventPayload::UnitDied { .. }) if subject.kind == ObjectKind::Unit => {
                (Vec::new(), self.buffs_cleared_by_death(subject.id))
            }
            (Some(subject), EventPayload::BuildingDestroyed { .. })
                if subject.kind == ObjectKind::Building =>
            {
                (
                    self.construction_buffs_cleared(subject.id),
                    self.buffs
                        .tower_events
                        .remove(&subject.id)
                        .unwrap_or_default(),
                )
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    #[inline]
    fn fight_actor(&self, reference: FightActorRef) -> Option<FightActorView> {
        match reference {
            FightActorRef::Unit(id) => {
                let actor = self.actors.get(&id)?;
                Some(FightActorView {
                    team: actor.placement.team,
                    x_q32: actor.x_q32,
                    z_q32: actor.z_q32,
                    query_x_q32: actor.target_query_x_q32,
                    query_z_q32: actor.target_query_z_q32,
                    radius: actor.rules.collision_radius(),
                    life: actor.life,
                    alive: actor.alive(),
                    query_alive: actor.target_query_alive,
                    query_visible: actor.target_query_visibility == Visibility::Normal,
                    query_visibility: actor.target_query_visibility,
                    targetable: actor.alive(),
                    query_targetable: actor.target_query_alive,
                    visible: actor.visibility == Visibility::Normal,
                    visibility: actor.visibility,
                    query_domain: actor.target_query_domain,
                    domain: actor.domain,
                })
            }
            FightActorRef::Building(id) => {
                let building = self
                    .buildings
                    .iter()
                    .find(|building| building.building_id == id)?;
                let x_q32 = building.position.x;
                let z_q32 = building.position.z;
                let query_alive = self.buildings_query_alive.contains(&id);
                Some(FightActorView {
                    team: building.team_id,
                    x_q32,
                    z_q32,
                    query_x_q32: x_q32,
                    query_z_q32: z_q32,
                    radius: building_radius(building),
                    life: i64::from(building.life.current),
                    alive: building_alive(building),
                    query_alive,
                    query_visible: true,
                    query_visibility: Visibility::Normal,
                    visible: true,
                    visibility: Visibility::Normal,
                    targetable: building.targetable && building.available,
                    query_targetable: query_alive && building.available,
                    domain: UnitDomain::Ground,
                    query_domain: UnitDomain::Ground,
                })
            }
        }
    }

    #[inline]
    fn fight_actor_is_alive(&self, reference: FightActorRef) -> bool {
        self.fight_actor(reference)
            .is_some_and(|target| target.alive && target.targetable)
    }

    /// Returns whether `team` still has at least one living unit.
    fn standing(&self, team: u32) -> bool {
        self.actors
            .values()
            .any(|actor| actor.placement.team == team && actor.alive())
    }

    fn winner(&self) -> Option<u32> {
        let (blue, red) = (self.standing(0), self.standing(1));
        match (blue, red) {
            (true, false) => Some(0),
            (false, true) => Some(1),
            _ => None,
        }
    }

    /// Returns whether at most one team has any living units.
    fn core_step_finished(&self) -> bool {
        let mut teams = self
            .actors
            .values()
            .filter(|actor| actor.alive())
            .map(|actor| actor.placement.team);
        teams
            .next()
            .is_none_or(|first| teams.rev().all(|team| team == first))
    }

    fn naturally_finished(&self) -> bool {
        self.projectiles.is_empty() && self.core_step_finished()
    }

    /// Runs end-of-tick finalization before snapshot serialization: settles
    /// intervals, prunes formation experience to integers, and computes final
    /// scores when ready to finish.
    fn close_tick(&mut self) -> Result<()> {
        if self.ready_to_finish() {
            self.end_super_deployment();
        }
        self.settle_intervals_if_finishing();
        if self.ready_to_finish() {
            self.prune_experience();
            self.score_the_fight()?;
        }
        Ok(())
    }

    /// Computes final reactor-damage scores once per team (blue then red).
    fn score_the_fight(&mut self) -> Result<()> {
        if self.ending.scored {
            return Ok(());
        }
        for team in [0, 1] {
            self.ending.scores[team as usize] = i32::try_from(self.team_score(team)?)
                .map_err(|_| Error::new("a side's score exceeds i32"))?;
        }
        self.ending.scored = true;
        Ok(())
    }

    /// Forces immediate battle termination on timeout without advancing any
    /// further projectile or logic tick.
    fn stop_fight(&mut self) -> Result<()> {
        self.projectiles.clear();
        let mut ignored = Vec::new();
        self.on_behaviors_fight_ending()?;
        self.clear_buffs_as_the_fight_ends(&mut ignored)?;
        self.prune_experience();
        self.score_the_fight()
    }

    /// Surviving contraption deployment indices retained at battle end.
    /// Future hook: mines, shields, and interceptors return surviving indices here.
    fn retained_contraptions(_team: u32) -> Vec<i32> {
        Vec::new()
    }

    fn settlement(&self) -> Result<mechcore_mcfr::Settlement> {
        if !self.ending.scored {
            return Err(Error::new("fight has not settled"));
        }
        Ok(mechcore_mcfr::Settlement {
            formations: self.formation_states(),
            teams: self
                .ending
                .scores
                .iter()
                .enumerate()
                .map(|(team, score)| mechcore_mcfr::TeamSettlement {
                    retained_contraptions: Self::retained_contraptions(
                        u32::try_from(team).expect("a fight has two teams"),
                    ),
                    score: *score,
                    team_id: u32::try_from(team).expect("a fight has two teams"),
                })
                .collect(),
        })
    }

    /// Computes total surviving reactor-damage score for `team`.
    fn team_score(&self, team: u32) -> Result<i64> {
        let mut total = 0;
        for actor in self
            .actors
            .values()
            .filter(|actor| actor.placement.team == team && actor.alive())
        {
            total += self
                .document
                .reactor_damage_score(mechcore_document::reactor_damage::Survivor {
                    unit_type: actor.rules.unit_type_id,
                    level: i32::try_from(actor.placement.level).ok(),
                    support: false,
                    reborn: false,
                    team_changed: actor.placement.team != actor.original_team,
                })
                .map_err(Error::new)?;
        }
        Ok(total)
    }

    fn ready_to_finish(&self) -> bool {
        self.naturally_finished()
            && !self.ending.terminal_drain_pending
            && self.dead_actors.is_empty()
            && self.building_collisions.pending.is_empty()
    }
}

fn team_name(team: u32) -> &'static str {
    if team == 0 { "blue" } else { "red" }
}

fn event(
    subject: Option<ObjectRef>,
    source: Option<ObjectRef>,
    source_team_id: Option<u32>,
    target: Option<ObjectRef>,
    payload: EventPayload,
) -> Event {
    Event {
        subject,
        source,
        source_team_id,
        target,
        payload,
    }
}

fn point(x: i64, z: i64) -> QVec3 {
    QVec3 {
        x: space_to_q32(x),
        y: 0,
        z: space_to_q32(z),
    }
}

const fn building_alive(building: &BuildingState) -> bool {
    building.life.current > 0
}

fn building_radius(building: &BuildingState) -> i64 {
    q32_to_space_rounded(building.bounds_width / 2)
}

fn building_x(building: &BuildingState) -> i64 {
    q32_to_space_rounded(building.position.x)
}

fn building_z(building: &BuildingState) -> i64 {
    q32_to_space_rounded(building.position.z)
}

const fn unit_height(domain: UnitDomain) -> i64 {
    match domain {
        UnitDomain::Ground => 0,
        UnitDomain::Air => AIR_UNIT_HEIGHT,
    }
}

/// Standing building IDs.
pub(in crate::fight) fn standing_buildings(buildings: &[BuildingState]) -> BTreeSet<u64> {
    buildings
        .iter()
        .filter(|building| building_alive(building))
        .map(|building| building.building_id)
        .collect()
}

/// Maps internal skill state to the MCFR [`SkillMachineState`] (reporting
/// `Idle` on the final step of cooling).
fn recorded_machine_state(
    state: &skill::SkillState,
    step: u64,
    cooling_steps: u64,
) -> SkillMachineState {
    match state {
        skill::SkillState::Cooling { started, .. }
            if step >= started.saturating_add(cooling_steps) =>
        {
            SkillMachineState::Idle
        }
        skill::SkillState::Idle { .. } => SkillMachineState::Idle,
        skill::SkillState::Prepare { .. } => SkillMachineState::Prepare,
        skill::SkillState::Attack(_) => SkillMachineState::Attack,
        skill::SkillState::Cooling { .. } => SkillMachineState::Cooling,
        skill::SkillState::Reloading { .. } => SkillMachineState::Reloading,
    }
}

/// Maps internal skill attack state to the MCFR [`AttackPhase`] (windup before
/// impact, active release/burst/sweep, or post-attack backswing).
fn recorded_attack_phase(skill: &Skill, step: u64) -> Option<AttackPhase> {
    match skill.state {
        skill::SkillState::Attack(skill::Blow::Before(pending)) => {
            Some(if step.saturating_add(1) >= pending.step {
                AttackPhase::Attacking
            } else {
                AttackPhase::Before
            })
        }
        skill::SkillState::Attack(skill::Blow::After { finish_step }) => {
            (step < finish_step).then_some(AttackPhase::After)
        }
        skill::SkillState::Attack(skill::Blow::Waiting) => match &skill.performer {
            skill::Performer::Projectile { .. } if !skill.performer.done() => {
                Some(AttackPhase::Attacking)
            }
            skill::Performer::Sweep(sweep) if !sweep.over() => Some(AttackPhase::Attacking),
            _ => None,
        },
        _ => None,
    }
}
