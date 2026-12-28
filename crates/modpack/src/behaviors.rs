//! Clean-room L3 declarative combat behavior state machines and compile-time
//! typed templates (`docs/spec/modpack/fsm.md`).
//!
//! Behavior templates live under `rules/behaviors/<template>.json` and declare
//! strongly typed parameters (`meters`, `seconds`, `rate`, `integer`, `boolean`).
//! Call sites reference a template via `{"type": "behavior", "template": ..., "params": ...}`
//! or embed an inline machine via `{"type": "behavior", "initial": ..., "states": ..., ...}`.
//!
//! Both forms validate and compile **at pack compile time** into the identical
//! [`CompiledBehavior`] IR so `crates/simulation` never looks up templates at
//! runtime and never interprets scripts or string reflection paths.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    pack_rules::{
        BuffDuration, BuffSpec, Effect, PackRules, ScalarOrByLevel, TerrainKind,
        decimal_to_q32_trunc,
    },
    skills::is_valid_skill_slug,
};

/// Maximum nesting depth allowed for compound guards (`all` / `any` / `not`).
pub const MAX_GUARD_DEPTH: usize = 16;

// ============================================================================
// Typed Parameters & Template Slots
// ============================================================================

/// Strongly typed parameter dimension declared in a behavior template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorParamType {
    Meters,
    Seconds,
    Rate,
    Integer,
    IntegerCurve,
    Boolean,
}

impl BehaviorParamType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Meters => "meters",
            Self::Seconds => "seconds",
            Self::Rate => "rate",
            Self::Integer => "integer",
            Self::IntegerCurve => "integer_curve",
            Self::Boolean => "boolean",
        }
    }
}

/// Typed concrete argument value passed to a behavior template at a call site.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BehaviorParamValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    IntList(Vec<i64>),
}

impl BehaviorParamValue {
    fn validate_for_type(
        &self,
        who: &str,
        name: &str,
        expected: BehaviorParamType,
    ) -> Result<(), String> {
        match (expected, self) {
            (BehaviorParamType::Boolean, Self::Bool(_))
            | (BehaviorParamType::Integer | BehaviorParamType::IntegerCurve, Self::Int(_)) => {
                Ok(())
            }
            (BehaviorParamType::IntegerCurve, Self::IntList(list)) => {
                if list.is_empty() {
                    return Err(format!(
                        "{who}.params.{name}: integer_curve parameter must not be empty"
                    ));
                }
                Ok(())
            }
            (
                BehaviorParamType::Meters | BehaviorParamType::Seconds | BehaviorParamType::Rate,
                Self::Int(v),
            ) => {
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "decimal_to_q32_trunc rejects out-of-Q32-range magnitudes"
                )]
                let as_f64 = *v as f64;
                decimal_to_q32_trunc(as_f64)
                    .map(|_| ())
                    .map_err(|e| format!("{who}.params.{name}: {e}"))
            }
            (
                BehaviorParamType::Meters | BehaviorParamType::Seconds | BehaviorParamType::Rate,
                Self::Float(v),
            ) => decimal_to_q32_trunc(*v)
                .map(|_| ())
                .map_err(|e| format!("{who}.params.{name}: {e}")),
            (expected, actual) => Err(format!(
                "{who}.params.{name}: expected {} parameter, got {}",
                expected.as_str(),
                actual.kind_name()
            )),
        }
    }

    fn as_f64(&self, who: &str, name: &str, expected: BehaviorParamType) -> Result<f64, String> {
        self.validate_for_type(who, name, expected)?;
        match *self {
            Self::Float(v) => Ok(v),
            #[allow(
                clippy::cast_precision_loss,
                reason = "validated within Q32.32 range by validate_for_type"
            )]
            Self::Int(v) => Ok(v as f64),
            Self::Bool(_) | Self::IntList(_) => unreachable!("validated above"),
        }
    }

    fn as_i64(&self, who: &str, name: &str) -> Result<i64, String> {
        self.validate_for_type(who, name, BehaviorParamType::Integer)?;
        match *self {
            Self::Int(v) => Ok(v),
            Self::Float(_) | Self::Bool(_) | Self::IntList(_) => unreachable!("validated above"),
        }
    }

    fn as_int_curve(&self, who: &str, name: &str) -> Result<ScalarOrByLevel<i64>, String> {
        self.validate_for_type(who, name, BehaviorParamType::IntegerCurve)?;
        match self {
            Self::Int(v) => Ok(ScalarOrByLevel::Scalar(*v)),
            Self::IntList(vs) => Ok(ScalarOrByLevel::ByLevel(vs.clone())),
            Self::Float(_) | Self::Bool(_) => unreachable!("validated above"),
        }
    }

    fn as_bool(&self, who: &str, name: &str) -> Result<bool, String> {
        self.validate_for_type(who, name, BehaviorParamType::Boolean)?;
        match *self {
            Self::Bool(v) => Ok(v),
            Self::Int(_) | Self::Float(_) | Self::IntList(_) => unreachable!("validated above"),
        }
    }

    const fn kind_name(&self) -> &'static str {
        match self {
            Self::Bool(_) => "boolean",
            Self::Int(_) => "integer",
            Self::Float(_) => "number",
            Self::IntList(_) => "integer_curve",
        }
    }
}

/// Named parameter reference (`{"param": "<name>"}`) inside a template slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamRef {
    pub param: String,
}

/// Typed scalar slot inside a template: either a parameter reference or a literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamSlot<T> {
    Param(ParamRef),
    Literal(T),
}

// ============================================================================
// Core Enums (EMP Policy, Hooks, Comparisons, Transition Sources)
// ============================================================================

/// First-class EMP technology-disable policy for a combat behavior machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorEmpPolicy {
    /// Pause evaluation and temporarily retract active state overlays while
    /// EMP-disabled; restore the current state's overlays when EMP ends.
    #[default]
    Suspend,
    /// Retract overlays and reset to `initial` (`counter = 0`, `timer_q32 = 0`),
    /// pause while EMP-disabled, and re-apply `initial` overlays when EMP ends.
    Reset,
    /// Stay active while EMP-disabled so guards/transitions can inspect
    /// `emp_disabled` or react to `on_emp_disabled` / `on_emp_enabled`.
    Explicit,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_emp_policy(v: &BehaviorEmpPolicy) -> bool {
    *v == BehaviorEmpPolicy::Suspend
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_false(v: &bool) -> bool {
    !*v
}

const fn default_true() -> bool {
    true
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_true(v: &bool) -> bool {
    *v
}

/// Fixed timer slot owned by each runtime behavior instance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorTimerSlot {
    #[default]
    Primary,
    Delay,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_timer_slot(v: &BehaviorTimerSlot) -> bool {
    *v == BehaviorTimerSlot::Primary
}

/// Reversible unit visibility override applied by a behavior state overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorVisibility {
    Normal,
    Stealth,
}

/// Unit death reason recorded when a `collapse_team_if_last_anchor` action fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorCollapseReason {
    DominionCore,
}

/// Deterministic lifecycle hook points where behavior transitions evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorHook {
    /// Stage 3: start of tick before unit updates and parallel prepared search.
    OnPreStep,
    /// Stage 4: immediately after unit motion update and before RVO integration.
    OnPostMove,
    /// Fired immediately when an underground unit finishes surfacing alive.
    OnEmergeFinish,
    /// Fired immediately on the victim unit when a hit removes actual HP (> 0).
    OnDamaged,
    /// Fired on the attacking unit when a primary main-skill hit completes.
    OnPrimaryHit,
    /// Fired during damage resolution for killed targets in strike order.
    OnLethalHit,
    /// Stage 8a: post-projectile / post-interception phase before self-repair.
    OnBeforeRepair,
    /// Stage 8b: post-arrival unit recovery phase ordered by `(team, position)`.
    OnPostDeploymentTick,
    /// Fired immediately inside fatal damage resolution for every living attacker
    /// that hit the killed unit (before subsequent targets in the same splash).
    OnHitTargetKilled,
    /// Stage 6: per-unit death cleanup (retraction follows transition).
    OnDeath,
    /// Stage 6: fired after a unit dies for every living attacker with matching hit history.
    OnHitTargetDied,
    /// Fired immediately when a unit changes teams via conversion.
    OnTeamChanged,
    /// Stage 10a: post-death / post-collision tick hook (e.g. terrain clearing).
    OnPostCollisionTick,
    /// Stage 10b: post-death / post-collision late healing phase ordered by position.
    OnLateHealingTick,
    /// Stage 10: fight-end teardown (retraction follows transition).
    OnFightEnding,
    /// Fired immediately when EMP disables a unit's technologies (`Explicit` policy).
    OnEmpDisabled,
    /// Fired immediately when EMP stops disabling a unit's technologies (`Explicit` policy).
    OnEmpEnabled,
}

/// Exact Q32.32 fixed-point comparison operator (`fpoint_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Lt,
    Le,
    Eq,
    Ne,
    Ge,
    Gt,
}

/// Transition source-state selector: `"*"` wildcard, single state slug, or list of slugs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TransitionFrom {
    Single(String),
    Many(Vec<String>),
}

// ============================================================================
// Template Schema (rules/behaviors/<template>.json)
// ============================================================================

/// Guard predicate inside a behavior template (supports `ParamSlot<f64>`).
///
/// Unit-like variants use empty struct syntax (`{}`) so `#[serde(deny_unknown_fields)]`
/// strictly rejects unexpected fields under internal tagging (`#[serde(tag = "kind")]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorGuardTemplateSpec {
    Always {},
    All {
        guards: Vec<Self>,
    },
    Any {
        guards: Vec<Self>,
    },
    Not {
        guard: Box<Self>,
    },
    HasLockTarget {},
    LockTargetEdgeDistance {
        op: CompareOp,
        value: ParamSlot<f64>,
    },
    Counter {
        op: CompareOp,
        value: ParamSlot<i64>,
    },
    Cycles {
        op: CompareOp,
        value: ParamSlot<i64>,
    },
    EmpDisabled {},
    BoolParam {
        value: ParamSlot<bool>,
    },
    LifeBelowMax {},
    LifeRatio {
        op: CompareOp,
        value: ParamSlot<f64>,
    },
    Underground {},
    OddTick {},
    Timer {
        #[serde(default, skip_serializing_if = "is_default_timer_slot")]
        slot: BehaviorTimerSlot,
        op: CompareOp,
        value: ParamSlot<f64>,
        #[serde(default, skip_serializing_if = "is_false")]
        exact: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        after_step: bool,
    },
    HitContext {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        main_skill: Option<ParamSlot<bool>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_skill: Option<ParamSlot<bool>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_secondary: Option<ParamSlot<bool>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_window: Option<ParamSlot<f64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_distance: Option<ParamSlot<f64>>,
    },
}

/// Deterministic side-effect action executed on state entry or transition inside a template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorActionTemplateSpec {
    SetCounter {
        value: ParamSlot<i64>,
    },
    AddCounter {
        by: ParamSlot<i64>,
    },
    SetCounterLinear {
        base: ParamSlot<i64>,
        step: ParamSlot<i64>,
    },
    AddCycles {
        by: ParamSlot<i64>,
    },
    SpawnTemporaryShield {
        radius: ParamSlot<f64>,
        energy: ParamSlot<ScalarOrByLevel<i64>>,
    },
    SetTimer {
        #[serde(default, skip_serializing_if = "is_default_timer_slot")]
        slot: BehaviorTimerSlot,
        value: ParamSlot<f64>,
    },
    AdvanceTimer {
        #[serde(default, skip_serializing_if = "is_default_timer_slot")]
        slot: BehaviorTimerSlot,
    },
    HealSelf {
        life_rate: ParamSlot<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flat: Option<ParamSlot<i64>>,
    },
    HealArea {
        range: ParamSlot<f64>,
        flat_heal: ParamSlot<ScalarOrByLevel<i64>>,
        max_life_rate: ParamSlot<f64>,
        units_only: ParamSlot<bool>,
        include_air: ParamSlot<bool>,
        include_enemies: ParamSlot<bool>,
    },
    RecycleWreckageHeal {},
    DetonateTarget {
        damage_base: ParamSlot<i64>,
        range: ParamSlot<f64>,
        include_allies: ParamSlot<bool>,
        scale_with_modifiers: ParamSlot<bool>,
    },
    CollapseTeamIfLastAnchor {
        reason: BehaviorCollapseReason,
    },
    SpawnTerrain {
        terrain: TerrainKind,
        radius: ParamSlot<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        life_time: Option<ParamSlot<f64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rounds: Option<ParamSlot<i64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_damage_reduction: Option<ParamSlot<f64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<Box<BuffSpec>>,
    },
    ClearTerrain {
        radius: ParamSlot<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        add_collision_radius: Option<ParamSlot<bool>>,
        kinds: Vec<TerrainKind>,
    },
}

/// Reversible stat overlay inside a behavior template.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorStatOverlayTemplateSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_life_rate: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armor_add: Option<ParamSlot<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amplify_damage_rate: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_rate: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_attack_range_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_speed_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_count_add: Option<ParamSlot<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_release_interval_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_scatter_radius_add: Option<ParamSlot<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_life_rate: Option<ParamSlot<f64>>,
}

/// Reversible state overlay inside a behavior template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorOverlayTemplateSpec {
    RvoTeamRadius {
        radius: ParamSlot<f64>,
    },
    StatModifiers(Box<BehaviorStatOverlayTemplateSpec>),
    Visibility {
        visibility: BehaviorVisibility,
    },
    ScaledStatModifiers {
        damage_rate_per_counter: ParamSlot<f64>,
    },
    TeamAnchor {},
}

/// Single state inside a behavior template.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorStateTemplateSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<BehaviorOverlayTemplateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_enter: Vec<BehaviorActionTemplateSpec>,
}

/// Transition declaration inside a behavior template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTransitionTemplateSpec {
    pub from: TransitionFrom,
    pub on: BehaviorHook,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<BehaviorGuardTemplateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<BehaviorActionTemplateSpec>,
    pub to: String,
}

/// Compile-time typed behavior template loaded from `rules/behaviors/<slug>.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTemplateSpec {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, BehaviorParamType>,
    pub initial: String,
    #[serde(default, skip_serializing_if = "is_default_emp_policy")]
    pub emp_policy: BehaviorEmpPolicy,
    pub states: BTreeMap<String, BehaviorStateTemplateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<BehaviorTransitionTemplateSpec>,
}

// ============================================================================
// Concrete Machine & Effect::Behavior Schema
// ============================================================================

/// Concrete guard predicate inside an inline or expanded behavior machine.
///
/// Unit-like variants use empty struct syntax (`{}`) so `#[serde(deny_unknown_fields)]`
/// strictly rejects unexpected fields under internal tagging (`#[serde(tag = "kind")]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorGuardSpec {
    Always {},
    All {
        guards: Vec<Self>,
    },
    Any {
        guards: Vec<Self>,
    },
    Not {
        guard: Box<Self>,
    },
    HasLockTarget {},
    LockTargetEdgeDistance {
        op: CompareOp,
        value: f64,
    },
    Counter {
        op: CompareOp,
        value: i64,
    },
    Cycles {
        op: CompareOp,
        value: i64,
    },
    EmpDisabled {},
    BoolLiteral {
        value: bool,
    },
    LifeBelowMax {},
    LifeRatio {
        op: CompareOp,
        value: f64,
    },
    Underground {},
    OddTick {},
    Timer {
        #[serde(default, skip_serializing_if = "is_default_timer_slot")]
        slot: BehaviorTimerSlot,
        op: CompareOp,
        value: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        exact: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        after_step: bool,
    },
    HitContext {
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        main_skill: bool,
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        extra_skill: bool,
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        allow_secondary: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_window: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_distance: Option<f64>,
    },
}

/// Concrete deterministic action executed on state entry or transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorActionSpec {
    SetCounter {
        value: i64,
    },
    AddCounter {
        by: i64,
    },
    SetCounterLinear {
        base: i64,
        step: i64,
    },
    AddCycles {
        by: i64,
    },
    SpawnTemporaryShield {
        radius: f64,
        energy: ScalarOrByLevel<i64>,
    },
    SetTimer {
        #[serde(default, skip_serializing_if = "is_default_timer_slot")]
        slot: BehaviorTimerSlot,
        value: f64,
    },
    AdvanceTimer {
        #[serde(default, skip_serializing_if = "is_default_timer_slot")]
        slot: BehaviorTimerSlot,
    },
    HealSelf {
        life_rate: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flat: Option<i64>,
    },
    HealArea {
        range: f64,
        flat_heal: ScalarOrByLevel<i64>,
        max_life_rate: f64,
        units_only: bool,
        include_air: bool,
        include_enemies: bool,
    },
    RecycleWreckageHeal {},
    DetonateTarget {
        damage_base: i64,
        range: f64,
        include_allies: bool,
        scale_with_modifiers: bool,
    },
    CollapseTeamIfLastAnchor {
        reason: BehaviorCollapseReason,
    },
    SpawnTerrain {
        terrain: TerrainKind,
        radius: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        life_time: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rounds: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_damage_reduction: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<Box<BuffSpec>>,
    },
    ClearTerrain {
        radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        add_collision_radius: bool,
        kinds: Vec<TerrainKind>,
    },
}

/// Concrete reversible stat overlay inside an inline or expanded state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorStatOverlaySpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_life_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armor_add: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amplify_damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_attack_range_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_speed_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_count_add: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_release_interval_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_scatter_radius_add: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_life_rate: Option<f64>,
}

/// Concrete reversible state overlay inside an inline or expanded state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorOverlaySpec {
    RvoTeamRadius { radius: f64 },
    StatModifiers(Box<BehaviorStatOverlaySpec>),
    Visibility { visibility: BehaviorVisibility },
    ScaledStatModifiers { damage_rate_per_counter: f64 },
    TeamAnchor {},
}

/// Concrete state definition inside an inline or expanded machine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorStateSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<BehaviorOverlaySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_enter: Vec<BehaviorActionSpec>,
}

/// Concrete transition definition inside an inline or expanded machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTransitionSpec {
    pub from: TransitionFrom,
    pub on: BehaviorHook,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<BehaviorGuardSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<BehaviorActionSpec>,
    pub to: String,
}

/// Template invocation (`{"type": "behavior", "template": "<slug>", "params": {...}}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTemplateRef {
    pub template: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, BehaviorParamValue>,
}

/// Inline state machine (`{"type": "behavior", "initial": ..., "states": ..., ...}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorMachineSpec {
    pub initial: String,
    #[serde(default, skip_serializing_if = "is_default_emp_policy")]
    pub emp_policy: BehaviorEmpPolicy,
    pub states: BTreeMap<String, BehaviorStateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<BehaviorTransitionSpec>,
}

/// Declarative combat behavior effect (`type: "behavior"`), supporting either
/// a compile-time template invocation or an inline machine definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BehaviorEffect {
    Template(BehaviorTemplateRef),
    Inline(BehaviorMachineSpec),
}

// ============================================================================
// Compiled Behavior IR (consumed directly by crates/simulation)
// ============================================================================

/// Compiled Q32.32 / integer guard expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledGuard {
    Always,
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    HasLockTarget,
    LockTargetEdgeDistance {
        op: CompareOp,
        value_q32: i64,
    },
    Counter {
        op: CompareOp,
        value: i32,
    },
    Cycles {
        op: CompareOp,
        value: i32,
    },
    EmpDisabled,
    LifeBelowMax,
    LifeRatio {
        op: CompareOp,
        value_q32: i64,
    },
    Underground,
    OddTick,
    Timer {
        slot: BehaviorTimerSlot,
        op: CompareOp,
        value_q32: i64,
        exact: bool,
        after_step: bool,
    },
    HitContext {
        main_skill: bool,
        extra_skill: bool,
        allow_secondary: bool,
        max_window_q32: Option<i64>,
        max_distance_q32: Option<i64>,
    },
}

/// Compiled deterministic action executed on state entry or transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledBehaviorAction {
    SetCounter {
        value: i32,
    },
    AddCounter {
        by: i32,
    },
    SetCounterLinear {
        base: i32,
        step: i32,
    },
    AddCycles {
        by: i32,
    },
    SpawnTemporaryShield {
        radius_q32: i64,
        energy: ScalarOrByLevel<i64>,
    },
    SetTimer {
        slot: BehaviorTimerSlot,
        value_q32: i64,
    },
    AdvanceTimer {
        slot: BehaviorTimerSlot,
    },
    HealSelf {
        life_rate_q32: i64,
        flat: i64,
    },
    HealArea {
        range_q32: i64,
        flat_heal: ScalarOrByLevel<i64>,
        max_life_rate_q32: i64,
        units_only: bool,
        include_air: bool,
        include_enemies: bool,
    },
    RecycleWreckageHeal,
    DetonateTarget {
        damage_base: i64,
        range_q32: i64,
        include_allies: bool,
        scale_with_modifiers: bool,
    },
    CollapseTeamIfLastAnchor {
        reason: BehaviorCollapseReason,
    },
    SpawnTerrain {
        kind: TerrainKind,
        radius_q32: i64,
        life_time_q32: Option<i64>,
        rounds: Option<u32>,
        remote_damage_reduction_q32: i64,
        buff: Option<Box<CompiledBehaviorBuff>>,
    },
    ClearTerrain {
        radius_q32: i64,
        add_collision_radius: bool,
        kinds: Vec<TerrainKind>,
    },
}

/// Pre-quantized buff descriptor attached to a compiled `SpawnTerrain` behavior action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors orthogonal catalog buff flags"
)]
pub struct CompiledBehaviorBuff {
    pub slug: String,
    pub permanent: bool,
    pub duration_q32: i64,
    pub step_time_q32: i64,
    pub debuff: bool,
    pub invincible: bool,
    pub disable_technology: bool,
    pub disable_recover: bool,
    pub clear_on_emp: bool,
    pub exclude_units: Vec<String>,
    pub damage_rate_q32: i64,
    pub amplify_damage_rate_q32: i64,
    pub max_life_rate_q32: i64,
    pub life_change_rate_q32: i64,
    pub move_speed_rate_q32: i64,
    pub move_speed_value_q32: i64,
    pub attack_range_value_q32: i64,
    pub attack_range_rate_q32: i64,
    pub extra_attack_range_rate_q32: i64,
}

impl CompiledBehaviorBuff {
    fn compile(who: &str, buff: &BuffSpec) -> Result<Self, String> {
        buff.validate(who)?;
        if buff.stacking.is_some()
            || buff.on_death_summon.is_some()
            || buff.current_life_rate != 0.0
        {
            return Err(format!(
                "{who}: behavior terrain buff {:?} does not support stacking, on_death_summon, or current_life_rate",
                buff.slug
            ));
        }
        let (permanent, duration_q32) = match buff.duration {
            BuffDuration::Permanent => (true, 0),
            BuffDuration::Seconds(secs) => (false, decimal_to_q32_trunc(secs)?),
        };
        Ok(Self {
            slug: buff.slug.clone(),
            permanent,
            duration_q32,
            step_time_q32: decimal_to_q32_trunc(buff.step_time)?,
            debuff: buff.debuff,
            invincible: buff.invincible,
            disable_technology: buff.disable_technology,
            disable_recover: buff.disable_recover,
            clear_on_emp: buff.clear_on_emp,
            exclude_units: buff.exclude_units.clone(),
            damage_rate_q32: decimal_to_q32_trunc(buff.damage_rate)?,
            amplify_damage_rate_q32: decimal_to_q32_trunc(buff.amplify_damage_rate)?,
            max_life_rate_q32: decimal_to_q32_trunc(buff.max_life_rate)?,
            life_change_rate_q32: decimal_to_q32_trunc(buff.life_change_rate)?,
            move_speed_rate_q32: decimal_to_q32_trunc(buff.move_speed_rate)?,
            move_speed_value_q32: decimal_to_q32_trunc(buff.move_speed_value)?,
            attack_range_value_q32: decimal_to_q32_trunc(buff.attack_range_value)?,
            attack_range_rate_q32: decimal_to_q32_trunc(buff.attack_range_rate)?,
            extra_attack_range_rate_q32: decimal_to_q32_trunc(buff.extra_attack_range_rate)?,
        })
    }
}

/// Compiled reversible stat overlay with all decimal fields quantized to Q32.32.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompiledBehaviorStatOverlay {
    pub max_life_rate_q32: Option<i64>,
    pub armor_add: Option<i64>,
    pub amplify_damage_rate_q32: Option<i64>,
    pub move_speed_add_q32: Option<i64>,
    pub move_speed_rate_q32: Option<i64>,
    pub damage_rate_q32: Option<i64>,
    pub attack_range_add_q32: Option<i64>,
    pub attack_range_rate_q32: Option<i64>,
    pub attack_interval_add_q32: Option<i64>,
    pub attack_interval_rate_q32: Option<i64>,
    pub splash_range_add_q32: Option<i64>,
    pub min_attack_range_add_q32: Option<i64>,
    pub projectile_speed_add_q32: Option<i64>,
    pub projectile_count_add: Option<i64>,
    pub projectile_release_interval_add_q32: Option<i64>,
    pub projectile_scatter_radius_add_q32: Option<i64>,
    pub projectile_life_rate_q32: Option<i64>,
}

impl CompiledBehaviorStatOverlay {
    /// Returns `true` when every field is `None` or zero.
    #[must_use]
    pub const fn is_noop(self) -> bool {
        matches!(self.max_life_rate_q32, None | Some(0))
            && matches!(self.armor_add, None | Some(0))
            && matches!(self.amplify_damage_rate_q32, None | Some(0))
            && matches!(self.move_speed_add_q32, None | Some(0))
            && matches!(self.move_speed_rate_q32, None | Some(0))
            && matches!(self.damage_rate_q32, None | Some(0))
            && matches!(self.attack_range_add_q32, None | Some(0))
            && matches!(self.attack_range_rate_q32, None | Some(0))
            && matches!(self.attack_interval_add_q32, None | Some(0))
            && matches!(self.attack_interval_rate_q32, None | Some(0))
            && matches!(self.splash_range_add_q32, None | Some(0))
            && matches!(self.min_attack_range_add_q32, None | Some(0))
            && matches!(self.projectile_speed_add_q32, None | Some(0))
            && matches!(self.projectile_count_add, None | Some(0))
            && matches!(self.projectile_release_interval_add_q32, None | Some(0))
            && matches!(self.projectile_scatter_radius_add_q32, None | Some(0))
            && matches!(self.projectile_life_rate_q32, None | Some(0))
    }
}

/// Compiled reversible overlay owned by one behavior state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledBehaviorOverlay {
    RvoTeamRadius { radius_q32: i64 },
    StatModifiers(Box<CompiledBehaviorStatOverlay>),
    Visibility { visibility: BehaviorVisibility },
    ScaledStatModifiers { damage_rate_per_counter_q32: i64 },
    TeamAnchor,
}

/// Compiled state within a [`CompiledBehavior`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledBehaviorState {
    pub name: String,
    pub overlays: Vec<CompiledBehaviorOverlay>,
    pub on_enter: Vec<CompiledBehaviorAction>,
}

/// Compiled source-state matcher for a behavior transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledTransitionFrom {
    Any,
    States(Vec<usize>),
}

impl CompiledTransitionFrom {
    #[must_use]
    pub fn matches(&self, state: usize) -> bool {
        match self {
            Self::Any => true,
            Self::States(states) => states.contains(&state),
        }
    }
}

/// Compiled transition rule evaluated in declaration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledBehaviorTransition {
    pub from: CompiledTransitionFrom,
    pub on: BehaviorHook,
    pub guard: CompiledGuard,
    pub actions: Vec<CompiledBehaviorAction>,
    pub to: usize,
}

/// Canonical compiled state machine IR produced identically from either a
/// template reference or an inline machine declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledBehavior {
    pub emp_policy: BehaviorEmpPolicy,
    pub initial_state: usize,
    pub states: Vec<CompiledBehaviorState>,
    pub transitions: Vec<CompiledBehaviorTransition>,
}

impl CompiledBehavior {
    /// Returns whether any transition in this machine subscribes to `hook`.
    #[must_use]
    pub fn subscribes_hook(&self, hook: BehaviorHook) -> bool {
        self.transitions.iter().any(|tr| tr.on == hook)
    }

    /// Returns the required hit-history retention window for `OnHitTargetKilled`
    /// or `OnHitTargetDied`:
    /// - `None`: machine does not subscribe to target-death hit history.
    /// - `Some(None)`: unbounded hit-history retention across the fight.
    /// - `Some(Some(window_q32))`: rolling retention window in Q32.32 seconds.
    #[must_use]
    pub fn hit_history_window_q32(&self) -> Option<Option<i64>> {
        let mut subscribed = false;
        let mut max_window: Option<i64> = Some(0);
        for tr in &self.transitions {
            if !matches!(
                tr.on,
                BehaviorHook::OnHitTargetKilled | BehaviorHook::OnHitTargetDied
            ) {
                continue;
            }
            subscribed = true;
            match guard_hit_window_q32(&tr.guard) {
                None => max_window = None,
                Some(w) => {
                    if let Some(cur) = max_window {
                        max_window = Some(cur.max(w));
                    }
                }
            }
        }
        subscribed.then_some(max_window)
    }
}

fn guard_hit_window_q32(guard: &CompiledGuard) -> Option<i64> {
    match guard {
        CompiledGuard::HitContext { max_window_q32, .. } => *max_window_q32,
        CompiledGuard::All(guards) => {
            let mut bounded: Option<i64> = None;
            for g in guards {
                if let Some(w) = guard_hit_window_q32(g) {
                    bounded = Some(bounded.map_or(w, |cur| cur.min(w)));
                }
            }
            bounded
        }
        CompiledGuard::Any(guards) => {
            let mut max_w: Option<i64> = Some(0);
            for g in guards {
                let w = guard_hit_window_q32(g)?;
                if let Some(cur) = max_w {
                    max_w = Some(cur.max(w));
                }
            }
            max_w
        }
        _ => None,
    }
}

// ============================================================================
// Validation, Template Expansion, and Compilation
// ============================================================================

fn validate_param_slot_f64(
    who: &str,
    field: &str,
    slot: &ParamSlot<f64>,
    expected: BehaviorParamType,
    params: &BTreeMap<String, BehaviorParamType>,
) -> Result<(), String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let Some(&declared) = params.get(param) else {
                return Err(format!(
                    "{who}.{field}: references undeclared parameter {param:?}"
                ));
            };
            if declared != expected {
                return Err(format!(
                    "{who}.{field}: parameter {param:?} has type {}, expected {}",
                    declared.as_str(),
                    expected.as_str()
                ));
            }
            Ok(())
        }
        ParamSlot::Literal(v) => decimal_to_q32_trunc(*v)
            .map(|_| ())
            .map_err(|e| format!("{who}.{field}: {e}")),
    }
}

fn validate_param_slot_i64(
    who: &str,
    field: &str,
    slot: &ParamSlot<i64>,
    params: &BTreeMap<String, BehaviorParamType>,
    require_non_negative: bool,
) -> Result<(), String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let Some(&declared) = params.get(param) else {
                return Err(format!(
                    "{who}.{field}: references undeclared parameter {param:?}"
                ));
            };
            if declared != BehaviorParamType::Integer {
                return Err(format!(
                    "{who}.{field}: parameter {param:?} has type {}, expected integer",
                    declared.as_str()
                ));
            }
            Ok(())
        }
        ParamSlot::Literal(v) => {
            if require_non_negative && *v < 0 {
                return Err(format!("{who}.{field}: must be >= 0"));
            }
            Ok(())
        }
    }
}

fn resolve_slot_f64(
    who: &str,
    slot: &ParamSlot<f64>,
    expected: BehaviorParamType,
    args: &BTreeMap<String, BehaviorParamValue>,
) -> Result<f64, String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let val = args
                .get(param)
                .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
            val.as_f64(who, param, expected)
        }
        ParamSlot::Literal(v) => Ok(*v),
    }
}

fn validate_param_slot_bool(
    who: &str,
    field: &str,
    slot: &ParamSlot<bool>,
    params: &BTreeMap<String, BehaviorParamType>,
) -> Result<(), String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let Some(&declared) = params.get(param) else {
                return Err(format!(
                    "{who}.{field}: references undeclared parameter {param:?}"
                ));
            };
            if declared != BehaviorParamType::Boolean {
                return Err(format!(
                    "{who}.{field}: parameter {param:?} has type {}, expected boolean",
                    declared.as_str()
                ));
            }
            Ok(())
        }
        ParamSlot::Literal(_) => Ok(()),
    }
}

fn resolve_slot_bool(
    who: &str,
    slot: &ParamSlot<bool>,
    args: &BTreeMap<String, BehaviorParamValue>,
) -> Result<bool, String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let val = args
                .get(param)
                .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
            val.as_bool(who, param)
        }
        ParamSlot::Literal(v) => Ok(*v),
    }
}

fn validate_non_negative_int_curve(
    who: &str,
    field: &str,
    curve: &ScalarOrByLevel<i64>,
) -> Result<(), String> {
    match curve {
        ScalarOrByLevel::Scalar(v) => {
            if *v < 0 || i32::try_from(*v).is_err() {
                return Err(format!("{who}.{field}: must be in 0..=i32::MAX"));
            }
            Ok(())
        }
        ScalarOrByLevel::ByLevel(vs) => {
            if vs.is_empty() {
                return Err(format!("{who}.{field}: level array must not be empty"));
            }
            if vs.iter().any(|&v| v < 0 || i32::try_from(v).is_err()) {
                return Err(format!(
                    "{who}.{field}: all level entries must be in 0..=i32::MAX"
                ));
            }
            Ok(())
        }
    }
}

fn validate_param_slot_non_neg_int_curve(
    who: &str,
    field: &str,
    slot: &ParamSlot<ScalarOrByLevel<i64>>,
    params: &BTreeMap<String, BehaviorParamType>,
) -> Result<(), String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let Some(&declared) = params.get(param) else {
                return Err(format!(
                    "{who}.{field}: references undeclared parameter {param:?}"
                ));
            };
            if declared != BehaviorParamType::IntegerCurve {
                return Err(format!(
                    "{who}.{field}: parameter {param:?} has type {}, expected integer_curve",
                    declared.as_str()
                ));
            }
            Ok(())
        }
        ParamSlot::Literal(curve) => validate_non_negative_int_curve(who, field, curve),
    }
}

fn validate_param_slot_int_curve(
    who: &str,
    field: &str,
    slot: &ParamSlot<ScalarOrByLevel<i64>>,
    params: &BTreeMap<String, BehaviorParamType>,
) -> Result<(), String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let Some(&declared) = params.get(param) else {
                return Err(format!(
                    "{who}.{field}: references undeclared parameter {param:?}"
                ));
            };
            if declared != BehaviorParamType::IntegerCurve {
                return Err(format!(
                    "{who}.{field}: parameter {param:?} has type {}, expected integer_curve",
                    declared.as_str()
                ));
            }
            Ok(())
        }
        ParamSlot::Literal(curve) => validate_positive_shield_energy(who, field, curve),
    }
}

fn validate_positive_shield_energy(
    who: &str,
    field: &str,
    curve: &ScalarOrByLevel<i64>,
) -> Result<(), String> {
    match curve {
        ScalarOrByLevel::Scalar(v) => {
            if *v <= 0 || i32::try_from(*v).is_err() {
                return Err(format!("{who}.{field}: must be in 1..=i32::MAX"));
            }
            Ok(())
        }
        ScalarOrByLevel::ByLevel(vs) => {
            if vs.is_empty() {
                return Err(format!("{who}.{field}: level array must not be empty"));
            }
            if vs.iter().any(|&v| v <= 0 || i32::try_from(v).is_err()) {
                return Err(format!(
                    "{who}.{field}: all level entries must be in 1..=i32::MAX"
                ));
            }
            Ok(())
        }
    }
}

fn resolve_slot_int_curve(
    who: &str,
    slot: &ParamSlot<ScalarOrByLevel<i64>>,
    args: &BTreeMap<String, BehaviorParamValue>,
) -> Result<ScalarOrByLevel<i64>, String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let val = args
                .get(param)
                .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
            val.as_int_curve(who, param)
        }
        ParamSlot::Literal(v) => Ok(v.clone()),
    }
}

fn resolve_slot_i64(
    who: &str,
    slot: &ParamSlot<i64>,
    args: &BTreeMap<String, BehaviorParamValue>,
) -> Result<i64, String> {
    match slot {
        ParamSlot::Param(ParamRef { param }) => {
            let val = args
                .get(param)
                .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
            val.as_i64(who, param)
        }
        ParamSlot::Literal(v) => Ok(*v),
    }
}

fn resolve_rounds(
    who: &str,
    slot: &ParamSlot<i64>,
    args: &BTreeMap<String, BehaviorParamValue>,
) -> Result<u32, String> {
    u32::try_from(resolve_slot_i64(who, slot, args)?)
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{who}.rounds: must be in 1..=u32::MAX"))
}

fn validate_transition_from_names(
    who: &str,
    from: &TransitionFrom,
    state_names: &BTreeSet<&str>,
) -> Result<(), String> {
    match from {
        TransitionFrom::Single(name) => {
            if name != "*" && !state_names.contains(name.as_str()) {
                return Err(format!("{who}: unknown source state {name:?}"));
            }
        }
        TransitionFrom::Many(names) => {
            if names.is_empty() {
                return Err(format!("{who}: `from` state list must not be empty"));
            }
            for name in names {
                if name == "*" {
                    return Err(format!(
                        "{who}: wildcard \"*\" must be written as scalar `from: \"*\"`, not inside a list"
                    ));
                }
                if !state_names.contains(name.as_str()) {
                    return Err(format!("{who}: unknown source state {name:?}"));
                }
            }
        }
    }
    Ok(())
}

impl BehaviorGuardTemplateSpec {
    #[allow(clippy::too_many_lines)]
    fn validate(
        &self,
        who: &str,
        params: &BTreeMap<String, BehaviorParamType>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_GUARD_DEPTH {
            return Err(format!(
                "{who}: guard nesting depth exceeds maximum {MAX_GUARD_DEPTH}"
            ));
        }
        match self {
            Self::Always {}
            | Self::HasLockTarget {}
            | Self::EmpDisabled {}
            | Self::LifeBelowMax {}
            | Self::Underground {}
            | Self::OddTick {} => Ok(()),
            Self::All { guards } | Self::Any { guards } => {
                if guards.is_empty() {
                    return Err(format!("{who}: compound guard list must not be empty"));
                }
                for g in guards {
                    g.validate(who, params, depth + 1)?;
                }
                Ok(())
            }
            Self::Not { guard } => guard.validate(who, params, depth + 1),
            Self::LockTargetEdgeDistance { value, .. } => {
                validate_param_slot_f64(
                    who,
                    "guard.value",
                    value,
                    BehaviorParamType::Meters,
                    params,
                )?;
                if let ParamSlot::Literal(v) = value
                    && decimal_to_q32_trunc(*v)? < 0
                {
                    return Err(format!(
                        "{who}: lock_target_edge_distance value must be >= 0"
                    ));
                }
                Ok(())
            }
            Self::Counter { value, .. } | Self::Cycles { value, .. } => {
                validate_param_slot_i64(who, "guard.value", value, params, false)?;
                if let ParamSlot::Literal(v) = value
                    && i32::try_from(*v).is_err()
                {
                    return Err(format!("{who}.guard.value: out of i32 range"));
                }
                Ok(())
            }
            Self::BoolParam { value } => {
                validate_param_slot_bool(who, "guard.value", value, params)
            }
            Self::LifeRatio { value, .. } => {
                validate_param_slot_f64(
                    who,
                    "guard.value",
                    value,
                    BehaviorParamType::Rate,
                    params,
                )?;
                if let ParamSlot::Literal(v) = value
                    && !(0.0..=1.0).contains(v)
                {
                    return Err(format!("{who}: life_ratio value must be in [0, 1]"));
                }
                Ok(())
            }
            Self::Timer { value, .. } => validate_param_slot_f64(
                who,
                "guard.value",
                value,
                BehaviorParamType::Seconds,
                params,
            ),
            Self::HitContext {
                main_skill,
                extra_skill,
                allow_secondary,
                max_window,
                max_distance,
            } => {
                if let Some(s) = main_skill {
                    validate_param_slot_bool(who, "guard.main_skill", s, params)?;
                }
                if let Some(s) = extra_skill {
                    validate_param_slot_bool(who, "guard.extra_skill", s, params)?;
                }
                if let Some(s) = allow_secondary {
                    validate_param_slot_bool(who, "guard.allow_secondary", s, params)?;
                }
                if let Some(s) = max_window {
                    validate_param_slot_f64(
                        who,
                        "guard.max_window",
                        s,
                        BehaviorParamType::Seconds,
                        params,
                    )?;
                    if let ParamSlot::Literal(v) = s
                        && decimal_to_q32_trunc(*v)? <= 0
                    {
                        return Err(format!("{who}: hit_context.max_window must be > 0"));
                    }
                }
                if let Some(s) = max_distance {
                    validate_param_slot_f64(
                        who,
                        "guard.max_distance",
                        s,
                        BehaviorParamType::Meters,
                        params,
                    )?;
                    if let ParamSlot::Literal(v) = s
                        && decimal_to_q32_trunc(*v)? < 0
                    {
                        return Err(format!("{who}: hit_context.max_distance must be >= 0"));
                    }
                }
                Ok(())
            }
        }
    }

    fn instantiate(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<BehaviorGuardSpec, String> {
        match self {
            Self::Always {} => Ok(BehaviorGuardSpec::Always {}),
            Self::HasLockTarget {} => Ok(BehaviorGuardSpec::HasLockTarget {}),
            Self::EmpDisabled {} => Ok(BehaviorGuardSpec::EmpDisabled {}),
            Self::LifeBelowMax {} => Ok(BehaviorGuardSpec::LifeBelowMax {}),
            Self::Underground {} => Ok(BehaviorGuardSpec::Underground {}),
            Self::OddTick {} => Ok(BehaviorGuardSpec::OddTick {}),
            Self::All { guards } => Ok(BehaviorGuardSpec::All {
                guards: guards
                    .iter()
                    .map(|g| g.instantiate(who, args))
                    .collect::<Result<Vec<_>, _>>()?,
            }),
            Self::Any { guards } => Ok(BehaviorGuardSpec::Any {
                guards: guards
                    .iter()
                    .map(|g| g.instantiate(who, args))
                    .collect::<Result<Vec<_>, _>>()?,
            }),
            Self::Not { guard } => Ok(BehaviorGuardSpec::Not {
                guard: Box::new(guard.instantiate(who, args)?),
            }),
            Self::LockTargetEdgeDistance { op, value } => {
                Ok(BehaviorGuardSpec::LockTargetEdgeDistance {
                    op: *op,
                    value: resolve_slot_f64(who, value, BehaviorParamType::Meters, args)?,
                })
            }
            Self::Counter { op, value } => Ok(BehaviorGuardSpec::Counter {
                op: *op,
                value: resolve_slot_i64(who, value, args)?,
            }),
            Self::Cycles { op, value } => Ok(BehaviorGuardSpec::Cycles {
                op: *op,
                value: resolve_slot_i64(who, value, args)?,
            }),
            Self::BoolParam { value } => Ok(BehaviorGuardSpec::BoolLiteral {
                value: resolve_slot_bool(who, value, args)?,
            }),
            Self::LifeRatio { op, value } => Ok(BehaviorGuardSpec::LifeRatio {
                op: *op,
                value: resolve_slot_f64(who, value, BehaviorParamType::Rate, args)?,
            }),
            Self::Timer {
                slot,
                op,
                value,
                exact,
                after_step,
            } => Ok(BehaviorGuardSpec::Timer {
                slot: *slot,
                op: *op,
                value: resolve_slot_f64(who, value, BehaviorParamType::Seconds, args)?,
                exact: *exact,
                after_step: *after_step,
            }),
            Self::HitContext {
                main_skill,
                extra_skill,
                allow_secondary,
                max_window,
                max_distance,
            } => Ok(BehaviorGuardSpec::HitContext {
                main_skill: main_skill
                    .as_ref()
                    .map_or(Ok(true), |s| resolve_slot_bool(who, s, args))?,
                extra_skill: extra_skill
                    .as_ref()
                    .map_or(Ok(true), |s| resolve_slot_bool(who, s, args))?,
                allow_secondary: allow_secondary
                    .as_ref()
                    .map_or(Ok(true), |s| resolve_slot_bool(who, s, args))?,
                max_window: max_window
                    .as_ref()
                    .map(|s| resolve_slot_f64(who, s, BehaviorParamType::Seconds, args))
                    .transpose()?,
                max_distance: max_distance
                    .as_ref()
                    .map(|s| resolve_slot_f64(who, s, BehaviorParamType::Meters, args))
                    .transpose()?,
            }),
        }
    }
}

impl BehaviorActionTemplateSpec {
    #[allow(clippy::too_many_lines)]
    fn validate(
        &self,
        who: &str,
        params: &BTreeMap<String, BehaviorParamType>,
    ) -> Result<(), String> {
        match self {
            Self::SetCounter { value } => {
                validate_param_slot_i64(who, "value", value, params, false)?;
                if let ParamSlot::Literal(v) = value
                    && i32::try_from(*v).is_err()
                {
                    return Err(format!("{who}.value: out of i32 range"));
                }
                Ok(())
            }
            Self::AddCounter { by } | Self::AddCycles { by } => {
                validate_param_slot_i64(who, "by", by, params, false)?;
                if let ParamSlot::Literal(v) = by
                    && i32::try_from(*v).is_err()
                {
                    return Err(format!("{who}.by: out of i32 range"));
                }
                Ok(())
            }
            Self::SetCounterLinear { base, step } => {
                validate_param_slot_i64(who, "base", base, params, false)?;
                validate_param_slot_i64(who, "step", step, params, false)?;
                if let ParamSlot::Literal(v) = base
                    && i32::try_from(*v).is_err()
                {
                    return Err(format!("{who}.base: out of i32 range"));
                }
                if let ParamSlot::Literal(v) = step
                    && i32::try_from(*v).is_err()
                {
                    return Err(format!("{who}.step: out of i32 range"));
                }
                Ok(())
            }
            Self::SpawnTemporaryShield { radius, energy } => {
                validate_param_slot_f64(who, "radius", radius, BehaviorParamType::Meters, params)?;
                if let ParamSlot::Literal(v) = radius
                    && decimal_to_q32_trunc(*v)? <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                validate_param_slot_int_curve(who, "energy", energy, params)
            }
            Self::SetTimer { value, .. } => {
                validate_param_slot_f64(who, "value", value, BehaviorParamType::Seconds, params)
            }
            Self::AdvanceTimer { .. }
            | Self::RecycleWreckageHeal {}
            | Self::CollapseTeamIfLastAnchor { .. } => Ok(()),
            Self::HealSelf { life_rate, flat } => {
                validate_param_slot_f64(
                    who,
                    "life_rate",
                    life_rate,
                    BehaviorParamType::Rate,
                    params,
                )?;
                if let ParamSlot::Literal(v) = life_rate
                    && decimal_to_q32_trunc(*v)? < 0
                {
                    return Err(format!("{who}.life_rate: must be >= 0"));
                }
                if let Some(f) = flat {
                    validate_param_slot_i64(who, "flat", f, params, true)?;
                    if let ParamSlot::Literal(v) = f
                        && i32::try_from(*v).is_err()
                    {
                        return Err(format!("{who}.flat: out of i32 range"));
                    }
                }
                Ok(())
            }
            Self::HealArea {
                range,
                flat_heal,
                max_life_rate,
                units_only,
                include_air,
                include_enemies,
            } => {
                validate_param_slot_f64(who, "range", range, BehaviorParamType::Meters, params)?;
                if let ParamSlot::Literal(v) = range
                    && decimal_to_q32_trunc(*v)? <= 0
                {
                    return Err(format!("{who}.range: must quantize to > 0"));
                }
                validate_param_slot_non_neg_int_curve(who, "flat_heal", flat_heal, params)?;
                validate_param_slot_f64(
                    who,
                    "max_life_rate",
                    max_life_rate,
                    BehaviorParamType::Rate,
                    params,
                )?;
                if let ParamSlot::Literal(v) = max_life_rate
                    && decimal_to_q32_trunc(*v)? < 0
                {
                    return Err(format!("{who}.max_life_rate: must be >= 0"));
                }
                if let ParamSlot::Literal(false) = units_only {
                    return Err(format!(
                        "{who}.units_only: heal_area with units_only: false (building healing) is not supported in this simulator stage"
                    ));
                }
                validate_param_slot_bool(who, "units_only", units_only, params)?;
                validate_param_slot_bool(who, "include_air", include_air, params)?;
                validate_param_slot_bool(who, "include_enemies", include_enemies, params)
            }
            Self::DetonateTarget {
                damage_base,
                range,
                include_allies,
                scale_with_modifiers,
            } => {
                validate_param_slot_i64(who, "damage_base", damage_base, params, true)?;
                if let ParamSlot::Literal(v) = damage_base
                    && (*v <= 0 || i32::try_from(*v).is_err())
                {
                    return Err(format!("{who}.damage_base: must be in 1..=i32::MAX"));
                }
                validate_param_slot_f64(who, "range", range, BehaviorParamType::Meters, params)?;
                if let ParamSlot::Literal(v) = range
                    && decimal_to_q32_trunc(*v)? <= 0
                {
                    return Err(format!("{who}.range: must quantize to > 0"));
                }
                validate_param_slot_bool(who, "include_allies", include_allies, params)?;
                validate_param_slot_bool(who, "scale_with_modifiers", scale_with_modifiers, params)
            }
            Self::SpawnTerrain {
                terrain,
                radius,
                life_time,
                rounds,
                remote_damage_reduction,
                buff,
            } => {
                if *terrain == TerrainKind::Oil {
                    return Err(format!(
                        "{who}.terrain: behavior spawn_terrain does not support oil"
                    ));
                }
                validate_param_slot_f64(who, "radius", radius, BehaviorParamType::Meters, params)?;
                if let ParamSlot::Literal(v) = radius
                    && decimal_to_q32_trunc(*v)? <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                if life_time.is_some() == rounds.is_some() {
                    return Err(format!(
                        "{who}: spawn_terrain requires exactly one of life_time and rounds"
                    ));
                }
                if let Some(lt) = life_time {
                    validate_param_slot_f64(
                        who,
                        "life_time",
                        lt,
                        BehaviorParamType::Seconds,
                        params,
                    )?;
                    if let ParamSlot::Literal(v) = lt
                        && decimal_to_q32_trunc(*v)? <= 0
                    {
                        return Err(format!("{who}.life_time: must quantize to > 0"));
                    }
                }
                if let Some(r) = rounds {
                    validate_param_slot_i64(who, "rounds", r, params, true)?;
                    if let ParamSlot::Literal(v) = r
                        && (*v <= 0 || u32::try_from(*v).is_err())
                    {
                        return Err(format!("{who}.rounds: must be in 1..=u32::MAX"));
                    }
                }
                if let Some(red) = remote_damage_reduction {
                    validate_param_slot_f64(
                        who,
                        "remote_damage_reduction",
                        red,
                        BehaviorParamType::Rate,
                        params,
                    )?;
                    if let ParamSlot::Literal(v) = red
                        && (*v > 0.0 || *v < -1.0)
                    {
                        return Err(format!("{who}.remote_damage_reduction: must be in [-1, 0]"));
                    }
                }
                if let Some(b) = buff {
                    b.validate(&format!("{who}.buff"))?;
                }
                Ok(())
            }
            Self::ClearTerrain {
                radius,
                add_collision_radius,
                kinds,
            } => {
                validate_param_slot_f64(who, "radius", radius, BehaviorParamType::Meters, params)?;
                if let ParamSlot::Literal(v) = radius
                    && decimal_to_q32_trunc(*v)? <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                if let Some(flag) = add_collision_radius {
                    validate_param_slot_bool(who, "add_collision_radius", flag, params)?;
                }
                if kinds.is_empty() {
                    return Err(format!("{who}.kinds: must not be empty"));
                }
                Ok(())
            }
        }
    }

    fn instantiate(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<BehaviorActionSpec, String> {
        match self {
            Self::SetCounter { value } => Ok(BehaviorActionSpec::SetCounter {
                value: resolve_slot_i64(who, value, args)?,
            }),
            Self::AddCounter { by } => Ok(BehaviorActionSpec::AddCounter {
                by: resolve_slot_i64(who, by, args)?,
            }),
            Self::SetCounterLinear { base, step } => Ok(BehaviorActionSpec::SetCounterLinear {
                base: resolve_slot_i64(who, base, args)?,
                step: resolve_slot_i64(who, step, args)?,
            }),
            Self::AddCycles { by } => Ok(BehaviorActionSpec::AddCycles {
                by: resolve_slot_i64(who, by, args)?,
            }),
            Self::SpawnTemporaryShield { radius, energy } => {
                Ok(BehaviorActionSpec::SpawnTemporaryShield {
                    radius: resolve_slot_f64(who, radius, BehaviorParamType::Meters, args)?,
                    energy: resolve_slot_int_curve(who, energy, args)?,
                })
            }
            Self::SetTimer { slot, value } => Ok(BehaviorActionSpec::SetTimer {
                slot: *slot,
                value: resolve_slot_f64(who, value, BehaviorParamType::Seconds, args)?,
            }),
            Self::AdvanceTimer { slot } => Ok(BehaviorActionSpec::AdvanceTimer { slot: *slot }),
            Self::HealSelf { life_rate, flat } => Ok(BehaviorActionSpec::HealSelf {
                life_rate: resolve_slot_f64(who, life_rate, BehaviorParamType::Rate, args)?,
                flat: flat
                    .as_ref()
                    .map(|f| resolve_slot_i64(who, f, args))
                    .transpose()?,
            }),
            Self::HealArea {
                range,
                flat_heal,
                max_life_rate,
                units_only,
                include_air,
                include_enemies,
            } => Ok(BehaviorActionSpec::HealArea {
                range: resolve_slot_f64(who, range, BehaviorParamType::Meters, args)?,
                flat_heal: resolve_slot_int_curve(who, flat_heal, args)?,
                max_life_rate: resolve_slot_f64(who, max_life_rate, BehaviorParamType::Rate, args)?,
                units_only: resolve_slot_bool(who, units_only, args)?,
                include_air: resolve_slot_bool(who, include_air, args)?,
                include_enemies: resolve_slot_bool(who, include_enemies, args)?,
            }),
            Self::RecycleWreckageHeal {} => Ok(BehaviorActionSpec::RecycleWreckageHeal {}),
            Self::DetonateTarget {
                damage_base,
                range,
                include_allies,
                scale_with_modifiers,
            } => Ok(BehaviorActionSpec::DetonateTarget {
                damage_base: resolve_slot_i64(who, damage_base, args)?,
                range: resolve_slot_f64(who, range, BehaviorParamType::Meters, args)?,
                include_allies: resolve_slot_bool(who, include_allies, args)?,
                scale_with_modifiers: resolve_slot_bool(who, scale_with_modifiers, args)?,
            }),
            Self::CollapseTeamIfLastAnchor { reason } => {
                Ok(BehaviorActionSpec::CollapseTeamIfLastAnchor { reason: *reason })
            }
            Self::SpawnTerrain {
                terrain,
                radius,
                life_time,
                rounds,
                remote_damage_reduction,
                buff,
            } => Ok(BehaviorActionSpec::SpawnTerrain {
                terrain: *terrain,
                radius: resolve_slot_f64(who, radius, BehaviorParamType::Meters, args)?,
                life_time: life_time
                    .as_ref()
                    .map(|lt| resolve_slot_f64(who, lt, BehaviorParamType::Seconds, args))
                    .transpose()?,
                rounds: rounds
                    .as_ref()
                    .map(|r| resolve_rounds(who, r, args))
                    .transpose()?,
                remote_damage_reduction: remote_damage_reduction
                    .as_ref()
                    .map(|r| resolve_slot_f64(who, r, BehaviorParamType::Rate, args))
                    .transpose()?,
                buff: buff.clone(),
            }),
            Self::ClearTerrain {
                radius,
                add_collision_radius,
                kinds,
            } => Ok(BehaviorActionSpec::ClearTerrain {
                radius: resolve_slot_f64(who, radius, BehaviorParamType::Meters, args)?,
                add_collision_radius: add_collision_radius
                    .as_ref()
                    .map_or(Ok(false), |flag| resolve_slot_bool(who, flag, args))?,
                kinds: kinds.clone(),
            }),
        }
    }
}

impl BehaviorStatOverlayTemplateSpec {
    fn decimal_slots(&self) -> [(&'static str, &Option<ParamSlot<f64>>, BehaviorParamType); 15] {
        [
            (
                "max_life_rate",
                &self.max_life_rate,
                BehaviorParamType::Rate,
            ),
            (
                "amplify_damage_rate",
                &self.amplify_damage_rate,
                BehaviorParamType::Rate,
            ),
            (
                "move_speed_add",
                &self.move_speed_add,
                BehaviorParamType::Meters,
            ),
            (
                "move_speed_rate",
                &self.move_speed_rate,
                BehaviorParamType::Rate,
            ),
            ("damage_rate", &self.damage_rate, BehaviorParamType::Rate),
            (
                "attack_range_add",
                &self.attack_range_add,
                BehaviorParamType::Meters,
            ),
            (
                "attack_range_rate",
                &self.attack_range_rate,
                BehaviorParamType::Rate,
            ),
            (
                "attack_interval_add",
                &self.attack_interval_add,
                BehaviorParamType::Seconds,
            ),
            (
                "attack_interval_rate",
                &self.attack_interval_rate,
                BehaviorParamType::Rate,
            ),
            (
                "splash_range_add",
                &self.splash_range_add,
                BehaviorParamType::Meters,
            ),
            (
                "min_attack_range_add",
                &self.min_attack_range_add,
                BehaviorParamType::Meters,
            ),
            (
                "projectile_speed_add",
                &self.projectile_speed_add,
                BehaviorParamType::Meters,
            ),
            (
                "projectile_release_interval_add",
                &self.projectile_release_interval_add,
                BehaviorParamType::Seconds,
            ),
            (
                "projectile_scatter_radius_add",
                &self.projectile_scatter_radius_add,
                BehaviorParamType::Meters,
            ),
            (
                "projectile_life_rate",
                &self.projectile_life_rate,
                BehaviorParamType::Rate,
            ),
        ]
    }

    fn validate(
        &self,
        who: &str,
        params: &BTreeMap<String, BehaviorParamType>,
    ) -> Result<(), String> {
        let mut any = false;
        let mut has_param = false;
        let mut has_non_zero_literal = false;
        for (field, slot, ty) in self.decimal_slots() {
            if let Some(s) = slot {
                any = true;
                validate_param_slot_f64(who, field, s, ty, params)?;
                match s {
                    ParamSlot::Param(_) => has_param = true,
                    ParamSlot::Literal(v) => {
                        if decimal_to_q32_trunc(*v).map_err(|e| format!("{who}.{field}: {e}"))? != 0
                        {
                            has_non_zero_literal = true;
                        }
                    }
                }
            }
        }
        if let Some(s) = &self.armor_add {
            any = true;
            validate_param_slot_i64(who, "armor_add", s, params, true)?;
            match s {
                ParamSlot::Param(_) => has_param = true,
                ParamSlot::Literal(v) if *v != 0 => has_non_zero_literal = true,
                ParamSlot::Literal(_) => {}
            }
        }
        if let Some(s) = &self.projectile_count_add {
            any = true;
            validate_param_slot_i64(who, "projectile_count_add", s, params, false)?;
            match s {
                ParamSlot::Param(_) => has_param = true,
                ParamSlot::Literal(v) => {
                    if i32::try_from(*v).is_err() {
                        return Err(format!("{who}.projectile_count_add: out of i32 range"));
                    }
                    if *v != 0 {
                        has_non_zero_literal = true;
                    }
                }
            }
        }
        if !any || (!has_param && !has_non_zero_literal) {
            return Err(format!(
                "{who}: stat_modifiers overlay must specify at least one non-zero modifier or parameter"
            ));
        }
        Ok(())
    }

    fn instantiate(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<BehaviorStatOverlaySpec, String> {
        let resolve_decimal = |slot: &Option<ParamSlot<f64>>, ty: BehaviorParamType| {
            slot.as_ref()
                .map(|s| resolve_slot_f64(who, s, ty, args))
                .transpose()
        };
        let resolve_integer = |slot: &Option<ParamSlot<i64>>| {
            slot.as_ref()
                .map(|s| resolve_slot_i64(who, s, args))
                .transpose()
        };
        Ok(BehaviorStatOverlaySpec {
            max_life_rate: resolve_decimal(&self.max_life_rate, BehaviorParamType::Rate)?,
            armor_add: resolve_integer(&self.armor_add)?,
            amplify_damage_rate: resolve_decimal(
                &self.amplify_damage_rate,
                BehaviorParamType::Rate,
            )?,
            move_speed_add: resolve_decimal(&self.move_speed_add, BehaviorParamType::Meters)?,
            move_speed_rate: resolve_decimal(&self.move_speed_rate, BehaviorParamType::Rate)?,
            damage_rate: resolve_decimal(&self.damage_rate, BehaviorParamType::Rate)?,
            attack_range_add: resolve_decimal(&self.attack_range_add, BehaviorParamType::Meters)?,
            attack_range_rate: resolve_decimal(&self.attack_range_rate, BehaviorParamType::Rate)?,
            attack_interval_add: resolve_decimal(
                &self.attack_interval_add,
                BehaviorParamType::Seconds,
            )?,
            attack_interval_rate: resolve_decimal(
                &self.attack_interval_rate,
                BehaviorParamType::Rate,
            )?,
            splash_range_add: resolve_decimal(&self.splash_range_add, BehaviorParamType::Meters)?,
            min_attack_range_add: resolve_decimal(
                &self.min_attack_range_add,
                BehaviorParamType::Meters,
            )?,
            projectile_speed_add: resolve_decimal(
                &self.projectile_speed_add,
                BehaviorParamType::Meters,
            )?,
            projectile_count_add: resolve_integer(&self.projectile_count_add)?,
            projectile_release_interval_add: resolve_decimal(
                &self.projectile_release_interval_add,
                BehaviorParamType::Seconds,
            )?,
            projectile_scatter_radius_add: resolve_decimal(
                &self.projectile_scatter_radius_add,
                BehaviorParamType::Meters,
            )?,
            projectile_life_rate: resolve_decimal(
                &self.projectile_life_rate,
                BehaviorParamType::Rate,
            )?,
        })
    }
}

impl BehaviorOverlayTemplateSpec {
    fn validate(
        &self,
        who: &str,
        params: &BTreeMap<String, BehaviorParamType>,
    ) -> Result<(), String> {
        match self {
            Self::RvoTeamRadius { radius } => {
                validate_param_slot_f64(who, "radius", radius, BehaviorParamType::Meters, params)?;
                if let ParamSlot::Literal(v) = radius
                    && decimal_to_q32_trunc(*v)? <= 0
                {
                    return Err(format!("{who}: rvo_team_radius.radius must be > 0"));
                }
                Ok(())
            }
            Self::StatModifiers(stats) => stats.validate(who, params),
            Self::Visibility { .. } | Self::TeamAnchor {} => Ok(()),
            Self::ScaledStatModifiers {
                damage_rate_per_counter,
            } => {
                validate_param_slot_f64(
                    who,
                    "damage_rate_per_counter",
                    damage_rate_per_counter,
                    BehaviorParamType::Rate,
                    params,
                )?;
                if let ParamSlot::Literal(v) = damage_rate_per_counter
                    && decimal_to_q32_trunc(*v)? == 0
                {
                    return Err(format!(
                        "{who}: scaled_stat_modifiers.damage_rate_per_counter must be non-zero"
                    ));
                }
                Ok(())
            }
        }
    }

    fn instantiate(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<BehaviorOverlaySpec, String> {
        match self {
            Self::RvoTeamRadius { radius } => Ok(BehaviorOverlaySpec::RvoTeamRadius {
                radius: resolve_slot_f64(who, radius, BehaviorParamType::Meters, args)?,
            }),
            Self::StatModifiers(stats) => Ok(BehaviorOverlaySpec::StatModifiers(Box::new(
                stats.instantiate(who, args)?,
            ))),
            Self::Visibility { visibility } => Ok(BehaviorOverlaySpec::Visibility {
                visibility: *visibility,
            }),
            Self::ScaledStatModifiers {
                damage_rate_per_counter,
            } => Ok(BehaviorOverlaySpec::ScaledStatModifiers {
                damage_rate_per_counter: resolve_slot_f64(
                    who,
                    damage_rate_per_counter,
                    BehaviorParamType::Rate,
                    args,
                )?,
            }),
            Self::TeamAnchor {} => Ok(BehaviorOverlaySpec::TeamAnchor {}),
        }
    }
}

impl BehaviorTemplateSpec {
    /// Validates template parameter declarations, state graph, typed slot references,
    /// and literal bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, slug: &str) -> Result<(), String> {
        let who = format!("behavior template {slug:?}");
        if !is_valid_skill_slug(slug) {
            return Err(format!("invalid behavior template slug {slug:?}"));
        }
        for param_name in self.params.keys() {
            if !is_valid_skill_slug(param_name) {
                return Err(format!("{who}: invalid parameter name {param_name:?}"));
            }
        }
        if self.states.is_empty() {
            return Err(format!("{who}: states must not be empty"));
        }
        for state_slug in self.states.keys() {
            if !is_valid_skill_slug(state_slug) {
                return Err(format!("{who}: invalid state slug {state_slug:?}"));
            }
        }
        if !self.states.contains_key(&self.initial) {
            return Err(format!(
                "{who}: initial state {:?} is not declared in states",
                self.initial
            ));
        }
        for (state_slug, state) in &self.states {
            let (mut rvo_count, mut vis_count, mut anchor_count) = (0usize, 0usize, 0usize);
            for (idx, overlay) in state.overlays.iter().enumerate() {
                match overlay {
                    BehaviorOverlayTemplateSpec::RvoTeamRadius { .. } => {
                        rvo_count += 1;
                        if rvo_count > 1 {
                            return Err(format!(
                                "{who} state {state_slug:?}: cannot declare multiple rvo_team_radius overlays"
                            ));
                        }
                    }
                    BehaviorOverlayTemplateSpec::Visibility { .. } => {
                        vis_count += 1;
                        if vis_count > 1 {
                            return Err(format!(
                                "{who} state {state_slug:?}: cannot declare multiple visibility overlays"
                            ));
                        }
                    }
                    BehaviorOverlayTemplateSpec::TeamAnchor {} => {
                        anchor_count += 1;
                        if anchor_count > 1 {
                            return Err(format!(
                                "{who} state {state_slug:?}: cannot declare multiple team_anchor overlays"
                            ));
                        }
                    }
                    _ => {}
                }
                overlay.validate(
                    &format!("{who} state {state_slug:?} overlay[{idx}]"),
                    &self.params,
                )?;
            }
            for (idx, action) in state.on_enter.iter().enumerate() {
                action.validate(
                    &format!("{who} state {state_slug:?} on_enter[{idx}]"),
                    &self.params,
                )?;
            }
        }
        let state_names: BTreeSet<&str> = self.states.keys().map(String::as_str).collect();
        for (idx, tr) in self.transitions.iter().enumerate() {
            let tr_who = format!("{who} transition[{idx}]");
            validate_transition_from_names(&tr_who, &tr.from, &state_names)?;
            if !state_names.contains(tr.to.as_str()) {
                return Err(format!("{tr_who}: unknown target state {:?}", tr.to));
            }
            if let Some(guard) = &tr.guard {
                guard.validate(&tr_who, &self.params, 0)?;
            }
            for (act_idx, action) in tr.actions.iter().enumerate() {
                action.validate(&format!("{tr_who} action[{act_idx}]"), &self.params)?;
            }
        }
        Ok(())
    }

    /// Instantiates this template with strictly checked call-site arguments into
    /// a concrete [`BehaviorMachineSpec`].
    ///
    /// # Errors
    ///
    /// Returns an error if any declared parameter is missing, any undeclared
    /// parameter is provided, or any argument violates its declared dimension.
    pub fn instantiate(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<BehaviorMachineSpec, String> {
        for (name, &expected_ty) in &self.params {
            let Some(val) = args.get(name) else {
                return Err(format!(
                    "{who}: missing required template parameter {name:?}"
                ));
            };
            val.validate_for_type(who, name, expected_ty)?;
        }
        for arg_name in args.keys() {
            if !self.params.contains_key(arg_name) {
                return Err(format!("{who}: unexpected template parameter {arg_name:?}"));
            }
        }
        let mut states = BTreeMap::new();
        for (state_slug, state) in &self.states {
            let overlays = state
                .overlays
                .iter()
                .enumerate()
                .map(|(idx, ov)| {
                    ov.instantiate(&format!("{who} state {state_slug:?}[{idx}]"), args)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let on_enter = state
                .on_enter
                .iter()
                .enumerate()
                .map(|(idx, act)| {
                    act.instantiate(&format!("{who} state {state_slug:?} on_enter[{idx}]"), args)
                })
                .collect::<Result<Vec<_>, _>>()?;
            states.insert(state_slug.clone(), BehaviorStateSpec { overlays, on_enter });
        }
        let transitions = self
            .transitions
            .iter()
            .enumerate()
            .map(|(idx, tr)| {
                let guard = tr
                    .guard
                    .as_ref()
                    .map(|g| g.instantiate(&format!("{who} transition[{idx}]"), args))
                    .transpose()?;
                let actions = tr
                    .actions
                    .iter()
                    .enumerate()
                    .map(|(act_idx, act)| {
                        act.instantiate(&format!("{who} transition[{idx}] action[{act_idx}]"), args)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(BehaviorTransitionSpec {
                    from: tr.from.clone(),
                    on: tr.on,
                    guard,
                    actions,
                    to: tr.to.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(BehaviorMachineSpec {
            initial: self.initial.clone(),
            emp_policy: self.emp_policy,
            states,
            transitions,
        })
    }
}

impl BehaviorGuardSpec {
    #[allow(clippy::too_many_lines)]
    fn compile(&self, who: &str, depth: usize) -> Result<CompiledGuard, String> {
        if depth > MAX_GUARD_DEPTH {
            return Err(format!(
                "{who}: guard nesting depth exceeds maximum {MAX_GUARD_DEPTH}"
            ));
        }
        match self {
            Self::Always {} => Ok(CompiledGuard::Always),
            Self::HasLockTarget {} => Ok(CompiledGuard::HasLockTarget),
            Self::EmpDisabled {} => Ok(CompiledGuard::EmpDisabled),
            Self::LifeBelowMax {} => Ok(CompiledGuard::LifeBelowMax),
            Self::Underground {} => Ok(CompiledGuard::Underground),
            Self::OddTick {} => Ok(CompiledGuard::OddTick),
            Self::BoolLiteral { value } => {
                if *value {
                    Ok(CompiledGuard::Always)
                } else {
                    Ok(CompiledGuard::Not(Box::new(CompiledGuard::Always)))
                }
            }
            Self::All { guards } => {
                if guards.is_empty() {
                    return Err(format!("{who}: `all` guard list must not be empty"));
                }
                Ok(CompiledGuard::All(
                    guards
                        .iter()
                        .map(|g| g.compile(who, depth + 1))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            }
            Self::Any { guards } => {
                if guards.is_empty() {
                    return Err(format!("{who}: `any` guard list must not be empty"));
                }
                Ok(CompiledGuard::Any(
                    guards
                        .iter()
                        .map(|g| g.compile(who, depth + 1))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            }
            Self::Not { guard } => Ok(CompiledGuard::Not(Box::new(guard.compile(who, depth + 1)?))),
            Self::LockTargetEdgeDistance { op, value } => {
                let value_q32 =
                    decimal_to_q32_trunc(*value).map_err(|e| format!("{who}.guard.value: {e}"))?;
                if value_q32 < 0 {
                    return Err(format!(
                        "{who}: lock_target_edge_distance value must be >= 0"
                    ));
                }
                Ok(CompiledGuard::LockTargetEdgeDistance { op: *op, value_q32 })
            }
            Self::Counter { op, value } => {
                let v = i32::try_from(*value)
                    .map_err(|_| format!("{who}.guard.value: out of i32 range"))?;
                Ok(CompiledGuard::Counter { op: *op, value: v })
            }
            Self::Cycles { op, value } => {
                let v = i32::try_from(*value)
                    .map_err(|_| format!("{who}.guard.value: out of i32 range"))?;
                Ok(CompiledGuard::Cycles { op: *op, value: v })
            }
            Self::LifeRatio { op, value } => {
                let value_q32 =
                    decimal_to_q32_trunc(*value).map_err(|e| format!("{who}.guard.value: {e}"))?;
                if !(0.0..=1.0).contains(value) {
                    return Err(format!("{who}: life_ratio value must be in [0, 1]"));
                }
                Ok(CompiledGuard::LifeRatio { op: *op, value_q32 })
            }
            Self::Timer {
                slot,
                op,
                value,
                exact,
                after_step,
            } => {
                let value_q32 =
                    decimal_to_q32_trunc(*value).map_err(|e| format!("{who}.guard.value: {e}"))?;
                Ok(CompiledGuard::Timer {
                    slot: *slot,
                    op: *op,
                    value_q32,
                    exact: *exact,
                    after_step: *after_step,
                })
            }
            Self::HitContext {
                main_skill,
                extra_skill,
                allow_secondary,
                max_window,
                max_distance,
            } => {
                if !main_skill && !extra_skill {
                    return Err(format!(
                        "{who}: hit_context must allow at least one of main_skill or extra_skill"
                    ));
                }
                let max_window_q32 = max_window
                    .map(|v| {
                        let q = decimal_to_q32_trunc(v)
                            .map_err(|e| format!("{who}.guard.max_window: {e}"))?;
                        if q <= 0 {
                            return Err(format!("{who}: hit_context.max_window must be > 0"));
                        }
                        Ok(q)
                    })
                    .transpose()?;
                let max_distance_q32 = max_distance
                    .map(|v| {
                        let q = decimal_to_q32_trunc(v)
                            .map_err(|e| format!("{who}.guard.max_distance: {e}"))?;
                        if q < 0 {
                            return Err(format!("{who}: hit_context.max_distance must be >= 0"));
                        }
                        Ok(q)
                    })
                    .transpose()?;
                Ok(CompiledGuard::HitContext {
                    main_skill: *main_skill,
                    extra_skill: *extra_skill,
                    allow_secondary: *allow_secondary,
                    max_window_q32,
                    max_distance_q32,
                })
            }
        }
    }
}

impl BehaviorActionSpec {
    #[allow(clippy::too_many_lines)]
    fn compile(&self, who: &str) -> Result<CompiledBehaviorAction, String> {
        match self {
            Self::SetCounter { value } => Ok(CompiledBehaviorAction::SetCounter {
                value: i32::try_from(*value)
                    .map_err(|_| format!("{who}.value: out of i32 range"))?,
            }),
            Self::AddCounter { by } => Ok(CompiledBehaviorAction::AddCounter {
                by: i32::try_from(*by).map_err(|_| format!("{who}.by: out of i32 range"))?,
            }),
            Self::SetCounterLinear { base, step } => Ok(CompiledBehaviorAction::SetCounterLinear {
                base: i32::try_from(*base).map_err(|_| format!("{who}.base: out of i32 range"))?,
                step: i32::try_from(*step).map_err(|_| format!("{who}.step: out of i32 range"))?,
            }),
            Self::AddCycles { by } => Ok(CompiledBehaviorAction::AddCycles {
                by: i32::try_from(*by).map_err(|_| format!("{who}.by: out of i32 range"))?,
            }),
            Self::SpawnTemporaryShield { radius, energy } => {
                let radius_q32 =
                    decimal_to_q32_trunc(*radius).map_err(|e| format!("{who}.radius: {e}"))?;
                if radius_q32 <= 0 {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                validate_positive_shield_energy(who, "energy", energy)?;
                Ok(CompiledBehaviorAction::SpawnTemporaryShield {
                    radius_q32,
                    energy: energy.clone(),
                })
            }
            Self::SetTimer { slot, value } => {
                let value_q32 =
                    decimal_to_q32_trunc(*value).map_err(|e| format!("{who}.value: {e}"))?;
                Ok(CompiledBehaviorAction::SetTimer {
                    slot: *slot,
                    value_q32,
                })
            }
            Self::AdvanceTimer { slot } => Ok(CompiledBehaviorAction::AdvanceTimer { slot: *slot }),
            Self::HealSelf { life_rate, flat } => {
                let life_rate_q32 = decimal_to_q32_trunc(*life_rate)
                    .map_err(|e| format!("{who}.life_rate: {e}"))?;
                if life_rate_q32 < 0 {
                    return Err(format!("{who}.life_rate: must be >= 0"));
                }
                let flat_val = flat.unwrap_or(0);
                if flat_val < 0 || i32::try_from(flat_val).is_err() {
                    return Err(format!("{who}.flat: must be in 0..=i32::MAX"));
                }
                if life_rate_q32 == 0 && flat_val == 0 {
                    return Err(format!(
                        "{who}: heal_self requires positive life_rate or flat"
                    ));
                }
                Ok(CompiledBehaviorAction::HealSelf {
                    life_rate_q32,
                    flat: flat_val,
                })
            }
            Self::HealArea {
                range,
                flat_heal,
                max_life_rate,
                units_only,
                include_air,
                include_enemies,
            } => {
                let range_q32 =
                    decimal_to_q32_trunc(*range).map_err(|e| format!("{who}.range: {e}"))?;
                if range_q32 <= 0 {
                    return Err(format!("{who}.range: must quantize to > 0"));
                }
                validate_non_negative_int_curve(who, "flat_heal", flat_heal)?;
                let max_life_rate_q32 = decimal_to_q32_trunc(*max_life_rate)
                    .map_err(|e| format!("{who}.max_life_rate: {e}"))?;
                if max_life_rate_q32 < 0 {
                    return Err(format!("{who}.max_life_rate: must be >= 0"));
                }
                if !units_only {
                    return Err(format!(
                        "{who}.units_only: heal_area with units_only: false (building healing) is not supported in this simulator stage"
                    ));
                }
                let flat_has_pos = match flat_heal {
                    ScalarOrByLevel::Scalar(v) => *v > 0,
                    ScalarOrByLevel::ByLevel(vs) => vs.iter().any(|&v| v > 0),
                };
                if max_life_rate_q32 == 0 && !flat_has_pos {
                    return Err(format!(
                        "{who}: heal_area requires positive flat_heal or max_life_rate"
                    ));
                }
                Ok(CompiledBehaviorAction::HealArea {
                    range_q32,
                    flat_heal: flat_heal.clone(),
                    max_life_rate_q32,
                    units_only: *units_only,
                    include_air: *include_air,
                    include_enemies: *include_enemies,
                })
            }
            Self::RecycleWreckageHeal {} => Ok(CompiledBehaviorAction::RecycleWreckageHeal),
            Self::DetonateTarget {
                damage_base,
                range,
                include_allies,
                scale_with_modifiers,
            } => {
                if *damage_base <= 0 || i32::try_from(*damage_base).is_err() {
                    return Err(format!("{who}.damage_base: must be in 1..=i32::MAX"));
                }
                let range_q32 =
                    decimal_to_q32_trunc(*range).map_err(|e| format!("{who}.range: {e}"))?;
                if range_q32 <= 0 {
                    return Err(format!("{who}.range: must quantize to > 0"));
                }
                Ok(CompiledBehaviorAction::DetonateTarget {
                    damage_base: *damage_base,
                    range_q32,
                    include_allies: *include_allies,
                    scale_with_modifiers: *scale_with_modifiers,
                })
            }
            Self::CollapseTeamIfLastAnchor { reason } => {
                Ok(CompiledBehaviorAction::CollapseTeamIfLastAnchor { reason: *reason })
            }
            Self::SpawnTerrain {
                terrain,
                radius,
                life_time,
                rounds,
                remote_damage_reduction,
                buff,
            } => {
                if *terrain == TerrainKind::Oil {
                    return Err(format!(
                        "{who}.terrain: behavior spawn_terrain does not support oil"
                    ));
                }
                let radius_q32 =
                    decimal_to_q32_trunc(*radius).map_err(|e| format!("{who}.radius: {e}"))?;
                if radius_q32 <= 0 {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                let life_time_q32 = life_time
                    .map(|lt| {
                        let q = decimal_to_q32_trunc(lt)
                            .map_err(|e| format!("{who}.life_time: {e}"))?;
                        if q <= 0 {
                            return Err(format!("{who}.life_time: must quantize to > 0"));
                        }
                        Ok(q)
                    })
                    .transpose()?;
                if let Some(r) = rounds
                    && *r == 0
                {
                    return Err(format!("{who}.rounds: must be >= 1"));
                }
                if life_time_q32.is_some() == rounds.is_some() {
                    return Err(format!(
                        "{who}: spawn_terrain requires exactly one of life_time and rounds"
                    ));
                }
                let remote_damage_reduction_q32 = match remote_damage_reduction {
                    Some(v) => {
                        if !v.is_finite() || *v > 0.0 || *v < -1.0 {
                            return Err(format!(
                                "{who}.remote_damage_reduction: must be in [-1, 0]"
                            ));
                        }
                        decimal_to_q32_trunc(*v)
                            .map_err(|e| format!("{who}.remote_damage_reduction: {e}"))?
                    }
                    None => 0,
                };
                let compiled_buff = buff
                    .as_deref()
                    .map(|b| CompiledBehaviorBuff::compile(&format!("{who}.buff"), b).map(Box::new))
                    .transpose()?;
                Ok(CompiledBehaviorAction::SpawnTerrain {
                    kind: *terrain,
                    radius_q32,
                    life_time_q32,
                    rounds: *rounds,
                    remote_damage_reduction_q32,
                    buff: compiled_buff,
                })
            }
            Self::ClearTerrain {
                radius,
                add_collision_radius,
                kinds,
            } => {
                let radius_q32 =
                    decimal_to_q32_trunc(*radius).map_err(|e| format!("{who}.radius: {e}"))?;
                if radius_q32 <= 0 {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                if kinds.is_empty() {
                    return Err(format!("{who}.kinds: must not be empty"));
                }
                Ok(CompiledBehaviorAction::ClearTerrain {
                    radius_q32,
                    add_collision_radius: *add_collision_radius,
                    kinds: kinds.clone(),
                })
            }
        }
    }
}

impl BehaviorStatOverlaySpec {
    fn compile(&self, who: &str) -> Result<CompiledBehaviorStatOverlay, String> {
        let q32 = |field: &str, v: Option<f64>| {
            v.map(|raw| decimal_to_q32_trunc(raw).map_err(|e| format!("{who}.{field}: {e}")))
                .transpose()
        };
        if let Some(armor) = self.armor_add
            && armor < 0
        {
            return Err(format!("{who}.armor_add: must be >= 0"));
        }
        if let Some(count) = self.projectile_count_add
            && i32::try_from(count).is_err()
        {
            return Err(format!("{who}.projectile_count_add: out of i32 range"));
        }
        let compiled = CompiledBehaviorStatOverlay {
            max_life_rate_q32: q32("max_life_rate", self.max_life_rate)?,
            armor_add: self.armor_add,
            amplify_damage_rate_q32: q32("amplify_damage_rate", self.amplify_damage_rate)?,
            move_speed_add_q32: q32("move_speed_add", self.move_speed_add)?,
            move_speed_rate_q32: q32("move_speed_rate", self.move_speed_rate)?,
            damage_rate_q32: q32("damage_rate", self.damage_rate)?,
            attack_range_add_q32: q32("attack_range_add", self.attack_range_add)?,
            attack_range_rate_q32: q32("attack_range_rate", self.attack_range_rate)?,
            attack_interval_add_q32: q32("attack_interval_add", self.attack_interval_add)?,
            attack_interval_rate_q32: q32("attack_interval_rate", self.attack_interval_rate)?,
            splash_range_add_q32: q32("splash_range_add", self.splash_range_add)?,
            min_attack_range_add_q32: q32("min_attack_range_add", self.min_attack_range_add)?,
            projectile_speed_add_q32: q32("projectile_speed_add", self.projectile_speed_add)?,
            projectile_count_add: self.projectile_count_add,
            projectile_release_interval_add_q32: q32(
                "projectile_release_interval_add",
                self.projectile_release_interval_add,
            )?,
            projectile_scatter_radius_add_q32: q32(
                "projectile_scatter_radius_add",
                self.projectile_scatter_radius_add,
            )?,
            projectile_life_rate_q32: q32("projectile_life_rate", self.projectile_life_rate)?,
        };
        if compiled.is_noop() {
            return Err(format!(
                "{who}: stat_modifiers overlay must specify at least one non-zero modifier"
            ));
        }
        Ok(compiled)
    }
}

impl BehaviorOverlaySpec {
    fn compile(&self, who: &str) -> Result<CompiledBehaviorOverlay, String> {
        match self {
            Self::RvoTeamRadius { radius } => {
                let radius_q32 =
                    decimal_to_q32_trunc(*radius).map_err(|e| format!("{who}.radius: {e}"))?;
                if radius_q32 <= 0 {
                    return Err(format!("{who}: rvo_team_radius.radius must be > 0"));
                }
                Ok(CompiledBehaviorOverlay::RvoTeamRadius { radius_q32 })
            }
            Self::StatModifiers(stats) => Ok(CompiledBehaviorOverlay::StatModifiers(Box::new(
                stats.compile(who)?,
            ))),
            Self::Visibility { visibility } => Ok(CompiledBehaviorOverlay::Visibility {
                visibility: *visibility,
            }),
            Self::ScaledStatModifiers {
                damage_rate_per_counter,
            } => {
                let damage_rate_per_counter_q32 = decimal_to_q32_trunc(*damage_rate_per_counter)
                    .map_err(|e| format!("{who}.damage_rate_per_counter: {e}"))?;
                if damage_rate_per_counter_q32 == 0 {
                    return Err(format!(
                        "{who}: scaled_stat_modifiers.damage_rate_per_counter must be non-zero"
                    ));
                }
                Ok(CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                })
            }
            Self::TeamAnchor {} => Ok(CompiledBehaviorOverlay::TeamAnchor),
        }
    }
}

impl BehaviorMachineSpec {
    /// Validates and compiles a concrete behavior machine into [`CompiledBehavior`].
    ///
    /// # Errors
    ///
    /// Returns an error on invalid state slugs/references, empty states, bad
    /// guard/overlay bounds, or duplicate `rvo_team_radius` overlays in one state.
    #[allow(clippy::too_many_lines)]
    pub fn compile(&self, who: &str) -> Result<CompiledBehavior, String> {
        if self.states.is_empty() {
            return Err(format!("{who}: behavior states must not be empty"));
        }
        let mut state_indices: BTreeMap<&str, usize> = BTreeMap::new();
        let mut states = Vec::with_capacity(self.states.len());
        for (state_slug, state) in &self.states {
            if !is_valid_skill_slug(state_slug) {
                return Err(format!("{who}: invalid behavior state slug {state_slug:?}"));
            }
            let idx = states.len();
            state_indices.insert(state_slug.as_str(), idx);
            let (mut rvo_count, mut vis_count, mut anchor_count) = (0usize, 0usize, 0usize);
            let mut overlays = Vec::with_capacity(state.overlays.len());
            for (ov_idx, ov) in state.overlays.iter().enumerate() {
                let compiled =
                    ov.compile(&format!("{who} state {state_slug:?} overlay[{ov_idx}]"))?;
                match compiled {
                    CompiledBehaviorOverlay::RvoTeamRadius { .. } => {
                        rvo_count += 1;
                        if rvo_count > 1 {
                            return Err(format!(
                                "{who} state {state_slug:?}: cannot declare multiple rvo_team_radius overlays"
                            ));
                        }
                    }
                    CompiledBehaviorOverlay::Visibility { .. } => {
                        vis_count += 1;
                        if vis_count > 1 {
                            return Err(format!(
                                "{who} state {state_slug:?}: cannot declare multiple visibility overlays"
                            ));
                        }
                    }
                    CompiledBehaviorOverlay::TeamAnchor => {
                        anchor_count += 1;
                        if anchor_count > 1 {
                            return Err(format!(
                                "{who} state {state_slug:?}: cannot declare multiple team_anchor overlays"
                            ));
                        }
                    }
                    _ => {}
                }
                overlays.push(compiled);
            }
            let on_enter = state
                .on_enter
                .iter()
                .enumerate()
                .map(|(act_idx, act)| {
                    let act_who = format!("{who} state {state_slug:?} on_enter[{act_idx}]");
                    let compiled = act.compile(&act_who)?;
                    validate_action_hook_placement(&act_who, None, &compiled)?;
                    Ok(compiled)
                })
                .collect::<Result<Vec<_>, String>>()?;
            states.push(CompiledBehaviorState {
                name: state_slug.clone(),
                overlays,
                on_enter,
            });
        }
        let Some(&initial_state) = state_indices.get(self.initial.as_str()) else {
            return Err(format!(
                "{who}: initial state {:?} is not declared in states",
                self.initial
            ));
        };
        let state_names: BTreeSet<&str> = state_indices.keys().copied().collect();
        let mut transitions = Vec::with_capacity(self.transitions.len());
        for (idx, tr) in self.transitions.iter().enumerate() {
            let tr_who = format!("{who} transition[{idx}]");
            validate_transition_from_names(&tr_who, &tr.from, &state_names)?;
            let from = match &tr.from {
                TransitionFrom::Single(s) if s == "*" => CompiledTransitionFrom::Any,
                TransitionFrom::Single(s) => {
                    CompiledTransitionFrom::States(vec![state_indices[s.as_str()]])
                }
                TransitionFrom::Many(list) => {
                    let mut indices = Vec::with_capacity(list.len());
                    for s in list {
                        let i = state_indices[s.as_str()];
                        if !indices.contains(&i) {
                            indices.push(i);
                        }
                    }
                    CompiledTransitionFrom::States(indices)
                }
            };
            let Some(&to) = state_indices.get(tr.to.as_str()) else {
                return Err(format!("{tr_who}: unknown target state {:?}", tr.to));
            };
            let guard = match &tr.guard {
                Some(g) => g.compile(&tr_who, 0)?,
                None => CompiledGuard::Always,
            };
            let actions = tr
                .actions
                .iter()
                .enumerate()
                .map(|(act_idx, act)| {
                    let act_who = format!("{tr_who} action[{act_idx}]");
                    let compiled = act.compile(&act_who)?;
                    validate_action_hook_placement(&act_who, Some(tr.on), &compiled)?;
                    Ok(compiled)
                })
                .collect::<Result<Vec<_>, String>>()?;
            transitions.push(CompiledBehaviorTransition {
                from,
                on: tr.on,
                guard,
                actions,
                to,
            });
        }
        Ok(CompiledBehavior {
            emp_policy: self.emp_policy,
            initial_state,
            states,
            transitions,
        })
    }
}

/// Validates fail-closed that context- or event-requiring behavior actions are
/// only declared on lifecycle hooks that supply their required runtime context
/// and event sink (`hook == None` denotes state `on_enter`).
fn validate_action_hook_placement(
    who: &str,
    hook: Option<BehaviorHook>,
    action: &CompiledBehaviorAction,
) -> Result<(), String> {
    match action {
        CompiledBehaviorAction::HealSelf { .. } | CompiledBehaviorAction::HealArea { .. } => {
            if !matches!(
                hook,
                Some(
                    BehaviorHook::OnPostDeploymentTick
                        | BehaviorHook::OnLateHealingTick
                        | BehaviorHook::OnLethalHit
                        | BehaviorHook::OnHitTargetDied
                )
            ) {
                return Err(format!(
                    "{who}: healing actions require an event-emitting hook \
                     (on_post_deployment_tick, on_late_healing_tick, on_lethal_hit, or on_hit_target_died)"
                ));
            }
        }
        CompiledBehaviorAction::RecycleWreckageHeal => {
            if hook != Some(BehaviorHook::OnHitTargetDied) {
                return Err(format!(
                    "{who}: recycle_wreckage_heal is only valid on on_hit_target_died transitions"
                ));
            }
        }
        CompiledBehaviorAction::DetonateTarget { .. } => {
            if hook != Some(BehaviorHook::OnLethalHit) {
                return Err(format!(
                    "{who}: detonate_target is only valid on on_lethal_hit transitions"
                ));
            }
        }
        CompiledBehaviorAction::CollapseTeamIfLastAnchor { .. } => {
            if !matches!(
                hook,
                Some(BehaviorHook::OnDeath | BehaviorHook::OnTeamChanged)
            ) {
                return Err(format!(
                    "{who}: collapse_team_if_last_anchor is only valid on on_death or on_team_changed transitions"
                ));
            }
        }
        CompiledBehaviorAction::SpawnTerrain { .. } => {
            if !matches!(
                hook,
                Some(BehaviorHook::OnEmergeFinish | BehaviorHook::OnDeath)
            ) {
                return Err(format!(
                    "{who}: spawn_terrain is only valid on on_emerge_finish or on_death transitions"
                ));
            }
        }
        CompiledBehaviorAction::ClearTerrain { .. } => {
            if hook != Some(BehaviorHook::OnPostCollisionTick) {
                return Err(format!(
                    "{who}: clear_terrain is only valid on on_post_collision_tick transitions"
                ));
            }
        }
        CompiledBehaviorAction::SetCounter { .. }
        | CompiledBehaviorAction::AddCounter { .. }
        | CompiledBehaviorAction::SetCounterLinear { .. }
        | CompiledBehaviorAction::AddCycles { .. }
        | CompiledBehaviorAction::SpawnTemporaryShield { .. }
        | CompiledBehaviorAction::SetTimer { .. }
        | CompiledBehaviorAction::AdvanceTimer { .. } => {}
    }
    Ok(())
}

impl BehaviorTemplateSpec {
    /// Visits every [`BuffSpec`] declared inside this template's actions.
    pub fn visit_buffs<'a>(&'a self, mut visit: impl FnMut(&'a BuffSpec)) {
        for state in self.states.values() {
            for act in &state.on_enter {
                if let BehaviorActionTemplateSpec::SpawnTerrain { buff: Some(b), .. } = act {
                    visit(b);
                }
            }
        }
        for tr in &self.transitions {
            for act in &tr.actions {
                if let BehaviorActionTemplateSpec::SpawnTerrain { buff: Some(b), .. } = act {
                    visit(b);
                }
            }
        }
    }
}

impl BehaviorEffect {
    /// Visits every [`BuffSpec`] declared inside an inline behavior machine.
    pub fn visit_inline_buffs<'a>(&'a self, mut visit: impl FnMut(&'a BuffSpec)) {
        let Self::Inline(machine) = self else {
            return;
        };
        for state in machine.states.values() {
            for act in &state.on_enter {
                if let BehaviorActionSpec::SpawnTerrain { buff: Some(b), .. } = act {
                    visit(b);
                }
            }
        }
        for tr in &machine.transitions {
            for act in &tr.actions {
                if let BehaviorActionSpec::SpawnTerrain { buff: Some(b), .. } = act {
                    visit(b);
                }
            }
        }
    }

    /// Expands (when referencing a template) and compiles this behavior effect
    /// into canonical [`CompiledBehavior`] IR.
    ///
    /// # Errors
    ///
    /// Returns an error if a referenced template is unknown, parameters fail
    /// strict type/completeness checks, or the resulting machine fails validation.
    pub fn compile(
        &self,
        who: &str,
        templates: &BTreeMap<String, BehaviorTemplateSpec>,
    ) -> Result<CompiledBehavior, String> {
        match self {
            Self::Template(inv) => {
                if !is_valid_skill_slug(&inv.template) {
                    return Err(format!(
                        "{who}: invalid behavior template slug {:?}",
                        inv.template
                    ));
                }
                let Some(tpl) = templates.get(&inv.template) else {
                    return Err(format!(
                        "{who}: references unknown behavior template {:?}",
                        inv.template
                    ));
                };
                let expanded = tpl.instantiate(who, &inv.params)?;
                expanded.compile(who)
            }
            Self::Inline(machine) => machine.compile(who),
        }
    }
}

// ============================================================================
// BehaviorSet & CompiledBehaviorSet Registries
// ============================================================================

/// Deterministic owner key locating a compiled behavior effect in a [`PackRules`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BehaviorOwnerKey {
    Technology {
        unit: String,
        tech: String,
        effect_index: usize,
    },
    Equipment {
        slug: String,
        effect_index: usize,
    },
    Specialist {
        slug: String,
        effect_index: usize,
    },
    FacilityAction {
        slug: String,
        effect_index: usize,
    },
    FacilityUpgrade {
        slug: String,
        effect_index: usize,
    },
}

impl BehaviorOwnerKey {
    fn canonical_id(&self) -> String {
        match self {
            Self::Technology {
                unit,
                tech,
                effect_index,
            } => format!("tech:{unit}.{tech}#{effect_index}"),
            Self::Equipment { slug, effect_index } => format!("equipment:{slug}#{effect_index}"),
            Self::Specialist { slug, effect_index } => format!("specialist:{slug}#{effect_index}"),
            Self::FacilityAction { slug, effect_index } => {
                format!("facility_action:{slug}#{effect_index}")
            }
            Self::FacilityUpgrade { slug, effect_index } => {
                format!("facility_upgrade:{slug}#{effect_index}")
            }
        }
    }
}

/// Validated behavior template registry attached to a loaded [`crate::ModPack`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BehaviorSet {
    templates: BTreeMap<String, BehaviorTemplateSpec>,
}

impl BehaviorSet {
    /// Builds and validates the behavior template registry from [`PackRules`].
    ///
    /// # Errors
    ///
    /// Returns an error if any template in `rules.behaviors` fails validation.
    pub fn from_rules(rules: &PackRules) -> Result<Self, String> {
        for (slug, tpl) in &rules.behaviors {
            tpl.validate(slug)?;
        }
        Ok(Self {
            templates: rules.behaviors.clone(),
        })
    }

    /// Returns `true` when no behavior templates are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    /// Returns all validated compile-time behavior templates keyed by slug.
    #[must_use]
    pub const fn templates(&self) -> &BTreeMap<String, BehaviorTemplateSpec> {
        &self.templates
    }

    /// Validates templates and compiles every `Effect::Behavior` across `rules`
    /// into canonical [`CompiledBehavior`] IR (expanding all template calls at
    /// compile time).
    ///
    /// # Errors
    ///
    /// Returns an error if any template or `Effect::Behavior` fails validation
    /// or compilation.
    pub fn compile_for_rules(&self, rules: &PackRules) -> Result<CompiledBehaviorSet, String> {
        for (slug, tpl) in &rules.behaviors {
            tpl.validate(slug)?;
        }
        let mut machines = BTreeMap::new();

        for (unit_slug, unit) in &rules.units {
            for (tech_slug, tech) in &unit.technologies {
                for (idx, effect) in tech.effects.iter().enumerate() {
                    if let Effect::Behavior(beh) = effect {
                        let who = format!("unit {unit_slug} technology {tech_slug} effect[{idx}]");
                        let compiled = beh.compile(&who, &rules.behaviors)?;
                        machines.insert(
                            BehaviorOwnerKey::Technology {
                                unit: unit_slug.clone(),
                                tech: tech_slug.clone(),
                                effect_index: idx,
                            },
                            compiled,
                        );
                    }
                }
            }
        }
        for (slug, equip) in &rules.equipments {
            for (idx, effect) in equip.effects.iter().enumerate() {
                if let Effect::Behavior(beh) = effect {
                    let who = format!("equipment {slug} effect[{idx}]");
                    let compiled = beh.compile(&who, &rules.behaviors)?;
                    machines.insert(
                        BehaviorOwnerKey::Equipment {
                            slug: slug.clone(),
                            effect_index: idx,
                        },
                        compiled,
                    );
                }
            }
        }
        for (slug, spec) in &rules.specialists {
            for (idx, effect) in spec.effects.iter().enumerate() {
                if let Effect::Behavior(beh) = effect {
                    let who = format!("specialist {slug} effect[{idx}]");
                    let compiled = beh.compile(&who, &rules.behaviors)?;
                    machines.insert(
                        BehaviorOwnerKey::Specialist {
                            slug: slug.clone(),
                            effect_index: idx,
                        },
                        compiled,
                    );
                }
            }
        }
        for (slug, action) in &rules.facility_actions {
            for (idx, effect) in action.effects.iter().enumerate() {
                if let Effect::Behavior(beh) = effect {
                    let who = format!("facility_action {slug} effect[{idx}]");
                    let compiled = beh.compile(&who, &rules.behaviors)?;
                    machines.insert(
                        BehaviorOwnerKey::FacilityAction {
                            slug: slug.clone(),
                            effect_index: idx,
                        },
                        compiled,
                    );
                }
            }
        }
        for (slug, upgrade) in &rules.facility_upgrades {
            for (idx, effect) in upgrade.effects.iter().enumerate() {
                if let Effect::Behavior(beh) = effect {
                    let who = format!("facility_upgrade {slug} effect[{idx}]");
                    let compiled = beh.compile(&who, &rules.behaviors)?;
                    machines.insert(
                        BehaviorOwnerKey::FacilityUpgrade {
                            slug: slug.clone(),
                            effect_index: idx,
                        },
                        compiled,
                    );
                }
            }
        }

        let machine_ids = machines
            .keys()
            .map(BehaviorOwnerKey::canonical_id)
            .collect();
        Ok(CompiledBehaviorSet {
            machine_ids,
            machines,
        })
    }
}

/// Compiled declarative behavior registry produced from a [`BehaviorSet`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledBehaviorSet {
    machine_ids: Vec<String>,
    machines: BTreeMap<BehaviorOwnerKey, CompiledBehavior>,
}

impl CompiledBehaviorSet {
    /// Canonical identifiers of all compiled behavior machines in this pack.
    #[must_use]
    pub fn machine_ids(&self) -> &[String] {
        &self.machine_ids
    }

    /// Looks up a pre-compiled behavior machine by its owner key.
    #[must_use]
    pub fn get(&self, key: &BehaviorOwnerKey) -> Option<&CompiledBehavior> {
        self.machines.get(key)
    }

    /// Looks up the pre-compiled behavior machine for `(unit, tech, effect_index)`.
    #[must_use]
    pub fn technology_behavior(
        &self,
        unit: &str,
        tech: &str,
        effect_index: usize,
    ) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Technology {
            unit: unit.to_owned(),
            tech: tech.to_owned(),
            effect_index,
        })
    }

    /// Looks up the pre-compiled behavior machine for `(equipment_slug, effect_index)`.
    #[must_use]
    pub fn equipment_behavior(&self, slug: &str, effect_index: usize) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Equipment {
            slug: slug.to_owned(),
            effect_index,
        })
    }

    /// Looks up the pre-compiled behavior machine for `(specialist_slug, effect_index)`.
    #[must_use]
    pub fn specialist_behavior(
        &self,
        slug: &str,
        effect_index: usize,
    ) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Specialist {
            slug: slug.to_owned(),
            effect_index,
        })
    }

    /// Permanent preemption delay (Q32.32 seconds) for a unit skill slot, if any.
    #[must_use]
    pub const fn slot_permanent_preemption(&self, _unit_slug: &str, _slot_id: &str) -> Option<i64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DYNAMIC_RVO_TEMPLATE: &str = r#"{
        "params": {
            "move_radius": "meters",
            "near_target_threshold": "meters"
        },
        "initial": "spread",
        "states": {
            "spread": {
                "overlays": [
                    {"type": "rvo_team_radius", "radius": {"param": "move_radius"}}
                ]
            },
            "engaged": {}
        },
        "transitions": [
            {
                "from": "spread",
                "on": "on_post_move",
                "guard": {
                    "kind": "lock_target_edge_distance",
                    "op": "le",
                    "value": {"param": "near_target_threshold"}
                },
                "to": "engaged"
            },
            {
                "from": "engaged",
                "on": "on_post_move",
                "guard": {
                    "kind": "not",
                    "guard": {
                        "kind": "lock_target_edge_distance",
                        "op": "le",
                        "value": {"param": "near_target_threshold"}
                    }
                },
                "to": "spread"
            }
        ]
    }"#;

    #[test]
    fn terrain_actions_require_valid_lifetimes_masks_and_hooks() {
        let compile = |hook: &str, action: serde_json::Value| {
            let effect: BehaviorEffect = serde_json::from_value(serde_json::json!({
                "initial":"ready", "states":{"ready":{}},
                "transitions":[{"from":"ready","on":hook,"actions":[action],"to":"ready"}]
            }))
            .unwrap();
            effect.compile("test", &BTreeMap::new())
        };
        let mut spawn =
            serde_json::json!({"kind":"spawn_terrain","terrain":"acid","radius":5,"rounds":1});
        compile("on_death", spawn.clone()).unwrap();
        assert!(compile("on_pre_step", spawn.clone()).is_err());
        for (key, value) in [
            ("rounds", serde_json::json!(0)),
            ("radius", serde_json::json!(0)),
            ("life_time", serde_json::json!(1)),
            ("remote_damage_reduction", serde_json::json!(1)),
            ("terrain", serde_json::json!("oil")),
        ] {
            let mut bad = spawn.clone();
            bad[key] = value;
            assert!(compile("on_death", bad).is_err());
        }
        let oil_tpl: BehaviorTemplateSpec = serde_json::from_value(serde_json::json!({
            "params": {},
            "initial": "ready",
            "states": {"ready": {}},
            "transitions": [{
                "from": "ready",
                "on": "on_death",
                "actions": [{"kind": "spawn_terrain", "terrain": "oil", "radius": 5, "rounds": 1}],
                "to": "ready"
            }]
        }))
        .unwrap();
        assert!(oil_tpl.validate("oil_tpl").is_err());
        spawn.as_object_mut().unwrap().remove("rounds");
        assert!(compile("on_death", spawn.clone()).is_err());
        spawn["life_time"] = 2.into();
        compile("on_emerge_finish", spawn).unwrap();

        let mut clear = serde_json::json!({"kind":"clear_terrain","radius":5,"kinds":["fire"]});
        compile("on_post_collision_tick", clear.clone()).unwrap();
        assert!(compile("on_death", clear.clone()).is_err());
        clear["kinds"] = serde_json::json!([]);
        assert!(compile("on_post_collision_tick", clear).is_err());
    }

    #[test]
    fn template_expansion_matches_inline_compiled_ir_identically() {
        let tpl: BehaviorTemplateSpec =
            serde_json::from_str(DYNAMIC_RVO_TEMPLATE).expect("parse template");
        tpl.validate("dynamic_rvo_spacing")
            .expect("template validates");
        let mut templates = BTreeMap::new();
        templates.insert("dynamic_rvo_spacing".to_owned(), tpl);

        let from_template: BehaviorEffect = serde_json::from_str(
            r#"{
                "template": "dynamic_rvo_spacing",
                "params": {"move_radius": 3.4, "near_target_threshold": 25}
            }"#,
        )
        .expect("parse template ref");
        let inline: BehaviorEffect = serde_json::from_str(
            r#"{
                "initial": "spread",
                "states": {
                    "spread": {
                        "overlays": [{"type": "rvo_team_radius", "radius": 3.4}]
                    },
                    "engaged": {}
                },
                "transitions": [
                    {
                        "from": "spread",
                        "on": "on_post_move",
                        "guard": {"kind": "lock_target_edge_distance", "op": "le", "value": 25},
                        "to": "engaged"
                    },
                    {
                        "from": "engaged",
                        "on": "on_post_move",
                        "guard": {
                            "kind": "not",
                            "guard": {"kind": "lock_target_edge_distance", "op": "le", "value": 25}
                        },
                        "to": "spread"
                    }
                ]
            }"#,
        )
        .expect("parse inline");

        let compiled_tpl = from_template
            .compile("from_template", &templates)
            .expect("compile template");
        let compiled_inline = inline
            .compile("inline", &templates)
            .expect("compile inline");
        assert_eq!(compiled_tpl, compiled_inline);
        assert_eq!(compiled_tpl.emp_policy, BehaviorEmpPolicy::Suspend);
        assert_eq!(compiled_tpl.states.len(), 2);
        assert_eq!(compiled_tpl.transitions.len(), 2);
    }

    #[test]
    fn template_validation_and_expansion_reject_invalid_schemas_fail_closed() {
        let tpl: BehaviorTemplateSpec =
            serde_json::from_str(DYNAMIC_RVO_TEMPLATE).expect("parse template");
        let mut templates = BTreeMap::new();
        templates.insert("dynamic_rvo_spacing".to_owned(), tpl);

        // Unknown template, missing param, extra param, wrong-type param, non-positive radius, negative distance.
        for raw in [
            r#"{"template":"unknown","params":{}}"#,
            r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4}}"#,
            r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":25,"extra":1}}"#,
            r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":true,"near_target_threshold":25}}"#,
            r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":0,"near_target_threshold":25}}"#,
            r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":-1,"near_target_threshold":25}}"#,
            r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":-5}}"#,
        ] {
            let effect: BehaviorEffect = serde_json::from_str(raw).expect("parse call");
            assert!(
                effect.compile("bad_call", &templates).is_err(),
                "expected failure for {raw}"
            );
        }

        // Strict integer & boolean param type checking.
        let typed_tpl: BehaviorTemplateSpec = serde_json::from_str(
            r#"{
                "params": {"armor": "integer", "flag": "boolean"},
                "initial": "on",
                "states": {"on": {"overlays": [{"type": "stat_modifiers", "armor_add": {"param": "armor"}}]}},
                "transitions": []
            }"#,
        )
        .expect("parse typed template");
        typed_tpl.validate("typed").expect("validates");
        let mut typed_map = BTreeMap::new();
        typed_map.insert("typed".to_owned(), typed_tpl);
        let ok: BehaviorEffect =
            serde_json::from_str(r#"{"template":"typed","params":{"armor":50,"flag":true}}"#)
                .unwrap();
        assert!(ok.compile("ok", &typed_map).is_ok());
        for bad in [
            r#"{"template":"typed","params":{"armor":50.5,"flag":true}}"#,
            r#"{"template":"typed","params":{"armor":50,"flag":1}}"#,
            r#"{"template":"typed","params":{"armor":-1,"flag":true}}"#,
        ] {
            let eff: BehaviorEffect = serde_json::from_str(bad).unwrap();
            assert!(eff.compile("bad", &typed_map).is_err(), "reject {bad}");
        }

        // Undeclared param ref, wrong param dimension, invalid state refs, empty states, wildcard in list.
        for bad_tpl in [
            r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"rvo_team_radius","radius":{"param":"missing"}}]}},"transitions":[]}"#,
            r#"{"params":{"r":"seconds"},"initial":"a","states":{"a":{"overlays":[{"type":"rvo_team_radius","radius":{"param":"r"}}]}},"transitions":[]}"#,
            r#"{"params":{},"initial":"missing","states":{"a":{}},"transitions":[]}"#,
            r#"{"params":{},"initial":"a","states":{},"transitions":[]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":"missing","on":"on_pre_step","to":"a"}]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","to":"missing"}]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":["*","a"],"on":"on_pre_step","to":"a"}]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers"}]}},"transitions":[]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers","damage_rate":0}]}},"transitions":[]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers","projectile_count_add":2147483648}]}},"transitions":[]}"#,
            r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"rvo_team_radius","radius":2},{"type":"rvo_team_radius","radius":3}]}},"transitions":[]}"#,
        ] {
            let parsed: BehaviorTemplateSpec =
                serde_json::from_str(bad_tpl).expect("deserialize bad template");
            assert!(
                parsed.validate("bad").is_err(),
                "expected template validation failure for {bad_tpl}"
            );
        }

        // Mixing template & inline fields or injecting unknown fields (including on empty
        // guard variants) fails closed during deserialization.
        assert!(
            serde_json::from_str::<BehaviorEffect>(
                r#"{"template":"x","initial":"a","states":{"a":{}}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<BehaviorTemplateSpec>(
                r#"{"initial":"a","states":{"a":{}},"machine":{}}"#
            )
            .is_err()
        );
        for bad_guard in [
            r#"{"kind":"always","guard":{"kind":"always"}}"#,
            r#"{"kind":"has_lock_target","extra":1}"#,
            r#"{"kind":"emp_disabled","foo":true}"#,
        ] {
            assert!(
                serde_json::from_str::<BehaviorGuardSpec>(bad_guard).is_err(),
                "expected BehaviorGuardSpec to reject unknown fields: {bad_guard}"
            );
            assert!(
                serde_json::from_str::<BehaviorGuardTemplateSpec>(bad_guard).is_err(),
                "expected BehaviorGuardTemplateSpec to reject unknown fields: {bad_guard}"
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn charged_damage_reduction_and_hit_counter_shield_templates_compile_and_reject_bad_args() {
        let charged_tpl: BehaviorTemplateSpec = serde_json::from_str(
            r#"{
                "params": {"charges": "integer", "damage_taken_rate": "rate"},
                "initial": "charged",
                "emp_policy": "suspend",
                "states": {
                    "charged": {
                        "on_enter": [{"kind": "set_counter", "value": {"param": "charges"}}],
                        "overlays": [
                            {"type": "stat_modifiers", "amplify_damage_rate": {"param": "damage_taken_rate"}}
                        ]
                    },
                    "depleted": {}
                },
                "transitions": [
                    {
                        "from": "charged",
                        "on": "on_damaged",
                        "guard": {"kind": "counter", "op": "le", "value": 1},
                        "actions": [{"kind": "set_counter", "value": 0}],
                        "to": "depleted"
                    },
                    {
                        "from": "charged",
                        "on": "on_damaged",
                        "guard": {"kind": "counter", "op": "gt", "value": 1},
                        "actions": [{"kind": "add_counter", "by": -1}],
                        "to": "charged"
                    }
                ]
            }"#,
        )
        .expect("parse charged template");
        charged_tpl
            .validate("charged_damage_reduction")
            .expect("validate charged template");

        let hit_counter_tpl: BehaviorTemplateSpec = serde_json::from_str(
            r#"{
                "params": {
                    "first_hits": "integer",
                    "hits_step": "integer",
                    "max_spawns": "integer",
                    "radius": "meters",
                    "energy": "integer_curve"
                },
                "initial": "counting",
                "emp_policy": "suspend",
                "states": {
                    "counting": {
                        "on_enter": [{"kind": "set_counter", "value": {"param": "first_hits"}}]
                    },
                    "exhausted": {}
                },
                "transitions": [
                    {
                        "from": "counting",
                        "on": "on_primary_hit",
                        "guard": {
                            "kind": "all",
                            "guards": [
                                {"kind": "counter", "op": "le", "value": 1},
                                {"kind": "cycles", "op": "lt", "value": {"param": "max_spawns"}}
                            ]
                        },
                        "actions": [
                            {"kind": "spawn_temporary_shield", "radius": {"param": "radius"}, "energy": {"param": "energy"}},
                            {"kind": "add_cycles", "by": 1},
                            {"kind": "set_counter_linear", "base": {"param": "first_hits"}, "step": {"param": "hits_step"}}
                        ],
                        "to": "counting"
                    },
                    {
                        "from": "counting",
                        "on": "on_primary_hit",
                        "guard": {"kind": "counter", "op": "gt", "value": 1},
                        "actions": [{"kind": "add_counter", "by": -1}],
                        "to": "counting"
                    }
                ]
            }"#,
        )
        .expect("parse hit_counter template");
        hit_counter_tpl
            .validate("hit_counter_spawn_shield")
            .expect("validate hit_counter template");

        let mut templates = BTreeMap::new();
        templates.insert("charged_damage_reduction".to_owned(), charged_tpl);
        templates.insert("hit_counter_spawn_shield".to_owned(), hit_counter_tpl);

        let reactive: BehaviorEffect = serde_json::from_str(
            r#"{"template":"charged_damage_reduction","params":{"charges":7,"damage_taken_rate":-0.8}}"#,
        )
        .expect("parse reactive call");
        let compiled_reactive = reactive
            .compile("reactive", &templates)
            .expect("compile reactive");
        assert_eq!(compiled_reactive.states.len(), 2);
        assert_eq!(compiled_reactive.transitions.len(), 2);

        let accumulator: BehaviorEffect = serde_json::from_str(
            r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[2500,5000,7500]}}"#,
        )
        .expect("parse accumulator call");
        let compiled_acc = accumulator
            .compile("accumulator", &templates)
            .expect("compile accumulator");
        assert_eq!(compiled_acc.transitions[0].on, BehaviorHook::OnPrimaryHit);

        // Fail-closed checks: empty energy list, non-positive energy, non-positive radius, float energy.
        for bad in [
            r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[]}}"#,
            r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[2500,0]}}"#,
            r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":0,"energy":2500}}"#,
            r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":2500.5}}"#,
        ] {
            let eff: BehaviorEffect = serde_json::from_str(bad).expect("parse bad call");
            assert!(
                eff.compile("bad", &templates).is_err(),
                "expected failure for {bad}"
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn phase6_behavior_primitives_compile_compute_hit_windows_and_fail_closed() {
        // 1. Timer, bool_param folding, life_below_max, underground, heal_self.
        let recovery_tpl: BehaviorTemplateSpec = serde_json::from_str(
            r#"{
                "params": {
                    "start_time": "seconds",
                    "interval": "seconds",
                    "life_rate": "rate",
                    "underground_only": "boolean"
                },
                "initial": "warmup",
                "states": {
                    "warmup": {
                        "on_enter": [
                            {"kind": "set_timer", "slot": "delay", "value": -1.0},
                            {"kind": "set_timer", "slot": "primary", "value": 0.0}
                        ]
                    }
                },
                "transitions": [
                    {
                        "from": "warmup",
                        "on": "on_post_deployment_tick",
                        "guard": {
                            "kind": "all",
                            "guards": [
                                {"kind": "life_below_max"},
                                {
                                    "kind": "any",
                                    "guards": [
                                        {"kind": "not", "guard": {"kind": "bool_param", "value": {"param": "underground_only"}}},
                                        {"kind": "underground"}
                                    ]
                                },
                                {"kind": "timer", "slot": "delay", "op": "ge", "value": {"param": "start_time"}, "after_step": true},
                                {"kind": "timer", "slot": "primary", "op": "ge", "value": {"param": "interval"}, "after_step": true}
                            ]
                        },
                        "actions": [
                            {"kind": "set_timer", "slot": "primary", "value": 0.0},
                            {"kind": "heal_self", "life_rate": {"param": "life_rate"}}
                        ],
                        "to": "warmup"
                    }
                ]
            }"#,
        )
        .expect("parse recovery template");
        recovery_tpl.validate("auto_recovery").expect("validates");
        let mut templates = BTreeMap::new();
        templates.insert("auto_recovery".to_owned(), recovery_tpl);

        let rec_call: BehaviorEffect = serde_json::from_str(
            r#"{"template":"auto_recovery","params":{"start_time":0,"interval":0.1,"life_rate":0.0045,"underground_only":false}}"#,
        )
        .unwrap();
        let rec_ir = rec_call.compile("rec", &templates).expect("compile rec");
        assert!(rec_ir.subscribes_hook(BehaviorHook::OnPostDeploymentTick));
        assert_eq!(rec_ir.hit_history_window_q32(), None);

        // 2. Bounded vs unbounded hit_history_window_q32.
        let bounded: BehaviorEffect = serde_json::from_str(
            r#"{
                "initial": "tracking",
                "states": {"tracking": {}},
                "transitions": [{
                    "from": "tracking",
                    "on": "on_hit_target_died",
                    "guard": {
                        "kind": "all",
                        "guards": [
                            {"kind": "life_below_max"},
                            {"kind": "hit_context", "max_window": 2.0, "max_distance": 15.0}
                        ]
                    },
                    "actions": [{"kind": "recycle_wreckage_heal"}],
                    "to": "tracking"
                }]
            }"#,
        )
        .unwrap();
        let bounded_ir = bounded.compile("bounded", &templates).unwrap();
        assert_eq!(bounded_ir.hit_history_window_q32(), Some(Some(2_i64 << 32)));

        let unbounded: BehaviorEffect = serde_json::from_str(
            r#"{
                "initial": "active",
                "emp_policy": "explicit",
                "states": {
                    "active": {
                        "overlays": [{"type": "scaled_stat_modifiers", "damage_rate_per_counter": 0.1}]
                    }
                },
                "transitions": [{
                    "from": "active",
                    "on": "on_hit_target_killed",
                    "actions": [{"kind": "add_counter", "by": 1}],
                    "to": "active"
                }]
            }"#,
        )
        .unwrap();
        let unbounded_ir = unbounded.compile("unbounded", &templates).unwrap();
        assert_eq!(unbounded_ir.hit_history_window_q32(), Some(None));

        // 3. Fail-closed bounds on new guards, overlays, and actions.
        for bad_inline in [
            // life_ratio outside [0, 1]
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_damaged","guard":{"kind":"life_ratio","op":"le","value":1.5},"to":"a"}]}"#,
            // hit_context with both main_skill and extra_skill false
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":false,"extra_skill":false},"to":"a"}]}"#,
            // non-positive max_window
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_died","guard":{"kind":"hit_context","max_window":0},"to":"a"}]}"#,
            // negative max_distance
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_died","guard":{"kind":"hit_context","max_distance":-1},"to":"a"}]}"#,
            // duplicate visibility overlay
            r#"{"initial":"a","states":{"a":{"overlays":[{"type":"visibility","visibility":"stealth"},{"type":"visibility","visibility":"normal"}]}},"transitions":[]}"#,
            // duplicate team_anchor overlay
            r#"{"initial":"a","states":{"a":{"overlays":[{"type":"team_anchor"},{"type":"team_anchor"}]}},"transitions":[]}"#,
            // zero damage_rate_per_counter
            r#"{"initial":"a","states":{"a":{"overlays":[{"type":"scaled_stat_modifiers","damage_rate_per_counter":0}]}},"transitions":[]}"#,
            // zero heal_self
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_deployment_tick","actions":[{"kind":"heal_self","life_rate":0,"flat":0}],"to":"a"}]}"#,
            // zero heal_area
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_area","range":10,"flat_heal":0,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
            // non-positive detonate_target damage_base or range
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":0,"range":12,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":0,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
            // heal_area with units_only: false fails closed
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_area","range":10,"flat_heal":100,"max_life_rate":0,"units_only":false,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
            // heal_self on non-event hook or state on_enter fails closed
            r#"{"initial":"a","states":{"a":{"on_enter":[{"kind":"heal_self","life_rate":0.1}]}},"transitions":[]}"#,
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"heal_self","life_rate":0.1}],"to":"a"}]}"#,
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_damaged","actions":[{"kind":"heal_area","range":10,"flat_heal":100,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
            // recycle_wreckage_heal outside on_hit_target_died (e.g. on_hit_target_killed) fails closed
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_killed","actions":[{"kind":"recycle_wreckage_heal"}],"to":"a"}]}"#,
            // detonate_target outside on_lethal_hit fails closed
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_primary_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":12,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
            // collapse_team_if_last_anchor outside on_death / on_team_changed fails closed
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"collapse_team_if_last_anchor","reason":"dominion_core"}],"to":"a"}]}"#,
        ] {
            let eff: BehaviorEffect =
                serde_json::from_str(bad_inline).expect("parse bad inline machine");
            assert!(
                eff.compile("bad_inline", &templates).is_err(),
                "expected fail-closed rejection for {bad_inline}"
            );
        }
    }
}
