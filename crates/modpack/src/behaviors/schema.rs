//! Unified declarative behavior AST shared by both compile-time templates
//! (`rules/behaviors/<slug>.fsm`) and inline `Effect::Behavior` machines.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::pack_rules::{BuffSpec, ScalarOrByLevel, TerrainKind, decimal_to_q32_trunc};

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
    pub(super) fn validate_for_type(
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

    pub(super) fn as_f64(
        &self,
        who: &str,
        name: &str,
        expected: BehaviorParamType,
    ) -> Result<f64, String> {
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

    pub(super) fn as_i64(&self, who: &str, name: &str) -> Result<i64, String> {
        self.validate_for_type(who, name, BehaviorParamType::Integer)?;
        match *self {
            Self::Int(v) => Ok(v),
            Self::Float(_) | Self::Bool(_) | Self::IntList(_) => unreachable!("validated above"),
        }
    }

    pub(super) fn as_int_curve(
        &self,
        who: &str,
        name: &str,
    ) -> Result<ScalarOrByLevel<i64>, String> {
        self.validate_for_type(who, name, BehaviorParamType::IntegerCurve)?;
        match self {
            Self::Int(v) => Ok(ScalarOrByLevel::Scalar(*v)),
            Self::IntList(vs) => Ok(ScalarOrByLevel::ByLevel(vs.clone())),
            Self::Float(_) | Self::Bool(_) => unreachable!("validated above"),
        }
    }

    pub(super) fn as_bool(&self, who: &str, name: &str) -> Result<bool, String> {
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

/// Typed scalar slot: either a parameter reference (templates only) or a
/// concrete literal (valid in both templates and inline machines).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamSlot<T> {
    Param(ParamRef),
    Literal(T),
}

impl<T> ParamSlot<T> {
    /// Wraps a concrete literal value in a [`ParamSlot`].
    #[must_use]
    pub const fn lit(value: T) -> Self {
        Self::Literal(value)
    }
}

impl ParamSlot<bool> {
    pub(super) const fn default_true() -> Self {
        Self::Literal(true)
    }

    pub(super) const fn default_false() -> Self {
        Self::Literal(false)
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &T"
    )]
    pub(super) const fn is_true(&self) -> bool {
        matches!(self, Self::Literal(true))
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &T"
    )]
    pub(super) const fn is_false(&self) -> bool {
        matches!(self, Self::Literal(false))
    }
}

/// Top-level state-machine category inside `rules/behaviors/<slug>.fsm`,
/// separating skill/combat behavior templates (`"skill"`, default) from unit
/// movement state-machine templates (`"movement"`, explicit).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorTemplateKind {
    /// Skill/combat behavior state machine (`rules/behaviors/<slug>.fsm`, default).
    #[default]
    Skill,
    /// Unit movement / locomotion state machine (`rules/behaviors/<slug>.fsm`, explicit `"kind": "movement"`).
    Movement,
}

impl BehaviorTemplateKind {
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &T"
    )]
    const fn is_skill(&self) -> bool {
        matches!(self, Self::Skill)
    }
}

impl<T> From<T> for ParamSlot<T> {
    fn from(value: T) -> Self {
        Self::Literal(value)
    }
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

/// Battle-start activation phase for a combat behavior machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorStartPhase {
    /// Activate before initial attack-interval sampling and target presearch
    /// (used by domain transitions whose physical/modifier domain updates must
    /// precede presearch and `S(0)`).
    Early,
    /// Activate after initial attack-interval sampling, target presearch, and
    /// deployment shield finalization (default for all standard behaviors).
    #[default]
    PostPresearch,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_start_phase(v: &BehaviorStartPhase) -> bool {
    *v == BehaviorStartPhase::PostPresearch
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
    Disappear,
    Stealth,
}

/// Target actor slot inspected by `has_target` and `target_distance` guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorTargetRef {
    Nearest,
    Attack,
    Lock,
}

/// Distance metric evaluated by `target_distance` guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorDistanceMetric {
    Edge2d,
    SignedEdge2d,
}

/// Relative domain selector (`base` unit domain vs `opposite` domain).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorDomainRef {
    Base,
    Opposite,
}

/// Unit death reason recorded when a `collapse_team_if_last_anchor` action fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorCollapseReason {
    DominionCore,
}

/// Stat basis used to compute self-detonation damage in [`BehaviorActionSpec::DetonateSelf`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorDamageBasis {
    Attack,
    MaxLife,
    CurrentLife,
}

/// Main-slot preemption lease kind acquired by [`BehaviorActionSpec::TryPreempt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorPreemptKind {
    Transient,
    Permanent,
}

/// Provider machine namespace for declarative cross-machine references.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorMachineKind {
    Movement,
}

impl BehaviorMachineKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Movement => "movement",
        }
    }
}

/// Reference to an event exported by a provider machine
/// (`{"machine": "movement", "event": "<slug>"}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineEventRef {
    pub machine: BehaviorMachineKind,
    pub event: String,
}

impl MachineEventRef {
    /// Creates a movement-provider event reference.
    #[must_use]
    pub fn movement(event: impl Into<String>) -> Self {
        Self {
            machine: BehaviorMachineKind::Movement,
            event: event.into(),
        }
    }
}

/// Reference to a read-only state exported by a provider machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineStateRef {
    pub machine: BehaviorMachineKind,
    pub state: String,
}

/// Event source triggering a behavior transition: either a built-in lifecycle
/// hook (string) or a provider-exported machine event object.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BehaviorTrigger {
    Hook(BehaviorHook),
    MachineEvent(MachineEventRef),
}

impl BehaviorTrigger {
    /// Creates a trigger subscribed to a provider-exported machine event.
    #[must_use]
    pub fn machine_event(machine: BehaviorMachineKind, event: impl Into<String>) -> Self {
        Self::MachineEvent(MachineEventRef {
            machine,
            event: event.into(),
        })
    }
}

impl From<BehaviorHook> for BehaviorTrigger {
    fn from(hook: BehaviorHook) -> Self {
        Self::Hook(hook)
    }
}

impl From<MachineEventRef> for BehaviorTrigger {
    fn from(event: MachineEventRef) -> Self {
        Self::MachineEvent(event)
    }
}

/// Parameter value inside a declarative `machine_action` call: either a
/// template parameter reference (`{"param": "<name>"}`) or a concrete scalar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MachineActionParamSlot {
    Param(ParamRef),
    Bool(bool),
    Int(i64),
    Float(f64),
}

impl From<ParamRef> for MachineActionParamSlot {
    fn from(param: ParamRef) -> Self {
        Self::Param(param)
    }
}

impl From<bool> for MachineActionParamSlot {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for MachineActionParamSlot {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for MachineActionParamSlot {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

/// Deterministic lifecycle hook points where behavior transitions evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorHook {
    /// Battle entry for non-travelling units (ordered by `start_phase`).
    OnFightStart,
    /// Mid-battle arrival (flank/ambush), summon join, or rebirth activation.
    OnUnitJoined,
    /// Scheduled callback timer fired at tick start (`update_timers`).
    OnTimerFired,
    /// Stage 3: start of tick before unit updates and parallel prepared search.
    OnPreStep,
    /// Stage 4: immediately after unit motion update and before RVO integration.
    OnPostMove,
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
    /// Stage 8c: FIFO deferred death-effect queue running before dead-unit buff
    /// teardown (e.g. death explosions and self-destruct blasts).
    OnDeferredDeath,
    /// Stage 6: fired after a unit dies for every living attacker with matching hit history.
    OnHitTargetDied,
    /// Fired immediately when a unit changes teams via conversion.
    OnTeamChanged,
    /// Stage 8d: post-rebirth / post-terrain tick hook ordered by update order
    /// (e.g. stationary siege idle countdown and withdrawal).
    OnPostTerrainTick,
    /// Stage 10a: after hit-history expiry and before crystal collisions,
    /// ordered by `(original_team, initial_z, initial_x, unit_id)`.
    OnPostHitExpiryTick,
    /// Stage 10b: post-death / post-collision tick hook (e.g. terrain clearing).
    OnPostCollisionTick,
    /// Stage 10c: post-death / post-collision late healing phase ordered by position.
    OnLateHealingTick,
    /// Stage 10: fight-ending teardown before final interval settlement.
    OnFightEnding,
    /// Stage 10: final fight-end teardown after interval settlement (retraction follows).
    OnFightEnd,
    /// Fired immediately before a specific technology's overlays are re-applied on EMP recovery.
    OnBeforeTechApply,
    /// Fired immediately after a specific technology's overlays are removed on EMP disable.
    OnAfterTechRemove,
    /// Fired immediately when EMP disables a unit's technologies (`Explicit` policy).
    OnEmpDisabled,
    /// Fired immediately when EMP stops disabling a unit's technologies (`Explicit` policy).
    OnEmpEnabled,
    /// Synchronous gate evaluated inside `may_start_attack` for an `fsm_controlled` slot.
    OnSlotStartCheck,
    /// Pre-update hook evaluated at the start of `update_skill` (e.g. magazine reload state machine).
    OnSlotPreUpdate,
    /// Fired when a skill slot initiates a blow before `schedule_blow` (start of windup).
    OnSlotAttackStarted,
    /// Fired when a skill slot commits a blow at release/start (`perform_attack`).
    OnSlotBlowCommitted,
    /// Fired when a skill slot completes an attack blow cycle (backswing/performer end).
    OnSlotCycleCompleted,
    /// Fired when a skill slot resets its in-fight attack data (e.g. fight exit / team change).
    OnSlotReset,
    /// Fired when an extra skill slot transitions from `Idle` to non-`Idle`.
    OnSlotLeaveIdle,
    /// Fired when an extra skill slot transitions from non-`Idle` to `Idle`.
    OnSlotEnterIdle,
    /// Fired at the end of a unit's skill updates, immediately before motion runs.
    OnPreemptiveCheck,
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
// Unified Behavior Machine & Template Schema
// ============================================================================

/// Guard predicate shared by behavior templates and inline machines.
///
/// Unit-like variants use empty struct syntax (`{}`) so `#[serde(deny_unknown_fields)]`
/// strictly rejects unexpected fields under internal tagging (`#[serde(tag = "kind")]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorGuardSpec {
    Compare {
        left: super::Expr,
        op: CompareOp,
        right: super::Expr,
        #[serde(default)]
        exact: bool,
    },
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
    EmpDisabled {},
    BoolParam {
        value: ParamSlot<bool>,
    },
    BoolLiteral {
        value: bool,
    },
    LifeBelowMax {},
    LifeRatio {
        op: CompareOp,
        value: ParamSlot<f64>,
    },
    InState {
        machine: BehaviorMachineKind,
        state: String,
    },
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
        #[serde(
            default = "ParamSlot::default_true",
            skip_serializing_if = "ParamSlot::is_true"
        )]
        main_skill: ParamSlot<bool>,
        #[serde(
            default = "ParamSlot::default_true",
            skip_serializing_if = "ParamSlot::is_true"
        )]
        extra_skill: ParamSlot<bool>,
        #[serde(
            default = "ParamSlot::default_true",
            skip_serializing_if = "ParamSlot::is_true"
        )]
        allow_secondary: ParamSlot<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_window: Option<ParamSlot<f64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_distance: Option<ParamSlot<f64>>,
    },
    SlotIs {
        slot: String,
    },
    SlotReloading {},
    CanPreempt {},
    HasPermanentPreemption {},
    MainAtRest {},
    SlotTargetInRange {
        slot: String,
    },
    SlotEnemiesInRadius {
        slot: String,
        radius: ParamSlot<f64>,
        min_count: ParamSlot<i64>,
    },
    Alive {},
    MainSearcherActive {},
    HasTarget {
        target: BehaviorTargetRef,
    },
    TargetDistance {
        target: BehaviorTargetRef,
        metric: BehaviorDistanceMetric,
        op: CompareOp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<ParamSlot<f64>>,
        #[serde(default, skip_serializing_if = "is_false")]
        to_main_range: bool,
    },
    HasSlot {
        slot: String,
    },
    DomainIs {
        domain: BehaviorDomainRef,
    },
    HasEnemyInMainRange {},
    FromTravel {},
    CombatActive {},
}

/// Deterministic side-effect action executed on state entry or transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorActionSpec {
    Assign {
        variable: String,
        value: super::Expr,
    },
    SetCounter {
        value: ParamSlot<i64>,
    },
    SetCounterSteps {
        duration: ParamSlot<f64>,
    },
    AddCounter {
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
        #[serde(
            default = "ParamSlot::default_false",
            skip_serializing_if = "ParamSlot::is_false"
        )]
        ignore_disable: ParamSlot<bool>,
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
        damage_base: ParamSlot<ScalarOrByLevel<i64>>,
        range: ParamSlot<f64>,
        include_allies: ParamSlot<bool>,
        scale_with_tower: ParamSlot<bool>,
    },
    DetonateSelf {
        damage_basis: BehaviorDamageBasis,
        multiplier: ParamSlot<f64>,
        radius: ParamSlot<f64>,
        include_allies: ParamSlot<bool>,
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
        #[serde(
            default = "ParamSlot::default_false",
            skip_serializing_if = "ParamSlot::is_false"
        )]
        add_collision_radius: ParamSlot<bool>,
        kinds: Vec<TerrainKind>,
    },
    AuthorizeSlotStart {},
    TryPreempt {
        slot: String,
        mode: BehaviorPreemptKind,
    },
    ReleasePreemption {
        slot: String,
    },
    ResetSlot {
        slot: String,
    },
    SetMotionDriver {
        slot: String,
    },
    EnterMotionIdle {},
    ApplySelfBuff {
        buff: Box<BuffSpec>,
    },
    MachineAction {
        machine: BehaviorMachineKind,
        action: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        params: BTreeMap<String, MachineActionParamSlot>,
    },
    ScheduleTimer {
        delay: ParamSlot<f64>,
        #[serde(
            default = "ParamSlot::default_false",
            skip_serializing_if = "ParamSlot::is_false"
        )]
        allow_dead: ParamSlot<bool>,
    },
    CancelTimers {},
    LockSlot {
        slot: String,
    },
    UnlockSlot {
        slot: String,
    },
    SetBodyEnabled {
        enabled: ParamSlot<bool>,
    },
    BeginSlotReload {
        slot: String,
    },
    FinishSlotReload {
        slot: String,
    },
    SetPhysicalDomain {
        domain: BehaviorDomainRef,
    },
    SetModifierDomain {
        domain: BehaviorDomainRef,
    },
    ClearCommand {},
}

/// Reversible stat overlay shared by templates and inline machines.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorStatOverlaySpec {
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

/// Reversible state overlay shared by templates and inline machines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorOverlaySpec {
    RvoTeamRadius {
        radius: ParamSlot<f64>,
    },
    StatModifiers(Box<BehaviorStatOverlaySpec>),
    Visibility {
        visibility: BehaviorVisibility,
    },
    ScaledStatModifiers {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        damage_rate_per_counter: ParamSlot<f64>,
    },
    TeamAnchor {},
    MotionStop {},
    ExportSiegeElapsed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
}

/// Single state inside a behavior template or inline machine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorStateSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<BehaviorOverlaySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_enter: Vec<BehaviorActionSpec>,
}

/// Transition declaration inside a behavior template or inline machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTransitionSpec {
    pub from: TransitionFrom,
    pub on: BehaviorTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<BehaviorGuardSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<BehaviorActionSpec>,
    pub to: String,
}

/// Compile-time typed skill/combat behavior template loaded from `rules/behaviors/<slug>.fsm`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTemplateSpec {
    /// Optional explicit template kind discriminator; defaults to `"skill"` and rejects `"movement"`.
    #[serde(default, skip_serializing_if = "BehaviorTemplateKind::is_skill")]
    pub kind: BehaviorTemplateKind,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, BehaviorParamType>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, BehaviorParamValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, super::LocalType>,
    pub initial: String,
    #[serde(default, skip_serializing_if = "is_default_emp_policy")]
    pub emp_policy: BehaviorEmpPolicy,
    #[serde(default, skip_serializing_if = "is_default_start_phase")]
    pub start_phase: BehaviorStartPhase,
    pub states: BTreeMap<String, BehaviorStateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<BehaviorTransitionSpec>,
}

/// Unified compile-time behavior template entry stored in `PackRules.behaviors`
/// (`rules/behaviors/<slug>.fsm`), discriminated by `"kind"`:
/// - `"skill"` (default when omitted) -> [`BehaviorTemplateSpec`]
/// - `"movement"` (explicit) -> [`super::MovementBehaviorTemplateSpec`]
#[derive(Debug, Clone, PartialEq)]
pub enum BehaviorTemplate {
    Skill(Box<BehaviorTemplateSpec>),
    Movement(Box<super::MovementBehaviorTemplateSpec>),
}

impl BehaviorTemplate {
    /// Returns the template's state-machine category.
    #[must_use]
    pub const fn kind(&self) -> BehaviorTemplateKind {
        match self {
            Self::Skill(_) => BehaviorTemplateKind::Skill,
            Self::Movement(_) => BehaviorTemplateKind::Movement,
        }
    }

    /// Returns the inner skill behavior template when `self` has kind `"skill"`.
    #[must_use]
    pub fn as_skill(&self) -> Option<&BehaviorTemplateSpec> {
        match self {
            Self::Skill(spec) => Some(spec),
            Self::Movement(_) => None,
        }
    }

    /// Returns the inner movement behavior template when `self` has kind `"movement"`.
    #[must_use]
    pub fn as_movement(&self) -> Option<&super::MovementBehaviorTemplateSpec> {
        match self {
            Self::Movement(spec) => Some(spec),
            Self::Skill(_) => None,
        }
    }

    /// Validates this template against its slug and category invariants.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, slug: &str) -> Result<(), String> {
        match self {
            Self::Skill(spec) => spec.validate(slug),
            Self::Movement(spec) => spec.validate(slug),
        }
    }

    /// Visits every [`BuffSpec`] declared inside this template (skill templates only).
    pub fn visit_buffs<'a>(&'a self, visit: impl FnMut(&'a BuffSpec)) {
        if let Self::Skill(spec) = self {
            spec.visit_buffs(visit);
        }
    }
}

impl From<BehaviorTemplateSpec> for BehaviorTemplate {
    fn from(spec: BehaviorTemplateSpec) -> Self {
        Self::Skill(Box::new(spec))
    }
}

impl From<super::MovementBehaviorTemplateSpec> for BehaviorTemplate {
    fn from(spec: super::MovementBehaviorTemplateSpec) -> Self {
        Self::Movement(Box::new(spec))
    }
}

impl Serialize for BehaviorTemplate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Skill(spec) => spec.serialize(serializer),
            Self::Movement(spec) => spec.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BehaviorTemplate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(obj) = value.as_object() else {
            return Err(serde::de::Error::custom(
                "behavior template must be a JSON object",
            ));
        };
        match obj.get("kind") {
            None => {
                let spec: BehaviorTemplateSpec =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::Skill(Box::new(spec)))
            }
            Some(serde_json::Value::String(kind)) if kind == "skill" => {
                let spec: BehaviorTemplateSpec =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::Skill(Box::new(spec)))
            }
            Some(serde_json::Value::String(kind)) if kind == "movement" => {
                let spec: super::MovementBehaviorTemplateSpec =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(Self::Movement(Box::new(spec)))
            }
            Some(other) => Err(serde::de::Error::custom(format!(
                "invalid behavior template kind {other}; expected \"skill\" or \"movement\""
            ))),
        }
    }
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
///
/// Shares the exact same state/transition AST as [`BehaviorTemplateSpec`],
/// rejecting any [`ParamSlot::Param`] reference fail-closed during compilation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorMachineSpec {
    pub initial: String,
    #[serde(default, skip_serializing_if = "is_default_emp_policy")]
    pub emp_policy: BehaviorEmpPolicy,
    #[serde(default, skip_serializing_if = "is_default_start_phase")]
    pub start_phase: BehaviorStartPhase,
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
