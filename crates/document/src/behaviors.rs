//! Declarative finite-state machine (`behaviors_v1`) schema, validation, and
//! compilation for `ModPack` unit/technology behaviors.
//!
//! All numeric values use deterministic Q32.32 fixed-point (`i64`) or integer
//! counters—no floating-point values, dynamic scripts, or unbounded loops are
//! admitted. Packs declaring `behaviors` must opt into the `"behaviors_v1"`
//! capability in `pack.json`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::Value;

use crate::build_catalog::BuildCatalog;
use crate::skills::{SlotInitialState, SlotScheduling, SlotUnlock, is_valid_skill_slug};

/// Capability string required in `pack.json` when declaring `behaviors`.
pub const BEHAVIORS_V1_CAPABILITY: &str = "behaviors_v1";

/// Current schema version for behavior JSON documents.
pub const BEHAVIORS_SCHEMA_VERSION: u32 = 1;

/// Maximum number of inline `i64` register slots per FSM instance.
pub const MAX_FSM_VARS: usize = 4;

/// Maximum number of states per FSM machine (indexed into a `u32` bitmask).
pub const MAX_FSM_STATES: usize = 32;

/// Root JSON document referenced by `pack.json`'s `behaviors` field (either a
/// single file or one file inside a `behaviors/` directory).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorSet {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub machines: Vec<FsmMachineSpec>,
}

impl Default for BehaviorSet {
    fn default() -> Self {
        Self {
            schema_version: BEHAVIORS_SCHEMA_VERSION,
            machines: Vec::new(),
        }
    }
}

const fn default_schema_version() -> u32 {
    BEHAVIORS_SCHEMA_VERSION
}

impl BehaviorSet {
    /// Returns `true` when no FSM machines are declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.machines.is_empty()
    }

    /// Parses and validates a behavior JSON document.
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON is malformed or violates schema/compile
    /// invariants.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let set: Self = serde_json::from_str(text)
            .map_err(|error| format!("invalid behaviors JSON: {error}"))?;
        set.validate()?;
        Ok(set)
    }

    /// Extends `self` with machines from another file within the same pack,
    /// rejecting duplicate machine `id`s.
    ///
    /// # Errors
    ///
    /// Returns an error if any incoming machine `id` duplicates an existing one.
    pub fn extend_unique(&mut self, other: Self) -> Result<(), String> {
        for incoming in other.machines {
            if self.machines.iter().any(|m| m.id == incoming.id) {
                return Err(format!("duplicate FSM machine id {:?}", incoming.id));
            }
            self.machines.push(incoming);
        }
        Ok(())
    }

    /// Merges an overlay [`BehaviorSet`] into `self`, replacing machines with
    /// matching `id` in place and appending new machines in declaration order.
    pub fn merge_overlay(&mut self, overlay: Self) {
        for incoming in overlay.machines {
            if let Some(existing) = self.machines.iter_mut().find(|m| m.id == incoming.id) {
                *existing = incoming;
            } else {
                self.machines.push(incoming);
            }
        }
    }

    /// Validates every declared machine and ensures standalone compilation
    /// succeeds (without binding to a specific catalog).
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != BEHAVIORS_SCHEMA_VERSION {
            return Err(format!(
                "unsupported behaviors schema_version {}, expected {BEHAVIORS_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        let _ = self.compile()?;
        Ok(())
    }

    /// Compiles all declared machines into dense index/bitmask tables ready for
    /// zero-allocation per-tick execution (unbound to a specific catalog).
    ///
    /// # Errors
    ///
    /// Returns an error if any machine has duplicate IDs, unknown state/var/param
    /// references, or exceeds slot limits.
    pub fn compile(&self) -> Result<CompiledBehaviorSet, String> {
        let mut seen_ids = BTreeSet::new();
        let mut buff_bound = false;
        let mut machines = Vec::with_capacity(self.machines.len());
        for spec in &self.machines {
            if spec.id.trim().is_empty() {
                return Err("FSM machine `id` must not be empty".to_owned());
            }
            if !seen_ids.insert(spec.id.clone()) {
                return Err(format!("duplicate FSM machine id {:?}", spec.id));
            }
            if matches!(spec.bind, BehaviorBind::BuffSource)
                && std::mem::replace(&mut buff_bound, true)
            {
                return Err("duplicate buff_source binding".into());
            }
            machines.push(compile_machine(spec)?);
        }
        Ok(CompiledBehaviorSet { machines })
    }

    /// Compiles all declared machines and binds every `tech:*` parameter
    /// reference against the pack's [`BuildCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if standalone compilation fails, a `tech` binding
    /// names an unknown unit/technology, or a referenced `tech:<path>` field is
    /// missing or non-integer on any matched technology.
    pub fn compile_for_catalog(
        &self,
        catalog: &BuildCatalog,
    ) -> Result<CompiledBehaviorSet, String> {
        let mut compiled = self.compile()?;
        compiled.bind_catalog(catalog)?;
        Ok(compiled)
    }
}

/// A configured effect on the owner's equipped skills.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillEffect {
    Explosion,
}

/// Target skill slot addressed by a slot-control action (`"bound"`, `"main"`,
/// or any declared `slot_id` on the host unit).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FsmSlotTarget {
    Bound,
    Main,
    Named(String),
}

impl Serialize for FsmSlotTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bound => serializer.serialize_str("bound"),
            Self::Main => serializer.serialize_str("main"),
            Self::Named(slot) => serializer.serialize_str(slot),
        }
    }
}

impl<'de> Deserialize<'de> for FsmSlotTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "bound" => Ok(Self::Bound),
            "main" => Ok(Self::Main),
            other if is_valid_skill_slug(other) => Ok(Self::Named(raw)),
            _ => Err(de::Error::custom(format!(
                "invalid slot target {raw:?}: expected \"bound\", \"main\", or a valid slot_id"
            ))),
        }
    }
}

/// Compact `Copy` representation of [`FsmSlotTarget`] in compiled actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompiledSlotTarget {
    Bound,
    Main,
    Named(u16),
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_false(v: &bool) -> bool {
    !*v
}

/// Deterministic Q32.32/integer self-buff applied by `FsmActionSpec::ApplySelfBuff`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "buff flags are independent booleans"
)]
pub struct FsmBuffSpec {
    pub id: u32,
    pub duration_q32: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub step_q32: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub divide: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub additive: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub debuff: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invincible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_technology: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub move_speed_value: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub move_speed_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub amplify_damage_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub attack_range_value: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub attack_range_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub extra_attack_range_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub current_life_rate: i64,
}

/// Preemption level requested by `try_preempt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmPreemptKind {
    Transient,
    Permanent,
}

/// Source configuration selects the initial trigger policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTriggerKind {
    All,
    Around,
    Hit,
    BeHit,
    Damaged,
}

/// Target selection for a bound buff application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTarget {
    Configured,
    Members,
    HitUnits,
    Attacker,
    DeferredAttacker,
    Owner,
}

/// Which units/technologies an FSM machine attaches to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorBind {
    /// One instance per compiled source, including equipment and secondary hits.
    BuffSource,
    /// First matching equipped skill, main before extras.
    SkillEffect { effect: SkillEffect },
    /// Attaches to every unit carrying a researched technology whose
    /// `effect.kind` equals `effect_kind`.
    TechKind { effect_kind: String },
    /// One instance per owner. Applicable equipment outranks researched technology.
    Sources {
        tech_kind: String,
        equipment_kind: String,
        #[serde(default)]
        equipment_defaults: BTreeMap<String, i64>,
        #[serde(default)]
        allowed_values: BTreeMap<String, Vec<i64>>,
    },
    /// Attaches to every unit matching `unit` that has researched `tech`.
    Tech { unit: String, tech: String },
    /// Attaches to every unit matching the catalog unit slug.
    Unit { unit: String },
    /// Attaches to a declared `slot_id` (optionally scoped to `unit` slug)
    /// whenever that slot is unlocked on the host unit.
    Slot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        slot: String,
    },
}

/// Tick execution phase and deterministic iteration ordering for `on: "tick"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmPhase {
    /// Event-driven only; never stepped on `tick`.
    #[default]
    None,
    /// Runs at the beginning of each tick, sorted by `(team, z_q32, x_q32)`.
    TickStart,
    /// Team registration order after deployment arrivals, before production.
    AfterDeployment,
    /// After hit history expires, before building collisions, in registration order.
    AfterHitExpiry,
    /// After building collisions and before post-terrain updates.
    AfterCollisions,
    /// Runs after terrain clearing, in reverse activation order.
    PostTerrain,
    /// After post-terrain transitions and before continuous repairs.
    BeforeRepair,
    /// Active owners in activation order, after other late updates.
    LateHealing,
}

/// Initial registration order. Later arrivals append without reordering existing instances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmInitialOrder {
    #[default]
    UnitId,
    TeamPosition,
    /// Initial position with unit ID as the tie breaker.
    PositionId,
    /// Sort by position and deployment order across both teams.
    Position,
}

/// Main skill target used by spatial guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmTarget {
    Nearest,
    Attack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmDistance {
    /// Nonnegative search distance.
    Edge2d,
    /// Signed planar separation using the spatial magnitude calculation.
    SignedEdge2d,
}

/// A domain relative to the owner's base configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmDomain {
    Base,
    Opposite,
}

/// Events delivered to FSM instances during a fight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmEvent {
    BuffTick,
    BuffHit,
    BuffCounter,
    BuffDamaged,
    FightStart,
    MidJoin,
    Tick,
    /// After life-change buffs, before hit accounting.
    LifeChanged,
    Damaged,
    /// A main blow is committed, before scheduling its release.
    MainAttackStarted,
    MainSkillReset,
    MoveEnterStarted,
    MoveExitStarted,
    MoveExitFinished,
    AttackPerformed,
    MainAttackPerformed,
    /// Primary damage callback for a main-skill hit, including shield hits.
    MainHit,
    /// For each leading unit killed by the skill owner, in hit order.
    LethalHit,
    /// A unit in this state's hit history died, regardless of last hitter.
    RecentTargetDeath,
    TechDisable,
    TechEnable,
    /// Immediately before restoring this technology’s numeric corrections.
    BeforeTechApply,
    /// Immediately after withdrawing this technology’s numeric corrections.
    AfterTechRemove,
    TimerFired,
    /// In death order after death buffs and before explosions.
    BeforeDeathExplosions,
    /// Immediately on lethal damage, before subsequent hit callbacks.
    FatalDamage,
    /// Owner's skill released at the skill effect dispatch point.
    SkillRelease,
    /// Synchronous authorization check before a bound skill slot leaves idle.
    SlotStartCheck,
    /// Bound extra skill slot left idle into prepare or attack.
    SlotLeaveIdle,
    /// Bound extra skill slot returned to idle.
    SlotEnterIdle,
    /// Bound skill slot committed a blow past its attack-point check.
    SlotBlowCommitted,
    /// A skill slot completed a blow cycle (before weapon rotation / motion).
    SlotCycleCompleted,
    /// End-of-skill-update checkpoint before motion updates.
    PreemptiveCheck,
    /// A previously queued effect, after movement and before summons.
    DeathEffect,
    Death,
    /// After terrain cleanup, before other subsystems tear down.
    FightEnding,
    FightEnd,
}

impl FsmEvent {
    /// The compiler and dispatcher must agree on which events carry a placement snapshot.
    #[must_use]
    pub fn captures_origin(self) -> bool {
        matches!(
            self,
            Self::MoveExitFinished | Self::BeforeDeathExplosions | Self::DeathEffect
        )
    }
}

/// Overlay target channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmOverlayChannel {
    Unit,
    Skill,
}

/// Stat index addressed by an FSM overlay entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmOverlayStat {
    AmplifyDamage,
    Damage,
    AttackRange,
    MaxLife,
    MoveSpeed,
    AttackInterval,
    SplashRange,
    ProjectileSpeed,
}

/// Correction mode for an FSM overlay entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmOverlayMode {
    /// Q32.32 multiplicative rate (positive adds, negative reduces; 0 is a no-op).
    Rate,
    /// Raw additive integer / Q32.32 seconds delta (0 is a no-op).
    Value,
    /// Q32.32 metres delta quantized to simulator millimetres (0 is a no-op).
    MetersQ32,
    /// Whole-metre additive delta scaled to simulator millimetres (0 is a no-op).
    Meters,
}

/// Visibility level assignable by an FSM state or action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmVisibility {
    Normal,
    Disappear,
    Stealth,
}

/// Comparison operator for integer/Q32.32 register guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmCmpOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    /// Epsilon-tolerant Q32.32 `>=` (`fpoint_greater_or_equal`).
    FpointGe,
    /// Strict Q32.32 comparison outside the equality tolerance.
    FpointGt,
    FpointLt,
}

/// Source of an `i64` scalar value inside a guard, action, or overlay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ValueExprSpec {
    Literal(i64),
    Named(String),
}

/// Declarative stat overlay applied while an FSM resides in a state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsmOverlaySpec {
    pub channel: FsmOverlayChannel,
    pub stat: FsmOverlayStat,
    pub mode: FsmOverlayMode,
    pub value: ValueExprSpec,
}

/// Skill scopes and duration of a state-local hit subscription.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HitHistorySpec {
    pub window_q32: ValueExprSpec,
    pub main: FlagExprSpec,
    pub extra: FlagExprSpec,
}

/// Declarative state specification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct FsmStateSpec {
    #[serde(default)]
    pub hit_history: Option<HitHistorySpec>,
    pub name: String,
    #[serde(default)]
    pub overlays: Vec<FsmOverlaySpec>,
    /// Refresh unit life scaling upon entering this state.
    #[serde(default)]
    pub refresh_life_on_enter: bool,
    /// Refresh unit life scaling upon leaving this state.
    #[serde(default)]
    pub refresh_life_on_exit: bool,
    /// Optional visibility applied upon entering this state.
    #[serde(default)]
    pub visibility: Option<FsmVisibility>,
    /// Lock unit motion into `MotionState::Stopped` upon entering this state.
    #[serde(default)]
    pub motion_stop: bool,
    /// Mark this state as exporting `export_elapsed_var` in unit snapshots.
    #[serde(default)]
    pub export_elapsed: bool,
}

/// Declarative transition guard expression.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum FsmGuardSpec {
    BuffTriggerIs {
        trigger: BuffTriggerKind,
    },
    BuffEnabled,
    BuffRepeats,
    BuffDisablesTechnology,
    BuffSwitchable,
    BuffUnitOwned,
    OriginalTeam,
    All {
        guards: Vec<Self>,
    },
    Any {
        guards: Vec<Self>,
    },
    Not {
        guard: Box<Self>,
    },
    BelowMaxLife,
    Underground,
    NotTravelling,
    IsTravelling,
    Alive,
    Invincible,
    BoundMainSkill,
    SkillRegistered,
    HasSkillEffect {
        effect: SkillEffect,
    },
    DamageGtZero,
    DeathEffectsActive,
    PhysicalDomainIs {
        domain: FsmDomain,
    },
    TechEnabled,
    TickMod {
        period: u64,
        offset: u64,
    },
    /// True while the unit's main searcher skill is not idle.
    MainSearcherActive,
    HasTarget {
        target: FsmTarget,
    },
    DistanceCmp {
        target: FsmTarget,
        metric: FsmDistance,
        cmp: FsmCmpOp,
        rhs: ValueExprSpec,
    },
    /// True when at least one non-construction enemy stands within main-skill
    /// range.
    HasEnemyInMainRange,
    /// True when `current_life * (1 << 32) <= max_life * ratio_q32` (Q32.32).
    LifeRatioLe {
        ratio_q32: i64,
    },
    /// Rounded Q32.32 life fraction with tolerant comparison.
    FpointLifeRatioLe {
        ratio_q32: ValueExprSpec,
    },
    /// Truncated Q32.32 life fraction (`(life << 32) / max_life`) with tolerant comparison.
    TruncLifeRatioLe {
        ratio_q32: ValueExprSpec,
    },
    /// True when no preemptor currently holds the unit's main-slot preemption lock.
    CanPreempt,
    /// True when a permanent preemption takeover currently holds the main slot.
    HasPermanentPreemption,
    /// True when the unit's main skill is in its preemptable rest window.
    MainAtRest,
    /// True when the bound skill slot has an attack target within attack range.
    SlotTargetInRange,
    /// True when the host unit has unlocked/mounted the addressed skill slot.
    HasSlot {
        slot: FsmSlotTarget,
    },
    /// True when the current slot-scoped event originated from the addressed skill slot.
    EventSlotIs {
        slot: FsmSlotTarget,
    },
    /// Evaluates a boolean flag expression (`true`/`false` or `tech:<path>`).
    FlagIsTrue {
        flag: FlagExprSpec,
    },
    VarCmp {
        var: String,
        cmp: FsmCmpOp,
        rhs: ValueExprSpec,
    },
}

/// A literal flag or a boolean field of the bound technology.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FlagExprSpec {
    Literal(bool),
    Named(String),
}

/// Flat damage or a fixed-point multiple of a source stat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum DamageAmount<V> {
    Flat(V),
    Scaled { basis: V, multiplier_q32: V },
}

/// Area damage centered on the event's target or the dying owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaDamage<V, F> {
    pub damage: DamageAmount<V>,
    pub radius_q32: V,
    pub include_allies: F,
    pub scale_with_tower: F,
    pub chain: F,
}

/// Which height to use at the event owner's horizontal position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainPosition {
    Owner,
    OwnerGround,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainSource {
    Technology(u16),
    Skill,
}

/// Terrain data bound once per technology. Flat movement fields are read
/// from the same row as the trigger codes, without a second balance table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerrainBlock {
    Buff(crate::build_catalog::BuffTerrainBlock),
    TimedFog(TimedFogBlock),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TimedFogBlock {
    pub range_item_time: i32,
    pub range_item_move_type: i32,
    pub range_item_range: i64,
    pub range_item_life_time: i64,
    #[serde(default)]
    pub fog_attack_range_rate: i64,
    #[serde(default)]
    pub reduce_damage_from_remote: i64,
    pub buff: Option<crate::build_catalog::BuffBlock>,
}

impl TerrainBlock {
    fn bind(effect: &Value, path: &str) -> Result<Self, String> {
        if path == "range_item" {
            let fog = TimedFogBlock::deserialize(effect).map_err(|e| e.to_string())?;
            // Movement type 1 ends its exit transition at timing code 3.
            if (fog.range_item_move_type, fog.range_item_time) != (1, 3)
                || fog.range_item_range < 0
                || fog.range_item_life_time < 0
            {
                return Err("invalid movement type, exit timing, radius or lifetime".into());
            }
            return Ok(Self::TimedFog(fog));
        }
        let value = field_at(effect, path).ok_or("missing terrain")?;
        crate::build_catalog::BuffTerrainBlock::deserialize(value)
            .map(Self::Buff)
            .map_err(|e| e.to_string())
    }
}

/// Declarative side-effect action executed when a transition fires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum FsmActionSpec {
    SetBuffEnabled {
        enabled: bool,
    },
    ApplyBuff {
        target: BuffTarget,
    },
    QueueDeathEffect,
    SelfDestruct,
    AreaDamage(AreaDamage<ValueExprSpec, FlagExprSpec>),
    /// Consume the matching hit and join a shared heal within the target-level radius.
    ShareTargetMaxLife {
        radius_m_by_level: String,
        minimum: u32,
    },
    SetVar {
        var: String,
        value: ValueExprSpec,
    },
    AddVar {
        var: String,
        value: ValueExprSpec,
    },
    SubVar {
        var: String,
        value: ValueExprSpec,
    },
    SetVisibility {
        visibility: FsmVisibility,
    },
    /// Increase concealment without revealing an already more hidden unit.
    Conceal {
        visibility: FsmVisibility,
    },
    EnterMotionIdle,
    SetPhysicalDomain {
        domain: FsmDomain,
    },
    SetModifierDomain {
        domain: FsmDomain,
    },
    /// Shorten the current movement exit and its reveal delay together.
    ReduceMoveExitTime {
        rate_q32: ValueExprSpec,
    },
    /// Create an independent battlefield shield at the owner position.
    CreateShield {
        radius_q32: ValueExprSpec,
        energy: ValueExprSpec,
    },
    /// Restore life on the owner in the current healing phase.
    HealSelf {
        flat: ValueExprSpec,
        max_life_rate_q32: ValueExprSpec,
    },
    /// Heal units in a circle around the owner.
    HealArea {
        radius_q32: ValueExprSpec,
        flat: ValueExprSpec,
        max_life_rate_q32: ValueExprSpec,
        include_air: FlagExprSpec,
        include_enemies: FlagExprSpec,
        units_only: FlagExprSpec,
    },
    /// Clear selected terrain kinds in a circle centered on the owner.
    ClearTerrain {
        kinds: String,
        radius_m: ValueExprSpec,
        #[serde(default)]
        add_collision_floor: bool,
    },
    /// Place terrain from the bound source at the event origin.
    CreateTerrain {
        source: String,
        position: TerrainPosition,
    },
    /// Schedules a deterministic timer that delivers `FsmEvent::TimerFired`.
    ScheduleTimer {
        delay_q32: ValueExprSpec,
        #[serde(default)]
        allow_dead: bool,
    },
    CancelTimers,
    RefreshLife,
    /// Grants start authorization during a synchronous `slot_start_check`.
    AuthorizeSlotStart,
    /// Acquires the unique main-slot preemption lease for the bound extra slot.
    TryPreempt {
        kind: FsmPreemptKind,
    },
    /// Releases a transient main-slot preemption lease owned by the bound extra slot.
    ReleasePreemption,
    /// Locks a target skill slot (or all slots incompatible with the bound slot).
    LockSlot {
        slot: FsmSlotTarget,
    },
    /// Unlocks a target skill slot into idle.
    UnlockSlot {
        slot: FsmSlotTarget,
    },
    /// Resets a target skill slot through lock -> unlock (clearing targets and search clock).
    ResetSlot {
        slot: FsmSlotTarget,
    },
    /// Transfers unit motion ownership to a target skill slot.
    SetMotionDriver {
        slot: FsmSlotTarget,
    },
    /// Cancels any active waypoint command on the unit.
    ClearCommand,
    /// Enables or disables independent turret body rotation (capturing heading on disable).
    SetBodyEnabled {
        enabled: bool,
    },
    /// Restores `max_life * max_life_rate_q32` life on the owner (bypassing recovery-disable
    /// and healing events when `ignore_disable` is true).
    RestoreLife {
        max_life_rate_q32: ValueExprSpec,
        ignore_disable: FlagExprSpec,
    },
    /// Applies a declarative self-buff to the owner unit.
    ApplySelfBuff {
        buff: FsmBuffSpec,
    },
}

/// Declarative transition rule evaluated linearly in declaration order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsmTransitionSpec {
    pub on: FsmEvent,
    pub from: Vec<String>,
    #[serde(default)]
    pub guard: Option<FsmGuardSpec>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub actions: Vec<FsmActionSpec>,
    /// Whether firing this transition stops evaluating subsequent rules for the
    /// same event delivery. Defaults to `true` when `to` is `Some(_)`, `false`
    /// for in-place `to: None` rules unless explicitly overridden.
    #[serde(default)]
    pub stop: Option<bool>,
}

/// Declarative FSM machine specification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsmMachineSpec {
    pub id: String,
    pub bind: BehaviorBind,
    /// Prepare air-target inversion for the bound technology and its affected skills.
    #[serde(default)]
    pub invert_air_targeting: bool,
    #[serde(default)]
    pub phase: FsmPhase,
    #[serde(default)]
    pub initial_order: FsmInitialOrder,
    #[serde(default)]
    pub vars: BTreeMap<String, i64>,
    #[serde(default)]
    pub params: BTreeMap<String, i64>,
    pub initial: String,
    pub states: Vec<FsmStateSpec>,
    pub transitions: Vec<FsmTransitionSpec>,
    /// Optional register name exported to unit snapshots while in a state with
    /// `export_elapsed: true`.
    #[serde(default)]
    pub export_elapsed_var: Option<String>,
}

/// Runtime value source resolved at compile time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompiledValue {
    BuffDelaySteps,
    BuffIntervalSteps,
    SkillDamageBasis,
    SkillMultiplier,
    SkillSplash,
    SkillFriendlyFire,
    Literal(i64),
    Var(u8),
    /// Built-in Q32.32 logic tick delta (`1/20 s`).
    LogicDeltaQ32,
    MainRangeQ32,
    /// Parameter read from the bound technology's `effect` JSON (`tech:<path>`).
    TechParam(u16),
    /// Q32.32 seconds parameter from the bound technology converted to logic
    /// steps (`steps(tech:<path>)`).
    TechParamSteps(u16),
    /// One-based owner-level lookup into a catalog integer array.
    TechLevel(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledOverlay {
    pub channel: FsmOverlayChannel,
    pub stat: FsmOverlayStat,
    pub mode: FsmOverlayMode,
    pub value: CompiledValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompiledHitHistory {
    pub window_q32: CompiledValue,
    pub main: CompiledValue,
    pub extra: CompiledValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct CompiledState {
    pub hit_history: Option<CompiledHitHistory>,
    pub overlays: Vec<CompiledOverlay>,
    pub refresh_life_on_enter: bool,
    pub refresh_life_on_exit: bool,
    pub visibility: Option<FsmVisibility>,
    pub motion_stop: bool,
    pub export_elapsed: bool,
    pub has_any_overlay: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompiledGuard {
    BuffTriggerIs {
        trigger: BuffTriggerKind,
    },
    BuffEnabled,
    BuffRepeats,
    BuffDisablesTechnology,
    BuffSwitchable,
    BuffUnitOwned,
    OriginalTeam,
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    BelowMaxLife,
    Underground,
    NotTravelling,
    IsTravelling,
    Alive,
    Invincible,
    BoundMainSkill,
    SkillRegistered,
    HasSkillEffect {
        effect: SkillEffect,
    },
    DamageGtZero,
    DeathEffectsActive,
    PhysicalDomainIs {
        domain: FsmDomain,
    },
    TechEnabled,
    TickMod {
        period: u64,
        offset: u64,
    },
    MainSearcherActive,
    HasTarget {
        target: FsmTarget,
    },
    DistanceCmp {
        target: FsmTarget,
        metric: FsmDistance,
        cmp: FsmCmpOp,
        rhs: CompiledValue,
    },
    HasEnemyInMainRange,
    LifeRatioLe(i64),
    FpointLifeRatioLe(CompiledValue),
    TruncLifeRatioLe(CompiledValue),
    CanPreempt,
    HasPermanentPreemption,
    MainAtRest,
    SlotTargetInRange,
    HasSlot(CompiledSlotTarget),
    EventSlotIs(CompiledSlotTarget),
    FlagIsTrue(CompiledValue),
    VarCmp {
        var: u8,
        cmp: FsmCmpOp,
        rhs: CompiledValue,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompiledAction {
    SetBuffEnabled {
        enabled: bool,
    },
    ApplyBuff {
        target: BuffTarget,
    },
    QueueDeathEffect,
    SelfDestruct,
    AreaDamage(AreaDamage<CompiledValue, CompiledValue>),
    ShareTargetMaxLife {
        radius_slot: u16,
        minimum: u32,
    },
    HealSelf {
        flat: CompiledValue,
        max_life_rate_q32: CompiledValue,
    },
    HealArea {
        radius_q32: CompiledValue,
        flat: CompiledValue,
        max_life_rate_q32: CompiledValue,
        include_air: CompiledValue,
        include_enemies: CompiledValue,
    },
    SetVar {
        var: u8,
        value: CompiledValue,
    },
    AddVar {
        var: u8,
        value: CompiledValue,
    },
    SubVar {
        var: u8,
        value: CompiledValue,
    },
    SetVisibility(FsmVisibility),
    Conceal(FsmVisibility),
    EnterMotionIdle,
    SetPhysicalDomain {
        domain: FsmDomain,
    },
    SetModifierDomain {
        domain: FsmDomain,
    },
    ReduceMoveExitTime {
        rate_q32: CompiledValue,
    },
    CreateShield {
        radius_q32: CompiledValue,
        energy: CompiledValue,
    },
    ClearTerrain {
        slot: u16,
        radius_m: CompiledValue,
        add_collision_floor: bool,
    },
    CreateTerrain {
        source: TerrainSource,
        position: TerrainPosition,
    },
    ScheduleTimer {
        delay_q32: CompiledValue,
        allow_dead: bool,
    },
    CancelTimers,
    RefreshLife,
    AuthorizeSlotStart,
    TryPreempt {
        kind: FsmPreemptKind,
    },
    ReleasePreemption,
    LockSlot {
        slot: CompiledSlotTarget,
    },
    UnlockSlot {
        slot: CompiledSlotTarget,
    },
    ResetSlot {
        slot: CompiledSlotTarget,
    },
    SetMotionDriver {
        slot: CompiledSlotTarget,
    },
    ClearCommand,
    SetBodyEnabled {
        enabled: bool,
    },
    RestoreLife {
        max_life_rate_q32: CompiledValue,
        ignore_disable: CompiledValue,
    },
    ApplySelfBuff(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledTransition {
    pub on: FsmEvent,
    pub from_mask: u32,
    pub guard: Option<CompiledGuard>,
    pub to: Option<u8>,
    pub actions: Vec<CompiledAction>,
    pub stop: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledMachine {
    pub id: String,
    pub bind: BehaviorBind,
    pub initial_order: FsmInitialOrder,
    pub requires_single_searcher: bool,
    pub invert_air_targeting: bool,
    pub changes_modifier_domain: bool,
    pub phase: FsmPhase,
    pub initial: u8,
    pub initial_vars: [i64; MAX_FSM_VARS],
    pub states: Vec<CompiledState>,
    pub transitions: Vec<CompiledTransition>,
    pub export_elapsed_var: Option<u8>,
    /// Ordered dot-paths referenced via `tech:<path>` or `steps(tech:<path>)`.
    pub tech_param_paths: Vec<String>,
    flag_slots: BTreeMap<usize, ParamKind>,
    /// Catalog technology IDs bound to this machine, scoped by owning unit slug
    /// (populated by `bind_catalog`).
    pub bound_unit_techs: BTreeMap<String, BTreeSet<i32>>,
    /// All bound technology IDs across units (populated by `bind_catalog`).
    pub bound_tech_ids: BTreeSet<i32>,
    /// Pre-resolved `tech_param_paths` values per bound technology ID.
    pub tech_params: BTreeMap<i32, Vec<i64>>,
    /// Equipment scalar slots, in a separate ID namespace from technologies.
    pub equipment_params: BTreeMap<i32, Vec<i64>>,
    /// Paths and bound arrays for level-indexed parameters.
    pub tech_level_paths: Vec<String>,
    pub tech_levels: BTreeMap<i32, Vec<Vec<i64>>>,
    /// Structured terrain sources resolved from each bound technology.
    pub tech_terrain_paths: Vec<String>,
    pub tech_kind_list_paths: Vec<String>,
    pub tech_terrain_kinds: BTreeMap<i32, Vec<Vec<crate::build_catalog::TerrainKind>>>,
    pub tech_terrains: BTreeMap<i32, Vec<TerrainBlock>>,
    /// Interned `slot_id` names referenced by `CompiledSlotTarget::Named`.
    pub slot_names: Vec<String>,
    /// Interned declarative self-buffs applied by `CompiledAction::ApplySelfBuff`.
    pub self_buffs: Vec<FsmBuffSpec>,
}

/// Dense compiled set of all `ModPack` FSM machines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledBehaviorSet {
    pub machines: Vec<CompiledMachine>,
}

impl CompiledBehaviorSet {
    /// Returns `true` when no FSM machines are compiled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.machines.is_empty()
    }

    /// Returns `true` if any compiled machine binds `effect_kind` via
    /// [`BehaviorBind::TechKind`].
    #[must_use]
    pub fn claims_effect_kind(&self, effect_kind: &str) -> bool {
        self.machines.iter().any(
            |m| matches!(&m.bind, BehaviorBind::TechKind { effect_kind: k } if k == effect_kind),
        )
    }

    /// Returns `true` if any compiled machine binds the catalog technology `tech_id`.
    #[must_use]
    pub fn claims_tech_id(&self, tech_id: i32) -> bool {
        self.machines
            .iter()
            .any(|m| m.bound_tech_ids.contains(&tech_id))
    }

    /// Iterates every inline self-buff declared across compiled machines.
    pub fn all_self_buffs(&self) -> impl Iterator<Item = &FsmBuffSpec> {
        self.machines.iter().flat_map(|m| m.self_buffs.iter())
    }

    /// Returns `Some(transition_delay_q32)` if any compiled machine bound to
    /// `(unit_slug, slot_id, tech_kind)` acquires permanent main-slot preemption
    /// (`try_preempt { kind: permanent }`).
    #[must_use]
    pub fn slot_permanent_preemption(
        &self,
        unit_slug: &str,
        slot_id: &str,
        tech_kind: Option<&str>,
    ) -> Option<i64> {
        for machine in &self.machines {
            let binds_slot = match &machine.bind {
                BehaviorBind::Slot { unit, slot } => {
                    slot == slot_id && unit.as_deref().is_none_or(|u| u == unit_slug)
                }
                BehaviorBind::TechKind { effect_kind } => {
                    tech_kind.is_some_and(|k| k == effect_kind)
                }
                BehaviorBind::Tech { unit, tech } => unit == unit_slug && tech == slot_id,
                _ => false,
            };
            if !binds_slot {
                continue;
            }
            for tr in &machine.transitions {
                if tr.actions.iter().any(|a| {
                    matches!(
                        a,
                        CompiledAction::TryPreempt {
                            kind: FsmPreemptKind::Permanent
                        }
                    )
                }) {
                    let delay_q32 = tr
                        .actions
                        .iter()
                        .find_map(|a| match a {
                            CompiledAction::ScheduleTimer {
                                delay_q32: CompiledValue::Literal(v),
                                ..
                            } => Some(*v),
                            _ => None,
                        })
                        .unwrap_or(0);
                    return Some(delay_q32);
                }
            }
        }
        None
    }

    /// Binds every machine's technology selectors and `tech:<path>` parameters
    /// against `catalog`.
    ///
    /// # Errors
    ///
    /// Returns an error if a `tech` binding refers to an unknown unit or
    /// technology, or if any matched technology is missing a required
    /// `tech:<path>` integer field.
    #[allow(clippy::too_many_lines)]
    pub fn bind_catalog(&mut self, catalog: &BuildCatalog) -> Result<(), String> {
        for machine in &mut self.machines {
            machine.bound_unit_techs.clear();
            machine.bound_tech_ids.clear();
            machine.tech_params.clear();
            machine.bind_equipment(catalog)?;
            machine.tech_levels.clear();
            machine.tech_terrains.clear();
            machine.tech_terrain_kinds.clear();
            let matched: Vec<(String, String, i32, Value)> = match &machine.bind {
                BehaviorBind::Sources {
                    tech_kind: effect_kind,
                    ..
                }
                | BehaviorBind::TechKind { effect_kind } => {
                    let mut rows = Vec::new();
                    for (unit, tbl) in &catalog.technologies {
                        for (tech_slug, spec) in tbl {
                            if spec.effect.kind == *effect_kind {
                                let eff_val = spec.effect.behavior_parameters().map_err(|err| {
                                    format!(
                                        "FSM {:?}: cannot serialize effect for {unit}.{tech_slug}: {err}",
                                        machine.id
                                    )
                                })?;
                                rows.push((
                                    unit.clone(),
                                    format!("{unit}.{tech_slug}"),
                                    spec.id,
                                    eff_val,
                                ));
                            }
                        }
                    }
                    rows
                }
                BehaviorBind::Tech { unit, tech } => {
                    let Some(spec) = catalog.technologies.get(unit).and_then(|tbl| tbl.get(tech))
                    else {
                        return Err(format!(
                            "FSM {:?}: bound technology {unit}.{tech} does not exist in catalog",
                            machine.id
                        ));
                    };
                    let eff_val = spec.effect.behavior_parameters().map_err(|err| {
                        format!(
                            "FSM {:?}: cannot serialize effect for {unit}.{tech}: {err}",
                            machine.id
                        )
                    })?;
                    vec![(unit.clone(), format!("{unit}.{tech}"), spec.id, eff_val)]
                }
                BehaviorBind::BuffSource | BehaviorBind::SkillEffect { .. } => Vec::new(),
                BehaviorBind::Unit { unit } => {
                    if !machine.tech_param_paths.is_empty()
                        || !machine.tech_level_paths.is_empty()
                        || !machine.tech_terrain_paths.is_empty()
                        || !machine.tech_kind_list_paths.is_empty()
                    {
                        return Err(format!(
                            "FSM {:?}: unit-bound machine cannot reference `tech:*` parameters",
                            machine.id
                        ));
                    }
                    if !catalog.units.contains_key(unit) {
                        return Err(format!(
                            "FSM {:?}: bound unit {unit:?} does not exist in catalog",
                            machine.id
                        ));
                    }
                    Vec::new()
                }
                BehaviorBind::Slot { unit, slot } => {
                    if !is_valid_skill_slug(slot) {
                        return Err(format!(
                            "FSM {:?}: invalid bound slot_id {slot:?}",
                            machine.id
                        ));
                    }
                    if let Some(unit_slug) = unit {
                        let Some(unit_spec) = catalog.units.get(unit_slug) else {
                            return Err(format!(
                                "FSM {:?}: bound unit {unit_slug:?} does not exist in catalog",
                                machine.id
                            ));
                        };
                        if !unit_spec.skill_slots.contains_key(slot) {
                            return Err(format!(
                                "FSM {:?}: bound slot {unit_slug}.{slot} does not exist in catalog",
                                machine.id
                            ));
                        }
                    }
                    Vec::new()
                }
            };

            for (unit_slug, label, tech_id, eff_val) in matched {
                machine.bind_parameters(tech_id, &label, &eff_val)?;
                machine
                    .bound_unit_techs
                    .entry(unit_slug)
                    .or_default()
                    .insert(tech_id);
                machine.bound_tech_ids.insert(tech_id);
            }
        }
        self.validate_slot_bindings(catalog)?;
        Ok(())
    }

    fn validate_slot_bindings(&self, catalog: &BuildCatalog) -> Result<(), String> {
        for (unit_slug, unit) in &catalog.units {
            let unit_techs = catalog.technologies.get(unit_slug);
            for (slot_id, slot_spec) in &unit.skill_slots {
                let tech_spec = match &slot_spec.unlock {
                    SlotUnlock::Always => None,
                    SlotUnlock::Tech { tech } => unit_techs.and_then(|m| m.get(tech)),
                };
                let matching: Vec<&CompiledMachine> = self
                    .machines
                    .iter()
                    .filter(|m| match &m.bind {
                        BehaviorBind::Slot { unit, slot } => {
                            slot == slot_id && unit.as_deref().is_none_or(|u| u == unit_slug)
                        }
                        BehaviorBind::TechKind { effect_kind } => {
                            tech_spec.is_some_and(|t| t.effect.kind == *effect_kind)
                        }
                        BehaviorBind::Tech { unit, tech } => {
                            unit == unit_slug
                                && slot_spec.unlock.tech_slug().is_some_and(|t| t == tech)
                        }
                        _ => false,
                    })
                    .collect();
                if slot_spec.initial_state == SlotInitialState::Gated {
                    let authorizers = matching
                        .iter()
                        .filter(|m| {
                            m.transitions
                                .iter()
                                .any(|tr| tr.on == FsmEvent::SlotStartCheck)
                        })
                        .count();
                    if authorizers != 1 {
                        return Err(format!(
                            "unit {unit_slug:?} slot {slot_id:?}: `initial_state = \"gated\"` must bind exactly 1 `slot_start_check` machine (found {authorizers})"
                        ));
                    }
                }
                if (matches!(slot_spec.scheduling, SlotScheduling::FsmControlled)
                    || slot_spec.initial_state != SlotInitialState::Active)
                    && matching.is_empty()
                {
                    return Err(format!(
                        "unit {unit_slug:?} slot {slot_id:?}: `fsm_controlled` or non-`active` `initial_state` requires a bound FSM machine"
                    ));
                }
            }
        }
        Ok(())
    }
}

impl CompiledMachine {
    fn bind_equipment(&mut self, catalog: &BuildCatalog) -> Result<(), String> {
        self.equipment_params.clear();
        if let BehaviorBind::Sources {
            equipment_kind,
            equipment_defaults,
            ..
        } = &self.bind
        {
            let mut pending = catalog
                .equipments
                .values()
                .map(|item| (item.id, &item.effect))
                .collect::<Vec<_>>();
            while let Some((id, row)) = pending.pop() {
                pending.extend(
                    row.composite_effects
                        .iter()
                        .map(|sub| (sub.id.unwrap_or(id), sub)),
                );
                if row.kind != *equipment_kind {
                    continue;
                }
                let mut effect = serde_json::to_value(row).map_err(|err| err.to_string())?;
                for (field, default) in equipment_defaults {
                    if effect.get(field).is_none() {
                        effect[field] = (*default).into();
                    }
                }
                let values = self.resolve_scalars("equipment", id, &effect)?;
                if let Some(previous) = self.equipment_params.insert(id, values)
                    && self.equipment_params[&id] != previous
                {
                    return Err(format!(
                        "FSM {:?}: conflicting equipment sources for {id}",
                        self.id
                    ));
                }
            }
        }
        Ok(())
    }

    fn resolve_scalars(
        &self,
        label: &str,
        tech_id: i32,
        effect: &Value,
    ) -> Result<Vec<i64>, String> {
        let mut resolved = Vec::with_capacity(self.tech_param_paths.len());
        for (slot, path) in self.tech_param_paths.iter().enumerate() {
            let mut field = field_at(effect, path);
            if matches!(self.bind, BehaviorBind::Sources { .. })
                && let Some(values) = field.and_then(Value::as_array)
                && let [single] = values.as_slice()
            {
                field = Some(single);
            }
            let value = if let Some(kind) = self.flag_slots.get(&slot) {
                let flag = field.and_then(Value::as_bool).ok_or_else(|| {
                    format!("FSM {:?}: {label} requires boolean tech:{path}", self.id)
                })?;
                if *kind == ParamKind::RequiredTrue && !flag {
                    return Err(format!(
                        "FSM {:?}: {label} requires tech:{path} to be true for unit-only healing",
                        self.id
                    ));
                }
                i64::from(flag)
            } else {
                field.and_then(Value::as_i64).ok_or_else(|| {
                    format!(
                        "FSM {:?}: {label} (id={tech_id}) requires integer field {path}",
                        self.id
                    )
                })?
            };
            if let BehaviorBind::Sources { allowed_values, .. } = &self.bind
                && let Some(allowed) = allowed_values.get(path)
                && !allowed.contains(&value)
            {
                return Err(format!(
                    "FSM {:?}: {label} has unsupported source:{path} value {value}",
                    self.id
                ));
            }
            resolved.push(value);
        }
        Ok(resolved)
    }

    fn bind_parameters(
        &mut self,
        tech_id: i32,
        label: &str,
        eff_val: &Value,
    ) -> Result<(), String> {
        if self
            .transitions
            .iter()
            .any(|tr| tr.on == FsmEvent::LethalHit)
            && (eff_val.get("main_skill_effect").and_then(Value::as_bool) != Some(true)
                || eff_val.get("extra_skill_effect").and_then(Value::as_bool) != Some(false))
        {
            return Err(format!(
                "FSM {:?}: {label} requires main skill scope for lethal_hit",
                self.id
            ));
        }
        if eff_val.get("extra_skill_effect").and_then(Value::as_bool) == Some(true)
            && self.transitions.iter().any(|tr| tr.on == FsmEvent::MainHit)
        {
            return Err(format!(
                "FSM {:?}: {label} requires extra-skill hits outside main_hit",
                self.id
            ));
        }
        if !self.tech_kind_list_paths.is_empty() {
            let mut lists = Vec::with_capacity(self.tech_kind_list_paths.len());
            for path in &self.tech_kind_list_paths {
                let ids = integer_list(eff_val, path).ok_or_else(|| {
                    format!(
                        "FSM {:?}: expected nonempty terrain list {label}.{path}",
                        self.id
                    )
                })?;
                let kinds = ids
                    .into_iter()
                    .map(|id| {
                        use crate::build_catalog::TerrainKind;
                        match id {
                            0 => Ok(TerrainKind::Fire),
                            1 => Ok(TerrainKind::Oil),
                            2 => Ok(TerrainKind::Fog),
                            3 => Ok(TerrainKind::Acid),
                            5 => Ok(TerrainKind::FogSand),
                            _ => Err(format!(
                                "FSM {:?}: unsupported terrain kind {id} in {label}.{path}",
                                self.id
                            )),
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                lists.push(kinds);
            }
            self.tech_terrain_kinds.insert(tech_id, lists);
        }
        if !self.tech_terrain_paths.is_empty() {
            let mut terrains = Vec::with_capacity(self.tech_terrain_paths.len());
            for path in &self.tech_terrain_paths {
                terrains.push(TerrainBlock::bind(eff_val, path).map_err(|err| {
                    format!("FSM {:?}: invalid terrain {label}.{path}: {err}", self.id)
                })?);
            }
            self.tech_terrains.insert(tech_id, terrains);
        }
        if !self.tech_level_paths.is_empty() {
            let mut levels = Vec::with_capacity(self.tech_level_paths.len());
            for path in &self.tech_level_paths {
                let values = integer_list(eff_val, path).ok_or_else(|| {
                    format!(
                        "FSM {:?}: {label} requires a nonempty integer array for level(tech:{path})",
                        self.id
                    )
                })?;
                let radius = self
                    .transitions
                    .iter()
                    .flat_map(|tr| &tr.actions)
                    .any(|action| {
                        matches!(action, CompiledAction::ShareTargetMaxLife { radius_slot, .. }
                        if usize::from(*radius_slot) == levels.len())
                    });
                if radius
                    && values
                        .iter()
                        .any(|v| !(0..=i64::from(i32::MAX)).contains(v))
                {
                    return Err(format!(
                        "FSM {:?}: invalid radius table {label}.{path}",
                        self.id
                    ));
                }
                levels.push(values);
            }
            self.tech_levels.insert(tech_id, levels);
        }
        let resolved = self.resolve_scalars(label, tech_id, eff_val)?;
        self.tech_params.insert(tech_id, resolved);
        Ok(())
    }
}

fn field_at<'a>(root: &'a Value, dot_path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for seg in dot_path.split('.') {
        cur = cur.get(seg)?;
    }
    Some(cur)
}

fn integer_list(root: &Value, path: &str) -> Option<Vec<i64>> {
    let values = field_at(root, path)?.as_array()?;
    if values.is_empty() {
        return None;
    }
    values.iter().map(Value::as_i64).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ParamKind {
    Scalar,
    Flag,
    RequiredTrue,
    Level,
    Terrain,
    TerrainKinds,
}

struct CompileCtx<'a> {
    bind: &'a BehaviorBind,
    requires_single_searcher: bool,
    machine_id: &'a str,
    var_index: &'a BTreeMap<String, u8>,
    params: &'a BTreeMap<String, i64>,
    tech_level_paths: Vec<String>,
    tech_terrain_paths: Vec<String>,
    tech_kind_list_paths: Vec<String>,
    tech_param_paths: Vec<String>,
    tech_indices: BTreeMap<(ParamKind, String), u16>,
    slot_names: Vec<String>,
    self_buffs: Vec<FsmBuffSpec>,
}

impl CompileCtx<'_> {
    fn intern_slot_target(&mut self, target: &FsmSlotTarget) -> Result<CompiledSlotTarget, String> {
        match target {
            FsmSlotTarget::Bound => Ok(CompiledSlotTarget::Bound),
            FsmSlotTarget::Main => Ok(CompiledSlotTarget::Main),
            FsmSlotTarget::Named(name) => {
                if let Some(pos) = self.slot_names.iter().position(|n| n == name) {
                    return Ok(CompiledSlotTarget::Named(
                        u16::try_from(pos).expect("checked on insert"),
                    ));
                }
                let idx = u16::try_from(self.slot_names.len())
                    .map_err(|_| format!("FSM {:?}: too many named slots", self.machine_id))?;
                self.slot_names.push(name.clone());
                Ok(CompiledSlotTarget::Named(idx))
            }
        }
    }

    fn intern_self_buff(&mut self, buff: FsmBuffSpec) -> Result<u16, String> {
        let idx = u16::try_from(self.self_buffs.len())
            .map_err(|_| format!("FSM {:?}: too many inline self buffs", self.machine_id))?;
        self.self_buffs.push(buff);
        Ok(idx)
    }
    fn intern_tech_param(&mut self, path: &str, kind: ParamKind) -> Result<u16, String> {
        if path.is_empty()
            || path
                .split('.')
                .any(|seg| seg.is_empty() || seg.contains(char::is_whitespace))
        {
            return Err(format!(
                "FSM {:?}: invalid tech parameter path {:?}",
                self.machine_id, path
            ));
        }
        let paths = match kind {
            ParamKind::Level => &mut self.tech_level_paths,
            ParamKind::Scalar | ParamKind::Flag | ParamKind::RequiredTrue => {
                &mut self.tech_param_paths
            }
            ParamKind::TerrainKinds => &mut self.tech_kind_list_paths,
            ParamKind::Terrain => &mut self.tech_terrain_paths,
        };
        let key = (kind, path.to_owned());
        if let Some(&slot) = self.tech_indices.get(&key) {
            return Ok(slot);
        }
        let slot = u16::try_from(paths.len())
            .map_err(|_| format!("FSM {:?}: too many tech parameters", self.machine_id))?;
        paths.push(path.to_owned());
        self.tech_indices.insert(key, slot);
        Ok(slot)
    }

    fn compile_skill_value(&self, raw: &str) -> Option<CompiledValue> {
        if !matches!(self.bind, BehaviorBind::SkillEffect { .. }) {
            return None;
        }
        match raw {
            "skill:damage_basis" => Some(CompiledValue::SkillDamageBasis),
            "skill:multiplier_q32" => Some(CompiledValue::SkillMultiplier),
            "skill:splash_q32" => Some(CompiledValue::SkillSplash),
            _ => None,
        }
    }

    fn compile_value(&mut self, expr: &ValueExprSpec) -> Result<CompiledValue, String> {
        match expr {
            ValueExprSpec::Literal(v) => Ok(CompiledValue::Literal(*v)),
            ValueExprSpec::Named(raw) => {
                if matches!(self.bind, BehaviorBind::BuffSource) {
                    match raw.as_str() {
                        "buff:delay_steps" => return Ok(CompiledValue::BuffDelaySteps),
                        "buff:interval_steps" => return Ok(CompiledValue::BuffIntervalSteps),
                        _ => {}
                    }
                }
                if let Some(value) = self.compile_skill_value(raw) {
                    return Ok(value);
                }
                if let Some(name) = raw.strip_prefix("var:") {
                    let Some(&slot) = self.var_index.get(name) else {
                        return Err(format!(
                            "FSM {:?}: unknown var reference {raw:?}",
                            self.machine_id
                        ));
                    };
                    return Ok(CompiledValue::Var(slot));
                }
                if let Some(name) = raw.strip_prefix("param:") {
                    let Some(&val) = self.params.get(name) else {
                        return Err(format!(
                            "FSM {:?}: unknown param reference {raw:?}",
                            self.machine_id
                        ));
                    };
                    return Ok(CompiledValue::Literal(val));
                }
                if let Some(path) = raw.strip_prefix("source:") {
                    if !matches!(self.bind, BehaviorBind::Sources { .. }) || path.is_empty() {
                        return Err(format!(
                            "FSM {:?}: source fields require a sources binding",
                            self.machine_id
                        ));
                    }
                    return Ok(CompiledValue::TechParam(
                        self.intern_tech_param(path, ParamKind::Scalar)?,
                    ));
                }
                if matches!(self.bind, BehaviorBind::Sources { .. }) && raw.contains("tech:") {
                    return Err(format!(
                        "FSM {:?}: use source fields with a sources binding",
                        self.machine_id
                    ));
                }
                if let Some(path) = raw.strip_prefix("tech:") {
                    let slot = self.intern_tech_param(path, ParamKind::Scalar)?;
                    return Ok(CompiledValue::TechParam(slot));
                }
                if let Some(inner) = raw
                    .strip_prefix("steps(tech:")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let slot = self.intern_tech_param(inner, ParamKind::Scalar)?;
                    return Ok(CompiledValue::TechParamSteps(slot));
                }
                if let Some(inner) = raw
                    .strip_prefix("level(tech:")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    return Ok(CompiledValue::TechLevel(
                        self.intern_tech_param(inner, ParamKind::Level)?,
                    ));
                }
                if raw == "main_range_q32" {
                    return Ok(CompiledValue::MainRangeQ32);
                }
                if raw == "const:logic_delta_q32" {
                    return Ok(CompiledValue::LogicDeltaQ32);
                }
                Err(format!(
                    "FSM {:?}: unsupported value expression {raw:?}",
                    self.machine_id
                ))
            }
        }
    }

    fn validate_guard_binding(&self, spec: &FsmGuardSpec) -> Result<(), String> {
        if matches!(
            spec,
            FsmGuardSpec::BuffTriggerIs { .. }
                | FsmGuardSpec::BuffEnabled
                | FsmGuardSpec::BuffDisablesTechnology
                | FsmGuardSpec::BuffRepeats
                | FsmGuardSpec::BuffSwitchable
                | FsmGuardSpec::BuffUnitOwned
        ) && !matches!(self.bind, BehaviorBind::BuffSource)
        {
            return Err(format!(
                "FSM {:?}: buff guard requires buff_source",
                self.machine_id
            ));
        }
        if matches!(
            spec,
            FsmGuardSpec::BoundMainSkill | FsmGuardSpec::SkillRegistered
        ) && !matches!(self.bind, BehaviorBind::SkillEffect { .. })
        {
            return Err(format!(
                "FSM {:?}: skill guard requires a skill binding",
                self.machine_id
            ));
        }
        if matches!(
            spec,
            FsmGuardSpec::SlotTargetInRange
                | FsmGuardSpec::HasSlot {
                    slot: FsmSlotTarget::Bound
                }
                | FsmGuardSpec::EventSlotIs {
                    slot: FsmSlotTarget::Bound
                }
        ) && !matches!(
            self.bind,
            BehaviorBind::Slot { .. }
                | BehaviorBind::SkillEffect { .. }
                | BehaviorBind::Tech { .. }
                | BehaviorBind::TechKind { .. }
        ) {
            return Err(format!(
                "FSM {:?}: bound slot guard requires a slot, skill, or technology binding",
                self.machine_id
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn compile_guard(&mut self, spec: &FsmGuardSpec) -> Result<CompiledGuard, String> {
        self.validate_guard_binding(spec)?;
        Ok(match spec {
            FsmGuardSpec::All { guards } => CompiledGuard::All(
                guards
                    .iter()
                    .map(|g| self.compile_guard(g))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            FsmGuardSpec::Any { guards } => CompiledGuard::Any(
                guards
                    .iter()
                    .map(|g| self.compile_guard(g))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            FsmGuardSpec::Not { guard } => CompiledGuard::Not(Box::new(self.compile_guard(guard)?)),
            FsmGuardSpec::BelowMaxLife => CompiledGuard::BelowMaxLife,
            FsmGuardSpec::Underground => CompiledGuard::Underground,
            FsmGuardSpec::OriginalTeam => CompiledGuard::OriginalTeam,
            FsmGuardSpec::BuffTriggerIs { trigger } => {
                CompiledGuard::BuffTriggerIs { trigger: *trigger }
            }
            FsmGuardSpec::BuffEnabled => CompiledGuard::BuffEnabled,
            FsmGuardSpec::BuffDisablesTechnology => CompiledGuard::BuffDisablesTechnology,
            FsmGuardSpec::BuffRepeats => CompiledGuard::BuffRepeats,
            FsmGuardSpec::BuffSwitchable => CompiledGuard::BuffSwitchable,
            FsmGuardSpec::BuffUnitOwned => CompiledGuard::BuffUnitOwned,
            FsmGuardSpec::NotTravelling => CompiledGuard::NotTravelling,
            FsmGuardSpec::IsTravelling => CompiledGuard::IsTravelling,
            FsmGuardSpec::Alive => CompiledGuard::Alive,
            FsmGuardSpec::Invincible => CompiledGuard::Invincible,
            FsmGuardSpec::HasSkillEffect { effect } => {
                CompiledGuard::HasSkillEffect { effect: *effect }
            }
            FsmGuardSpec::BoundMainSkill => CompiledGuard::BoundMainSkill,
            FsmGuardSpec::SkillRegistered => CompiledGuard::SkillRegistered,
            FsmGuardSpec::TechEnabled => CompiledGuard::TechEnabled,
            FsmGuardSpec::TickMod { period, offset } => {
                if offset >= period {
                    return Err(format!(
                        "FSM {:?}: tick_mod requires period > 0 and offset < period",
                        self.machine_id
                    ));
                }
                CompiledGuard::TickMod {
                    period: *period,
                    offset: *offset,
                }
            }
            FsmGuardSpec::PhysicalDomainIs { domain } => {
                CompiledGuard::PhysicalDomainIs { domain: *domain }
            }
            FsmGuardSpec::DeathEffectsActive => CompiledGuard::DeathEffectsActive,
            FsmGuardSpec::DamageGtZero => CompiledGuard::DamageGtZero,
            FsmGuardSpec::MainSearcherActive => CompiledGuard::MainSearcherActive,
            FsmGuardSpec::HasTarget { target } => {
                self.requires_single_searcher = true;
                CompiledGuard::HasTarget { target: *target }
            }
            FsmGuardSpec::DistanceCmp {
                target,
                metric,
                cmp,
                rhs,
            } => {
                self.requires_single_searcher = true;
                CompiledGuard::DistanceCmp {
                    target: *target,
                    metric: *metric,
                    cmp: *cmp,
                    rhs: self.compile_value(rhs)?,
                }
            }
            FsmGuardSpec::HasEnemyInMainRange => CompiledGuard::HasEnemyInMainRange,
            FsmGuardSpec::LifeRatioLe { ratio_q32 } => CompiledGuard::LifeRatioLe(*ratio_q32),
            FsmGuardSpec::FpointLifeRatioLe { ratio_q32 } => {
                CompiledGuard::FpointLifeRatioLe(self.compile_value(ratio_q32)?)
            }
            FsmGuardSpec::TruncLifeRatioLe { ratio_q32 } => {
                CompiledGuard::TruncLifeRatioLe(self.compile_value(ratio_q32)?)
            }
            FsmGuardSpec::CanPreempt => CompiledGuard::CanPreempt,
            FsmGuardSpec::HasPermanentPreemption => CompiledGuard::HasPermanentPreemption,
            FsmGuardSpec::MainAtRest => CompiledGuard::MainAtRest,
            FsmGuardSpec::SlotTargetInRange => CompiledGuard::SlotTargetInRange,
            FsmGuardSpec::HasSlot { slot } => {
                CompiledGuard::HasSlot(self.intern_slot_target(slot)?)
            }
            FsmGuardSpec::EventSlotIs { slot } => {
                CompiledGuard::EventSlotIs(self.intern_slot_target(slot)?)
            }
            FsmGuardSpec::FlagIsTrue { flag } => {
                CompiledGuard::FlagIsTrue(self.compile_flag(flag, ParamKind::Flag)?)
            }
            FsmGuardSpec::VarCmp { var, cmp, rhs } => {
                let Some(&slot) = self.var_index.get(var) else {
                    return Err(format!(
                        "FSM {:?}: guard references unknown var {var:?}",
                        self.machine_id
                    ));
                };
                CompiledGuard::VarCmp {
                    var: slot,
                    cmp: *cmp,
                    rhs: self.compile_value(rhs)?,
                }
            }
        })
    }

    fn compile_flag(
        &mut self,
        flag: &FlagExprSpec,
        kind: ParamKind,
    ) -> Result<CompiledValue, String> {
        match flag {
            FlagExprSpec::Literal(false) if kind == ParamKind::RequiredTrue => Err(format!(
                "FSM {:?}: heal_area only supports unit targets",
                self.machine_id
            )),
            FlagExprSpec::Named(raw)
                if matches!(self.bind, BehaviorBind::SkillEffect { .. })
                    && raw == "skill:friendly_fire"
                    && kind == ParamKind::Flag =>
            {
                Ok(CompiledValue::SkillFriendlyFire)
            }
            FlagExprSpec::Literal(v) => Ok(CompiledValue::Literal(i64::from(*v))),
            FlagExprSpec::Named(raw) => {
                let path = raw.strip_prefix("tech:").ok_or_else(|| {
                    format!("FSM {:?}: expected boolean or tech: flag", self.machine_id)
                })?;
                Ok(CompiledValue::TechParam(
                    self.intern_tech_param(path, kind)?,
                ))
            }
        }
    }

    fn action_var(&self, var: &str) -> Result<u8, String> {
        self.var_index.get(var).copied().ok_or_else(|| {
            format!(
                "FSM {:?}: action references unknown var {var:?}",
                self.machine_id
            )
        })
    }

    fn tech_field(&mut self, reference: &str, kind: ParamKind) -> Result<u16, String> {
        let path = reference.strip_prefix("tech:").ok_or_else(|| {
            format!(
                "FSM {:?}: expected technology field, got {reference:?}",
                self.machine_id
            )
        })?;
        self.intern_tech_param(path, kind)
    }

    fn compile_area_damage(
        &mut self,
        event: FsmEvent,
        spec: &AreaDamage<ValueExprSpec, FlagExprSpec>,
    ) -> Result<CompiledAction, String> {
        let radius_q32 = self.compile_value(&spec.radius_q32)?;
        let fixed = matches!(
            radius_q32,
            CompiledValue::Literal(_) | CompiledValue::TechParam(_)
        );
        let from_owner = event == FsmEvent::DeathEffect
            && matches!(
                radius_q32,
                CompiledValue::TechLevel(_) | CompiledValue::SkillSplash
            );
        if !fixed && !from_owner {
            return Err(format!(
                "FSM {:?}: area_damage radius requires a fixed, level or skill value",
                self.machine_id
            ));
        }
        Ok(CompiledAction::AreaDamage(AreaDamage {
            damage: match &spec.damage {
                DamageAmount::Flat(v) => DamageAmount::Flat(self.compile_value(v)?),
                DamageAmount::Scaled {
                    basis,
                    multiplier_q32,
                } => DamageAmount::Scaled {
                    basis: match self.compile_value(basis)? {
                        v @ (CompiledValue::Literal(0..=2)
                        | CompiledValue::SkillDamageBasis
                        | CompiledValue::TechParam(_)) => v,
                        _ => {
                            return Err(format!(
                                "FSM {:?}: invalid area_damage basis",
                                self.machine_id
                            ));
                        }
                    },
                    multiplier_q32: self.compile_value(multiplier_q32)?,
                },
            },
            radius_q32,
            include_allies: self.compile_flag(&spec.include_allies, ParamKind::Flag)?,
            scale_with_tower: self.compile_flag(&spec.scale_with_tower, ParamKind::Flag)?,
            chain: self.compile_flag(&spec.chain, ParamKind::Flag)?,
        }))
    }

    fn compile_terrain(&mut self, event: FsmEvent, source: &str) -> Result<TerrainSource, String> {
        match (self.bind, event, source) {
            (BehaviorBind::SkillEffect { .. }, FsmEvent::DeathEffect, "skill:terrain") => {
                Ok(TerrainSource::Skill)
            }
            (BehaviorBind::Tech { .. } | BehaviorBind::TechKind { .. }, _, _)
                if event.captures_origin()
                    && (source != "tech:range_item" || event == FsmEvent::MoveExitFinished) =>
            {
                Ok(TerrainSource::Technology(
                    self.tech_field(source, ParamKind::Terrain)?,
                ))
            }
            _ => Err(format!(
                "FSM {:?}: terrain source {source:?} incompatible with binding or event {event:?}",
                self.machine_id
            )),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn compile_action(
        &mut self,
        event: FsmEvent,
        spec: &FsmActionSpec,
    ) -> Result<CompiledAction, String> {
        Ok(match spec {
            FsmActionSpec::SetBuffEnabled { enabled } => {
                CompiledAction::SetBuffEnabled { enabled: *enabled }
            }
            FsmActionSpec::ApplyBuff { target } => CompiledAction::ApplyBuff { target: *target },
            FsmActionSpec::SelfDestruct => CompiledAction::SelfDestruct,
            FsmActionSpec::QueueDeathEffect => CompiledAction::QueueDeathEffect,
            FsmActionSpec::AreaDamage(spec) => self.compile_area_damage(event, spec)?,
            FsmActionSpec::ShareTargetMaxLife {
                radius_m_by_level,
                minimum,
            } => CompiledAction::ShareTargetMaxLife {
                radius_slot: self.tech_field(radius_m_by_level, ParamKind::Level)?,
                minimum: *minimum,
            },
            FsmActionSpec::SetVar { var, value } => CompiledAction::SetVar {
                var: self.action_var(var)?,
                value: self.compile_value(value)?,
            },
            FsmActionSpec::AddVar { var, value } => CompiledAction::AddVar {
                var: self.action_var(var)?,
                value: self.compile_value(value)?,
            },
            FsmActionSpec::SubVar { var, value } => CompiledAction::SubVar {
                var: self.action_var(var)?,
                value: self.compile_value(value)?,
            },
            FsmActionSpec::SetVisibility { visibility } => {
                CompiledAction::SetVisibility(*visibility)
            }
            FsmActionSpec::Conceal { visibility } => CompiledAction::Conceal(*visibility),
            FsmActionSpec::EnterMotionIdle => CompiledAction::EnterMotionIdle,
            FsmActionSpec::ReduceMoveExitTime { rate_q32 } => CompiledAction::ReduceMoveExitTime {
                rate_q32: self.compile_value(rate_q32)?,
            },
            FsmActionSpec::CreateShield { radius_q32, energy } => CompiledAction::CreateShield {
                radius_q32: self.compile_value(radius_q32)?,
                energy: self.compile_value(energy)?,
            },
            FsmActionSpec::HealSelf {
                flat,
                max_life_rate_q32,
            } => CompiledAction::HealSelf {
                flat: self.compile_value(flat)?,
                max_life_rate_q32: self.compile_value(max_life_rate_q32)?,
            },
            FsmActionSpec::HealArea {
                radius_q32,
                flat,
                max_life_rate_q32,
                include_air,
                include_enemies,
                units_only,
            } => {
                self.compile_flag(units_only, ParamKind::RequiredTrue)?;
                CompiledAction::HealArea {
                    radius_q32: self.compile_value(radius_q32)?,
                    flat: self.compile_value(flat)?,
                    max_life_rate_q32: self.compile_value(max_life_rate_q32)?,
                    include_air: self.compile_flag(include_air, ParamKind::Flag)?,
                    include_enemies: self.compile_flag(include_enemies, ParamKind::Flag)?,
                }
            }
            FsmActionSpec::ClearTerrain {
                kinds,
                radius_m,
                add_collision_floor,
            } => CompiledAction::ClearTerrain {
                slot: self.tech_field(kinds, ParamKind::TerrainKinds)?,
                radius_m: self.compile_value(radius_m)?,
                add_collision_floor: *add_collision_floor,
            },
            FsmActionSpec::CreateTerrain { source, position } => CompiledAction::CreateTerrain {
                source: self.compile_terrain(event, source)?,
                position: *position,
            },
            FsmActionSpec::SetPhysicalDomain { domain } => {
                CompiledAction::SetPhysicalDomain { domain: *domain }
            }
            FsmActionSpec::SetModifierDomain { domain } => {
                CompiledAction::SetModifierDomain { domain: *domain }
            }
            FsmActionSpec::ScheduleTimer {
                delay_q32,
                allow_dead,
            } => CompiledAction::ScheduleTimer {
                allow_dead: *allow_dead,
                delay_q32: self.compile_value(delay_q32)?,
            },
            FsmActionSpec::CancelTimers => CompiledAction::CancelTimers,
            FsmActionSpec::RefreshLife => CompiledAction::RefreshLife,
            FsmActionSpec::AuthorizeSlotStart => CompiledAction::AuthorizeSlotStart,
            FsmActionSpec::TryPreempt { kind } => CompiledAction::TryPreempt { kind: *kind },
            FsmActionSpec::ReleasePreemption => CompiledAction::ReleasePreemption,
            FsmActionSpec::LockSlot { slot } => CompiledAction::LockSlot {
                slot: self.intern_slot_target(slot)?,
            },
            FsmActionSpec::UnlockSlot { slot } => CompiledAction::UnlockSlot {
                slot: self.intern_slot_target(slot)?,
            },
            FsmActionSpec::ResetSlot { slot } => CompiledAction::ResetSlot {
                slot: self.intern_slot_target(slot)?,
            },
            FsmActionSpec::SetMotionDriver { slot } => CompiledAction::SetMotionDriver {
                slot: self.intern_slot_target(slot)?,
            },
            FsmActionSpec::ClearCommand => CompiledAction::ClearCommand,
            FsmActionSpec::SetBodyEnabled { enabled } => {
                CompiledAction::SetBodyEnabled { enabled: *enabled }
            }
            FsmActionSpec::RestoreLife {
                max_life_rate_q32,
                ignore_disable,
            } => CompiledAction::RestoreLife {
                max_life_rate_q32: self.compile_value(max_life_rate_q32)?,
                ignore_disable: self.compile_flag(ignore_disable, ParamKind::Flag)?,
            },
            FsmActionSpec::ApplySelfBuff { buff } => {
                CompiledAction::ApplySelfBuff(self.intern_self_buff(*buff)?)
            }
        })
    }
}

fn validate_death_actions(tr: &FsmTransitionSpec, ctx: &CompileCtx<'_>) -> Result<(), String> {
    if tr.on == FsmEvent::SkillRelease && !matches!(ctx.bind, BehaviorBind::SkillEffect { .. }) {
        return Err(format!(
            "FSM {:?}: skill_release requires a skill binding",
            ctx.machine_id
        ));
    }
    for action in &tr.actions {
        let valid = match action {
            FsmActionSpec::AreaDamage(spec) => match tr.on {
                FsmEvent::LethalHit => matches!(spec.damage, DamageAmount::Flat(_)),
                FsmEvent::DeathEffect => {
                    matches!(spec.chain, FlagExprSpec::Literal(false))
                        && matches!(spec.scale_with_tower, FlagExprSpec::Literal(false))
                }
                _ => false,
            },
            FsmActionSpec::SelfDestruct => tr.on == FsmEvent::SkillRelease,
            FsmActionSpec::QueueDeathEffect => tr.on == FsmEvent::FatalDamage,
            _ => true,
        };
        if !valid {
            return Err(format!(
                "FSM {:?}: incompatible action {action:?} for {:?}",
                ctx.machine_id, tr.on
            ));
        }
    }
    Ok(())
}

fn validate_buff_actions(tr: &FsmTransitionSpec, ctx: &CompileCtx<'_>) -> Result<(), String> {
    use FsmEvent::{BuffCounter, BuffDamaged, BuffHit, BuffTick};
    let scoped = matches!(tr.on, BuffTick | BuffHit | BuffCounter | BuffDamaged);
    if (scoped && !matches!(ctx.bind, BehaviorBind::BuffSource))
        || (matches!(ctx.bind, BehaviorBind::BuffSource)
            && !scoped
            && !matches!(
                tr.on,
                FsmEvent::FightStart
                    | FsmEvent::MidJoin
                    | FsmEvent::TechEnable
                    | FsmEvent::TechDisable
                    | FsmEvent::Death
            ))
    {
        return Err(format!(
            "FSM {:?}: event {:?} incompatible with source binding",
            ctx.machine_id, tr.on
        ));
    }
    for action in &tr.actions {
        let valid = match action {
            FsmActionSpec::SetBuffEnabled { .. } => matches!(ctx.bind, BehaviorBind::BuffSource),
            FsmActionSpec::ApplyBuff { target } => matches!(
                (tr.on, target),
                (BuffTick, BuffTarget::Configured | BuffTarget::Members)
                    | (BuffHit, BuffTarget::HitUnits)
                    | (
                        BuffCounter,
                        BuffTarget::Attacker | BuffTarget::DeferredAttacker
                    )
                    | (BuffDamaged, BuffTarget::Owner)
            ),
            _ => true,
        };
        if !valid {
            return Err(format!(
                "FSM {:?}: incompatible buff action for {:?}",
                ctx.machine_id, tr.on
            ));
        }
    }
    Ok(())
}

fn guard_uses_event_slot(guard: &FsmGuardSpec) -> bool {
    match guard {
        FsmGuardSpec::EventSlotIs { .. } => true,
        FsmGuardSpec::All { guards } | FsmGuardSpec::Any { guards } => {
            guards.iter().any(guard_uses_event_slot)
        }
        FsmGuardSpec::Not { guard } => guard_uses_event_slot(guard),
        _ => false,
    }
}

fn validate_slot_actions(tr: &FsmTransitionSpec, ctx: &CompileCtx<'_>) -> Result<(), String> {
    if tr.guard.as_ref().is_some_and(guard_uses_event_slot)
        && !matches!(
            tr.on,
            FsmEvent::AttackPerformed
                | FsmEvent::MainAttackPerformed
                | FsmEvent::SlotStartCheck
                | FsmEvent::SlotLeaveIdle
                | FsmEvent::SlotEnterIdle
                | FsmEvent::SlotBlowCommitted
                | FsmEvent::SlotCycleCompleted
        )
    {
        return Err(format!(
            "FSM {:?}: event_slot_is guard requires a slot-scoped event, got {:?}",
            ctx.machine_id, tr.on
        ));
    }
    let slot_capable = matches!(
        ctx.bind,
        BehaviorBind::Slot { .. }
            | BehaviorBind::SkillEffect { .. }
            | BehaviorBind::Tech { .. }
            | BehaviorBind::TechKind { .. }
    );
    if matches!(
        tr.on,
        FsmEvent::SlotStartCheck
            | FsmEvent::SlotLeaveIdle
            | FsmEvent::SlotEnterIdle
            | FsmEvent::SlotBlowCommitted
    ) && !slot_capable
    {
        return Err(format!(
            "FSM {:?}: slot event {:?} requires a slot, skill, or technology binding",
            ctx.machine_id, tr.on
        ));
    }
    for action in &tr.actions {
        let valid = match action {
            FsmActionSpec::AuthorizeSlotStart => tr.on == FsmEvent::SlotStartCheck,
            FsmActionSpec::TryPreempt {
                kind: FsmPreemptKind::Transient,
            } => slot_capable && tr.on == FsmEvent::SlotLeaveIdle,
            FsmActionSpec::TryPreempt {
                kind: FsmPreemptKind::Permanent,
            }
            | FsmActionSpec::ReleasePreemption
            | FsmActionSpec::LockSlot { .. }
            | FsmActionSpec::UnlockSlot { .. }
            | FsmActionSpec::ResetSlot { .. }
            | FsmActionSpec::SetMotionDriver { .. } => slot_capable,
            FsmActionSpec::RestoreLife { .. } => {
                matches!(
                    tr.on,
                    FsmEvent::SlotCycleCompleted | FsmEvent::PreemptiveCheck
                )
            }
            FsmActionSpec::ApplySelfBuff { .. } => {
                matches!(
                    tr.on,
                    FsmEvent::SlotCycleCompleted | FsmEvent::PreemptiveCheck
                )
            }
            _ => true,
        };
        if !valid {
            return Err(format!(
                "FSM {:?}: incompatible slot action {action:?} for {:?} on {:?}",
                ctx.machine_id, tr.on, ctx.bind
            ));
        }
    }
    Ok(())
}

fn compile_transition(
    tr: &FsmTransitionSpec,
    state_count: usize,
    state_index: &BTreeMap<String, u8>,
    ctx: &mut CompileCtx<'_>,
) -> Result<CompiledTransition, String> {
    if tr.from.is_empty() {
        return Err(format!(
            "FSM {:?}: transition on {:?} must specify at least one `from` state",
            ctx.machine_id, tr.on
        ));
    }
    let mut from_mask = 0u32;
    for name in &tr.from {
        if name == "*" {
            from_mask = if state_count == 32 {
                u32::MAX
            } else {
                (1u32 << state_count) - 1
            };
        } else {
            let Some(&sid) = state_index.get(name) else {
                return Err(format!(
                    "FSM {:?}: transition references unknown `from` state {name:?}",
                    ctx.machine_id
                ));
            };
            from_mask |= 1u32 << sid;
        }
    }
    let to = match &tr.to {
        Some(target) => {
            let Some(&sid) = state_index.get(target) else {
                return Err(format!(
                    "FSM {:?}: transition references unknown `to` state {target:?}",
                    ctx.machine_id
                ));
            };
            Some(sid)
        }
        None => None,
    };
    let guard = tr
        .guard
        .as_ref()
        .map(|g| ctx.compile_guard(g))
        .transpose()?;
    validate_buff_actions(tr, ctx)?;
    validate_death_actions(tr, ctx)?;
    validate_slot_actions(tr, ctx)?;
    if tr.on != FsmEvent::RecentTargetDeath
        && tr
            .actions
            .iter()
            .any(|action| matches!(action, FsmActionSpec::ShareTargetMaxLife { .. }))
    {
        return Err(format!(
            "FSM {:?}: share_target_max_life requires recent_target_death",
            ctx.machine_id
        ));
    }
    if tr.on != FsmEvent::MoveExitStarted
        && tr
            .actions
            .iter()
            .any(|action| matches!(action, FsmActionSpec::ReduceMoveExitTime { .. }))
    {
        return Err(format!(
            "FSM {:?}: reduce_move_exit_time requires move_exit_started",
            ctx.machine_id
        ));
    }
    let actions = tr
        .actions
        .iter()
        .map(|a| ctx.compile_action(tr.on, a))
        .collect::<Result<Vec<_>, _>>()?;
    let stop = tr.stop.unwrap_or(to.is_some());
    Ok(CompiledTransition {
        on: tr.on,
        from_mask,
        guard,
        to,
        actions,
        stop,
    })
}

#[allow(clippy::too_many_lines)]
fn compile_machine(spec: &FsmMachineSpec) -> Result<CompiledMachine, String> {
    if spec.vars.len() > MAX_FSM_VARS {
        return Err(format!(
            "FSM {:?}: declares {} vars, exceeding limit {MAX_FSM_VARS}",
            spec.id,
            spec.vars.len()
        ));
    }
    if spec.states.is_empty() || spec.states.len() > MAX_FSM_STATES {
        return Err(format!(
            "FSM {:?}: state count {} must be in 1..={MAX_FSM_STATES}",
            spec.id,
            spec.states.len()
        ));
    }

    if matches!(spec.bind, BehaviorBind::BuffSource)
        && (spec.phase != FsmPhase::None
            || spec.export_elapsed_var.is_some()
            || spec.states.iter().any(|s| s.hit_history.is_some()))
    {
        return Err(format!(
            "FSM {:?}: buff_source requires provider events and private state",
            spec.id
        ));
    }
    let mut var_index = BTreeMap::new();
    let mut initial_vars = [0i64; MAX_FSM_VARS];
    for (idx, (name, &init)) in spec.vars.iter().enumerate() {
        let slot = u8::try_from(idx).expect("checked <= MAX_FSM_VARS");
        var_index.insert(name.clone(), slot);
        initial_vars[idx] = init;
    }

    let mut ctx = CompileCtx {
        bind: &spec.bind,
        requires_single_searcher: false,
        machine_id: &spec.id,
        var_index: &var_index,
        params: &spec.params,
        tech_level_paths: Vec::new(),
        tech_terrain_paths: Vec::new(),
        tech_kind_list_paths: Vec::new(),
        tech_indices: BTreeMap::new(),
        tech_param_paths: Vec::new(),
        slot_names: Vec::new(),
        self_buffs: Vec::new(),
    };

    let mut state_index = BTreeMap::new();
    let mut states = Vec::with_capacity(spec.states.len());
    for (idx, state) in spec.states.iter().enumerate() {
        let state_id = u8::try_from(idx).expect("checked <= MAX_FSM_STATES");
        if state_index.insert(state.name.clone(), state_id).is_some() {
            return Err(format!(
                "FSM {:?}: duplicate state name {:?}",
                spec.id, state.name
            ));
        }
        let overlays = state
            .overlays
            .iter()
            .map(|ov| {
                Ok(CompiledOverlay {
                    channel: ov.channel,
                    stat: ov.stat,
                    mode: ov.mode,
                    value: ctx.compile_value(&ov.value)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let has_any_overlay = !overlays.is_empty();
        let hit_history = if let Some(history) = &state.hit_history {
            if matches!(history.window_q32, ValueExprSpec::Literal(v) if v <= 0)
                || matches!(
                    (&history.main, &history.extra),
                    (FlagExprSpec::Literal(false), FlagExprSpec::Literal(false))
                )
            {
                return Err(format!(
                    "FSM {:?}: hit_history requires a positive window and skill scope",
                    spec.id
                ));
            }
            if state.name == spec.initial {
                return Err(format!(
                    "FSM {:?}: initial state cannot subscribe before activation",
                    spec.id
                ));
            }
            Some(CompiledHitHistory {
                window_q32: ctx.compile_value(&history.window_q32)?,
                main: ctx.compile_flag(&history.main, ParamKind::Flag)?,
                extra: ctx.compile_flag(&history.extra, ParamKind::Flag)?,
            })
        } else {
            None
        };
        states.push(CompiledState {
            hit_history,
            overlays,
            refresh_life_on_enter: state.refresh_life_on_enter,
            refresh_life_on_exit: state.refresh_life_on_exit,
            visibility: state.visibility,
            motion_stop: state.motion_stop,
            export_elapsed: state.export_elapsed,
            has_any_overlay,
        });
    }

    let Some(&initial) = state_index.get(&spec.initial) else {
        return Err(format!(
            "FSM {:?}: initial state {:?} is not declared",
            spec.id, spec.initial
        ));
    };

    if matches!(
        spec.bind,
        BehaviorBind::BuffSource
            | BehaviorBind::Unit { .. }
            | BehaviorBind::Slot { .. }
            | BehaviorBind::Sources { .. }
            | BehaviorBind::SkillEffect { .. }
    ) && (spec.invert_air_targeting
        || spec.transitions.iter().any(|tr| {
            matches!(
                tr.on,
                FsmEvent::BeforeTechApply | FsmEvent::AfterTechRemove | FsmEvent::LethalHit
            ) || tr
                .actions
                .iter()
                .any(|a| matches!(a, FsmActionSpec::SetModifierDomain { .. }))
        }))
    {
        return Err(format!(
            "FSM {:?}: technology events and corrections require a technology binding",
            spec.id
        ));
    }
    for tr in &spec.transitions {
        if (!matches!(
            spec.phase,
            FsmPhase::AfterDeployment | FsmPhase::LateHealing
        ) || tr.on != FsmEvent::Tick)
            && tr
                .actions
                .iter()
                .any(|a| matches!(a, FsmActionSpec::HealSelf { .. }))
        {
            return Err(format!(
                "FSM {:?}: heal_self requires a healing tick",
                spec.id
            ));
        }
        if (spec.phase != FsmPhase::LateHealing || tr.on != FsmEvent::Tick)
            && tr
                .actions
                .iter()
                .any(|a| matches!(a, FsmActionSpec::HealArea { .. }))
        {
            return Err(format!(
                "FSM {:?}: heal_area requires a late_healing tick",
                spec.id
            ));
        }
    }
    let transitions = spec
        .transitions
        .iter()
        .map(|tr| compile_transition(tr, states.len(), &state_index, &mut ctx))
        .collect::<Result<Vec<_>, _>>()?;

    if transitions.iter().any(|tr| {
        tr.on == FsmEvent::RecentTargetDeath
            && !states
                .iter()
                .enumerate()
                .any(|(i, state)| state.hit_history.is_some() && tr.from_mask & (1 << i) != 0)
    }) {
        return Err(format!(
            "FSM {:?}: recent_target_death requires hit_history in a source state",
            spec.id
        ));
    }
    let export_elapsed_var = match &spec.export_elapsed_var {
        Some(name) => Some(var_index.get(name).copied().ok_or_else(|| {
            format!(
                "FSM {:?}: export_elapsed_var references unknown var {name:?}",
                spec.id
            )
        })?),
        None => None,
    };

    if matches!(
        spec.bind,
        BehaviorBind::BuffSource
            | BehaviorBind::Unit { .. }
            | BehaviorBind::Slot { .. }
            | BehaviorBind::SkillEffect { .. }
    ) && (!ctx.tech_param_paths.is_empty()
        || !ctx.tech_level_paths.is_empty()
        || !ctx.tech_terrain_paths.is_empty()
        || !ctx.tech_kind_list_paths.is_empty())
    {
        return Err(format!(
            "FSM {:?}: unit-bound machine cannot reference `tech:*` parameters",
            spec.id
        ));
    }

    if let BehaviorBind::Sources {
        tech_kind,
        equipment_kind,
        equipment_defaults,
        allowed_values,
    } = &spec.bind
        && (tech_kind.is_empty()
            || equipment_kind.is_empty()
            || equipment_defaults
                .keys()
                .chain(allowed_values.keys())
                .any(|key| !ctx.tech_param_paths.contains(key))
            || allowed_values.values().any(Vec::is_empty)
            || ctx
                .tech_indices
                .keys()
                .any(|(kind, _)| *kind != ParamKind::Scalar))
    {
        return Err(format!(
            "FSM {:?}: sources require named kinds and declared scalar fields",
            spec.id
        ));
    }
    Ok(CompiledMachine {
        id: spec.id.clone(),
        bind: spec.bind.clone(),
        invert_air_targeting: spec.invert_air_targeting,
        changes_modifier_domain: transitions
            .iter()
            .flat_map(|tr| &tr.actions)
            .any(|a| matches!(a, CompiledAction::SetModifierDomain { .. })),
        phase: spec.phase,
        initial_order: spec.initial_order,
        requires_single_searcher: ctx.requires_single_searcher,
        initial,
        initial_vars,
        states,
        transitions,
        export_elapsed_var,
        flag_slots: ctx
            .tech_indices
            .iter()
            .filter_map(|((kind, _), slot)| {
                matches!(kind, ParamKind::Flag | ParamKind::RequiredTrue)
                    .then_some((usize::from(*slot), *kind))
            })
            .collect(),
        tech_param_paths: ctx.tech_param_paths,
        tech_level_paths: ctx.tech_level_paths,
        tech_terrain_paths: ctx.tech_terrain_paths,
        tech_kind_list_paths: ctx.tech_kind_list_paths,
        tech_levels: BTreeMap::new(),
        tech_terrains: BTreeMap::new(),
        tech_terrain_kinds: BTreeMap::new(),
        bound_unit_techs: BTreeMap::new(),
        bound_tech_ids: BTreeSet::new(),
        tech_params: BTreeMap::new(),
        equipment_params: BTreeMap::new(),
        slot_names: ctx.slot_names,
        self_buffs: ctx.self_buffs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_actions_validate_bindings_and_timer_opt_in() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id":"swap", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "invert_air_targeting":true,
                "initial":"idle", "states":[{"name":"idle"}],
                "transitions":[{
                    "on":"before_tech_apply", "from":["*"],
                    "guard":{"op":"physical_domain_is","domain":"base"},
                    "actions":[
                        {"op":"set_modifier_domain","domain":"opposite"},
                        {"op":"schedule_timer","delay_q32":1},
                        {"op":"schedule_timer","delay_q32":2,"allow_dead":true}
                    ]
                }]
            }]
        }"#;
        let set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        let machine = &set.machines[0];
        assert!(machine.invert_air_targeting && machine.changes_modifier_domain);
        let actions = &machine.transitions[0].actions;
        assert!(matches!(
            actions[1],
            CompiledAction::ScheduleTimer {
                allow_dead: false,
                ..
            }
        ));
        assert!(matches!(
            actions[2],
            CompiledAction::ScheduleTimer {
                allow_dead: true,
                ..
            }
        ));
        for invalid in [
            json.replace("opposite", "unknown"),
            json.replace(
                r#""kind":"tech_kind","effect_kind""#,
                r#""kind":"unit","unit""#,
            ),
            json.replace(r#""allow_dead":true"#, r#""allow_dead":1"#),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
    }

    #[test]
    fn source_scalars_and_self_healing_fail_closed() {
        let json = r#"{
            "schema_version":1,
            "machines":[{
                "id":"pulse", "bind":{"kind":"sources","tech_kind":"t","equipment_kind":"e",
                    "allowed_values":{"amount":[0,1]}},
                "phase":"after_deployment","initial":"on","states":[{"name":"on"}],
                "transitions":[{"on":"tick","from":["*"],"actions":[
                    {"op":"heal_self","flat":"source:amount","max_life_rate_q32":0}
                ]}]
            }]
        }"#;
        for invalid in [
            json.replace("after_deployment", "tick_start"),
            json.replace("tick", "death"),
            json.replace("source:amount", "tech:amount"),
            json.replace("source:amount", "source:other"),
            json.replace("[0,1]", "[]"),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
        let set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        let machine = &set.machines[0];
        for invalid in [
            serde_json::json!({}),
            serde_json::json!({"amount":2}),
            serde_json::json!({"amount":[0,1]}),
            serde_json::json!({"amount":false}),
        ] {
            assert!(machine.resolve_scalars("demo", 1, &invalid).is_err());
        }
    }

    #[test]
    fn buff_actions_require_a_unique_source_and_matching_event() {
        let json = r#"{"schema_version":1,"machines":[{
            "id":"source","bind":{"kind":"buff_source"},
            "initial":"ready","states":[{"name":"ready"}],
            "transitions":[{"on":"buff_tick","from":["*"],"guard":{"op":"buff_enabled"},
                "actions":[{"op":"apply_buff","target":"members"}]}]
        }]}"#;
        let mut set = BehaviorSet::from_json(json).unwrap();
        let mut other = set.machines[0].clone();
        other.id = "other".into();
        set.machines.push(other);
        assert!(set.compile().is_err());
        for invalid in [
            json.replace("buff_tick", "buff_hit"),
            json.replace("buff_tick", "tech_enable"),
            json.replace("members", "attacker"),
            json.replace(r#""kind":"buff_source""#, r#""kind":"unit","unit":"test""#),
            json.replace("buff_enabled", "unknown_guard"),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
    }

    #[test]
    fn death_actions_require_their_event_and_binding() {
        let json = r#"{"schema_version":1,"machines":[{
            "id":"test","bind":{"kind":"skill_effect","effect":"explosion"},
            "initial":"ready","states":[{"name":"ready"}],
            "transitions":[
                {"on":"skill_release","from":["*"],"actions":[{"op":"self_destruct"}]},
                {"on":"fatal_damage","from":["*"],"actions":[{"op":"queue_death_effect"}]},
                {"on":"death_effect","from":["*"],"actions":[{"op":"create_terrain","source":"skill:terrain","position":"owner"}]}
            ]
        }]}"#;
        BehaviorSet::from_json(json).unwrap();
        for invalid in [
            json.replace("skill_release", "fatal_damage"),
            json.replace("fatal_damage", "death_effect"),
            json.replace(r#""death_effect""#, r#""tick""#),
            json.replace(
                r#""kind":"skill_effect","effect":"explosion""#,
                r#""kind":"unit","unit":"test""#,
            ),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
    }

    #[test]
    fn lethal_hit_requires_fixed_radius_and_main_skill_scope() {
        let json = r#"{
            "schema_version":1,
            "machines":[{
                "id":"test", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "initial":"ready", "states":[{"name":"ready"}],
                "transitions":[{"on":"lethal_hit","from":["*"],"actions":[{
                    "op":"area_damage","radius_q32":"tech:radius","damage":"level(tech:amount)",
                    "chain":"tech:repeat","include_allies":false,"scale_with_tower":false
                }]}]
            }]
        }"#;
        for invalid in [
            json.replace("lethal_hit", "main_hit"),
            json.replace("lethal_hit", "death_effect"),
            json.replace("tech:radius", "level(tech:radius)"),
            json.replace("tech:radius", "const:logic_delta_q32"),
            json.replace(
                r#""kind":"tech_kind","effect_kind":"demo""#,
                r#""kind":"unit","unit":"demo""#,
            ),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
        let mut compiled = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        let machine = &mut compiled.machines[0];
        let valid = serde_json::json!({"main_skill_effect":true,"extra_skill_effect":false,
            "radius":4_294_967_296_i64,"amount":[1,2],"repeat":false});
        for (key, value) in [
            ("main_skill_effect", serde_json::json!(false)),
            ("extra_skill_effect", serde_json::json!(true)),
            ("amount", serde_json::json!([])),
            ("repeat", serde_json::json!(1)),
        ] {
            let mut effect = valid.clone();
            effect[key] = value;
            assert!(machine.bind_parameters(7, "demo", &effect).is_err());
        }
        machine.bind_parameters(7, "demo", &valid).unwrap();
    }

    #[test]
    fn shared_healing_requires_a_tracked_death_and_valid_target_ranges() {
        let json = r#"{
            "schema_version":1,
            "machines":[{
                "id":"test", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "initial":"off", "states":[{"name":"off"},{"name":"on","hit_history":{
                    "window_q32":4294967296,"main":true,"extra":false
                }}],
                "transitions":[
                    {"on":"fight_start","from":["off"],"to":"on"},
                    {"on":"recent_target_death","from":["on"],"actions":[
                        {"op":"share_target_max_life","radius_m_by_level":"tech:range","minimum":1}
                    ]}
                ]
            }]
        }"#;
        for invalid in [
            json.replace("recent_target_death", "death"),
            json.replace(r#""from":["on"]"#, r#""from":["off"]"#),
            json.replace(r#""initial":"off""#, r#""initial":"on""#),
            json.replace("tech:range", "var:range"),
            json.replace("4294967296", "0"),
            json.replace("true", "false"),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
        let mut set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        for range in [vec![], vec![-1], vec![0, i64::from(i32::MAX) + 1]] {
            let effect = serde_json::json!({"range":range});
            assert!(set.machines[0].bind_parameters(1, "demo", &effect).is_err());
        }
    }

    #[test]
    fn area_healing_requires_late_ticks_and_unit_targets() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id":"pulse", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "phase":"late_healing", "initial_order":"position",
                "initial":"idle", "states":[{"name":"idle"}],
                "transitions":[{
                    "on":"tick", "from":["*"], "actions":[{
                        "op":"heal_area", "radius_q32":1, "flat":1, "max_life_rate_q32":0,
                        "include_air":"tech:air", "include_enemies":false, "units_only":"tech:units"
                    }]
                }]
            }]
        }"#;
        for invalid in [
            json.replace("late_healing", "tick_start"),
            json.replace("tick", "death"),
            json.replace(r#""tech:units""#, "false"),
            json.replace("tech:air", "var:air"),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
        let mut set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        let machine = &mut set.machines[0];
        for effect in [
            serde_json::json!({"air":false,"units":false}),
            serde_json::json!({"air":1,"units":true}),
            serde_json::json!({"units":true}),
        ] {
            assert!(machine.bind_parameters(7, "demo", &effect).is_err());
        }
        machine
            .bind_parameters(7, "demo", &serde_json::json!({"air":false,"units":true}))
            .unwrap();
    }

    #[test]
    fn periodic_clear_validates_clock_and_terrain_parameters() {
        use crate::build_catalog::TerrainKind;
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id":"sweep", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "initial":"idle", "states":[{"name":"idle"}],
                "phase":"after_collisions",
                "transitions":[{
                    "on":"tick", "from":["*"],
                    "guard":{"op":"tick_mod","period":3,"offset":0},
                    "actions":[{"op":"clear_terrain","kinds":"tech:types","radius_m":4}]
                }]
            }]
        }"#;
        for invalid in [
            json.replace("period\":3", "period\":0"),
            json.replace("offset\":0", "offset\":3"),
            json.replace("tech:types", "types"),
            json.replace(
                r#""kind":"tech_kind","effect_kind""#,
                r#""kind":"unit","unit""#,
            ),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
        let mut set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        let machine = &mut set.machines[0];
        for invalid in [
            serde_json::json!({}),
            serde_json::json!({"types":[]}),
            serde_json::json!({"types":[0,"oil"]}),
            serde_json::json!({"types":[0,4]}),
        ] {
            assert!(
                machine
                    .bind_parameters(1, "demo", &invalid)
                    .unwrap_err()
                    .contains("demo.types")
            );
        }
        machine
            .bind_parameters(1, "demo", &serde_json::json!({"types":[0,3,2,5,1]}))
            .unwrap();
        assert_eq!(
            machine.tech_terrain_kinds[&1][0],
            [
                TerrainKind::Fire,
                TerrainKind::Acid,
                TerrainKind::Fog,
                TerrainKind::FogSand,
                TerrainKind::Oil
            ]
        );
    }

    #[test]
    fn target_queries_require_known_selectors_metrics_and_thresholds() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id":"range", "bind":{"kind":"unit","unit":"probe"},
                "initial":"idle", "states":[{"name":"idle"}],
                "phase":"after_hit_expiry", "initial_order":"team_position",
                "transitions":[{
                    "on":"tick", "from":["*"], "guard":{
                        "op":"distance_cmp", "target":"nearest", "metric":"edge2d",
                        "cmp":"le", "rhs":"main_range_q32"
                    }
                }]
            }]
        }"#;
        let set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        assert!(set.machines[0].requires_single_searcher);
        for invalid in [
            json.replace("nearest", "unknown"),
            json.replace("edge2d", "unknown"),
            json.replace("team_position", "unknown"),
            json.replace("main_range_q32", "level(tech:range)"),
            json.replace("main_range_q32", "var:missing"),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
    }

    #[test]
    fn terrain_requires_a_typed_technology_source() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id":"patch", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "initial":"idle", "states":[{"name":"idle"}],
                "transitions":[{
                    "on":"before_death_explosions", "from":["*"], "actions":[{
                        "op":"create_terrain", "position":"owner", "source":"tech:patch"
                    }]
                }]
            }]
        }"#;
        for invalid in [
            json.replace("before_death_explosions", "tick"),
            json.replace("tech:patch", "skill:terrain"),
            json.replace("tech:patch", "tech:range_item"),
            json.replace("owner", "target"),
            json.replace("tech:patch", "patch"),
            json.replace("tech:patch", "tech:patch."),
            json.replace(
                r#""kind":"tech_kind","effect_kind""#,
                r#""kind":"unit","unit""#,
            ),
        ] {
            assert!(BehaviorSet::from_json(&invalid).is_err());
        }
        let mut set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        for effect in [serde_json::json!({}), serde_json::json!({"patch":42})] {
            let err = set.machines[0]
                .bind_parameters(7, "demo", &effect)
                .unwrap_err();
            assert!(err.contains("demo.patch"), "{err}");
        }
    }

    #[test]
    fn timed_fog_rejects_missing_fields_and_unknown_exit_codes() {
        let effect = serde_json::json!({"range_item_move_type":1,"range_item_time":3,"range_item_range":1,"range_item_life_time":1});
        TerrainBlock::bind(&effect, "range_item").unwrap();
        for (key, value) in [
            ("range_item_move_type", 2),
            ("range_item_time", 1),
            ("range_item_range", -1),
            ("range_item_life_time", -1),
        ] {
            let mut invalid = effect.clone();
            invalid[key] = value.into();
            assert!(TerrainBlock::bind(&invalid, "range_item").is_err());
            invalid.as_object_mut().unwrap().remove(key);
            assert!(TerrainBlock::bind(&invalid, "range_item").is_err());
        }
    }

    #[test]
    fn main_hit_binds_level_tables_and_rejects_incompatible_effects() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id":"hit", "bind":{"kind":"tech_kind","effect_kind":"demo"},
                "initial":"idle", "states":[{"name":"idle"}],
                "transitions":[{
                    "on":"main_hit", "from":["*"], "actions":[{
                        "op":"create_shield", "radius_q32":"tech:radius",
                        "energy":"level(tech:stats.energy)"
                    }]
                }]
            }]
        }"#;
        let mut set = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        let machine = &mut set.machines[0];
        let mut effect = serde_json::json!({"radius":1,"stats":{"energy":[5,10]}});
        machine.bind_parameters(7, "demo", &effect).unwrap();
        assert_eq!(machine.tech_levels[&7][0], [5, 10]);
        effect["extra_skill_effect"] = Value::Bool(true);
        assert!(
            machine
                .bind_parameters(7, "demo", &effect)
                .unwrap_err()
                .contains("extra-skill")
        );
        effect["extra_skill_effect"] = Value::Bool(false);
        for bad in [
            serde_json::json!([]),
            serde_json::json!([1, false]),
            Value::from(5),
            Value::Null,
        ] {
            effect["stats"]["energy"] = bad;
            assert!(
                machine
                    .bind_parameters(7, "demo", &effect)
                    .unwrap_err()
                    .contains("level(tech:stats.energy)")
            );
        }
    }

    #[test]
    fn exit_timing_action_requires_the_start_of_a_movement_exit() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "timing", "bind": {"kind":"tech_kind","effect_kind":"demo"},
                "initial": "idle", "states": [{"name":"idle"}],
                "transitions": [{
                    "on":"move_exit_started", "from":["*"],
                    "actions":[{"op":"reduce_move_exit_time","rate_q32":"tech:rate"}]
                }]
            }]
        }"#;
        let compiled = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        assert_eq!(compiled.machines[0].tech_param_paths, ["rate"]);
        let late = json.replace("move_exit_started", "move_exit_finished");
        assert!(
            BehaviorSet::from_json(&late)
                .unwrap_err()
                .contains("requires move_exit_started")
        );
    }

    #[test]
    fn life_ratio_expression_requires_a_resolvable_threshold() {
        let json = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "probe", "bind": {"kind":"tech_kind","effect_kind":"demo"},
                "initial": "idle", "states": [{"name":"idle"}],
                "transitions": [{
                    "on":"life_changed", "from":["idle"],
                    "guard":{"op":"fpoint_life_ratio_le","ratio_q32":"tech:threshold"},
                    "actions":[{"op":"conceal","visibility":"disappear"}]
                }]
            }]
        }"#;
        let compiled = BehaviorSet::from_json(json).unwrap().compile().unwrap();
        assert_eq!(compiled.machines[0].tech_param_paths, ["threshold"]);
        let bad = json.replace("tech:threshold", "var:missing");
        assert!(
            BehaviorSet::from_json(&bad)
                .unwrap_err()
                .contains("unknown var")
        );
    }

    #[test]
    fn compiles_neutral_tech_kind_and_rejects_bad_references() {
        let json = r#"{
            "schema_version": 1,
            "machines": [
                {
                    "id": "demo_shield_fsm",
                    "bind": { "kind": "tech_kind", "effect_kind": "demoShieldData" },
                    "vars": { "charges": 0 },
                    "initial": "idle",
                    "states": [
                        { "name": "idle" },
                        {
                            "name": "active",
                            "overlays": [
                                { "channel": "unit", "stat": "amplify_damage", "mode": "rate", "value": "tech:damage_rate" }
                            ]
                        }
                    ],
                    "transitions": [
                        {
                            "on": "fight_start",
                            "from": ["idle"],
                            "guard": { "op": "not_travelling" },
                            "to": "active",
                            "actions": [
                                { "op": "set_var", "var": "charges", "value": "tech:hit_count" }
                            ]
                        },
                        {
                            "on": "damaged",
                            "from": ["active"],
                            "guard": { "op": "damage_gt_zero" },
                            "actions": [
                                { "op": "sub_var", "var": "charges", "value": 1 }
                            ]
                        },
                        {
                            "on": "damaged",
                            "from": ["active"],
                            "guard": { "op": "var_cmp", "var": "charges", "cmp": "le", "rhs": 0 },
                            "to": "idle"
                        }
                    ]
                }
            ]
        }"#;
        let set = BehaviorSet::from_json(json).expect("valid behaviors_v1");
        let compiled = set.compile().expect("compiles cleanly");
        assert!(compiled.claims_effect_kind("demoShieldData"));
        assert_eq!(
            compiled.machines[0].tech_param_paths,
            vec!["damage_rate", "hit_count"]
        );

        let bad_var = json.replace("\"var\": \"charges\"", "\"var\": \"missing\"");
        assert!(BehaviorSet::from_json(&bad_var).is_err());

        let bad_state = json.replace("\"to\": \"idle\"", "\"to\": \"nowhere\"");
        assert!(BehaviorSet::from_json(&bad_state).is_err());

        let bad_unit_tech_param = json.replace(
            r#""bind": { "kind": "tech_kind", "effect_kind": "demoShieldData" }"#,
            r#""bind": { "kind": "unit", "unit": "brawler" }"#,
        );
        assert!(BehaviorSet::from_json(&bad_unit_tech_param).is_err());
    }

    #[test]
    fn slot_control_primitives_validate_bindings_and_events() {
        let valid = r#"{
            "schema_version": 1,
            "machines": [
                {
                    "id": "threshold_slot",
                    "bind": { "kind": "slot", "unit": "guardian", "slot": "overload_fist" },
                    "vars": { "used": 0 },
                    "initial": "ready",
                    "states": [{ "name": "ready" }],
                    "transitions": [
                        {
                            "on": "slot_start_check",
                            "from": ["ready"],
                            "guard": {
                                "op": "all",
                                "guards": [
                                    { "op": "can_preempt" },
                                    { "op": "main_at_rest" },
                                    { "op": "slot_target_in_range" },
                                    { "op": "var_cmp", "var": "used", "cmp": "eq", "rhs": 0 },
                                    { "op": "trunc_life_ratio_le", "ratio_q32": 3650722201 }
                                ]
                            },
                            "actions": [{ "op": "authorize_slot_start" }]
                        },
                        {
                            "on": "slot_blow_committed",
                            "from": ["ready"],
                            "actions": [{ "op": "add_var", "var": "used", "value": 1 }]
                        },
                        {
                            "on": "slot_leave_idle",
                            "from": ["ready"],
                            "actions": [{ "op": "try_preempt", "kind": "transient" }]
                        },
                        {
                            "on": "slot_enter_idle",
                            "from": ["ready"],
                            "actions": [{ "op": "release_preemption" }]
                        }
                    ]
                }
            ]
        }"#;
        assert!(BehaviorSet::from_json(valid).is_ok());

        // `authorize_slot_start` outside `slot_start_check` is rejected.
        let bad_auth = valid.replace(
            r#""actions": [{ "op": "release_preemption" }]"#,
            r#""actions": [{ "op": "authorize_slot_start" }]"#,
        );
        assert!(BehaviorSet::from_json(&bad_auth).is_err());

        // Invalid slot target identifier is rejected.
        let bad_slot = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "bad_slot",
                "bind": { "kind": "slot", "slot": "blade" },
                "initial": "idle",
                "states": [{ "name": "idle" }],
                "transitions": [{
                    "on": "preemptive_check",
                    "from": ["idle"],
                    "actions": [{ "op": "lock_slot", "slot": "Bad-Slot!" }]
                }]
            }]
        }"#;
        assert!(BehaviorSet::from_json(bad_slot).is_err());

        // `apply_self_buff` outside `preemptive_check`/`slot_cycle_completed` is rejected.
        let bad_buff = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "bad_buff",
                "bind": { "kind": "slot", "slot": "charge" },
                "initial": "idle",
                "states": [{ "name": "idle" }],
                "transitions": [{
                    "on": "fight_start",
                    "from": ["idle"],
                    "actions": [{
                        "op": "apply_self_buff",
                        "buff": { "id": 6020, "duration_q32": 4294967296 }
                    }]
                }]
            }]
        }"#;
        assert!(BehaviorSet::from_json(bad_buff).is_err());
    }

    #[test]
    fn slot_guard_primitives_validate_bindings_and_events() {
        // `has_slot` and `event_slot_is` validate event scope and bound target rules.
        let slot_guards = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "slot_guards",
                "bind": { "kind": "tech_kind", "effect_kind": "demo" },
                "vars": { "shots": 0 },
                "initial": "init",
                "states": [{ "name": "init" }, { "name": "ready" }],
                "transitions": [
                    {
                        "on": "fight_start",
                        "from": ["init"],
                        "guard": { "op": "has_slot", "slot": "dual_wield" },
                        "to": "ready",
                        "actions": [{ "op": "set_var", "var": "shots", "value": 26 }]
                    },
                    {
                        "on": "attack_performed",
                        "from": ["ready"],
                        "guard": {
                            "op": "any",
                            "guards": [
                                { "op": "event_slot_is", "slot": "main" },
                                { "op": "event_slot_is", "slot": "dual_wield" }
                            ]
                        },
                        "actions": [{ "op": "sub_var", "var": "shots", "value": 1 }]
                    },
                    {
                        "on": "slot_cycle_completed",
                        "from": ["ready"],
                        "guard": { "op": "event_slot_is", "slot": "bound" },
                        "actions": [{ "op": "lock_slot", "slot": "bound" }]
                    }
                ]
            }]
        }"#;
        assert!(BehaviorSet::from_json(slot_guards).is_ok());

        // `event_slot_is` on non-slot event (`preemptive_check`) is rejected.
        let bad_event_slot = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "bad_event_slot",
                "bind": { "kind": "unit", "unit": "centurion" },
                "initial": "idle",
                "states": [{ "name": "idle" }],
                "transitions": [{
                    "on": "preemptive_check",
                    "from": ["idle"],
                    "guard": { "op": "event_slot_is", "slot": "main" }
                }]
            }]
        }"#;
        assert!(BehaviorSet::from_json(bad_event_slot).is_err());

        // `has_slot` with `"bound"` on unit-only binding is rejected.
        let bad_bound_has_slot = r#"{
            "schema_version": 1,
            "machines": [{
                "id": "bad_bound_has_slot",
                "bind": { "kind": "unit", "unit": "centurion" },
                "initial": "idle",
                "states": [{ "name": "idle" }],
                "transitions": [{
                    "on": "fight_start",
                    "from": ["idle"],
                    "guard": { "op": "has_slot", "slot": "bound" }
                }]
            }]
        }"#;
        assert!(BehaviorSet::from_json(bad_bound_has_slot).is_err());
    }
}
