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
    layout::{
        CompiledLayout, ConstructionBuilding, InterceptorBuilding, MissileMine, MissileShot,
        Placement,
    },
    rules::{
        AttackConfig, AttackPath, AttackTargets, ExtraWeaponConfig, Magazine, MapBuilding,
        MapsConfig, RvoSize, SPACE_UNITS_PER_METER_SCALE as SPACE_UNITS_PER_METER, TowersConfig,
        UnitConfig, UnitConfigs, UnitDomain, WeaponArc, WeaponMode, WeaponMount,
    },
};

mod additional_damage;
mod attack_count;
mod attacker;
mod buff_cycle;
mod building_collide;
mod building_damage;
mod burrow;
mod chain;
mod clear_range_item;
mod cloak;
mod commander_skill;
mod construction;
mod control;
mod damage;
mod dead_acid;
mod deploy;
mod diffusion;
mod effects;
mod experience;
mod explosion;
mod fly;
mod grid;
mod identities;
mod ignore_buff;
mod important_unit;
mod intercept;
mod kill_explosion;
mod kills;
mod life_priority;
mod line_range;
mod math;
mod mech;
mod mech_group;
mod mine;
mod motion;
pub(crate) mod observe;
mod path_finding;
mod pilot;
mod preview;
mod projectile;
mod reactive_armor;
mod rebirth;
mod recovery;
mod repair;
mod run;
mod rvo;
mod search;
mod shield;
mod siege;
mod skill;
mod spawn_shield;
mod statistics;
mod stealth;
mod super_deployment;
mod support_unit;
mod sweep;
mod terrain;
#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests;
mod timers;
mod tower;
mod underground;
mod wreckage;

#[cfg(all(test, feature = "mechabellum-tests"))]
use attacker::Facing;
use construction::*;
use damage::*;
use deploy::*;
use intercept::*;
pub(crate) use math::*;
use mechcore_document::fixed::{C0_1_RAW, LOGIC_DELTA_RAW as NATIVE_LOGIC_DELTA_Q32, Q32_ONE};
use mechcore_document::random::GrRandom;
use mine::*;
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
use skill::ATTACK_COUNT_RESET;
#[cfg(all(test, feature = "mechabellum-tests"))]
use skill::Performer;
use skill::{
    ExtraSkill, FightSkillPhase, GroupBehaviour, JoinedSlot, Launch, Skill, SkillKind,
    SkillManager, SkillRef, SkillSlot, SkillUpdate,
};
use tower::{RunningBuff, TowerLoss};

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
/// The RVO group of a map's neutral crystal, which no team owns. A crystal
/// is passable by no group, so which one it is changes nothing.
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
    reason = "a view mirrors the native actor's independent state flags"
)]
struct FightActorView {
    team: u32,
    x_q32: i64,
    z_q32: i64,
    query_x_q32: i64,
    query_z_q32: i64,
    radius: i64,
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
#[allow(
    clippy::struct_excessive_bools,
    reason = "the actor mirrors the native fight actor's independent state flags"
)]
struct Actor {
    placement: Placement,
    /// Creation order before initial active-actor sorting.
    preparation_order: usize,
    /// Round-opening member position used by construction-facing selectors.
    record_position: (i64, i64),
    /// Whether this unit's important-unit stat overlays are currently applied.
    important_effect_enabled: bool,
    /// Whether this unit is still registered as an important unit on its original side.
    important_registered: bool,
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
    target_query_score_offsets: attacker::ScoreOffsets,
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
    /// Whether spawned dynamically by a summon effect (no formation, no experience).
    summoned: bool,
    /// Effect sources preserved after dead-summon cleanup so a summoned
    /// rebirth can restore them before reactivation.
    cleared_summon_effects: Option<Box<crate::layout::UnitEffects>>,
    /// Whether this unit is still in deployment travel (counts as alive but
    /// skipped by unit updates until arrival).
    travelling: bool,
    /// Whether the unit has run an attack-target search (true after presearch
    /// for deployed units, or after the first active update for travellers).
    searched_attack: bool,
    /// Remaining life captured right before executing a suicide skill.
    last_life_before_suicide: i64,
    /// Active waypoint movement command (overrides auto-movement until complete).
    command: Option<pilot::MoveCommand>,
    /// Active timed buffs running on this unit.
    buffs: Vec<RunningBuff>,
    /// Personal energy shield state, initialized to `floor(max_life * life_rate_q32)`.
    shield: Option<PersonalShield>,
    /// Per-source periodic/triggered buff cycle states.
    buff_cycles: Vec<buff_cycle::BuffCycle>,
    /// Per-source availability flags (technology toggles affect disableable
    /// sources only; activation/deactivation affect all sources).
    buff_cycles_available: Vec<bool>,
    /// Secondary-damage buff-controller tracking (`Some(true)` for the origin
    /// registration shared with the buff provider, `Some(false)` for a
    /// separately appended controller).
    secondary_buff_controller: Option<bool>,
    /// Whether the origin secondary-damage buff controller is currently registered.
    secondary_buff_origin_registered: bool,
    /// Whether technology-granted on-death effects are active on this unit.
    dead_effects_active: bool,
    /// Whether sweep-intensification modifiers are currently applied.
    sweep_intensified: bool,
    /// Whether underground-movement terrain placement is currently active.
    sand_fog_held: bool,
    /// Whether underground-movement surfacing summons are currently active.
    surfacing_line_held: bool,
    /// Current physical combat domain (`Ground` or `Air`), including any
    /// active domain-toggle technology.
    pub(in crate::fight) domain: UnitDomain,
    /// Domain currently applied to domain-conditional stat overlays (may
    /// temporarily differ from `domain` while a fly transition timer is pending).
    modifier_domain: UnitDomain,
    /// Domain used for the unit's current altitude placement (updated on
    /// position changes and physical domain switches).
    pub(in crate::fight) placed_domain: UnitDomain,
    /// Pending domain-toggle transition timer `(due_step, target_flies)`.
    fly_transition: Option<(u64, bool)>,
    /// While true, newly applied/refreshed buffs skip speed-change-rate modifiers.
    ignores_speed_rate: bool,
    /// Whether the main skill uses highest-current-life target selection.
    life_priority: bool,
    /// Target exclusion records for active chain-hit effects.
    chain_records: chain::ChainRecords,
    /// Cloak state machine when the unit has a cloak modifier.
    cloak: Option<cloak::Cloak>,
    /// Hit and spawn counters for attack-triggered battlefield shield spawning.
    shield_hits: u32,
    spawned_shields: u32,
    /// Remaining main-skill ammunition before melee-mode transition.
    ammo: Option<u32>,
    /// Due step for a pending melee-mode transition timer.
    melee_transition_at: Option<u64>,
    /// Whether melee-mode stat overlays are currently written.
    melee_written: bool,
    /// True when an active permanent preemptive skill disables the unit's
    /// independent body/turret.
    body_disabled: bool,
    /// Reactive technology-disabling buffs queued by `BeHit` callbacks to be
    /// applied at the end of this unit's next buff update.
    delayed_buffs: Vec<(u64, crate::modifier::BuffSource)>,
    /// True if spawned by a parasitic on-death buff (cannot chain-summon on death).
    parasitic: bool,
    /// True if created mid-battle rather than deployed from a starting formation.
    created: bool,
    /// Number of times this unit has been reborn during the current battle.
    rebirth_count: u32,
    /// True while dead and awaiting rebirth (keeps its team standing).
    rebirthing: bool,
    /// Cumulative distance moved while technologies are enabled (Q32.32 metres)
    /// and the position recorded at the previous movement publish.
    moved_q32: i64,
    move_mark_q32: (i64, i64),
    /// Auto-recovery healing clock state, if present.
    recovery: Option<recovery::RecoveryClock>,
    /// Reactive-armor hit-reduction state, if present.
    reactive_armor: Option<reactive_armor::ReactiveArmorState>,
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

/// Per-unit personal energy shield state.
#[derive(Debug, Clone, Copy)]
struct PersonalShield {
    energy: i64,
    maximum: i64,
    /// Cleared while technologies are disabled.
    enabled: bool,
    /// Energy ratio (`energy / maximum` in Q32.32) saved on disable to restore on enable.
    record_rate_q32: i64,
}

impl PersonalShield {
    /// Returns whether the shield is enabled and has energy remaining to absorb a hit.
    fn available(&self) -> bool {
        self.enabled && self.energy > 0
    }

    /// Opens the personal shield at full energy upon unit activation.
    fn open(&mut self) {
        self.energy = self.maximum;
    }
}

/// Builds unit-owned production-line creators in deployment order.
fn production_creators(actors: &ActorMap) -> Vec<support_unit::Creator> {
    actors
        .values()
        .flat_map(|actor| {
            actor
                .placement
                .productions
                .iter()
                .map(|production| support_unit::Creator::production(actor, production))
        })
        .collect()
}

/// Collects unit-carried battlefield shield placements at battle start.
fn carried_shields(actors: &ActorMap) -> Vec<shield::CarriedShieldPlacement> {
    actors
        .iter()
        .filter_map(|(&id, actor)| {
            actor
                .placement
                .effects
                .carried_shield
                .map(|carried| shield::CarriedShieldPlacement {
                    team: actor.placement.team,
                    x_q32: actor.x_q32,
                    z_q32: actor.z_q32,
                    radius_q32: carried.radius << 32,
                    energy: carried.energy,
                    owner: id,
                    travelling: actor.travelling,
                    recover_ticks: carried.recover_ticks,
                })
        })
        .collect()
}

/// Building type ID for placed constructions and interceptors (distinct from map towers).
const CONSTRUCTION_BUILDING_TYPE: u32 = 3;

/// Runtime object ID allocators for projectiles and dynamically spawned units.
struct Identities {
    /// Object ID allocator for MCFR-tracked non-unit entities.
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

    pub(in crate::fight) fn iter_mut(&mut self) -> impl Iterator<Item = (&u64, &mut Actor)> {
        self.slots
            .iter_mut()
            .filter_map(|slot| slot.as_mut().map(|(id, actor)| (&*id, actor)))
            .chain(self.overflow.iter_mut())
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
    /// Active diffusing splash waves in start order.
    diffusions: Vec<diffusion::Diffusion>,
    /// Active chained hit jumps in start order.
    chains: Vec<chain::ChainJump>,
    /// Converted units killed this tick in death order, awaiting end-of-tick
    /// team restoration.
    turned_fallen: Vec<u64>,
    /// Units with on-death explosions killed this tick `(unit_id, is_suicide)` in death order.
    dead_explosions: Vec<(u64, bool)>,
    /// Units killed this tick whose death controllers run before shared death callbacks.
    dead_exits: Vec<u64>,
    /// Units and buildings killed this tick in death order.
    dead_actors: Vec<FightActorRef>,
    /// Current logic tick index.
    step_now: u64,
    /// `false` at `S(0)` (before the first logic tick runs), `true` once tick 1 begins.
    has_stepped: bool,
    /// True while timer callbacks are executing (a timer appended during
    /// callbacks receives its first step in the same tick).
    updating_timers: bool,
    timers: timers::Timers,
    /// Shared active-actor update order across teams (see [`deploy::prepare_actors`]).
    active_actors: Vec<FightActorRef>,
    team_random: BTreeMap<u32, GrRandom>,
    projectiles: Vec<Projectile>,
    /// Active anti-missile interceptors across all teams.
    interceptors: Vec<Interceptor>,
    /// Armed land-mine missiles sorted by team.
    mines: Vec<Mine>,
    /// Per-team super-deployment travel controllers.
    travels: BTreeMap<u32, super_deployment::Travel>,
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
    buildings_query_alive: std::collections::BTreeSet<u64>,
    /// Buildings excluded from target search (still stored in target quadtrees).
    unsearchable_buildings: BTreeSet<u64>,
    /// Placed combat construction block IDs (excluding towers and interceptors).
    construction_blocks: BTreeSet<u64>,
    /// Firing constructions indexed by building ID.
    constructions: BTreeMap<u64, Construction>,
    /// Per-unit and per-formation battle statistics counters.
    statistics: statistics::StatisticsSystem,
    /// Standing and carried battlefield shields.
    shield: shield::ShieldSystem,
    /// Support-unit creators, production lines, and pending summons.
    support: support_unit::SupportUnitSystem,
    /// Pending commander battle-skill releases.
    commander: commander_skill::CommanderSkillSystem,
    /// Formation experience state, per-target attacker lists, and building bounties.
    exp: experience::ExpSystem,
    /// Document catalog used for reactor damage scoring without thread-local lookups.
    document: std::sync::Arc<mechcore_document::CompiledCatalog>,
    /// Per-target attacker tracking for kill-count damage scaling.
    kills: kills::KillCounts,
    /// Active ground terrain patches and unit overlap tracking.
    terrain: terrain::TerrainSystem,
    /// Continuous repair-beam subsystem.
    repair: repair::RepairSystem,
    /// Monotonic registration order for auto-recovery units.
    next_recovery_order: u64,
    /// Tick counter since the last terrain-clearing sweep.
    clear_range_item_time: i32,
    /// Damage-triggered stealth subsystem.
    stealth: stealth::StealthSystem,
    /// Siege-mode entrenchment subsystem.
    siege: siege::SiegeModeSystem,
    /// On-kill wreckage-recovery healing subsystem.
    wreckage: wreckage::WreckageSystem,
    /// Distance-triggered defensive burrowing subsystem.
    burrow: burrow::BurrowSystem,
    rebirth: rebirth::RebirthSystem,
    /// Proximity-linked unit grouping subsystem.
    mech_groups: mech_group::MechGroupSystem,
    /// RVO steering simulator and static obstacle state.
    rvo: RvoState,
    parallelism: crate::Parallelism,
    building_collisions: building_collide::BuildingCollisions,
    /// Active construction buffs and deferred tick buff events.
    buffs: tower::BuffState,
    /// Map towers and tower-destruction debuff configuration.
    towers: tower::TowerSystem,
    /// Runtime entity ID allocators.
    ids: Identities,
    /// Battle termination and settlement state.
    ending: Ending,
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

    #[allow(clippy::too_many_lines)]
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
            std::sync::Arc::clone(&catalog.document),
            std::sync::Arc::clone(&catalog.experience),
            catalog.super_deployment,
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
        Self::new_unprepared_parts(
            layout,
            configs,
            towers,
            maps,
            std::sync::Arc::clone(&catalog.document),
            std::sync::Arc::clone(&catalog.experience),
            catalog.super_deployment,
            seed,
        )
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn new_unprepared_parts(
        layout: &CompiledLayout,
        configs: &UnitConfigs,
        towers: &TowersConfig,
        maps: &MapsConfig,
        document: std::sync::Arc<mechcore_document::CompiledCatalog>,
        experience: std::sync::Arc<experience::ExperienceTable>,
        super_deployment: (i64, i64),
        seed: i32,
    ) -> Result<Self> {
        for placement in &layout.placements {
            configs.get(&placement.type_name).ok_or_else(|| {
                Error::new(format!(
                    "unit type {:?} has no configuration",
                    placement.type_name
                ))
            })?;
        }
        let mut actors = initialize_actors(layout, configs, &document, seed)?;
        let travels = super_deployment::enter_travel(
            &mut actors,
            &layout.travel_time_rates,
            super_deployment,
        )?;
        let InitialBuildings {
            states: buildings,
            unsearchable,
            colliders: construction_colliders,
            passable_constructions,
            tower_losses,
            tower_buffed_constructions,
            construction_groups,
            building_exp,
            interceptors,
            crystals,
        } = initialize_buildings(
            towers,
            &layout.constructions,
            &layout.interceptors,
            &layout.tower_levels,
        )?;
        let active_actors = deploy::prepare_actors(&actors, &buildings, &crystals);
        let initial_rvo_units = active_actors
            .iter()
            .filter_map(|actor| match *actor {
                FightActorRef::Unit(id) => Some(id),
                FightActorRef::Building(_) => None,
            })
            .collect();
        let constructions = initialize_constructions(&buildings, &layout.constructions)?;
        let grounds = formation_grounds(layout, configs)?;
        let map_crystals = map_crystals(maps.buildings(layout.map_id)?, &grounds);
        let building_collisions = building_collide::BuildingCollisions::new(&map_crystals);
        let target_quadtrees = initialize_target_quadtrees(&actors, &buildings, &active_actors);
        let mech_quadtrees = initialize_mech_quadtrees(&actors, &active_actors);
        let buildings_query_alive = standing_buildings(&buildings);
        let carried = carried_shields(&actors);
        let productions = production_creators(&actors);
        let mut simulation = Self {
            actors,
            manifest: mechcore_mcfr::Identities::default(),
            fallen_sources: BTreeMap::new(),
            translations: Vec::new(),
            turned_fallen: Vec::new(),
            returned_dead: BTreeSet::new(),
            diffusions: Vec::new(),
            chains: Vec::new(),
            dead_explosions: Vec::new(),
            dead_exits: Vec::new(),
            dead_actors: Vec::new(),
            step_now: 0,
            has_stepped: false,
            updating_timers: false,
            timers: timers::Timers::default(),
            active_actors,
            team_random: BTreeMap::new(),
            projectiles: Vec::new(),
            interceptors,
            mines: {
                let mut mines = layout.missiles.iter().map(Mine::new).collect::<Vec<_>>();
                mines.sort_by_key(Mine::team);
                mines
            },
            shield: shield::ShieldSystem::new(&layout.shields, &carried),
            commander: commander_skill::CommanderSkillSystem::new(layout),
            support: support_unit::SupportUnitSystem::new(productions, layout),
            travels,
            ids: Identities {
                objects: IdentityAllocator::new(),
                next_unit: 0,
            },
            ending: Ending::default(),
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
                construction_colliders,
                passable_constructions,
                map_crystals,
            ),
            building_collisions,
            fallen_buildings: Vec::new(),
            buildings_query_alive,
            unsearchable_buildings: unsearchable.clone(),
            construction_blocks: construction_groups.keys().copied().collect(),
            constructions,
            towers: tower::TowerSystem {
                config: towers.clone(),
                losses: tower_losses,
                buffed_constructions: tower_buffed_constructions,
            },
            buffs: tower::BuffState::default(),
            statistics: statistics::StatisticsSystem::default(),
            exp: experience::ExpSystem::new(experience, building_exp),
            document,
            kills: kills::KillCounts::default(),
            terrain: terrain::TerrainSystem::default(),
            repair: repair::RepairSystem::default(),
            next_recovery_order: 0,
            clear_range_item_time: 0,
            stealth: stealth::StealthSystem::default(),
            siege: siege::SiegeModeSystem::default(),
            wreckage: wreckage::WreckageSystem::default(),
            burrow: burrow::BurrowSystem::default(),
            rebirth: rebirth::RebirthSystem::default(),
            mech_groups: mech_group::MechGroupSystem::default(),
            team_change_epoch: 0,
            search_scratch: SearchScratch::default(),
            prepared_search_cache: PreparedSearchCache::default(),
        };
        simulation.seed_identities(layout);
        simulation.number_joiners();
        simulation.enter_effects_fight();
        simulation.restore_standing_oil(&layout.standing_oil)?;
        // Distribute waypoint path commands before the first combat tick.
        let releases = std::mem::take(&mut simulation.commander.releases);
        simulation.commander.releases = simulation.start_paths(releases);
        simulation.seed_statistics(&construction_groups);
        simulation.seed_experience()?;
        simulation.start_side_streams(layout.round);
        simulation.place_sub_effects()?;
        simulation.deploy_attack_intervals()?;
        simulation.refresh_opponent_actor_lists();
        simulation.face_constructions_at_fight_start(&layout.legacy, &layout.delivered);
        simulation.snapshot_search_ranges(false);
        Ok(simulation)
    }

    /// Runs pre-battle target presearch with deployed stats, then activates
    /// siege entrenchment (after initial attack intervals were drawn), sorts
    /// initial interceptors, finalizes initial shield IDs for `S(0)`, and
    /// snapshots search ranges.
    pub(in crate::fight) fn prepare_and_enter_fight(&mut self) -> Result<()> {
        self.initialize_presearch_targets()?;
        self.enter_siege_fight()?;
        self.start_interceptions_fight();
        self.shield.number_initial()?;
        self.snapshot_search_ranges(false);
        Ok(())
    }

    /// Dynamic units take the next numbers after the deployed units.
    fn number_joiners(&mut self) {
        self.ids.next_unit = self.actors.keys().max().map_or(1, |id| id + 1);
    }

    /// What a recording holds of one unit.
    pub(in crate::fight) fn unit_snapshot(&self, id: u64) -> LiveUnitState {
        let mut state = self.actors[&id].snapshot(self.skill_states(id));
        state.production_lines = self.production_line_states(id);
        state.siege_elapsed = self
            .siege
            .active
            .contains(&id)
            .then(|| self.siege.owners[&id].1);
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

    /// Serializes all skill slots of unit `id` (main skill group followed by
    /// extra skills) for the MCFR world snapshot.
    fn skill_states(&self, id: u64) -> Vec<SkillState> {
        let actor = &self.actors[&id];
        let owner = FightActorRef::Unit(id);
        let slots = actor.skills.main_slots()
            + actor
                .skills
                .extras
                .iter()
                .map(|extra| extra.skill.group_size().max(1))
                .sum::<usize>();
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
                // A travelling unit's skills are not read until it arrives: it
                // does not update, and they do nothing, its extra weapons
                // whether a deployment action switched them off or not.
                let enabled = (!skill.disabled && !actor.travelling).then(|| EnabledSkill {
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
            // Extra skills inheriting main range add their configured offset
            // to the main skill's current Q32.32 attack range.
            SkillSlot::Extra(index) => {
                let extra = &self.actors[&id].skills.extras[index];
                if extra.rules.use_main_skill_range || extra.skill.is_grouped() {
                    self.main_attack_range_q32(id)
                        .saturating_add(math::space_to_q32(extra.rules.attack.range()))
                } else if extra.rules.attack.melee {
                    math::space_to_q32(extra.rules.attack.range())
                } else {
                    self.actors[&id]
                        .stats
                        .extra_attack_range_q32(
                            extra.rules.attack.range(),
                            (extra.rules.damage_rate <= 0.0)
                                .then_some(extra.skill_corrections.as_slice()),
                        )
                        .expect("the layout verified the skill's range corrections")
                }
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
            SkillSlot::Main => {
                match &actor.rules.attack.path {
                    // Laser snapshots always report ramp step 0 damage.
                    crate::rules::AttackPath::Laser { .. } => {
                        actor.stats.laser_normal_damage(&actor.rules, 0)
                    }
                    _ => actor.stats.normal_damage(&actor.rules),
                }
            }
            SkillSlot::Extra(index) => {
                let rules = &actor.skills.extras[index].rules;
                match &rules.attack.path {
                    // Rated extra laser skills ramp from scaled base damage at step 0.
                    crate::rules::AttackPath::Laser { damage_multipliers }
                        if rules.damage_rate > 0.0 =>
                    {
                        self.skill_damage_stats(skill_ref, 0)
                            .expect("the layout verified the extra damage corrections")
                            .ramped_laser_damage(
                                actor.rules.attack.base_damage,
                                damage_multipliers,
                                (rules.damage_rate, 0),
                                (0, UnitDomain::Ground),
                                true,
                            )
                    }
                    _ => self
                        .extra_skill_damage(actor, &actor.skills.extras[index], skill_ref, None)
                        .expect("the layout verified the extra damage corrections"),
                }
            }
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
            rebirths: self.rebirth_states(),
            projectiles: self
                .projectiles
                .iter()
                .map(|projectile| {
                    let mut state = projectile.snapshot();
                    for shield in &mut state.spawn_containing_shields {
                        shield.id = self.shield.recorded_id(shield.id);
                    }
                    state
                })
                .collect(),
            buildings: self
                .buildings
                .iter()
                .filter(|building| building_alive(building))
                .map(|building| BuildingState {
                    skill: self.building_skill(building.building_id),
                    ..building.clone()
                })
                .collect(),
            shields: self.shield_states(),
            terrains: self.terrain_states(),
            statistics: self.statistics.recorders.values().copied().collect(),
            formations: self.formation_states(),
        }
    }

    /// What a recording holds of a searching construction's main skill: its
    /// lock and each weapon's facing. A construction that does not search,
    /// and every other building, has none.
    fn building_skill(&self, building_id: u64) -> Option<mechcore_mcfr::BuildingSkill> {
        let construction = self
            .constructions
            .get(&building_id)
            .filter(|construction| construction.searches)?;
        let skill = &construction.skills.main;
        Some(mechcore_mcfr::BuildingSkill {
            lock_target: skill.lock_target.map(FightActorRef::object_ref),
            weapons: skill
                .weapon_rotations_q32
                .iter()
                .enumerate()
                .map(|(weapon, &rotation)| mechcore_mcfr::BuildingWeapon {
                    rotation,
                    weapon_index: construction.attack.weapons.index(weapon),
                })
                .collect(),
        })
    }

    /// Resets attack intervals to their un-staggered composed values once no
    /// opposing living or rebirthing units remain.
    ///
    /// When `every_unit` is false, resets only skills still holding a lock;
    /// when `every_unit` is true (on the battle's final tick), resets every
    /// unit's skills.
    fn settle_intervals(&mut self, every_unit: bool, step: u64) {
        let alive_teams = self
            .actors
            .values()
            .filter(|actor| actor.alive() || actor.rebirthing)
            .map(|actor| actor.placement.team)
            .collect::<BTreeSet<_>>();
        let mut settled = self
            .actors
            .values()
            .filter(|actor| {
                actor.alive()
                    && (every_unit
                        || (actor.skills_active
                            && !actor.travelling
                            && !actor
                                .underground
                                .as_ref()
                                .is_some_and(|underground| underground.below)))
                    && alive_teams
                        .iter()
                        .all(|&other| other == actor.placement.team)
            })
            .map(|actor| {
                let id = actor.placement.unit_id;
                let extras = (0..actor.skills.extras.len())
                    .map(|index| {
                        self.skill_attacker(SkillRef {
                            owner: FightActorRef::Unit(id),
                            slot: SkillSlot::Extra(index),
                        })
                        .map_or(0, |attacker| {
                            seconds_q32_to_steps(attacker.attack_interval_q32)
                        })
                    })
                    .collect::<Vec<_>>();
                (
                    FightActorRef::Unit(id),
                    seconds_q32_to_steps(actor.stats.attack_interval_q32()),
                    extras,
                )
            })
            .collect::<Vec<_>>();
        // Constructions follow the same non-fighting clock reset path so they
        // are ready if a pending summon resumes combat.
        if alive_teams.len() < 2 {
            settled.extend(self.constructions.keys().filter_map(|&id| {
                let owner = FightActorRef::Building(id);
                self.fight_actor_is_alive(owner).then(|| {
                    let interval = self.attacker(owner).unwrap().attack_interval_q32;
                    (owner, seconds_q32_to_steps(interval), Vec::new())
                })
            }));
        }
        // Reset each locked skill (or all skills when `every_unit` is true) to
        // its un-staggered composed interval with the clock ready to attack.
        let refresh = |skill: &mut Skill, interval: u64| {
            let anchor = i64::try_from(step).unwrap_or(i64::MAX)
                - i64::try_from(interval).unwrap_or(i64::MAX);
            let held = skill.lock_target.is_some();
            if every_unit || held {
                skill.current_attack_interval = interval;
                skill.attack_time_anchor = anchor;
                skill.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
                // Mark the skill clock ready immediately when combat resumes.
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
        for (owner, main, extras) in settled {
            refresh(self.skill_mut(SkillRef::main(owner)), main);
            for (index, interval) in extras.into_iter().enumerate() {
                refresh(
                    self.skill_mut(SkillRef {
                        owner,
                        slot: SkillSlot::Extra(index),
                    }),
                    interval,
                );
            }
        }
    }

    /// The same for every unit, on the fight's last tick, before its snapshot
    /// is written.
    fn settle_intervals_if_finishing(&mut self) {
        if self.ready_to_finish() {
            self.settle_intervals(true, self.step_now);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn step(&mut self, step: u64) -> Result<TransitionEvents> {
        if self.core_step_finished() {
            // Once core combat finishes, pause attack clocks on active,
            // non-travelling, non-burrowed units (underground units holding
            // fire continue updating their main skill until final exit).
            for actor in self.actors.values_mut() {
                if actor.skills_active
                    && !actor.travelling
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
        // Step registered timers before any combat module in registration
        // order. Summons appearing from timer callbacks join after the
        // previous tick's target snapshot and become visible to prepared
        // searches on the next tick.
        self.updating_timers = true;
        let mut events = Vec::new();
        let mut torn_down = Vec::new();
        if publish_late_building_events {
            // Emit destruction events for buildings torn down on team defeat
            // on the preceding tick (ordered after shots during death cleanup).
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
        self.update_timers(step, &mut events)?;
        self.updating_timers = false;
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
        // Step pre-core subsystems in deterministic tick order:
        // 1. Cloaking
        self.step_cloaks();
        // 2. Periodic buff cycles
        self.step_buff_cycles(&target_search_order, &mut events)?;
        // 3. Commander battle skills and mines (evaluating against tick-start positions)
        self.step_battle_skills(step, &target_search_order, &mut events)?;
        self.step_mines(&mut events)?;
        // 4. Control-beam team conversions (damage above may push targets past threshold)
        self.update_translations(step, &mut events)?;
        // 5. Carried battlefield shield recovery
        self.step_carried_shield_recovery(step);
        // 6. Proximity unit grouping
        self.step_groups();
        // 7. Ground terrains
        self.step_terrains(&mut events)?;
        #[cfg(feature = "parallel")]
        self.precompute_prepared_searches(&target_search_order);
        // A side whose every unit a beam turned has none left, and is counted
        // all the same: its towers fall as a wiped-out side's do.
        let team_ids = self
            .actors
            .values()
            .flat_map(|actor| [actor.placement.team, actor.original_team])
            .collect::<std::collections::BTreeSet<_>>();
        let mut team_alive_counts = BTreeMap::new();
        let mut inactive_skill_managers = BTreeSet::new();
        let mut completed_commands = BTreeSet::new();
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
                if self.actors[&actor_id].travelling {
                    // A unit travelling in updates no skill.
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
                // Update RVO radius switching after motion state transition
                // and before advancing RVO position and unit buffs.
                self.try_update_rvo_change(actor_id);
                self.step_actor_rvo_position(actor_id);
                if buffs_due {
                    self.step_actor_buffs(actor_id, &mut events)?;
                }
                self.follow_owner(actor_id);
                let had_command = self.actors[&actor_id].command.is_some();
                self.perform_command(actor_id);
                if had_command && self.actors[&actor_id].command.is_none() {
                    completed_commands.insert(actor_id);
                }
            }
            // Update every construction (skill update followed by buffs).
            let building_ids = self
                .buildings
                .iter()
                .filter(|building| {
                    building.team_id == team_id
                        && (self.constructions.contains_key(&building.building_id)
                            || self
                                .buffs
                                .building_buffs
                                .contains_key(&building.building_id))
                })
                .map(|building| building.building_id)
                .collect::<std::collections::BTreeSet<_>>();
            for building_id in building_ids {
                if self.constructions.contains_key(&building_id) {
                    self.step_construction(building_id, step, &target_search_order, &mut events)?;
                }
                // Skip construction buff updates once combat has stopped.
                if self.ending.stop_step.is_none() {
                    self.update_construction_buffs(building_id, &mut events)?;
                }
            }
        }
        let naturally_finished_before_projectiles = self.naturally_finished();
        self.step_projectiles(&mut events)?;
        self.step_interceptors(&mut events)?;
        // Step post-combat subsystems in deterministic tick order:
        // super-deployment arrivals, auto-recovery, support-unit creators,
        // and deferred dead effects (acid, explosion, technology summons,
        // rebirth, then per-actor death callbacks in death order).
        self.step_super_deployment()?;
        self.step_auto_recovery(&mut events)?;
        self.step_support_units(step, &mut events)?;
        self.step_dead_acids()?;
        self.step_dead_explosions(&mut events)?;
        let dead = std::mem::take(&mut self.dead_exits);
        for &unit_id in &dead {
            let technology = self.actors[&unit_id]
                .placement
                .effects
                .dead_summon
                .filter(|_| self.technology_dead_effect_held(unit_id));
            if let Some(summon) = technology {
                let mut before = Vec::new();
                self.summon_by_technology(unit_id, summon, &mut before)?;
                self.support
                    .summoned_events
                    .entry(unit_id)
                    .or_default()
                    .0
                    .extend(before);
            }
        }
        self.step_rebirths(&dead)?;
        // Run per-actor death cleanup in shared death order (including towers
        // and any secondary self-destructions appended during cleanup).
        self.finish_crystal_deaths();
        let mut dead_index = 0;
        while dead_index < self.dead_actors.len() {
            let dead_actor = self.dead_actors[dead_index];
            dead_index += 1;
            // Remove the dead actor from spatial quadtrees before running
            // death callbacks (such as on-death buff summons).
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
                    self.lose_interceptor(building_id);
                }
                FightActorRef::Unit(unit_id) => {
                    // Record death position after travel updates and before
                    // death deactivates effects.
                    let actor = &self.actors[&unit_id];
                    for event in events.iter_mut().chain(self.fallen_buildings.iter_mut()) {
                        if event.subject == Some(actor.object_ref())
                            && let EventPayload::UnitDied { position, .. } = &mut event.payload
                        {
                            *position = actor.recorded_position();
                        }
                    }
                    // Clear any explosion queued after the explosion controller
                    // already ran so it cannot spill into the next tick.
                    self.dead_explosions.retain(|&(id, _)| id != unit_id);
                    // On-death buff summons run before exiting combat and
                    // deactivating effects, joining immediately.
                    self.summon_from_the_dead(unit_id)?;
                    // Drop buffs and exit any active underground transition
                    // before clearing combat state and deactivating providers.
                    self.drop_buffs_of_the_dead(unit_id)?;
                    if self.actors[&unit_id].motion.state == MotionState::Transitioning {
                        self.exit_transition(unit_id)?;
                    }
                    self.actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable")
                        .exit_fight_on_death();
                    // Summoned units deactivate effects before dead-summon
                    // cleanup; deployed units deactivate after wreckage/beam cleanup.
                    if self.actors[&unit_id].summoned {
                        self.deactive_effect(unit_id)?;
                    }
                    self.super_deployment_on_dead(unit_id)?;
                    self.exit_terrains_on_dead(unit_id)?;
                    self.remove_produced_mech(unit_id);
                    // Clear summoned unit modifier data before wreckage
                    // recovery reads its max life.
                    self.clear_dead_summon(unit_id)?;
                    self.wreckage_on_dead(unit_id)?;
                    // Stop control beams owned by the dead unit so targets
                    // release their translation entries on this tick.
                    self.sync_beam(unit_id);
                    if !self.actors[&unit_id].summoned {
                        self.deactive_effect(unit_id)?;
                    }
                    self.try_process_dead_important_unit(unit_id);
                }
            }
        }
        self.dead_actors.clear();
        // Publish technology-driven on-death summons in callback order;
        // buff-driven summons stay attached to their individual death events.
        for unit_id in &dead {
            if let Some((before, _)) = self.support.summoned_events.get_mut(unit_id) {
                events.append(before);
            }
        }
        for unit_id in std::mem::take(&mut self.turned_fallen) {
            self.turned_unit_died(unit_id, &mut events)?;
        }
        self.drop_dead_owners_lines();
        self.deactivate_dead_interceptions();
        // Post-death subsystems in deterministic order: wreckage recovery,
        // burrowing, neutral crystal collisions, terrain clearing, siege mode,
        // stealth, and continuous repair.
        self.step_wreckage();
        self.step_burrows()?;
        self.step_building_collisions();
        self.step_clear_range_items()?;
        self.step_siege()?;
        self.step_stealth();
        self.step_repair()?;
        // Tear down the defeated team's towers and constructions when its last
        // standing unit dies or converts this tick (skipped if the fight was
        // only draining remaining in-flight projectiles after core combat ended).
        let unit_died_this_tick = events
            .iter()
            .any(|event| matches!(&event.payload, EventPayload::UnitDied { .. }));
        let projectile_finished_fight = !naturally_finished_before_projectiles
            // Pure projectile drain means core combat had already ended before
            // this tick; a final conversion this tick still tears down buildings.
            && core_step_was_finished
            && !unit_died_this_tick
            && self.naturally_finished();
        // Mutual elimination with no remaining projectiles tears down both
        // sides' buildings; destruction events emit on the next tick.
        let wiped_out = [0_u32, 1].into_iter().all(|team| {
            team_alive_counts.get(&team).is_none_or(|alive| *alive == 0)
                && !self.appearing_on(team)
                && !self.rebirthing_on(team)
        }) && !team_alive_counts.is_empty()
            && self.projectiles.is_empty();
        let towers_fall = !fight_was_finished
            && !winner_was_decided
            && !projectile_finished_fight
            && (self.winner().is_some() || wiped_out);
        let mut queued_late_building_events = false;
        let appearing_teams = [0_u32, 1]
            .into_iter()
            .filter(|&team| self.appearing_on(team) || self.rebirthing_on(team))
            .collect::<BTreeSet<_>>();
        // Defeat teardown destroys towers and constructions, leaving
        // interceptor crystal buildings standing until the round closes.
        let crystals = self
            .interceptors
            .iter()
            .filter_map(|interceptor| match interceptor.owner {
                intercept::InterceptorOwner::Building { building_id, .. } => Some(building_id),
                intercept::InterceptorOwner::Unit { .. } => None,
            })
            .collect::<BTreeSet<_>>();
        for building in self.buildings.iter_mut().filter(|building| {
            towers_fall
                && !crystals.contains(&building.building_id)
                && building_alive(building)
                && team_alive_counts
                    .get(&building.team_id)
                    .is_some_and(|alive_count| *alive_count == 0)
                && !appearing_teams.contains(&building.team_id)
        }) {
            building.life.current = 0;
            building.targetable = false;
            queued_late_building_events = true;
            self.ending.torn_down_buildings.push(building.building_id);
        }
        // Order torn-down buildings per team: towers first (`None` position),
        // then constructions in `active_actors` spatial order.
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
            for actor in self.actors.values_mut() {
                // While draining, skip travelling units and units whose skills
                // were inactive at tick start; final exit cleans up all units.
                if !ready_to_finish
                    && (actor.travelling
                        || inactive_skill_managers.contains(&actor.placement.unit_id))
                {
                    continue;
                }
                // Release targets and idle automatic motion (active waypoint
                // commands continue until final exit).
                let entered_idle = actor.motion.state != MotionState::Idle;
                // Burrowed units holding fire keep updating their main skill
                // and lock until final exit.
                let holding_fire = !ready_to_finish
                    && actor
                        .underground
                        .as_ref()
                        .is_some_and(|underground| underground.below);
                if ready_to_finish {
                    // Final exit runs after all tick modules and motion updates.
                    actor.exit_fight();
                    // Drop the unit-level lock on final exit as well.
                    if let Some(group) = &mut actor.skills.main.group {
                        group.mech_lock = None;
                    }
                } else if !holding_fire
                    && entered_idle
                    && !completed_commands.contains(&actor.placement.unit_id)
                {
                    // Publish a stop only when transitioning out of non-idle
                    // motion, and not when a command completed later this tick.
                    actor.lose_target_motion(entered_idle);
                }
                actor.skills.main.clear_slots_cooling_before(
                    (!ready_to_finish).then_some(step),
                    core_step_was_finished,
                );
                // Return motion ownership to the main skill on fight end.
                actor.motion.attacker = SkillSlot::Main;
                // Drop main-skill locks; while draining before final exit,
                // keep skills that were already cooling (before `step`) or
                // locked by a permanent preemptive skill in their current state.
                if !holding_fire {
                    let skill = &mut actor.skills.main;
                    skill.drop_lock();
                    // Preserve `attack_target_left` on already-idle skills until final exit.
                    if ready_to_finish || !matches!(skill.state, skill::SkillState::Idle { .. }) {
                        skill.attack_target_left = None;
                    }
                    let cooling_before = skill
                        .cooling()
                        .is_some_and(|(started, _)| core_step_was_finished || started < step);
                    // Main skills locked by an active permanent preemptive
                    // skill stay locked until final exit.
                    let locked = skill.state == skill::SkillState::Locked;
                    if ready_to_finish || (!cooling_before && !locked) {
                        skill.set_cooling(None);
                        skill.set_phase(FightSkillPhase::Idle);
                    }
                }
                // Extra skills clear during drain only if they hold a lock;
                // lockless extra skills keep their state until final exit.
                for extra in &mut actor.skills.extras {
                    let skill = &mut extra.skill;
                    if ready_to_finish || skill.lock_target.is_some() {
                        skill.drop_lock();
                        skill.attack_target_left = None;
                        skill.set_cooling(None);
                        skill.set_phase(FightSkillPhase::Idle);
                        // Clear grouped extra-skill slots alongside the core skill.
                        skill.clear_slots_cooling_before(
                            (!ready_to_finish).then_some(step),
                            core_step_was_finished,
                        );
                    }
                }
            }
            for construction in self.constructions.values_mut() {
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
        // each wrapped with its associated summon/buff/wreckage events.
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
        // Emit death-associated buff removals and healing around each death.
        for end in ends {
            let (precedes, follows) = self.around_an_end(&end);
            events.extend(precedes);
            events.push(end);
            events.extend(follows);
        }
        // Emit deferred projectile/explosion building destructions and their tower buffs.
        for fallen in std::mem::take(&mut self.fallen_buildings) {
            let (precedes, follows) = self.around_an_end(&fallen);
            events.extend(precedes);
            events.push(fallen);
            events.extend(follows);
        }
        events.extend(self.take_repair_events());
        self.buffs.dropped.clear();
        // Run battle-end teardown after all tick death callbacks have emitted.
        if self.ready_to_finish() {
            self.clear_buffs_as_the_fight_ends(&mut events)?;
            self.score_the_fight()?;
            self.clear_terrains_as_the_fight_ends()?;
            self.end_stealth_as_the_fight_ends();
            self.end_wreckage_as_the_fight_ends();
            self.end_burrows_as_the_fight_ends()?;
            self.end_rebirths_as_the_fight_ends();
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
        self.shield.publish(&mut events);
        events.extend(self.take_terrain_events());
        // Update live-snapshot team attribution; dead owners retain their last
        // observed team for projectile events even if death returned them to
        // their original team.
        for actor in self.actors.values_mut().filter(|actor| actor.alive()) {
            actor.last_snapshot_team = actor.placement.team;
            if actor.summoned {
                let index = usize::try_from(actor.placement.unit_id - 1).expect("unit index");
                self.manifest.units[index].initial_max_life = None;
            }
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

    /// The events around a unit's death or a building's fall, before it and
    /// after it. A dead unit's buffs, cleared, follow its death; a fallen
    /// construction's precede its fall, and a fallen tower's buff on its side
    /// follows it.
    fn around_an_end(&mut self, end: &Event) -> (Vec<Event>, Vec<Event>) {
        match (end.subject, &end.payload) {
            // What a buff made a dying unit summon is made as it dies, before
            // its buffs are cleared; what its technology made it summon is
            // recorded before it dies.
            (Some(subject), EventPayload::UnitDied { .. }) if subject.kind == ObjectKind::Unit => {
                let (precedes, mut follows) = self
                    .support
                    .summoned_events
                    .remove(&subject.id)
                    .unwrap_or_default();
                follows.extend(self.buffs_cleared_by_death(subject.id));
                // Followed by wreckage-recovery healing triggered by the death.
                follows.extend(self.healing_from_wreckage(subject.id));
                (precedes, follows)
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

    /// Returns whether `team` still has at least one living unit, appearing
    /// summon, or rebirthing unit.
    fn standing(&self, team: u32) -> bool {
        self.actors
            .values()
            .any(|actor| actor.placement.team == team && actor.alive())
            || self.appearing_on(team)
            || self.rebirthing_on(team)
    }

    fn winner(&self) -> Option<u32> {
        let (blue, red) = (self.standing(0), self.standing(1));
        match (blue, red) {
            (true, false) => Some(0),
            (false, true) => Some(1),
            _ => None,
        }
    }

    /// Returns whether at most one team has any living or rebirthing units
    /// (independent of pending summons that hold battle termination open).
    fn core_step_finished(&self) -> bool {
        let mut teams = self
            .actors
            .values()
            .filter(|actor| actor.alive() || actor.rebirthing)
            .map(|actor| actor.placement.team);
        // Deployments tend to put the two teams at opposite ends of the ID
        // range. Any second team suffices, even after summons or transfers.
        teams
            .next()
            .is_none_or(|first| teams.rev().all(|team| team == first))
    }

    fn naturally_finished(&self) -> bool {
        // Active battle-skill creators and appearing summons hold battle
        // completion open; unit production lines do not.
        self.projectiles.is_empty()
            && self.support.creators.is_empty()
            && self.support.appearing.is_empty()
            && self.core_step_finished()
    }

    /// Runs end-of-tick finalization before snapshot serialization: settles
    /// intervals, removes siege/melee modifiers, prunes formation experience
    /// to integers, clears kill counts, and computes final scores when ready
    /// to finish. Forced timeout settles separately after its last recorded tick.
    fn close_tick(&mut self) -> Result<()> {
        if self.ready_to_finish() {
            self.end_super_deployment()?;
        }
        self.settle_intervals_if_finishing();
        if self.ready_to_finish() {
            // Skills exit and refresh their clocks before siege modifiers are
            // removed so removing siege does not re-refresh the current cycle.
            self.end_siege_as_the_fight_ends()?;
            // Remove melee-mode stat overlays on battle end.
            for actor in self.actors.values_mut() {
                actor.exit_melee_mode()?;
            }
            self.prune_experience();
            self.clear_kills()?;
            self.score_the_fight()?;
        }
        Ok(())
    }

    /// Computes final reactor-damage scores once per team (blue then red),
    /// after survivor buffs are cleared and before terrains are torn down.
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
        self.clear_buffs_as_the_fight_ends(&mut ignored)?;
        self.clear_terrains_as_the_fight_ends()?;
        self.end_stealth_as_the_fight_ends();
        self.end_siege_as_the_fight_ends()?;
        self.end_wreckage_as_the_fight_ends();
        self.end_burrows_as_the_fight_ends()?;
        self.end_rebirths_as_the_fight_ends();
        for actor in self.actors.values_mut() {
            actor.exit_melee_mode()?;
        }
        self.prune_experience();
        self.clear_kills()?;
        self.score_the_fight()
    }

    /// Collects deployment indices of surviving contraptions (mines, shields,
    /// and interceptor buildings) retained by `team` at battle end.
    fn retained_contraptions(&self, team: u32) -> Vec<i32> {
        let mut indices = self
            .mines
            .iter()
            .filter(|mine| mine.team() == team)
            .map(|mine| mine.deployment_index)
            .collect::<Vec<_>>();
        indices.extend(
            self.shield
                .standing
                .iter()
                .filter(|shield| shield.team == team)
                .filter_map(|shield| shield.deployment_index),
        );
        indices.extend(self.interceptors.iter().filter_map(|interceptor| {
            let InterceptorOwner::Building {
                building_id,
                team: owner_team,
                ..
            } = interceptor.owner
            else {
                return None;
            };
            (owner_team == team
                && self.buildings.iter().any(|building| {
                    building.building_id == building_id && building.life.current > 0
                }))
            .then_some(interceptor.deployment_index)
            .flatten()
        }));
        indices.sort_unstable();
        indices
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
                    retained_contraptions: self
                        .retained_contraptions(u32::try_from(team).expect("a fight has two teams")),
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
                    support: actor.created,
                    reborn: actor.rebirth_count > 0,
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

/// The buildings standing, by id.
pub(in crate::fight) fn standing_buildings(
    buildings: &[BuildingState],
) -> std::collections::BTreeSet<u64> {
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
        skill::SkillState::Locked => SkillMachineState::Lock,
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
        // The backswing's controller has handed back on its last step.
        skill::SkillState::Attack(skill::Blow::After { finish_step }) => {
            (step < finish_step).then_some(AttackPhase::After)
        }
        skill::SkillState::Attack(skill::Blow::Waiting) => match &skill.performer {
            skill::Performer::Projectile { .. } if !skill.performer.done() => {
                Some(AttackPhase::Attacking)
            }
            // A sweep is released stretch by stretch until its last.
            skill::Performer::Sweep(sweep) if !sweep.over() => Some(AttackPhase::Attacking),
            _ => None,
        },
        _ => None,
    }
}
