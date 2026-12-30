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

use mechcore_frame::{
    AbortReason, AttackPhase, BuildingState, ControlState, DamageStatistics, Domain,
    DurableContext, EnabledSkill, Event, EventPayload, FormationState, FrameHeader, FrameSink,
    GaugeI32, IdentityAllocator, LiveUnitState, MotionState, ObjectKind, ObjectRef,
    PersonalShieldState, Producer, ProjectileState, QPlanar, QPose, QVec3, Rational, RecorderKind,
    SkillMachineState, SkillState, TickFrame, TransitionEvents, Visibility, WeaponState,
    WorldSnapshot,
};

use serde::Serialize;

#[cfg(all(test, feature = "mechabellum-tests"))]
use crate::rules::SimulationConfig;
use crate::{
    Error, Result,
    layout::{CompiledLayout, Placement},
    rules::{
        AttackConfig, AttackPath, AttackTargets, MapCrystalConfig, MapsConfig, RvoSize,
        SPACE_UNITS_PER_METER_SCALE as SPACE_UNITS_PER_METER, TowersConfig, UnitConfig,
        UnitConfigs, UnitDomain, WeaponArc, WeaponLayout, WeaponMount,
    },
};

mod combat;
mod kernel;
#[cfg(test)]
mod maps_tests;
mod runtime;
mod step;
#[cfg(test)]
mod structures_tests;
mod systems;
#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests;
mod world;

use combat::{attacker, control, damage, damage_rules, projectile, skill};
use kernel::{
    crystal_collide, crystal_damage, deploy, line_range, math, motion, movement_ability,
    path_finding, rvo, search, timers,
};
pub(crate) use runtime::observe;
use runtime::{experience, statistics};
use systems::{behavior, buff, rebirth, spawner, squad_link};
use world::{arrival, construction, interceptor, missile, power, shield, terrain, tower};

#[cfg(all(test, feature = "mechabellum-tests"))]
use attacker::Facing;
use buff::RunningBuff;
use damage::*;
use deploy::*;
pub(crate) use experience::ExperienceTable;
pub(crate) use math::*;
use mechcore_document::random::GrRandom;
use mechcore_modpack::fixed::{C0_1_RAW, LOGIC_DELTA_RAW as NATIVE_LOGIC_DELTA_Q32, Q32_ONE};
use motion::*;
use projectile::*;
pub(crate) use runtime::run::*;
pub use runtime::run::{
    Phases, SimulationProfile, SlowestStep, StreamSimulationResult, TeamResult,
};
#[cfg(all(test, feature = "mechabellum-tests"))]
use runtime::snapshot::recorded_machine_state;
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
    /// Per-domain target-search distance score offsets `[ground, air]` captured at tick start.
    target_query_score_offsets: [i64; 2],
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
    /// Whether skill updates are active (paused during movement-ability transitions).
    skills_active: bool,
    /// Per-unit mutable runtime state for a special movement ability, if present.
    movement_ability: Option<movement_ability::MovementAbilityState>,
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
    next_unit: u64,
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

pub(crate) struct Simulation {
    manifest: mechcore_frame::Identities,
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
    building_collisions: crystal_collide::BuildingCollisions,
    /// Deferred buff removal and tower-debuff events.
    buffs: buff::BuffState,
    /// Map towers and tower-destruction debuff configuration.
    towers: tower::TowerSystem,
    /// Deployed fortification structures (walls and armed turrets).
    constructions: construction::ConstructionSystem,
    /// Armed sentry missile contraptions across both sides.
    missiles: missile::MissileSystem,
    /// Anti-missile interception system (contraption buildings + unit techs).
    interceptors: interceptor::InterceptorSystem,
    /// Runtime entity ID allocators.
    ids: Identities,
    /// Battle termination and settlement state.
    ending: Ending,
    /// Side-table tracking flank/ambush travelling units.
    super_deployment: arrival::SuperDeploymentSystem,
    /// Sparse side-table of non-default per-unit target selection priority
    /// policies `(priority, emp_affected)`.
    target_priorities: BTreeMap<u64, (mechcore_modpack::pack_rules::TargetPriority, bool)>,
    /// Sparse side-table of active per-unit sweep corridor overrides
    /// `(all_active, non_emp_fallback)`.
    sweep_overrides: BTreeMap<
        u64,
        (
            crate::modifier::SweepOverrideSpec,
            Option<crate::modifier::SweepOverrideSpec>,
        ),
    >,
    /// Sparse side-table running declarative L3 combat behavior state machines.
    behaviors: behavior::BehaviorSystem,
    /// Side-table running declarative reactive damage-pipeline rules.
    damage_rules: damage_rules::DamageRuleSystem,
    /// Side-table managing proximity squad-link groups and overlays.
    squad_links: squad_link::SquadLinkSystem,
    /// Side-table managing battlefield contraption, carried, temporary, and personal shields.
    shields: shield::ShieldSystem,
    /// Side-table managing released battlefield tactics (`battle_skills`).
    tactics: power::PowerSystem,
    /// Side-table managing circular buff-zone battlefield terrains.
    terrains: terrain::TerrainSystem,
    /// Side-table managing production lines, surfacing summons, death summons,
    /// and support-power arrivals.
    spawner: spawner::SpawnerSystem,
    /// Side-table managing delayed unit rebirth and follow-ally pilots.
    rebirth: rebirth::RebirthSystem,
    /// Sparse side-table of compiled runtime extra skills per unit (1-to-1 with
    /// `actor.skills.extras`).
    extra_skills: BTreeMap<u64, Vec<skill::ExtraSkillRuntime>>,
    /// Active expanding (diffusing) splash damage waves in start order.
    diffusions: Vec<combat::diffusion::Diffusion>,
    /// Optional single-tick authoritative annotations collected only when streaming
    /// into an [`mechcore_frame::AnnotatedFrameSink`]; `None` on hot plain-frame paths.
    pub(in crate::fight) tick_annotations: Option<mechcore_frame::TickAnnotations>,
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
        let explicit_slots = if layout.slot_teams.len() == 2 {
            let blue_slot = layout
                .slot_teams
                .iter()
                .find_map(|(slot, &team)| (team == 0).then(|| slot.clone()));
            let red_slot = layout
                .slot_teams
                .iter()
                .find_map(|(slot, &team)| (team == 1).then(|| slot.clone()));
            blue_slot.zip(red_slot).map(|(b, r)| [b, r])
        } else {
            None
        };
        let map_1v1 = if layout.map.is_empty() {
            document.resolve_1v1_map(Some(layout.map_id))
        } else {
            document.resolve_1v1_map_by_slug(&layout.map, explicit_slots.as_ref())
        }
        .map_err(Error::new)?;
        let map_slug = if layout.map.is_empty() {
            map_1v1.map_slug.as_str()
        } else {
            layout.map.as_str()
        };
        let slot_teams = if layout.slot_teams.is_empty() {
            map_1v1.slot_teams()
        } else {
            layout.slot_teams.clone()
        };
        let map_towers = maps.towers_for_slots(map_slug, &slot_teams)?;
        let sim_map = maps.map(map_slug)?;
        let (mut actors, record_positions, unit_traits) =
            initialize_actors_with_record_positions(layout, configs, &map_1v1, seed)?;
        let mut extra_skills = BTreeMap::new();
        let mut deferred_extra_slots: BTreeMap<
            u64,
            (Vec<crate::rules::ExtraSkillConfig>, [i64; 2]),
        > = BTreeMap::new();
        if !layout.extra_skills.is_empty() {
            let unit_ids: Vec<u64> = actors.keys().copied().collect();
            for unit_id in unit_ids {
                let key = {
                    let actor = &actors[&unit_id];
                    (actor.placement.team, actor.placement.formation_index)
                };
                let Some(configs) = layout.extra_skills.get(&key) else {
                    continue;
                };
                if configs.is_empty() {
                    continue;
                }
                let air_toggles = unit_traits
                    .get(&unit_id)
                    .map_or([0, 0], |t| t.extra_air_toggles);
                let travelling = actors[&unit_id].placement.travelling;
                let (immediate, deferred): (Vec<_>, Vec<_>) = if travelling {
                    configs
                        .iter()
                        .cloned()
                        .partition(|cfg| !cfg.deferred_on_travel)
                } else {
                    (configs.clone(), Vec::new())
                };
                if !deferred.is_empty() {
                    deferred_extra_slots.insert(unit_id, (deferred, air_toggles));
                }
                let actor = actors.get_mut(&unit_id).expect("actor exists");
                let runtime_extras = build_actor_extra_skills(actor, &immediate, air_toggles);
                if !runtime_extras.is_empty() {
                    extra_skills.insert(unit_id, runtime_extras);
                }
            }
        }
        let mut target_priorities = BTreeMap::new();
        let mut sweep_overrides = BTreeMap::new();
        let mut rvo_team_groups = BTreeMap::new();
        for (&unit_id, traits) in &unit_traits {
            if let Some(priority) = traits.target_priority {
                target_priorities.insert(unit_id, (priority, traits.target_priority_emp_affected));
            }
            if let Some(sweep) = traits.sweep_override {
                sweep_overrides.insert(unit_id, (sweep, traits.non_emp_sweep_override));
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
        let behaviors = behavior::BehaviorSystem::enter(
            &actors,
            &layout.behaviors,
            &layout.domain_corrections,
        )?;
        let mut super_deployment = arrival::SuperDeploymentSystem::enter(
            &mut actors,
            &layout.travel_time_rates,
            catalog.config.super_deployment,
        )?;
        super_deployment.deferred_extra_slots = deferred_extra_slots;
        let damage_rules = damage_rules::DamageRuleSystem::enter(&actors, &layout.damage_rules);
        let squad_links = squad_link::SquadLinkSystem::enter(&actors, &layout.squad_links);
        let shields = shield::ShieldSystem::enter(
            &actors,
            &layout.shield_contraptions,
            &layout.standing_shields,
            &layout.personal_shields,
            &layout.carried_shields,
        )?;
        let buffs = buff::BuffState::enter(
            &actors,
            &layout.buff_triggers,
            &layout.buff_immunities,
            &layout.emp_tech_sources,
        );
        let spawner = spawner::SpawnerSystem::enter(&actors, layout);
        let rebirth = rebirth::RebirthSystem::enter(&actors, layout);
        let next_unit = u64::try_from(actors.len()).unwrap_or(0).saturating_add(1);
        let InitialBuildings {
            states: buildings,
            unsearchable,
            colliders,
            interceptor_colliders,
            passable_constructions,
            tower_losses,
            tower_buffed_constructions,
            construction_blocks,
            construction_groups,
            building_exp,
        } = initialize_buildings(
            &map_towers,
            towers,
            &layout.structures,
            &layout.interceptors,
            &layout.structure_levels,
        )?;
        let active_constructions =
            construction::initialize_constructions(&buildings, &layout.structures)?;
        let missiles = missile::MissileSystem::enter(&layout.missiles);
        let interceptors = interceptor::InterceptorSystem::enter(
            &buildings,
            &layout.interceptors,
            &actors,
            &layout.unit_interceptors,
        )?;
        let active_actors = deploy::prepare_actors(&actors, &buildings, &interceptor_colliders);
        let initial_rvo_units = active_actors
            .iter()
            .filter_map(|actor| match *actor {
                FightActorRef::Unit(id) => Some(id),
                FightActorRef::Building(_) => None,
            })
            .collect();
        let grounds = formation_grounds(layout, configs)?;
        let map_crystals = map_crystals(&sim_map.crystals, &grounds);
        let building_collisions = crystal_collide::BuildingCollisions::new(&map_crystals);
        let target_quadtrees = initialize_target_quadtrees(&actors, &buildings, &active_actors);
        let mech_quadtrees = initialize_mech_quadtrees(&actors, &active_actors);
        let buildings_query_alive = standing_buildings(&buildings);
        let mut simulation = Self {
            actors,
            manifest: mechcore_frame::Identities::default(),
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
                next_unit,
            },
            ending: Ending::default(),
            super_deployment,
            target_priorities,
            sweep_overrides,
            behaviors,
            damage_rules,
            squad_links,
            shields,
            tactics: power::PowerSystem::default(),
            terrains: terrain::TerrainSystem::new(catalog.config.ground_fire),
            spawner,
            rebirth,
            extra_skills,
            diffusions: Vec::new(),
            tick_annotations: None,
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
                interceptor_colliders,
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
            missiles,
            interceptors,
            buffs,
            statistics: statistics::StatisticsSystem::default(),
            exp: experience::ExpSystem::new(experience, building_exp),
            document,
            team_change_epoch: 0,
            search_scratch: SearchScratch::default(),
            prepared_search_cache: PreparedSearchCache::default(),
        };
        simulation.seed_identities(layout);
        simulation.start_early_behaviors()?;
        simulation.seed_statistics(&construction_groups);
        simulation.seed_experience()?;
        simulation.start_side_streams(layout.round);
        simulation.start_powers(layout)?;
        simulation.start_standing_oils(layout)?;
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
        self.finalize_initial_shields()?;
        self.start_post_presearch_behaviors()?;
        self.initialize_travelling_life();
        self.sort_interceptors_at_battle_start();
        self.sort_periodic_buff_sources();
        self.snapshot_search_ranges(false);
        Ok(())
    }

    /// Returns the currently active target-priority policy for `unit_id`,
    /// suppressing EMP-affected technology priorities while tech-disabled.
    pub(in crate::fight) fn effective_target_priority(
        &self,
        unit_id: u64,
    ) -> Option<mechcore_modpack::pack_rules::TargetPriority> {
        if self.target_priorities.is_empty() {
            return None;
        }
        let &(priority, emp_affected) = self.target_priorities.get(&unit_id)?;
        if emp_affected && self.is_tech_disabled(unit_id) {
            None
        } else {
            Some(priority)
        }
    }

    /// Returns the currently active sweep override for `unit_id`, falling back
    /// to non-EMP overrides while tech-disabled.
    pub(in crate::fight) fn effective_sweep_override(
        &self,
        unit_id: u64,
    ) -> Option<&crate::modifier::SweepOverrideSpec> {
        if self.sweep_overrides.is_empty() {
            return None;
        }
        let (all, non_emp) = self.sweep_overrides.get(&unit_id)?;
        if self.is_tech_disabled(unit_id) {
            non_emp.as_ref()
        } else {
            Some(all)
        }
    }

    /// Returns whether `target` is a non-tower deployed battlefield building
    /// (fortification structure or interceptor contraption).
    pub(in crate::fight) fn is_deployed_building(&self, target: FightActorRef) -> bool {
        self.is_construction(target)
            || matches!(
                target,
                FightActorRef::Building(id) if self.interceptors.is_interceptor_building(id)
            )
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

/// Attaches compiled extra and `join_group` skill slots to `actor` and returns
/// its runtime extra-skill metadata entries (shared by initial deployment and
/// mid-battle summons).
#[allow(clippy::too_many_lines)]
pub(in crate::fight) fn build_actor_extra_skills(
    actor: &mut Actor,
    configs: &[crate::rules::ExtraSkillConfig],
    air_toggles: [i64; 2],
) -> Vec<skill::ExtraSkillRuntime> {
    if configs.is_empty() {
        return Vec::new();
    }
    let init_rot = mdeg_to_degrees_q32(actor.placement.rotation);
    let mut joined_slots: Vec<skill::JoinedSlot> = Vec::new();
    let main_per_skill = actor.rules.attack.weapons.weapons_per_member();
    let own_main_members = actor.rules.attack.weapons.indices.len() / main_per_skill;
    let mut runtime_extras: Vec<skill::ExtraSkillRuntime> = Vec::new();
    for cfg in configs {
        match &cfg.kind {
            crate::rules::CompiledSlotKind::JoinMainGroup {
                indices,
                overrides,
                group,
                skill_effects,
            } => {
                debug_assert_eq!(
                    indices.len() % main_per_skill,
                    0,
                    "join_group weapon count must be a multiple of main per_skill"
                );
                let added_members = indices.len() / main_per_skill;
                actor.rules.attack.weapons.indices.extend(indices);
                if let Some(policy) = *group {
                    actor.rules.attack.weapons.layout = WeaponLayout::Group;
                    actor.rules.attack.weapons.group = Some(policy);
                    match policy.firing {
                        crate::rules::CompiledGroupFiring::Fusillade => {
                            actor.rules.attack.weapons.fusillade = Some(true);
                        }
                        crate::rules::CompiledGroupFiring::Each => {
                            actor.rules.attack.weapons.fusillade = Some(false);
                        }
                        crate::rules::CompiledGroupFiring::Alternating { .. } => {}
                    }
                    if let crate::rules::CompiledGroupTargeting::Spread { allow_same_target } =
                        policy.targeting
                    {
                        actor.rules.attack.weapons.allow_same_target = Some(allow_same_target);
                    }
                }
                let own_transform = group.is_some_and(|p| {
                    matches!(
                        p.firing,
                        crate::rules::CompiledGroupFiring::Alternating { .. }
                    )
                });
                let half_angle_mdeg = overrides
                    .attack_half_angle_mdeg
                    .unwrap_or_else(|| actor.rules.attack.attack_half_angle_mdeg());
                let slot = skill::JoinedSlot {
                    slot_id: cfg.slot_id.clone(),
                    order: cfg.order,
                    range: overrides.range_offset_mm,
                    half_angle_mdeg,
                    emp_immune: cfg.emp_immune,
                    tech_id: cfg.tech_id,
                    skill_effects: *skill_effects,
                    own_transform,
                };
                joined_slots.extend(std::iter::repeat_n(slot, added_members));
            }
            crate::rules::CompiledSlotKind::Extra(slot) => {
                let crate::rules::CompiledExtraSlot {
                    initially_locked,
                    transient_preemptive,
                    policy,
                    damage_amount,
                    shield_override,
                    attack,
                    direct_buff,
                    spawn_terrain,
                    skill_corrections: base_skill_corrections,
                } = slot.as_ref();
                let count = usize::try_from(attack.weapons.count())
                    .expect("u32 weapon count fits the supported host");
                let (skills, per_skill, group) = match attack.weapons.layout {
                    WeaponLayout::Standalone => {
                        let per_skill = usize::try_from(attack.weapons.per_skill)
                            .expect("u32 weapon count fits the supported host");
                        (count / per_skill, per_skill, None)
                    }
                    WeaponLayout::Group => (
                        1,
                        count,
                        combat::mech::group_shape(attack).filter(|&(skills, _)| skills > 1),
                    ),
                    WeaponLayout::Single => (1, count, None),
                };
                let mut skill_corrections = base_skill_corrections.clone();
                if policy.modifiers.group != mechcore_modpack::skills::ModifierGroup::Main
                    && policy.modifiers.invert_air
                {
                    if air_toggles[0] != 0 {
                        skill_corrections.push(crate::data::Entry {
                            index: crate::data::Index::AttackValueFor(UnitDomain::Air),
                            source: crate::modifier::MODIFIER_SOURCE.into(),
                            correction: crate::data::Correction::Value(air_toggles[0]),
                        });
                    }
                    if air_toggles[1] != 0 {
                        skill_corrections.push(crate::data::Entry {
                            index: crate::data::Index::AttackValueFor(UnitDomain::Air),
                            source: crate::modifier::TECH_MODIFIER_SOURCE.into(),
                            correction: crate::data::Correction::Value(air_toggles[1]),
                        });
                    }
                }
                for sub_idx in 0..skills {
                    let mut extra_skill = Skill::new(
                        vec![init_rot; per_skill],
                        group,
                        SkillKind::of(&attack.path),
                    );
                    if *initially_locked {
                        extra_skill.enter(skill::SkillState::Lock);
                    }
                    actor.skills.extras.push(extra_skill);
                    actor.skills.extra_orders.push(cfg.order);
                    runtime_extras.push(skill::ExtraSkillRuntime {
                        slot_id: cfg.slot_id.clone(),
                        order: cfg.order,
                        initially_locked: *initially_locked,
                        transient_preemptive: *transient_preemptive,
                        emp_immune: cfg.emp_immune,
                        deferred_installed: false,
                        tech_damage_reduce_rate_base: cfg.tech_damage_reduce_rate_base.clone(),
                        policy: policy.clone(),
                        damage_amount: damage_amount.clone(),
                        shield_override: *shield_override,
                        attack: attack.clone(),
                        direct_buff: direct_buff.clone(),
                        spawn_terrain: spawn_terrain.clone(),
                        weapon: sub_idx * per_skill,
                        skill_corrections: skill_corrections.clone(),
                    });
                }
            }
        }
    }
    if !joined_slots.is_empty() {
        let mut rebuilt = combat::mech::main_skill(&actor.rules, &actor.placement);
        if let Some(group) = rebuilt.group.as_mut() {
            group.joined = (1..own_main_members)
                .map(|_| None)
                .chain(joined_slots.into_iter().map(Some))
                .collect();
            if actor.rules.mech_search {
                group.mech_search_time = Some(0);
            }
        }
        actor.skills.main = rebuilt;
    }
    actor.skills.rebuild_flat_slots();
    runtime_extras
}

/// Builds standalone `deferred_on_travel` extra skills upon flank arrival
/// without touching `actor.skills.extras` directly (so the caller can insert
/// each built skill in ascending `(order, slot_id)` order).
pub(in crate::fight) fn build_deferred_extra_skills(
    actor: &Actor,
    configs: &[crate::rules::ExtraSkillConfig],
    air_toggles: [i64; 2],
    out_skills: &mut Vec<Skill>,
) -> Vec<skill::ExtraSkillRuntime> {
    let init_rot = actor.body_rotation_q32;
    let mut runtime_extras = Vec::new();
    for cfg in configs {
        let crate::rules::CompiledSlotKind::Extra(slot) = &cfg.kind else {
            continue;
        };
        let crate::rules::CompiledExtraSlot {
            initially_locked,
            transient_preemptive,
            policy,
            damage_amount,
            shield_override,
            attack,
            direct_buff,
            spawn_terrain,
            skill_corrections: base_skill_corrections,
        } = slot.as_ref();
        let count = usize::try_from(attack.weapons.count())
            .expect("u32 weapon count fits the supported host");
        let (skills, per_skill, group) = match attack.weapons.layout {
            WeaponLayout::Standalone => {
                let per_skill = usize::try_from(attack.weapons.per_skill)
                    .expect("u32 weapon count fits the supported host");
                (count / per_skill, per_skill, None)
            }
            WeaponLayout::Group => (
                1,
                count,
                combat::mech::group_shape(attack).filter(|&(skills, _)| skills > 1),
            ),
            WeaponLayout::Single => (1, count, None),
        };
        let mut skill_corrections = base_skill_corrections.clone();
        if policy.modifiers.group != mechcore_modpack::skills::ModifierGroup::Main
            && policy.modifiers.invert_air
        {
            if air_toggles[0] != 0 {
                skill_corrections.push(crate::data::Entry {
                    index: crate::data::Index::AttackValueFor(UnitDomain::Air),
                    source: crate::modifier::MODIFIER_SOURCE.into(),
                    correction: crate::data::Correction::Value(air_toggles[0]),
                });
            }
            if air_toggles[1] != 0 {
                skill_corrections.push(crate::data::Entry {
                    index: crate::data::Index::AttackValueFor(UnitDomain::Air),
                    source: crate::modifier::TECH_MODIFIER_SOURCE.into(),
                    correction: crate::data::Correction::Value(air_toggles[1]),
                });
            }
        }
        for sub_idx in 0..skills {
            let mut extra_skill = Skill::new(
                vec![init_rot; per_skill],
                group,
                SkillKind::of(&attack.path),
            );
            if *initially_locked {
                extra_skill.enter(skill::SkillState::Lock);
            }
            out_skills.push(extra_skill);
            runtime_extras.push(skill::ExtraSkillRuntime {
                slot_id: cfg.slot_id.clone(),
                order: cfg.order,
                initially_locked: *initially_locked,
                transient_preemptive: *transient_preemptive,
                emp_immune: cfg.emp_immune,
                deferred_installed: true,
                tech_damage_reduce_rate_base: cfg.tech_damage_reduce_rate_base.clone(),
                policy: policy.clone(),
                damage_amount: damage_amount.clone(),
                shield_override: *shield_override,
                attack: attack.clone(),
                direct_buff: direct_buff.clone(),
                spawn_terrain: spawn_terrain.clone(),
                weapon: sub_idx * per_skill,
                skill_corrections: skill_corrections.clone(),
            });
        }
    }
    runtime_extras
}

pub(in crate::fight) fn q32_to_centimetres(raw: i64) -> i64 {
    let value = (i128::from(raw) * 100 + (1_i128 << 31)) >> 32;
    i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

impl Simulation {
    /// Enables single-tick authoritative annotation capture before entering `S(0)`.
    pub(in crate::fight) fn enable_annotations(&mut self) {
        self.tick_annotations = Some(mechcore_frame::TickAnnotations::default());
    }

    /// Drains all authoritative annotations emitted during the current tick,
    /// leaving an empty buffer ready for the next tick.
    pub(in crate::fight) fn take_tick_annotations(&mut self) -> mechcore_frame::TickAnnotations {
        self.tick_annotations
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Emits the authoritative runtime skill-slot binding for `unit_id` into
    /// `self.tick_annotations` when annotation capture is enabled.
    pub(in crate::fight) fn emit_unit_skill_binding(&mut self, unit_id: u64) {
        if self.tick_annotations.is_none() {
            return;
        }
        let Some(actor) = self.actors.get(&unit_id) else {
            return;
        };
        let extras = self.extra_skills.get(&unit_id).map(Vec::as_slice);
        let total = actor.skills.total_slots();
        let main_per_skill = actor.rules.attack.weapons.weapons_per_member();
        let mut subslot_counts: BTreeMap<String, u16> = BTreeMap::new();
        let mut slots = Vec::with_capacity(total);
        for flat in 0..total {
            let (held_by, offset) = actor.skills.at_slot(flat);
            let (slot_id, role, emp_immune, weapon_indices) = match held_by {
                SkillSlot::Main => {
                    let start = offset * main_per_skill;
                    let end =
                        (start + main_per_skill).min(actor.rules.attack.weapons.indices.len());
                    let indices = actor.rules.attack.weapons.indices[start..end].to_vec();
                    if let Some(joined) = actor.skills.main.joined(offset) {
                        (
                            joined.slot_id.clone(),
                            mechcore_frame::annotations::SkillSlotRoleTag::Extra,
                            joined.emp_immune,
                            indices,
                        )
                    } else {
                        (
                            "main".to_owned(),
                            mechcore_frame::annotations::SkillSlotRoleTag::Main,
                            false,
                            indices,
                        )
                    }
                }
                SkillSlot::Extra(idx) => {
                    if let Some(extra) = extras.and_then(|list| list.get(idx)) {
                        let per_skill = extra.attack.weapons.weapons_per_member();
                        let start = extra.weapon + offset * per_skill;
                        let end = (start + per_skill).min(extra.attack.weapons.indices.len());
                        let indices = if start < end {
                            extra.attack.weapons.indices[start..end].to_vec()
                        } else {
                            Vec::new()
                        };
                        (
                            extra.slot_id.clone(),
                            mechcore_frame::annotations::SkillSlotRoleTag::Extra,
                            extra.emp_immune,
                            indices,
                        )
                    } else {
                        (
                            format!("slot_{flat}"),
                            mechcore_frame::annotations::SkillSlotRoleTag::Extra,
                            false,
                            Vec::new(),
                        )
                    }
                }
            };
            let entry = subslot_counts.entry(slot_id.clone()).or_insert(0);
            let subslot_index = *entry;
            *entry = entry.saturating_add(1);
            slots.push(mechcore_frame::annotations::SkillSlotBinding {
                slot: u16::try_from(flat).unwrap_or(u16::MAX),
                slot_id,
                subslot_index,
                role,
                emp_immune,
                weapon_indices,
            });
        }
        if let Some(ann) = self.tick_annotations.as_mut() {
            ann.unit_skills
                .push(mechcore_frame::annotations::UnitSkillBinding { unit_id, slots });
        }
    }

    /// Snapshots settled `S(0)` annotations (all deployed units' skill bindings
    /// and settled initial active stateful behavior states).
    pub(in crate::fight) fn emit_s0_annotations(&mut self) {
        if let Some(ann) = self.tick_annotations.as_mut() {
            ann.clear();
        } else {
            return;
        }
        let unit_ids: Vec<u64> = self.actors.keys().copied().collect();
        for unit_id in unit_ids {
            self.emit_unit_skill_binding(unit_id);
        }
        self.emit_all_active_behavior_states();
    }
}

#[cfg(test)]
impl Simulation {
    pub(crate) fn test_build(catalog: &crate::SimulationCatalog, yaml: &[u8]) -> Self {
        let parsed = catalog
            .document
            .parse_layout_yaml(yaml)
            .expect("parse layout");
        let (seed, compiled, _) = crate::layout::prepare(parsed, catalog).expect("compile layout");
        let mut sim = Self::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
            .expect("init sim");
        sim.prepare_and_enter_fight().expect("enter fight");
        sim
    }

    pub(crate) fn test_unit_on(&self, team: u32) -> u64 {
        self.actors
            .values()
            .find(|a| a.placement.team == team)
            .unwrap_or_else(|| panic!("no actor found on team {team}"))
            .placement
            .unit_id
    }

    pub(crate) fn test_unit_of(&self, team: u32, type_name: &str) -> u64 {
        self.actors
            .values()
            .find(|a| a.placement.team == team && a.placement.type_name == type_name)
            .unwrap_or_else(|| panic!("no `{type_name}` found on team {team}"))
            .placement
            .unit_id
    }

    pub(crate) fn test_unit_by_index(&self, team: u32, formation_index: i32) -> u64 {
        self.actors
            .values()
            .find(|a| a.placement.team == team && a.placement.formation_index == formation_index)
            .unwrap_or_else(|| {
                panic!("no actor found on team {team} formation_index {formation_index}")
            })
            .placement
            .unit_id
    }

    pub(crate) fn test_units_on(&self, team: u32) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .actors
            .values()
            .filter(|a| a.placement.team == team)
            .map(|a| a.placement.unit_id)
            .collect();
        ids.sort_unstable();
        ids
    }

    pub(crate) fn test_step_ticks(&mut self, from: u32, to: u32) {
        for tick in from..=to {
            let _ = self.step(u64::from(tick)).expect("sim step");
        }
    }
}
