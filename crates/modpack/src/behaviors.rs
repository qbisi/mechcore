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
    pack_rules::{Effect, PackRules, ScalarOrByLevel, decimal_to_q32_trunc},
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

/// Deterministic lifecycle hook points where behavior transitions evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorHook {
    /// Stage 3: start of tick before unit updates and parallel prepared search.
    OnPreStep,
    /// Stage 4: immediately after unit motion update and before RVO integration.
    OnPostMove,
    /// Fired immediately on the victim unit when a hit removes actual HP (> 0).
    OnDamaged,
    /// Fired on the attacking unit when a primary main-skill hit completes.
    OnPrimaryHit,
    /// Stage 6: per-unit death cleanup (retraction follows transition).
    OnDeath,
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
    RvoTeamRadius { radius: ParamSlot<f64> },
    StatModifiers(Box<BehaviorStatOverlayTemplateSpec>),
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
    All { guards: Vec<Self> },
    Any { guards: Vec<Self> },
    Not { guard: Box<Self> },
    HasLockTarget {},
    LockTargetEdgeDistance { op: CompareOp, value: f64 },
    Counter { op: CompareOp, value: i64 },
    Cycles { op: CompareOp, value: i64 },
    EmpDisabled {},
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
    LockTargetEdgeDistance { op: CompareOp, value_q32: i64 },
    Counter { op: CompareOp, value: i32 },
    Cycles { op: CompareOp, value: i32 },
    EmpDisabled,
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
            Self::Always {} | Self::HasLockTarget {} | Self::EmpDisabled {} => Ok(()),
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
        }
    }
}

impl BehaviorActionTemplateSpec {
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
            let mut rvo_count = 0usize;
            for (idx, overlay) in state.overlays.iter().enumerate() {
                if matches!(overlay, BehaviorOverlayTemplateSpec::RvoTeamRadius { .. }) {
                    rvo_count += 1;
                    if rvo_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple rvo_team_radius overlays"
                        ));
                    }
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
        }
    }
}

impl BehaviorActionSpec {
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
            let mut rvo_count = 0usize;
            let mut overlays = Vec::with_capacity(state.overlays.len());
            for (ov_idx, ov) in state.overlays.iter().enumerate() {
                let compiled =
                    ov.compile(&format!("{who} state {state_slug:?} overlay[{ov_idx}]"))?;
                if matches!(compiled, CompiledBehaviorOverlay::RvoTeamRadius { .. }) {
                    rvo_count += 1;
                    if rvo_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple rvo_team_radius overlays"
                        ));
                    }
                }
                overlays.push(compiled);
            }
            let on_enter = state
                .on_enter
                .iter()
                .enumerate()
                .map(|(act_idx, act)| {
                    act.compile(&format!("{who} state {state_slug:?} on_enter[{act_idx}]"))
                })
                .collect::<Result<Vec<_>, _>>()?;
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
                .map(|(act_idx, act)| act.compile(&format!("{tr_who} action[{act_idx}]")))
                .collect::<Result<Vec<_>, _>>()?;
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

impl BehaviorEffect {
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
}
