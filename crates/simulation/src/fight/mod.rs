// Paired fixed-point components are named `x_q32` / `z_q32` throughout, which
// `similar_names` flags on every coordinate pair.
#![allow(clippy::similar_names)]
// The files under `fight/` are one module's code split by what it mirrors in
// the build — search, motion, damage, the skill — and share its names the way
// one file would, so each opens with `use super::*`.
#![allow(clippy::wildcard_imports)]

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use mechcore_mcfr::{
    AttackPhase, BuildingState, ControlState, DamageStatistics, Domain, DurableContext,
    EnabledSkill, Event, EventPayload, FormationState, GaugeI32, Hashes, IdentityAllocator,
    LiveUnitState, McfrReader, McfrWriter, MemoryRecording, MotionState, ObjectKind, ObjectRef,
    PersonalShieldState, Producer, ProjectileState, QPlanar, QPose, QVec3, Rational, RecorderKind,
    Recording, SkillMachineState, SkillState, TickSlice, TransitionEvents, Visibility, WeaponState,
    WorldSnapshot,
};

use serde::Serialize;

use crate::{
    Error, Record, Result,
    layout::{
        CompiledLayout, ConstructionBuilding, InterceptorBuilding, MissileMine, MissileShot,
        Placement,
    },
    rules::{
        AttackConfig, AttackPath, AttackTargets, ExtraWeaponConfig, Magazine, MapBuilding,
        MapsConfig, RvoSize, SimulationConfig, TowersConfig, UnitConfig, UnitConfigs, UnitDomain,
        WeaponArc, WeaponMode, WeaponMount,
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
mod random;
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
#[cfg(test)]
mod tests;
mod timers;
mod tower;
mod underground;
mod wreckage;

#[cfg(test)]
use attacker::Facing;
pub(crate) use commander_skill::forecasts as commander_forecasts;
use construction::*;
use damage::*;
use deploy::*;
use intercept::*;
pub(crate) use math::*;
use mechcore_document::fixed::{C0_1_RAW, Q32_ONE};
use mine::*;
use motion::*;
pub(crate) use preview::preview;
use projectile::*;
use random::GrRandom;
pub(crate) use run::*;
pub use run::{
    DivergentTick, Phases, SimulationComparison, SimulationProfile, SimulationResult, SlowestStep,
    TimelineSummary,
};
use rvo::{AgentInput as RvoAgentInput, AgentKey as RvoAgentKey, AgentSizeType, FixedVec2};
use search::*;
#[cfg(test)]
use skill::ATTACK_COUNT_RESET;
#[cfg(test)]
use skill::Performer;
use skill::{
    ExtraSkill, FightSkillPhase, GroupBehaviour, JoinedSlot, Launch, Skill, SkillKind,
    SkillManager, SkillRef, SkillSlot, SkillUpdate,
};
use tower::{RunningBuff, TowerLoss};

const SPACE_UNITS_PER_METER: i64 = 1_000;

const AIR_UNIT_HEIGHT: i64 = 70_000;

const TIME_UNITS_PER_SECOND: u64 = 2_000;

const LOGIC_TICK_TIME_UNITS: u64 = 100;

/// How long a round's fight runs before time ends it: the replay's
/// `FightTime`, 120 seconds, less the two the fight spends preparing before
/// its first update (`FightPrepareState`), which the game counts against it.
/// A fight both sides survive ends on tick 2360 in every recording of one;
/// that the two seconds are the prepare state's is inferred, not read.
const FIGHT_TIME_SECONDS: u64 = 118;

pub(crate) use experience::ExperienceTable;

const FORMATION_JITTER_RANGE_TENTHS: i32 = 8;

const C0_01_RAW: i64 = 0x028F_5C28;

const NATIVE_LOGIC_DELTA_Q32: i64 = 0x0CCC_CCCC;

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
    /// Whether the tick-start snapshot the selectors score saw it visible:
    /// `ScoreRatingTargetSelector` passes over a unit that is not.
    query_visible: bool,
    /// Its visibility in that snapshot, which the selectors' own
    /// `AttackTargetFilter` asks.
    query_visibility: Visibility,
    targetable: bool,
    /// Whether it could be targeted as the tick opened, which the scores a
    /// search prepared then read: a tower that falls during the tick is
    /// still its winner.
    query_targetable: bool,
    /// `FightActor.IsVisible`, which the selectors and the range check ask
    /// and a lock already held does not: a Rhino keeps its lock on a
    /// Sandworm that burrows and walks on towards it.
    visible: bool,
    /// `FightActor.visibility`, which a shot that lands asks no more of than
    /// that it is not hidden (`IsValidTarget(Stealth)`).
    visibility: Visibility,
    query_domain: UnitDomain,
    domain: UnitDomain,
}

impl FightActorView {
    /// The visibility half of `AttackTargetFilter.Check`, which every
    /// selector's search asks: not in stealth, as the tick opened for a
    /// prepared search, or now.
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
    /// Creation order before `FightTeam.PrepareActors` sorts the fight ids.
    preparation_order: usize,
    /// Round-opening native member position, used by preparation selectors.
    record_position: (i64, i64),
    /// `FightMech.isImportantUnitEffectEnabled`, independent of its side.
    important_effect_enabled: bool,
    /// Membership in the original side's `TeamImportantUnitInfo.mechs`.
    important_registered: bool,
    rules: UnitConfig,
    /// The numbers the fight reads, which are the description corrected by the
    /// overlays. `crate::data` is the layer; nothing here reads `rules` for a
    /// number this carries.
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
    /// `TeamScoreRatingTargetSelectJob.TargetData.isFly` at preparation.
    target_query_domain: UnitDomain,
    /// The main skill's range and minimum range as the tick's searches were
    /// prepared, millimetres.
    target_query_ranges: (i64, i64),
    target_query_targets: crate::rules::AttackTargets,
    target_query_score_offsets: attacker::ScoreOffsets,
    body_rotation: i64,
    body_rotation_q32: i64,
    aim_rotation: i64,
    /// The mech body's rotation, for a unit whose weapons each turn within
    /// an arc of their own (`RotationLimitFightTransform`): the motion turns
    /// it, and each weapon turns apart from it in its skill's update.
    turret_q32: Option<i64>,
    /// Where the mech body turns to on this update, for a batch of
    /// standalone weapons ([`Simulation::aim_standalone_turret`]), which
    /// need not be the unit's own lock the motion walks on.
    turret_aim_q32: Option<i64>,
    life: i64,
    /// The last traced hit for MCFR death provenance; untraced life loss
    /// leaves it alone, independently of experience attribution.
    last_damage_source: Option<(Option<ObjectRef>, u32)>,
    /// Whether a support skill summoned it: a unit with no `MechTeam`, which
    /// counts alone and never gains experience.
    summoned: bool,
    /// Side-effect sources retained by the team's effect manager after
    /// `SummonSystem.RemoveMech` clears them from a dead unit. A summoned
    /// rebirth adds those sources again before activating the unit.
    cleared_summon_effects: Option<Box<crate::layout::UnitEffects>>,
    /// `FightMech.IsSuperDeployment`: still travelling to the field, which
    /// `FightCoreSystem.TeamUpdate` counts alive and does not update.
    travelling: bool,
    /// Whether its skill has searched an attack target: every unit at the
    /// fight's presearch, and a travelling one only at its first update.
    searched_attack: bool,
    /// `FightActor.lastLifeBeforeSuicide`: the life a unit had as its own
    /// blow took it, which its explosion deals.
    last_life_before_suicide: i64,
    /// `PilotAI`'s command: the path a Mobile Beacon walks it along, which
    /// its motion follows rather than its lock until it arrives.
    command: Option<pilot::MoveCommand>,
    /// The buffs running on it, `BuffManager`'s list.
    buffs: Vec<RunningBuff>,
    /// Its `EnergyShieldController`'s energy and maximum, when a shield
    /// source is in force on it: `EnergyShieldProvider.AddEffect` sets the
    /// controller's `lifeRate`, and its `Open` fills it to the whole part of
    /// the unit's maximum life times that rate.
    shield: Option<PersonalShield>,
    /// Its `BuffCycleController`s, one for each of its buff sources.
    buff_cycles: Vec<buff_cycle::BuffCycle>,
    /// Each controller's `isAvailable`: technology switching reaches only
    /// that source, while activation and deactivation reach every source.
    buff_cycles_available: Vec<bool>,
    /// The secondary-damage provider's dictionary entry: true when it is
    /// the origin controller that `BuffEffectProvider` also registers.
    secondary_buff_controller: Option<bool>,
    /// Whether the origin controller remains on the skill's hit list.
    secondary_buff_origin_registered: bool,
    /// Whether `DeadEffectSystem` still registers this unit's technology
    /// effects; death deactivation removes them before the next update.
    dead_effects_active: bool,
    /// Whether its sweep skill holds what its technology changes: cleared
    /// while that technology is switched off.
    sweep_intensified: bool,
    /// Whether `MoveAbilityRangeItemSystem` holds its sand fog's action on
    /// its move ability: taken off while its technology is switched off.
    sand_fog_held: bool,
    /// Whether `MoveAbilitySummonSystem` holds its surfacing line's action on
    /// its move ability: taken off while its technology is switched off.
    surfacing_line_held: bool,
    /// `FightMech.isFly`: whether it flies now, its type's domain unless a
    /// technology turned it (`FightMech.SetTechFly`). Everything in the
    /// fight that asks whether it flies reads this.
    pub(in crate::fight) domain: UnitDomain,
    /// The domain whose conditional data is currently written by
    /// `RefreshOtherEffect`; a `FlyTech` timer can leave the body elsewhere.
    modifier_domain: UnitDomain,
    /// The domain it last stood at the height of: `FightMech.SetPosition`
    /// applies it, including the call made by `SetTechFly` as its domain turns.
    pub(in crate::fight) placed_domain: UnitDomain,
    /// Its flight provider's pending callback: due step and whether it
    /// flies afterwards. Deactivating the provider does not stop the timer.
    fly_transition: Option<(u64, bool)>,
    /// `BuffManager.stateDatas` of `BuffEffectType.SpeedChangeRate` above
    /// zero: no buff writes a speed rate on it now.
    ignores_speed_rate: bool,
    /// Whether its main skill's selector is a `LifePriorityTargetSelector`
    /// its technology turned it to (`SkillSearchTargetProvider`).
    life_priority: bool,
    /// `FightMechIgnoreTargetManager`: what its skills' chains pass over.
    chain_records: chain::ChainRecords,
    /// Its `CloakController`, once its technology made one.
    cloak: Option<cloak::Cloak>,
    /// `SpawnAdvancedShieldController.attackCount` and `spawnShieldCount`.
    shield_hits: u32,
    spawned_shields: u32,
    /// `AmmoSkillPool.remainAmmo` of a melee mode's unit: the rounds its
    /// main skill has left.
    ammo: Option<u32>,
    /// The step a melee skill's transition ends, its `GRTimer` due.
    melee_transition_at: Option<u64>,
    /// Whether its melee mode has written its numbers
    /// (`MeleeModeOwnerInfo.HasMeleeModeDataModifier`).
    melee_written: bool,
    /// `MechDataChangeInt.DisableBody`, which a permanent preemptive skill
    /// whose source answers `IExtraSkill.DisableBody` writes as it takes
    /// over (`PreemptiveSkillController.ActivePermanentPreemptiveSkill`).
    body_disabled: bool,
    /// `BuffManager.beHitDelayBuffInfos`: the buffs that disable technology
    /// a unit it hit queued on it, each with that unit, which
    /// `InvokeDelayAddBuff` adds as its `BuffManager.Update` ends.
    delayed_buffs: Vec<(u64, crate::modifier::BuffSource)>,
    /// `FightMech.mechCreateType` is `ParasiticalSummon`: a buff summoned it
    /// as a unit died, and it summons nothing as it dies.
    parasitic: bool,
    /// `FightMech.mechCreateType` is not the default: the fight made it,
    /// rather than its side deploying it from a formation.
    created: bool,
    /// `FightMech.rebirthCount`: the times it has been reborn in this fight.
    rebirth_count: u32,
    /// `FightMech.isRebirthing`: dead and rising where it fell, which holds
    /// its side standing.
    rebirthing: bool,
    /// `MotionController.totalMoveDistanceWithoutDisableTech`, Q32.32 metres,
    /// and `prevPosition`, where its last `Move` before a solve found it.
    moved_q32: i64,
    move_mark_q32: (i64, i64),
    /// Its `AutoRecoveryController`'s clocks, when a repair source is in
    /// force on it.
    recovery: Option<recovery::RecoveryClock>,
    /// Its entry in `ReactiveArmorSystem`, when a technology gives it one.
    reactive_armor: Option<reactive_armor::ReactiveArmorState>,
    /// `RVOControllerFixed._maxSpeed`: the speed `Active` read when the unit
    /// took the field, which `StopMove` hands the agent as its maximum. A
    /// buff that changes the unit's speed later reaches a moving agent through
    /// `Move`, and never this.
    rvo_max_speed_q32: i64,
    /// `FightActor.visibility`: a hidden unit is no target.
    visibility: Visibility,
    /// `SkillManager.isActive`: a move ability stops every skill while it
    /// burrows or surfaces.
    skills_active: bool,
    /// Its move ability, for a unit whose description moves underground.
    underground: Option<underground::Underground>,
    /// The side it was deployed on, which a control beam may have turned it
    /// from.
    original_team: u32,
    /// The last live snapshot's side, retained after death as the Adapter's
    /// `capture.object_teams` does when resolving projectile event sources.
    last_snapshot_team: u32,
    /// The formation it was deployed in, which it leaves when it is turned
    /// and is counted in again when it dies.
    original_formation: u64,
    pub(in crate::fight) motion: Motion,
    pub(in crate::fight) skills: SkillManager,
}

/// A unit's own shield, `EnergyShieldController`.
#[derive(Debug, Clone, Copy)]
struct PersonalShield {
    energy: i64,
    maximum: i64,
    /// `isEnable`, cleared while its technology is switched off.
    enabled: bool,
    /// `recordRate`: its energy over its maximum as it was switched off,
    /// Q32.32.
    record_rate_q32: i64,
}

impl PersonalShield {
    /// `EnergyShieldBehaviour.IsAvaliable`: enabled with energy left, which
    /// a hit asks before the shield takes it (`DamagePerformer.
    /// PerformHitTargetEffect`, `FightMech.OnHitted`).
    fn available(&self) -> bool {
        self.enabled && self.energy > 0
    }

    /// `EnergyShieldProvider.DoActive` as its unit's effects are activated,
    /// which opens the shield full: a unit arriving from a flank brings up
    /// the shield its placement closed.
    fn open(&mut self) {
        self.energy = self.maximum;
    }
}

/// The production lines the units run, one creator each, made as the fight
/// starts in the order the units were placed, each unit's in the order its
/// lines reach it.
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

/// The battlefield shields the units carry into the fight, each where its
/// owner stands as it is placed: `AdvancedEnergyShieldProvider` creates one
/// for a unit whose equipment is a Barrier.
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

/// `GameRiver.BuildingType.Special`.
const CONSTRUCTION_BUILDING_TYPE: u32 = 3;

/// The identities the fight hands out as it goes: to projectiles, and to the
/// units and formations that join it.
struct Identities {
    /// The projectiles', and every other object's the recording numbers.
    objects: IdentityAllocator,
    /// The identity the next unit to join takes, and its formation's.
    next_unit: u64,
    next_formation: u64,
    /// The recorder's unit-keyed formation survives a return to its team.
    turned_formations: BTreeMap<u64, u64>,
}

/// `FightingState` as the fight ends: the step it stops on, and what its end
/// tore down and still owes the recording.
#[derive(Default)]
struct Ending {
    /// The step the fight stops on: a side had already won when it began,
    /// and no skill updates on it.
    stop_step: Option<u64>,
    terminal_drain_pending: bool,
    late_building_events_pending: bool,
    /// The buildings `FightCoreSystem.TryDstroyTower` tore down, whose
    /// `building_destroyed` the next tick records.
    torn_down_buildings: Vec<u64>,
    /// Whether `FightResultController.CalculateResult` has scored the fight.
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
    #[allow(dead_code)]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.len() == 0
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

    #[allow(
        clippy::cast_possible_truncation,
        reason = "checked against DENSE_LIMIT (65536)"
    )]
    pub(in crate::fight) fn remove(&mut self, id: &u64) -> Option<Actor> {
        let key = *id;
        if key < Self::DENSE_LIMIT {
            let prev = self
                .slots
                .get_mut(key as usize)
                .and_then(Option::take)
                .map(|(_, old)| old);
            if prev.is_some() {
                self.dense_len -= 1;
            }
            return prev;
        }
        self.overflow.remove(id)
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

    pub(in crate::fight) fn values(&self) -> impl Iterator<Item = &Actor> {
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
    actors: ActorMap,
    /// `TeamTranslationSystem.translatingDatas`, which a `SyncDictionary`
    /// keeps in the order of its keys: two units due on one tick are turned
    /// the lower identity first, whichever beam began first.
    translations: Vec<control::Translation>,
    /// The turned units that died this tick, in the order they died, whose
    /// `OnDead` hands them back to their side once every unit has updated.
    /// The units a death handed back to the side they were deployed on:
    /// `FightTeam.AddMech` put them in that side's trees after the dead had
    /// left them, and nothing takes them out again.
    returned_dead: BTreeSet<u64>,
    /// The splashes under way that diffuse, in the order they started: the
    /// `GRTimerManager` timers of their performers.
    diffusions: Vec<diffusion::Diffusion>,
    /// The chains under way, in the order they started: the
    /// `GRTimerManager` timers of their `HitEffectControl`s.
    chains: Vec<chain::ChainJump>,
    turned_fallen: Vec<u64>,
    /// The units a beam turned on this tick, whose formations of their own
    /// the recorder numbers as it records the tick.
    turned_unnamed: Vec<u64>,
    /// `DeadEffectSystem.deadEffectMeches` of `DeadExplosiveController`: the
    /// units with an explosion that died this tick, in the order they died,
    /// and whether each took its own life.
    dead_explosions: Vec<(u64, bool)>,
    /// `DeadEffectSystem.deadEffectMeches`: units whose death controllers
    /// run before the shared actor callbacks, in death order.
    dead_exits: Vec<u64>,
    /// `DeadEffectSystem.deadActors`: units and buildings in death order.
    dead_actors: Vec<FightActorRef>,
    /// The step being simulated, which what happens inside a hit reads.
    step_now: u64,
    /// `GRTimerManager.processIndex` is nonnegative while callbacks run;
    /// a timer appended by a callback receives its first update this tick.
    updating_timers: bool,
    timers: timers::Timers,
    /// Every side's `FightTeam.activeActors`, the order it updates its units
    /// in and hands a buff for all of it out: see [`deploy::prepare_actors`].
    /// The sides share the list, and each reads its own in it.
    active_actors: Vec<FightActorRef>,
    team_random: BTreeMap<u32, GrRandom>,
    projectiles: Vec<Projectile>,
    /// Each side's interceptors, `InterceptSystem`'s sources.
    interceptors: Vec<Interceptor>,
    /// Each side's missiles still standing, `MineSystem`'s, in side order.
    mines: Vec<Mine>,
    /// Each side's `SuperDeploymentController` that opened with a unit
    /// travelling.
    travels: BTreeMap<u32, super_deployment::Travel>,
    buildings: Vec<BuildingState>,
    /// `OpponentController.GetActors`: full-team lists prepared before the
    /// tick's modules, distinct from spatial queries' traversal order.
    opponent_actors: BTreeMap<u32, Vec<FightActorRef>>,
    opponent_ground_actors: BTreeMap<u32, Vec<FightActorRef>>,
    opponent_air_actors: BTreeMap<u32, Vec<FightActorRef>>,
    target_quadtrees: BTreeMap<u32, TargetActorQuadtree>,
    /// The target trees as `FightCoreSystem.PreCalculate` found them, as the
    /// tick's search order was taken: what a prepared search asks.
    prepared_target_quadtrees: BTreeMap<u32, TargetActorQuadtree>,
    /// Each side's units alone, `FightTeam.mechQuadtree`, which the
    /// experience a kill shares out is looked for in.
    mech_quadtrees: BTreeMap<u32, TargetActorQuadtree>,
    /// Buildings a projectile destroyed this tick, held until every projectile
    /// has resolved so their events follow all of the tick's shots.
    fallen_buildings: Vec<Event>,
    /// The buildings standing when the tick's target queries were prepared,
    /// as `target_query_alive` is for a unit.
    buildings_query_alive: std::collections::BTreeSet<u64>,
    /// The buildings no unit searches for, which the target trees hold all
    /// the same.
    unsearchable_buildings: BTreeSet<u64>,
    /// Every construction's blocks, the buildings that are a
    /// `FightConstruction`: not a tower, nor an interceptor.
    construction_blocks: BTreeSet<u64>,
    /// The constructions whose skill fires, by building.
    constructions: BTreeMap<u64, Construction>,
    /// `BattleStatisticManager`'s counters.
    statistics: statistics::StatisticsSystem,
    /// `AdvancedEnergyShieldSystem`'s battlefield shields.
    shield: shield::ShieldSystem,
    /// `SupportUnitSystem`'s creators and the summons still appearing.
    support: support_unit::SupportUnitSystem,
    /// `CommanderSkillSystem`'s releases still to land.
    commander: commander_skill::CommanderSkillSystem,
    /// `ExpSystem`'s formations, attackers and loot.
    exp: experience::ExpSystem,
    /// `FightCoreSystem`'s attackers of each target, whom its death credits.
    kills: kills::KillCounts,
    /// `RangeItemSystem`'s terrains and the units standing in them.
    terrain: terrain::TerrainSystem,
    /// `RecoveryEffectSystem`'s repairing units.
    repair: repair::RepairSystem,
    /// Registration order of `AutoRecoveryController` instances.
    next_recovery_order: u64,
    /// `TeamClearRangeItemManager.m_deltaTime`: its updates since it last
    /// cleared.
    clear_range_item_time: i32,
    /// `StealthTechSystem`'s units.
    stealth: stealth::StealthSystem,
    /// `SiegeModeEffectSystem`'s units.
    siege: siege::SiegeModeSystem,
    /// `WreckageRecoverySystem`'s holders.
    wreckage: wreckage::WreckageSystem,
    /// `BurrowSystem`: the units a technology burrows.
    burrow: burrow::BurrowSystem,
    rebirth: rebirth::RebirthSystem,
    /// `MechGrounpSystem`'s groups.
    mech_groups: mech_group::MechGroupSystem,
    /// The RVO simulator's state and the obstacles besides the units.
    rvo: RvoState,
    parallelism: crate::Parallelism,
    building_collisions: building_collide::BuildingCollisions,
    /// The buffs on constructions and the buff events a tick holds back.
    buffs: tower::BuffState,
    /// The towers of both sides and what losing one writes.
    towers: tower::TowerSystem,
    /// The identities the fight hands out.
    ids: Identities,
    /// How the fight ends, and what its end still owes the recording.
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
    #[cfg(test)]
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
            std::sync::Arc::clone(&catalog.experience),
            catalog.super_deployment,
            seed,
        )
    }

    #[cfg(test)]
    fn new_unprepared(
        layout: &CompiledLayout,
        configs: &UnitConfigs,
        towers: &TowersConfig,
        maps: &MapsConfig,
        seed: i32,
    ) -> Result<Self> {
        let catalog = crate::SimulationCatalog::embedded()?;
        Self::new_unprepared_parts(
            layout,
            configs,
            towers,
            maps,
            std::sync::Arc::clone(&catalog.experience),
            catalog.super_deployment,
            seed,
        )
    }

    #[allow(clippy::too_many_lines)]
    fn new_unprepared_parts(
        layout: &CompiledLayout,
        configs: &UnitConfigs,
        towers: &TowersConfig,
        maps: &MapsConfig,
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
        let mut actors = initialize_actors(layout, configs, seed)?;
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
            translations: Vec::new(),
            turned_fallen: Vec::new(),
            turned_unnamed: Vec::new(),
            returned_dead: BTreeSet::new(),
            diffusions: Vec::new(),
            chains: Vec::new(),
            dead_explosions: Vec::new(),
            dead_exits: Vec::new(),
            dead_actors: Vec::new(),
            step_now: 0,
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
                next_formation: 0,
                turned_formations: BTreeMap::new(),
            },
            ending: Ending::default(),
            buildings,
            opponent_actors: BTreeMap::new(),
            opponent_ground_actors: BTreeMap::new(),
            opponent_air_actors: BTreeMap::new(),
            prepared_target_quadtrees: target_quadtrees.clone(),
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
        simulation.number_joiners();
        simulation.enter_effects_fight();
        simulation.restore_standing_oil(&layout.standing_oil)?;
        // `CommanderSkillManager.OnFightStart`: a path is given out before
        // the first tick, and lands nothing.
        let releases = std::mem::take(&mut simulation.commander.releases);
        simulation.commander.releases = simulation.start_paths(releases);
        simulation.seed_statistics(&construction_groups);
        simulation.seed_experience()?;
        simulation.start_side_streams(layout.round);
        simulation.place_sub_effects()?;
        simulation.deploy_attack_intervals()?;
        simulation.refresh_opponent_actor_lists();
        simulation.face_constructions_at_fight_start(&layout.legacy, &layout.delivered);
        simulation.snapshot_search_ranges();
        Ok(simulation)
    }

    /// `FightPrepareState`, then `FightingState.Enter`. The prepare state
    /// runs the presearch (`PresearchTargetController.Start`), and only the
    /// fighting state enters the modules into the fight, so the presearch
    /// scores every unit as it was deployed: a Typhoon of replay 67263060's
    /// round 5 with Field Entrenchment presearches with its 100 metres, not
    /// the 120 its trench gives it from the first tick, and locks a Phantom
    /// Ray out of either reach over a Void Eye 115 metres off.
    /// `SiegeModeEffectSystem.OnEnterFight` digs its units in after each
    /// skill drew its first interval as it was deployed, from the interval
    /// the trench has not shortened yet.
    pub(in crate::fight) fn set_parallelism(&mut self, parallelism: crate::Parallelism) {
        self.parallelism = parallelism;
    }

    pub(in crate::fight) fn prepare_and_enter_fight(&mut self) -> Result<()> {
        self.initialize_presearch_targets()?;
        self.enter_siege_fight()?;
        self.start_interceptions_fight();
        self.snapshot_search_ranges();
        Ok(())
    }

    /// A unit joining the fight later takes the next number, and its
    /// formation the next formation's.
    fn number_joiners(&mut self) {
        self.ids.next_unit = self.actors.keys().max().map_or(1, |id| id + 1);
        self.ids.next_formation = self
            .actors
            .values()
            .map(|actor| actor.placement.formation_id)
            .max()
            .map_or(1, |id| id + 1);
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

    /// Every skill a unit's `GetSkills()` holds, slot by slot: the main
    /// skill's group, then each extra skill's.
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
                        i64::try_from(self.step_now).unwrap_or(i64::MAX) - skill.attack_time_anchor,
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

    /// `FightSkill.GetAttackRange` of the skill at a place of its group, in
    /// Q32.32 metres: the main skill's for what it locks, a main slot's
    /// beyond it, and an extra skill's.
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
            // A skill that reaches past the main skill's range reads the
            // main skill's `GetAttackRange` in Q32.32 and adds its own: a
            // Secondary Armament under a buff that cuts the Sabertooth's
            // range by 30% reads the main gun's 77 metres and 88 raw, and 2
            // more.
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

    /// `FightSkill.GetNormalDamage(0)` of a skill: a beam's at its ramp's
    /// first step, whatever step it is on.
    fn slot_normal_damage(&self, actor: &Actor, skill_ref: SkillRef) -> i32 {
        if let Some(damage) = self.beam_snapshot_damage(skill_ref) {
            return damage;
        }
        let damage = match skill_ref.slot {
            SkillSlot::Main => {
                match &actor.rules.attack.path {
                    // The Steel Balls of `wall-laser.yaml` read 2, which is
                    // 55 at its first multiplier, on every tick of their
                    // fight.
                    crate::rules::AttackPath::Laser { .. } => {
                        actor.stats.laser_normal_damage(&actor.rules, 0)
                    }
                    _ => actor.stats.normal_damage(&actor.rules),
                }
            }
            SkillSlot::Extra(index) => {
                let rules = &actor.skills.extras[index].rules;
                match &rules.attack.path {
                    // An extra beam with a damage rate ramps from the unit's
                    // base damage at that rate: Energy Diffraction's read 1.
                    crate::rules::AttackPath::Laser { damage_multipliers }
                        if rules.damage_rate > 0.0 =>
                    {
                        actor.stats.ramped_laser_damage(
                            actor.rules.attack.base_damage,
                            damage_multipliers,
                            (rules.damage_rate, 0),
                            (0, UnitDomain::Ground),
                            true,
                        )
                    }
                    _ => {
                        self.skill_attacker(skill_ref)
                            .expect("skill owner identity is stable")
                            .attack_damage
                    }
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

    /// Reads a unit with no enemy left at its interval as composed, with no
    /// stagger.
    ///
    /// The stagger rides on the cycle in progress, and a unit's last enemy
    /// dying ends it: from the tick after, the game reads a Marksman at 62, an
    /// Arclight at 18 and a Wraith at 32 — their descriptions — whatever cycle
    /// they were on. That reset is the lock being lost, so it reaches only a
    /// unit that still held one: the Mustang of `m3-crawler.yaml` (seed
    /// 1787720817) whose own target died the tick before the last enemy did
    /// stands idle and lockless, and reads its drawn 6 until the fight's final
    /// tick, where every unit reads its composed interval.
    ///
    /// A side with a unit rising where it fell is not left, and its enemies
    /// read on.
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
        // Constructions run the same SkillManager non-fighting path. A
        // pending summon can resume fighting after ExitFight has refreshed
        // their clocks, even on the side that temporarily has no units.
        if alive_teams.len() < 2 {
            settled.extend(self.constructions.keys().filter_map(|&id| {
                let owner = FightActorRef::Building(id);
                self.fight_actor_is_alive(owner).then(|| {
                    let interval = self.attacker(owner).unwrap().attack_interval_q32;
                    (owner, seconds_q32_to_steps(interval), Vec::new())
                })
            }));
        }
        // `RefreshAttackInterval` with the clock refreshed: each skill, and
        // each slot of its group, that holds a lock, and on the fight's last
        // tick every one, reads its own composed interval.
        let refresh = |skill: &mut Skill, interval: u64| {
            let anchor = i64::try_from(step).unwrap_or(i64::MAX)
                - i64::try_from(interval).unwrap_or(i64::MAX);
            let held = skill.lock_target.is_some();
            if every_unit || held {
                skill.current_attack_interval = interval;
                skill.attack_time_anchor = anchor;
                skill.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
                // RefreshAttackInterval(true) sets attackTime to the
                // interval: the skill is ready when fighting resumes.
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
            // SkillManager.Update(false) exits its skills only when active
            // and not holding fire. Inactive managers pause their own clocks;
            // holding fire updates the main skill even after the last kill.
            // Travel's TeamUpdate skip below already holds its clocks.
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
        self.step_now = step;
        let fight_was_finished = self.naturally_finished();
        let winner_was_decided = self.winner().is_some();
        let core_step_was_finished = self.core_step_finished();
        self.ending.stop_step = core_step_was_finished.then_some(step);
        self.refresh_target_query_snapshot();
        // `GRTimerManager.Update` runs before any module, in timer registration
        // order. A summon whose second is up joins on its callback. Searches were
        // prepared without them, after the last tick's modules, and find them
        // from the next: the Crawlers around a Rhino that has just dropped go
        // on searching for what they were after. Their own searches were not
        // prepared, and find the summons that joined with them.
        self.updating_timers = true;
        let mut events = Vec::new();
        let mut torn_down = Vec::new();
        if publish_late_building_events {
            // The towers the fight's end tore down, and then every buff a
            // unit still runs, cleared as the fight is left
            // (`BuffManager.Clear`): a buff the loss of a tower wrote and
            // that has not run out is written as cleared on every survivor.
            // `DeadEffectSystem` writes them after the tick's shots, below.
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
                    EventPayload::BuildingDestroyed { position },
                ));
            }
        }
        self.update_timers(step, &mut events)?;
        self.updating_timers = false;
        self.refresh_opponent_actor_lists();
        // Native search jobs retain the actor-quadtree candidate order
        // prepared at the start of this FightCore update.
        let target_search_order = self.target_search_order();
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
        // `CloakSystem` is the first module to update.
        self.step_cloaks();
        // `BuffSystem` updates before `CommanderSkillSystem`.
        self.step_buff_cycles(&target_search_order, &mut events)?;
        // `CommanderSkillSystem` and then `MineSystem` update before
        // `FightCoreSystem`: a skill lands, and a missile fires, on where
        // their enemies stood as the tick opened.
        self.step_battle_skills(step, &target_search_order, &mut events)?;
        self.step_mines(&mut events)?;
        // `TeamTranslationSystem` follows commander skills and mines: damage
        // they deal can bring a unit below its accumulated control progress
        // before that unit updates in `FightCoreSystem` on the same tick.
        self.update_translations(step, &mut events)?;
        // `AdvancedEnergyShieldSystem` updates after `TeamTranslationSystem`
        // and before `MechGrounpSystem`.
        self.step_carried_shield_recovery(step);
        // `MechGrounpSystem` updates before `RangeItemSystem`.
        self.step_groups();
        // `RangeItemSystem` updates after `MineSystem` and before
        // `FightCoreSystem`.
        self.step_terrains(&mut events)?;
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
                // `MotionController.Update` asks its radius change after its
                // state machine and before it moves the body, and
                // `BuffManager.Update` runs after it.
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
            // Every construction updates, a wall block as a turret: one that
            // fires runs its skill, and each runs its buffs last.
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
                // With the fight over, `FightConstruction.Update` returns
                // before `BuffManager.Update`, as a unit's does.
                if self.ending.stop_step.is_none() {
                    self.update_construction_buffs(building_id, &mut events)?;
                }
            }
        }
        let naturally_finished_before_projectiles = self.naturally_finished();
        self.step_projectiles(&mut events)?;
        self.step_interceptors(&mut events)?;
        // `SuperDeploymentSystem` updates after `InterceptSystem`.
        self.step_super_deployment()?;
        // `AutoRecoverySystem` updates after `SuperDeploymentSystem`.
        self.step_auto_recovery(&mut events)?;
        // `SupportUnitSystem` updates after `InterceptSystem`: a creator's
        // summons are made after every unit has moved and every shot landed.
        self.step_support_units(step, &mut events)?;
        // `DeadEffectSystem` updates after `FightCoreSystem` and
        // `ProjectileSystem` (`FightController.AddModules`), and calls `OnDead`
        // on what died this tick: a tower's loss reaches its side after every
        // unit has updated, and counts from the next tick whichever side felled
        // it.
        // Its dead effects first, the explosions among them, and then each
        // dead actor's `OnDead`.
        // The acid controller before the explosive one
        // (`DeadEffectSystem.Init`).
        self.step_dead_acids()?;
        self.step_dead_explosions(&mut events)?;
        // The rebirth controller after it, and every controller's
        // `PerformDeadEffect` and `Update` before any `OnDead`.
        let dead = std::mem::take(&mut self.dead_exits);
        let mut made = Vec::new();
        for &unit_id in &dead {
            let technology = self.actors[&unit_id]
                .placement
                .effects
                .dead_summon
                .filter(|_| self.technology_dead_effect_held(unit_id));
            if let Some(summon) = technology {
                let mut before = Vec::new();
                made.extend(self.summon_by_technology(unit_id, summon, &mut before)?);
                self.support
                    .summoned_events
                    .entry(unit_id)
                    .or_default()
                    .0
                    .extend(before);
            }
        }
        self.step_rebirths(&dead)?;
        // After its controllers, `DeadEffectSystem.Update` calls virtual
        // OnDead in the shared deadActors order, including fallen towers.
        // OnDead callbacks can append more actors: Dominion Core's
        // DestroySelf deaths enter the same list and are handled this update.
        self.finish_crystal_deaths();
        let mut dead_index = 0;
        while dead_index < self.dead_actors.len() {
            let dead_actor = self.dead_actors[dead_index];
            dead_index += 1;
            // FightActor.OnDead raises QueryElementDestroyed before derived
            // death callbacks, including buffs that immediately summon units.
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
                    // The Adapter samples GetPositionInt3D as OnDead begins,
                    // after travel updated, before death deactivates effects.
                    let actor = &self.actors[&unit_id];
                    for event in events.iter_mut().chain(self.fallen_buildings.iter_mut()) {
                        if event.subject == Some(actor.object_ref())
                            && let EventPayload::UnitDied { position } = &mut event.payload
                        {
                            *position = actor.recorded_position();
                        }
                    }
                    // FightExplosionSkill.OnOwnerDead unregisters its dead
                    // effect. A death added after the controllers ran must
                    // not leave an explosion queued for the next update.
                    self.dead_explosions.retain(|&(id, _)| id != unit_id);
                    // `BuffManager.OnMechDead` runs before ExitFight and
                    // OnMechDead listeners, and joins its summons immediately.
                    made.extend(self.summon_from_the_dead(unit_id)?);
                    // FightMech.OnDead deactivates summons itself; ordinary
                    // units are deactivated by DeadEffectSystem after OnDead,
                    // including its travel-finished death listener.
                    self.drop_buffs_of_the_dead(unit_id)?;
                    // MotionController.ExitFight changes to Idle through
                    // TransitionState.Exit before death removes providers.
                    if self.actors[&unit_id].motion.state == MotionState::Transitioning {
                        self.exit_transition(unit_id)?;
                    }
                    self.actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable")
                        .exit_fight_on_death();
                    // `FightMech.OnDead` raises `OnMechDead`, which a side's
                    // `TeamWreckageRecoveryManager` registered with for each unit
                    // its holders struck.
                    // `FightEffectSystem.DeactiveEffect` of the dead unit.
                    if self.actors[&unit_id].summoned {
                        self.deactive_effect(unit_id)?;
                    }
                    self.super_deployment_on_dead(unit_id)?;
                    self.exit_terrains_on_dead(unit_id)?;
                    self.remove_produced_mech(unit_id);
                    // `SummonSystem.RemoveMech` was registered when the unit joined,
                    // before a later strike registered wreckage recovery. Destroying
                    // the summon removes its data before recovery reads its life.
                    self.clear_dead_summon(unit_id)?;
                    self.wreckage_on_dead(unit_id)?;
                    // `SkillManager.OnOwnerDead` stops its skills, a control beam's
                    // `ControllEffect` among them: the Rhino a Hacker was turning
                    // holds no entry from the tick the Hacker dies.
                    self.sync_beam(unit_id);
                    if !self.actors[&unit_id].summoned {
                        self.deactive_effect(unit_id)?;
                    }
                    self.try_process_dead_important_unit(unit_id)?;
                }
            }
        }
        self.dead_actors.clear();
        self.number_as_recorded(&made);
        // Every death controller runs before any actor's OnDead. Publish
        // their summons together, once the frame assigned recording IDs;
        // a buff's summons still belong to its individual OnDead call.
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
        // `WreckageRecoverySystem` updates after `DeadEffectSystem` and
        // `FightEffectSystem`.
        self.step_wreckage();
        // `BurrowSystem` updates after it.
        self.step_burrows()?;
        self.step_building_collisions();
        // `ClearRangeItemSystem` updates after `BurrowSystem`.
        self.step_clear_range_items()?;
        // `SiegeModeEffectSystem` updates after `FightConstructionSystem`,
        // and `StealthTechSystem` after it, one of the last modules.
        self.step_siege()?;
        self.step_stealth();
        // `RecoveryEffectSystem` updates after `StealthTechSystem`.
        self.step_repair()?;
        // A side whose last unit died this tick loses its towers even when
        // a shot landing on the same tick is what leaves the fight finished:
        // a Sandworm's blow that kills the last Overlord as a tower's shot
        // lands. Only a fight that waited on its shots alone, its last unit
        // gone earlier, drains without them.
        let unit_died_this_tick = events
            .iter()
            .any(|event| matches!(&event.payload, EventPayload::UnitDied { .. }));
        let projectile_finished_fight = !naturally_finished_before_projectiles
            && self.naturally_finished()
            // Draining alone means the core had already finished before
            // this update. A last enemy translated this tick still loses
            // its side's buildings, even if the final shots also land now.
            && core_step_was_finished
            && !unit_died_this_tick;
        // `FightingState.Update` runs `FightCoreSystem.TryDstroyTower` after
        // every module has updated: a side that has lost its last unit loses
        // its towers on that tick, whatever dealt the last blow, and their
        // `OnDead` lands on the next. Projectile drain reaches the same round
        // result without mutating buildings (observed in Fang mirror fights).
        // A tick that leaves both sides with no unit, a Missile Strike
        // landing among both sides' Crawlers, fells both sides' towers.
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
        // `TryDstroyTower` takes down a side's towers and its constructions;
        // an interceptor, a crystal of the side's, stands to the fight's end.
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
        // A side's towers fall first and then its constructions, in the
        // order its `constructions` list holds them (`FightTeam.
        // GetConstructions`), the order `PrepareActors` sorted them in: a
        // Rapid-Fire Turret behind a wall falls before the wall's blocks.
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
                // TeamUpdate skips a travelling unit. An inactive skill
                // manager also skips its non-fighting path, even if this
                // tick's later motion update reactivates it. Final ExitFight
                // still cleans up both kinds of unit.
                if !ready_to_finish
                    && (actor.travelling
                        || inactive_skill_managers.contains(&actor.placement.unit_id))
                {
                    continue;
                }
                // Every motion loses its target: one without a command enters
                // `MotionIdleState`, whose `Enter` asks `StopMove`, so a unit
                // that took a tower on the last kill's tick publishes no speed
                // at the next solve. A command stays active and moves on
                // while a won fight runs on, and the fight's end idles every
                // motion.
                let entered_idle = actor.motion.state != MotionState::Idle;
                // A manager holding fire updates its main skill all the same
                // (`SkillManager.Update`, `isHoldFire`): a Sandworm below
                // keeps its lock and walks on until the fight ends.
                let holding_fire = !ready_to_finish
                    && actor
                        .underground
                        .as_ref()
                        .is_some_and(|underground| underground.below);
                if ready_to_finish {
                    // `FightingState.Update` leaves the fight after the
                    // modules updated, including this tick's motion.
                    actor.exit_fight();
                    // Leaving the fight drops the unit's own lock too.
                    if let Some(group) = &mut actor.skills.main.group {
                        group.mech_lock = None;
                    }
                } else if !holding_fire
                    && entered_idle
                    && !completed_commands.contains(&actor.placement.unit_id)
                {
                    // `MotionIdleState.Enter` publishes StopMove only on a
                    // transition. Already idle summons keep their untouched
                    // agent request while the core waits for pending units.
                    // `SkillManager.Update` precedes `PilotAI.Update`: a
                    // command completing afterwards cannot idle this update.
                    actor.lose_target_motion(entered_idle);
                }
                actor.skills.main.clear_slots_cooling_before(
                    (!ready_to_finish).then_some(step),
                    core_step_was_finished,
                );
                // `FightMech.OnFightEnd` hands the motion back to the main
                // skill (`SetMotionAttackerAfterSkill`).
                actor.motion.attacker = SkillSlot::Main;
                // The main skill lets its target go. A won fight runs on
                // without `FightSkill.ExitFight` until it ends: a skill
                // already cooling goes on cooling at what it named, and only
                // the end of the fight ends it. A cooling this very tick
                // would have begun is not one the build's attack state has
                // entered yet, and goes idle with it.
                if !holding_fire {
                    let skill = &mut actor.skills.main;
                    skill.drop_lock();
                    // A stopped manager skips an idle skill with no lock.
                    // Keep what `OnChangeTeam` left until final exit.
                    if ready_to_finish || !matches!(skill.state, skill::SkillState::Idle { .. }) {
                        skill.attack_target_left = None;
                    }
                    let cooling_before = skill
                        .cooling()
                        .is_some_and(|(started, _)| core_step_was_finished || started < step);
                    // SkillLockState.Enter cleared the lock, so the
                    // non-fighting manager does not call ExitFight for it.
                    // A permanent preemptive skill's main stays locked
                    // until final SkillManager.ExitFight visits every skill.
                    let locked = skill.state == skill::SkillState::Locked;
                    if ready_to_finish || (!cooling_before && !locked) {
                        skill.set_cooling(None);
                        skill.set_phase(FightSkillPhase::Idle);
                    }
                }
                // An extra skill leaves the fight only while it holds a
                // lock; one that holds none is not updated, and stands in
                // whatever state it was in until the fight ends: a Phantom
                // Ray's Sticky Oil Bomb cooling from the deciding tick, and
                // a Fire Badger's Scorching Charge locking, of replay
                // 67263060's round 6.
                for extra in &mut actor.skills.extras {
                    let skill = &mut extra.skill;
                    if ready_to_finish || skill.lock_target.is_some() {
                        skill.drop_lock();
                        skill.attack_target_left = None;
                        skill.set_cooling(None);
                        skill.set_phase(FightSkillPhase::Idle);
                        // Its slots leave with it, as the main skill's do:
                        // Multi Control's four beams cooling on the Rhino
                        // the Hacker has just turned read idle as the fight
                        // ends.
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
        for death in events
            .iter_mut()
            .filter(|event| matches!(&event.payload, EventPayload::UnitDied { .. }))
        {
            let Some(dead_id) = death
                .subject
                .filter(|subject| subject.kind == ObjectKind::Unit)
                .map(|subject| subject.id)
            else {
                continue;
            };
            (death.source, death.source_team_id) = self.actors[&dead_id]
                .last_damage_source
                .map_or((None, None), |(source, team_id)| (source, Some(team_id)));
        }
        // The deaths and falls the units' own hits caused come after the
        // rest of the tick, in the order they happened, as
        // `DeadEffectSystem.Update` takes its `deadActors`: a block one
        // Steel Ball's beam fells reads before a unit a later beam kills.
        // The towers the fight's end tore down on the tick before are first
        // in that list, after the shots this tick resolved: a Wasp's shot at
        // a tower torn down reads its removal before the tower falls.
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
        // `BuffManager.Clear` takes a dying unit's buffs as it dies, whatever
        // killed it.
        for end in ends {
            let (precedes, follows) = self.around_an_end(&end);
            events.extend(precedes);
            events.push(end);
            events.extend(follows);
        }
        // What the tick's hits killed and felled comes last, in the order they
        // struck: a block a shot fells reads between the deaths its splash
        // caused, and after every removal the tick resolved. A fallen tower's
        // buff follows it, as a dead unit's cleared buffs follow its death.
        for fallen in std::mem::take(&mut self.fallen_buildings) {
            let (precedes, follows) = self.around_an_end(&fallen);
            events.extend(precedes);
            events.push(fallen);
            events.extend(follows);
        }
        events.extend(self.take_repair_events());
        self.buffs.dropped.clear();
        // FightingState leaves only after every module, including this
        // tick's DeadEffectSystem callbacks. Publish the final projectile's
        // victims before clearing survivors, even when older torn-down
        // buildings also finished their death callbacks on this tick.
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
        // A unit that died leaves its team's target tree, which keeps the
        // rest in their order but changes when a node next splits: a splash
        // that kills a crowd reads the next crowd in the order the game does
        // only with the dead taken out.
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
        // So does a building that fell: a wall's block stays in the tree no
        // more than a dead unit does.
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
        events.append(&mut self.shield.created);
        // Shield membership is sampled at the boundary. As in the Adapter's
        // `trace_shield_membership`, departures use identity order, even when
        // this tick's hits emptied the shields in the opposite order.
        self.shield.destroyed.sort_by_key(|event| event.subject);
        events.append(&mut self.shield.destroyed);
        events.extend(self.take_terrain_events());
        // The Adapter resolves projectile trace owners after reading this
        // boundary's live units. Dead owners keep their last observed side,
        // even when death returned the native actor to its original side.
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
                // Then `OnMechDead`'s healing.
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
                Some(FightActorView {
                    team: building.team_id,
                    x_q32,
                    z_q32,
                    query_x_q32: x_q32,
                    query_z_q32: z_q32,
                    radius: building_radius(building),
                    alive: building_alive(building),
                    query_alive: self.buildings_query_alive.contains(&id),
                    query_visible: true,
                    query_visibility: Visibility::Normal,
                    visible: true,
                    visibility: Visibility::Normal,
                    targetable: building.targetable && building.available,
                    query_targetable: self.buildings_query_alive.contains(&id)
                        && building.available,
                    domain: UnitDomain::Ground,
                    query_domain: UnitDomain::Ground,
                })
            }
        }
    }

    fn fight_actor_is_alive(&self, reference: FightActorRef) -> bool {
        self.fight_actor(reference)
            .is_some_and(|target| target.alive && target.targetable)
    }

    /// A side with a summon still appearing has not lost:
    /// `FightCoreSystem.TryDstroyTower` passes over a team that
    /// `HaveProcessingMech`.
    /// Whether a side has a unit left in the fight, or one still to appear.
    /// A side with a unit rising where it fell stands too
    /// (`FightMech.IsRebirthing`).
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

    /// `FightCoreSystem.IsStepFinish` counts active living or rebirthing
    /// mechs, independently of the summons that hold other modules open.
    fn core_step_finished(&self) -> bool {
        let living_teams = self
            .actors
            .values()
            .filter(|actor| actor.alive() || actor.rebirthing)
            .map(|actor| actor.placement.team)
            .collect::<std::collections::BTreeSet<_>>();
        living_teams.len() < 2
    }

    fn naturally_finished(&self) -> bool {
        // `SupportUnitSystem.IsStepFinish` and `SummonSystem.IsStepFinish`:
        // a battle skill's creator still alive, or a summon still appearing,
        // holds the fight; a production line never does.
        self.core_step_finished()
            && self.projectiles.is_empty()
            && self.support.creators.is_empty()
            && self.support.appearing.is_empty()
    }

    /// What happens between a tick's work and its snapshot: intervals settle
    /// as the fight finishes, and `BattleSystem.OnFightOver` prunes each
    /// formation's experience to a whole number and clears every skill's
    /// kills before the last state is read.
    /// A fight that finishes was scored as it left ([`Self::score_the_fight`]).
    /// Forced timeout settles after its last recorded tick; that snapshot
    /// retains unpruned experience, and settlement records the final value.
    fn close_tick(&mut self, first_formation: u64, events: &mut [Event]) -> Result<()> {
        if self.ready_to_finish() {
            self.end_super_deployment()?;
        }
        self.name_new_formations(first_formation, events);
        self.settle_intervals_if_finishing();
        if self.ready_to_finish() {
            // Skills exit and refresh their clocks before the siege module
            // removes its corrections. Removing the trench does not refresh
            // the skill's current cycle again.
            self.end_siege_as_the_fight_ends()?;
            // `SkillManager.ExitFight` deactivates a permanent preemptive
            // skill, and a melee mode takes its numbers away
            // (`RemoveMeleeModeDataModifier`).
            for actor in self.actors.values_mut() {
                actor.exit_melee_mode()?;
            }
            self.prune_experience();
            self.clear_kills()?;
            self.score_the_fight()?;
        }
        Ok(())
    }

    /// `FightResultController.CalculateResult`, once: each side scored,
    /// blue first, after the units' buffs are cleared and before the
    /// terrains go (`RangeItemController.OnExitFight`).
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

    /// Forced `StopFight`: exit without advancing any projectile or logic tick.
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

    /// `FightResultController.CalculateResult`: available contraption records.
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

    /// `FightResultController.CalculateScore(team, true)`: what the side's
    /// units standing score, each `FightMech.GetScore`.
    fn team_score(&self, team: u32) -> Result<i64> {
        let mut total = 0;
        for actor in self
            .actors
            .values()
            .filter(|actor| actor.placement.team == team && actor.alive())
        {
            total += mechcore_document::reactor_damage::score(
                mechcore_document::reactor_damage::Survivor {
                    unit_type: actor.rules.unit_type_id,
                    level: i32::try_from(actor.placement.level).ok(),
                    support: actor.created,
                    reborn: actor.rebirth_count > 0,
                    team_changed: actor.placement.team != actor.original_team,
                },
            )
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

/// The `SkillStateController` state a recording names for a skill's: a
/// cooling has handed back to the idle state on its last step.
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

/// The `SkillAttackController` phase a recording names for a skill: the wait
/// for its attack point, whose last update the attacking controller takes
/// over, the release of a burst or a sweep still under way, and its
/// backswing.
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
