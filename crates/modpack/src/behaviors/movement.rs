//! Compile-time typed movement state-machine templates
//! (`rules/behaviors/<slug>.fsm`, with explicit `"kind": "movement"`),
//! inline unit movement machines (`UnitSpec.locomotion`), and canonical
//! [`CompiledMovementMachine`] IR.
//!
//! Movement templates live alongside skill/combat behavior templates under
//! `rules/behaviors/` and require `"kind": "movement"` so skill/combat behavior
//! FSMs (`"kind": "skill"`, default) and unit movement state machines remain
//! strictly separated at the schema, validation, and call-site levels.
//!
//! Both template invocations (`{"template": "<slug>", "params": {...}}`) and
//! inline movement machines (`{"initial": ..., "states": ..., "transitions": ...}`)
//! share one unified AST and compile in a single pass at pack/catalog compile
//! time into identical [`CompiledMovementMachine`] IR (zero runtime template
//! lookup).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::pack_rules::{
    LocomotionRvoChannel, LocomotionVisibility, validate_locomotion_grid_value,
};
use crate::skills::is_valid_skill_slug;

use super::schema::{
    BehaviorParamType, BehaviorParamValue, BehaviorTemplateKind, ParamSlot, TransitionFrom,
};

/// Maximum number of states in a compiled movement state machine (fits in `u8`
/// and keeps bitsets compact).
pub const MAX_MOVEMENT_STATES: usize = 64;

/// Maximum number of distinct exported state predicates (stored in a `u64` mask).
pub const MAX_MOVEMENT_EXPORTED_STATES: usize = 64;

const TIME_UNITS_PER_SECOND: f64 = 2_000.0;
const SPACE_UNITS_PER_METER: f64 = 1_000.0;

// ============================================================================
// Movement FSM AST (Shared by Templates & Inline Unit Locomotion)
// ============================================================================

/// Execution phase of a state inside a declarative movement state machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementStatePhase {
    /// Normal resting state (initial state; unit uses standard motion/RVO).
    #[default]
    Resting,
    /// Timed transition state holding `MotionState::Transitioning` until
    /// `timer_complete` fires.
    Transitioning,
    /// Active special-movement phase while `MotionState::Moving` runs.
    Active,
}

impl MovementStatePhase {
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &T"
    )]
    const fn is_resting(&self) -> bool {
        matches!(self, Self::Resting)
    }
}

/// Reversible state overlay applied while a movement state machine occupies a
/// state, automatically retracted on leaving the state, death, cancel, or fight exit.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MovementOverlaySpec {
    /// Locks the unit's RVO agent in place (immobile high-priority obstacle).
    LockAgent {},
    /// Suspends skill execution while in this state.
    SuspendSkills {},
    /// Overrides the unit's RVO avoidance plane (orthogonal to combat `UnitDomain`).
    RvoChannel { channel: LocomotionRvoChannel },
    /// Overrides the unit's movement visibility contribution.
    Visibility { visibility: LocomotionVisibility },
    /// Suppresses initiating an idle main-skill attack while in this state.
    SuppressMainAttack {},
}

/// Action executed on entering a movement state (`on_enter`) or firing a
/// movement transition (`actions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MovementActionSpec {
    /// Starts the transition timer on a `Transitioning` state (`on_enter` only).
    StartTimer {
        duration: ParamSlot<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        milestone: Option<ParamSlot<f64>>,
    },
    /// Broadcasts a public movement event to bound consumers (production lines
    /// and skill/combat behavior FSMs).
    EmitEvent { event: String },
    /// Keeps the RVO agent locked after clearing this state during `fight_exit`
    /// (`fight_exit` transitions only).
    KeepAgentLocked {},
}

/// Kernel trigger routed into a unit's movement state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementTrigger {
    /// Motion controller requests entering `MotionState::Moving`.
    EnterMoving,
    /// Motion controller requests leaving `MotionState::Moving` (`Idle` or `Attacking`).
    LeaveMoving,
    /// Motion controller requests `Idle -> Attacking`.
    IdleToAttack,
    /// Active transition timer reached its `milestone` threshold.
    TimerMilestone,
    /// Active transition timer reached its `duration` threshold.
    TimerComplete,
    /// Unit died while occupying this state.
    Death,
    /// Battle ended while occupying this state.
    FightExit,
}

/// Execution mode for a movement transition edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementTransitionMode {
    #[default]
    Normal,
    /// Zero-duration 1-tick un-timed pass-through (`Idle -> Attacking` only).
    PassThrough,
}

impl MovementTransitionMode {
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &T"
    )]
    const fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }
}

/// Single state inside a declarative movement state machine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementStateSpec {
    #[serde(default, skip_serializing_if = "MovementStatePhase::is_resting")]
    pub phase: MovementStatePhase,
    /// Public read-only state predicate slugs true while occupying this state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub export_states: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<MovementOverlaySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_enter: Vec<MovementActionSpec>,
}

/// Single transition rule inside a declarative movement state machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementTransitionSpec {
    pub from: TransitionFrom,
    pub on: MovementTrigger,
    #[serde(default, skip_serializing_if = "MovementTransitionMode::is_normal")]
    pub mode: MovementTransitionMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<MovementActionSpec>,
    pub to: String,
}

/// Controlled operation exposed by a movement state machine to skill/combat FSMs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementExposedOp {
    /// Scales the active timed transition's total `duration` and `milestone` by
    /// `1 + clamp(rate, -1, 0)` on the current transition instance only.
    ScaleActiveTimer,
}

/// Declaration of one controlled action exported by a movement state machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementExposedActionSpec {
    pub op: MovementExposedOp,
    /// Public event during whose synchronous dispatch window this action may be invoked.
    pub allowed_on_event: String,
}

/// Arrival / exit-range trigger policy while moving in an `Active` state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementArrivalSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_range: Option<ParamSlot<f64>>,
    #[serde(
        default = "ParamSlot::default_false",
        skip_serializing_if = "ParamSlot::is_false"
    )]
    pub check_lock_under_waypoint: ParamSlot<bool>,
}

impl Default for MovementArrivalSpec {
    fn default() -> Self {
        Self {
            exit_range: None,
            check_lock_under_waypoint: ParamSlot::Literal(false),
        }
    }
}

impl MovementArrivalSpec {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Combat-integration policy block attached to a movement state machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementCombatSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_touch_radius_multiplier: Option<ParamSlot<i64>>,
    #[serde(
        default = "ParamSlot::default_false",
        skip_serializing_if = "ParamSlot::is_false"
    )]
    pub reaches_hidden_non_stealth: ParamSlot<bool>,
    #[serde(
        default = "ParamSlot::default_false",
        skip_serializing_if = "ParamSlot::is_false"
    )]
    pub waypoint_immediate_research: ParamSlot<bool>,
    #[serde(
        default = "ParamSlot::default_false",
        skip_serializing_if = "ParamSlot::is_false"
    )]
    pub defer_fight_end_drain: ParamSlot<bool>,
}

impl Default for MovementCombatSpec {
    fn default() -> Self {
        Self {
            idle_touch_radius_multiplier: None,
            reaches_hidden_non_stealth: ParamSlot::Literal(false),
            waypoint_immediate_research: ParamSlot::Literal(false),
            defer_fight_end_drain: ParamSlot::Literal(false),
        }
    }
}

impl MovementCombatSpec {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Compile-time typed movement state-machine template loaded from
/// `rules/behaviors/<slug>.fsm` with explicit `"kind": "movement"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementBehaviorTemplateSpec {
    /// Required template kind discriminator: must be `"movement"`.
    pub kind: BehaviorTemplateKind,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, BehaviorParamType>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, BehaviorParamValue>,

    pub initial: String,
    pub states: BTreeMap<String, MovementStateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<MovementTransitionSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exposed_actions: BTreeMap<String, MovementExposedActionSpec>,
    #[serde(default, skip_serializing_if = "MovementArrivalSpec::is_default")]
    pub arrival: MovementArrivalSpec,
    #[serde(default, skip_serializing_if = "MovementCombatSpec::is_default")]
    pub combat: MovementCombatSpec,
}

/// Inline declarative movement state machine declared directly on
/// [`crate::pack_rules::UnitSpec::locomotion`].
///
/// Shares the exact same state/transition AST as [`MovementBehaviorTemplateSpec`],
/// rejecting any [`ParamSlot::Param`] reference fail-closed during compilation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementMachineSpec {
    pub initial: String,
    pub states: BTreeMap<String, MovementStateSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<MovementTransitionSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exposed_actions: BTreeMap<String, MovementExposedActionSpec>,
    #[serde(default, skip_serializing_if = "MovementArrivalSpec::is_default")]
    pub arrival: MovementArrivalSpec,
    #[serde(default, skip_serializing_if = "MovementCombatSpec::is_default")]
    pub combat: MovementCombatSpec,
}

// ============================================================================
// Compiled Movement Machine IR (Zero Runtime Template Lookup)
// ============================================================================

/// Compiled reversible overlay set active while occupying one movement state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompiledMovementOverlays {
    pub lock_agent: bool,
    pub suspend_skills: bool,
    pub rvo_channel: Option<LocomotionRvoChannel>,
    pub visibility: Option<LocomotionVisibility>,
    pub suppress_main_attack: bool,
}

/// Compiled timer specification attached to a `Transitioning` state's `on_enter`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompiledMovementTimer {
    /// Positive transition duration in seconds (exact on `0.0005 s` grid).
    pub duration_secs: f64,
    /// Optional non-negative milestone threshold in seconds (`<= duration_secs`).
    pub milestone_secs: Option<f64>,
}

/// Compiled state node inside a [`CompiledMovementMachine`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledMovementState {
    pub name: String,
    pub phase: MovementStatePhase,
    /// Bitmask indexed by `CompiledMovementMachine::exported_states`.
    pub exported_states_mask: u64,
    pub overlays: CompiledMovementOverlays,
    pub timer: Option<CompiledMovementTimer>,
    /// Public event indices (into `CompiledMovementMachine::events`) emitted on entry.
    pub on_enter_events: Vec<u8>,
}

/// Compiled deterministic transition edge inside a [`CompiledMovementMachine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMovementTransition {
    pub from: u8,
    pub on: MovementTrigger,
    pub mode: MovementTransitionMode,
    /// Public event indices (into `CompiledMovementMachine::events`) emitted by this transition.
    pub emit_events: Vec<u8>,
    /// Keeps the RVO agent locked after clearing this state during `fight_exit`.
    pub keep_agent_locked: bool,
    pub to: u8,
}

/// Compiled controlled action exported by a [`CompiledMovementMachine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMovementExposedAction {
    pub name: String,
    pub op: MovementExposedOp,
    /// Public event index during whose synchronous dispatch window this action is permitted.
    pub allowed_on_event: u8,
}

/// Compiled arrival policy for active-phase movement.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CompiledMovementArrival {
    pub exit_range: Option<f64>,
    pub check_lock_under_waypoint: bool,
}

/// Compiled combat-integration policies attached to a [`CompiledMovementMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompiledMovementCombat {
    pub idle_touch_radius_multiplier: i64,
    pub reaches_hidden_non_stealth: bool,
    pub waypoint_immediate_research: bool,
    pub defer_fight_end_drain: bool,
}

/// Canonical, validated movement state-machine IR consumed uniformly by
/// `mechcore-document`, `mechcore-simulation`, and `mechcore-engine`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledMovementMachine {
    pub initial_state: u8,
    pub states: Vec<CompiledMovementState>,
    pub transitions: Vec<CompiledMovementTransition>,
    /// Deduplicated, sorted public event slugs emitted by this machine.
    pub events: Vec<String>,
    /// Deduplicated, sorted public read-only state slugs exported by this machine.
    pub exported_states: Vec<String>,
    /// Controlled actions exposed to bound consumers.
    pub exposed_actions: Vec<CompiledMovementExposedAction>,
    pub arrival: CompiledMovementArrival,
    pub combat: CompiledMovementCombat,
}

impl CompiledMovementMachine {
    /// Looks up the deterministic transition edge for `(from, on)`.
    #[must_use]
    pub fn transition(&self, from: u8, on: MovementTrigger) -> Option<&CompiledMovementTransition> {
        self.transitions
            .iter()
            .find(|tr| tr.from == from && tr.on == on)
    }

    /// Returns the `enter_moving` transition leaving `initial_state`, if any.
    #[must_use]
    pub fn enter_transition(&self) -> Option<&CompiledMovementTransition> {
        self.transition(self.initial_state, MovementTrigger::EnterMoving)
    }

    /// Follows any `TimerMilestone` edge from a `Transitioning` state to the
    /// state from which `TimerComplete` fires at runtime, then returns its
    /// `TimerComplete` transition.
    fn completion_transition(
        &self,
        transitioning_state: u8,
    ) -> Option<&CompiledMovementTransition> {
        let complete_from = self
            .transition(transitioning_state, MovementTrigger::TimerMilestone)
            .map_or(transitioning_state, |ms_tr| ms_tr.to);
        self.transition(complete_from, MovementTrigger::TimerComplete)
    }

    /// Returns the primary `Active` state reached from `initial_state` via `enter_moving`.
    #[must_use]
    pub fn enter_active_state(&self) -> Option<u8> {
        let enter_to = self.enter_transition()?.to;
        let state = &self.states[usize::from(enter_to)];
        match state.phase {
            MovementStatePhase::Active => Some(enter_to),
            MovementStatePhase::Transitioning => {
                self.completion_transition(enter_to).map(|tr| tr.to)
            }
            MovementStatePhase::Resting => None,
        }
    }

    /// Returns the `leave_moving` transition leaving the primary `Active` state, if any.
    #[must_use]
    pub fn exit_transition(&self) -> Option<&CompiledMovementTransition> {
        let active = self.enter_active_state()?;
        self.transition(active, MovementTrigger::LeaveMoving)
    }

    /// Returns the timed `Enter` transition duration in seconds, if `enter_moving`
    /// enters a timed `Transitioning` state.
    #[must_use]
    pub fn enter_duration(&self) -> Option<f64> {
        let to = self.enter_transition()?.to;
        self.states[usize::from(to)].timer.map(|t| t.duration_secs)
    }

    /// Returns the timed `Exit` transition duration in seconds, if `leave_moving`
    /// enters a timed `Transitioning` state.
    #[must_use]
    pub fn exit_duration(&self) -> Option<f64> {
        let to = self.exit_transition()?.to;
        self.states[usize::from(to)].timer.map(|t| t.duration_secs)
    }

    /// Returns the active-phase visibility override, if any.
    #[must_use]
    pub fn active_visibility(&self) -> Option<LocomotionVisibility> {
        let active = self.enter_active_state()?;
        self.states[usize::from(active)].overlays.visibility
    }

    /// Returns the elapsed threshold (seconds) inside `Exit` at which active
    /// visibility changes away from `active_visibility()`, or `None` if active
    /// state is visible or retains the same visibility through the entire exit.
    #[must_use]
    pub fn exit_reveal_at(&self) -> Option<f64> {
        let active_vis = self.active_visibility()?;
        let exit_to = self.exit_transition()?.to;
        let exit_state = &self.states[usize::from(exit_to)];
        if exit_state.overlays.visibility != Some(active_vis) {
            return Some(0.0);
        }
        let milestone_secs = exit_state.timer?.milestone_secs?;
        let mid_to = self
            .transition(exit_to, MovementTrigger::TimerMilestone)?
            .to;
        (self.states[usize::from(mid_to)].overlays.visibility != Some(active_vis))
            .then_some(milestone_secs)
    }

    /// Returns the configured active-phase custom exit range in metres, if any.
    #[must_use]
    pub const fn exit_range(&self) -> Option<f64> {
        self.arrival.exit_range
    }

    /// Returns whether the active movement phase occupies the subterranean RVO
    /// avoidance plane (`main_layer = 0`).
    #[must_use]
    pub fn is_subterranean(&self) -> bool {
        self.enter_active_state().is_some_and(|idx| {
            matches!(
                self.states[usize::from(idx)].overlays.rvo_channel,
                Some(LocomotionRvoChannel::Subterranean {})
            )
        })
    }

    /// Iterates over every isolated RVO channel slug referenced by any state in
    /// this machine.
    pub fn isolated_rvo_channels(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .filter_map(|st| match &st.overlays.rvo_channel {
                Some(LocomotionRvoChannel::Isolated { channel }) => Some(channel.as_str()),
                _ => None,
            })
    }

    /// Returns whether `initial_state` routes `Idle -> Attacking` through a
    /// 1-tick un-timed pass-through transition.
    #[must_use]
    pub fn idle_to_attack_pass_through(&self) -> bool {
        self.transition(self.initial_state, MovementTrigger::IdleToAttack)
            .is_some_and(|tr| tr.mode == MovementTransitionMode::PassThrough)
    }

    /// Returns the public event emitted when `enter_moving` begins, preferring
    /// any `on_enter` event bound to a `ScaleActiveTimer` action.
    #[must_use]
    pub fn enter_start_event(&self) -> Option<&str> {
        let tr = self.enter_transition()?;
        if let Some((ev, _)) = self.scale_pair_for_state(tr.to) {
            return Some(ev);
        }
        self.states[usize::from(tr.to)]
            .on_enter_events
            .first()
            .or_else(|| tr.emit_events.first())
            .map(|&id| self.events[usize::from(id)].as_str())
    }

    /// Returns the public event emitted when `enter_moving` finishes, if any.
    #[must_use]
    pub fn enter_finish_event(&self) -> Option<&str> {
        let to = self.enter_transition()?.to;
        let state = &self.states[usize::from(to)];
        if state.phase != MovementStatePhase::Transitioning {
            return None;
        }
        let finish_tr = self.completion_transition(to)?;
        finish_tr
            .emit_events
            .first()
            .or_else(|| {
                self.states[usize::from(finish_tr.to)]
                    .on_enter_events
                    .first()
            })
            .map(|&id| self.events[usize::from(id)].as_str())
    }

    /// Returns the public event emitted when `leave_moving` begins, preferring
    /// any `on_enter` event bound to a `ScaleActiveTimer` action.
    #[must_use]
    pub fn exit_start_event(&self) -> Option<&str> {
        let tr = self.exit_transition()?;
        if let Some((ev, _)) = self.scale_pair_for_state(tr.to) {
            return Some(ev);
        }
        self.states[usize::from(tr.to)]
            .on_enter_events
            .first()
            .or_else(|| tr.emit_events.first())
            .map(|&id| self.events[usize::from(id)].as_str())
    }

    /// Returns the public event emitted when `leave_moving` finishes, if any.
    #[must_use]
    pub fn exit_finish_event(&self) -> Option<&str> {
        let to = self.exit_transition()?.to;
        let state = &self.states[usize::from(to)];
        if state.phase != MovementStatePhase::Transitioning {
            return None;
        }
        let finish_tr = self.completion_transition(to)?;
        finish_tr
            .emit_events
            .first()
            .or_else(|| {
                self.states[usize::from(finish_tr.to)]
                    .on_enter_events
                    .first()
            })
            .map(|&id| self.events[usize::from(id)].as_str())
    }

    fn scale_pair_for_state(&self, state_idx: u8) -> Option<(&str, &str)> {
        let state = &self.states[usize::from(state_idx)];
        for &ev_id in &state.on_enter_events {
            if let Some(act) = self.exposed_actions.iter().find(|act| {
                act.op == MovementExposedOp::ScaleActiveTimer && act.allowed_on_event == ev_id
            }) {
                return Some((self.events[usize::from(ev_id)].as_str(), act.name.as_str()));
            }
        }
        None
    }

    /// Returns the exported `ScaleActiveTimer` action slug permitted on `event_name`, if any.
    #[must_use]
    pub fn scale_action_for_event(&self, event_name: &str) -> Option<&str> {
        let event_idx = self.events.iter().position(|ev| ev == event_name)?;
        let event_id = u8::try_from(event_idx).ok()?;
        self.exposed_actions.iter().find_map(|act| {
            (act.op == MovementExposedOp::ScaleActiveTimer && act.allowed_on_event == event_id)
                .then_some(act.name.as_str())
        })
    }

    /// Returns `(enter_start_event, scale_action)` if enter-transition scaling is exposed.
    #[must_use]
    pub fn enter_scale_pair(&self) -> Option<(&str, &str)> {
        let to = self.enter_transition()?.to;
        self.scale_pair_for_state(to)
    }

    /// Returns `(exit_start_event, scale_action)` if exit-transition scaling is exposed.
    #[must_use]
    pub fn exit_scale_pair(&self) -> Option<(&str, &str)> {
        let to = self.exit_transition()?.to;
        self.scale_pair_for_state(to)
    }

    /// Returns the `(exported_state_name, value)` pairs true when the `EnterStart`
    /// (`is_exit = false`) or `ExitStart` (`is_exit = true`) event fires.
    #[must_use]
    pub fn start_event_state_values(&self, is_exit: bool) -> Vec<(&str, bool)> {
        let target_state = if is_exit {
            self.exit_transition().map(|tr| tr.to)
        } else {
            self.enter_transition().map(|tr| tr.to)
        };
        let Some(mut state_idx) = target_state else {
            return Vec::new();
        };
        // A 0-second milestone transitions before `on_enter` events dispatch.
        if self.states[usize::from(state_idx)]
            .timer
            .and_then(|t| t.milestone_secs)
            .is_some_and(|m| m <= 0.0)
            && let Some(ms_tr) = self.transition(state_idx, MovementTrigger::TimerMilestone)
        {
            state_idx = ms_tr.to;
        }
        self.state_values_at(state_idx)
    }

    /// Returns the `(exported_state_name, value)` pairs true when the `EnterFinish`
    /// (`is_exit = false`) or `ExitFinish` (`is_exit = true`) event fires.
    #[must_use]
    pub fn finish_event_state_values(&self, is_exit: bool) -> Vec<(&str, bool)> {
        let target_state = if is_exit {
            self.exit_transition().and_then(|tr| {
                let st = &self.states[usize::from(tr.to)];
                if st.phase == MovementStatePhase::Transitioning {
                    self.completion_transition(tr.to).map(|fin| fin.to)
                } else {
                    Some(tr.to)
                }
            })
        } else {
            self.enter_active_state()
        };
        let Some(state_idx) = target_state else {
            return Vec::new();
        };
        self.state_values_at(state_idx)
    }

    fn state_values_at(&self, state_idx: u8) -> Vec<(&str, bool)> {
        let mask = self.states[usize::from(state_idx)].exported_states_mask;
        self.exported_states
            .iter()
            .enumerate()
            .map(|(idx, name)| (name.as_str(), (mask & (1_u64 << idx)) != 0))
            .collect()
    }
}

// ============================================================================
// Unified Single-Pass Validation & Compilation
// ============================================================================

enum SlotEval<'a> {
    Template(&'a BTreeMap<String, BehaviorParamType>),
    Args {
        declared: &'a BTreeMap<String, BehaviorParamType>,
        args: &'a BTreeMap<String, BehaviorParamValue>,
    },
    Inline,
}

fn check_param_ref(
    who: &str,
    field: &str,
    name: &str,
    expected: BehaviorParamType,
    declared: &BTreeMap<String, BehaviorParamType>,
) -> Result<(), String> {
    let Some(&actual) = declared.get(name) else {
        return Err(format!(
            "{who}.{field}: references undeclared parameter {name:?}"
        ));
    };
    if actual != expected {
        return Err(format!(
            "{who}.{field}: parameter {name:?} has type {}, expected {}",
            actual.as_str(),
            expected.as_str()
        ));
    }
    Ok(())
}

fn eval_f64_slot(
    who: &str,
    field: &str,
    slot: &ParamSlot<f64>,
    expected: BehaviorParamType,
    grid_scale: f64,
    allow_zero: bool,
    mode: &SlotEval<'_>,
) -> Result<Option<f64>, String> {
    let value = match (slot, mode) {
        (ParamSlot::Literal(v), _) => *v,
        (ParamSlot::Param(r), SlotEval::Template(declared)) => {
            check_param_ref(who, field, &r.param, expected, declared)?;
            return Ok(None);
        }
        (ParamSlot::Param(r), SlotEval::Args { declared, args }) => {
            check_param_ref(who, field, &r.param, expected, declared)?;
            let arg = args.get(&r.param).ok_or_else(|| {
                format!(
                    "{who}.{field}: missing argument for parameter {:?}",
                    r.param
                )
            })?;
            arg.as_f64(who, &r.param, expected)?
        }
        (ParamSlot::Param(r), SlotEval::Inline) => {
            return Err(format!(
                "{who}.{field}: inline movement machine cannot reference template parameter {:?}",
                r.param
            ));
        }
    };
    let _ = validate_locomotion_grid_value(who, field, value, grid_scale, allow_zero)?;
    Ok(Some(value))
}

fn eval_bool_slot(
    who: &str,
    field: &str,
    slot: &ParamSlot<bool>,
    mode: &SlotEval<'_>,
) -> Result<Option<bool>, String> {
    match (slot, mode) {
        (ParamSlot::Literal(v), _) => Ok(Some(*v)),
        (ParamSlot::Param(r), SlotEval::Template(declared)) => {
            check_param_ref(who, field, &r.param, BehaviorParamType::Boolean, declared)?;
            Ok(None)
        }
        (ParamSlot::Param(r), SlotEval::Args { declared, args }) => {
            check_param_ref(who, field, &r.param, BehaviorParamType::Boolean, declared)?;
            let arg = args.get(&r.param).ok_or_else(|| {
                format!(
                    "{who}.{field}: missing argument for parameter {:?}",
                    r.param
                )
            })?;
            arg.as_bool(who, &r.param).map(Some)
        }
        (ParamSlot::Param(r), SlotEval::Inline) => Err(format!(
            "{who}.{field}: inline movement machine cannot reference template parameter {:?}",
            r.param
        )),
    }
}

fn eval_int_slot(
    who: &str,
    field: &str,
    slot: &ParamSlot<i64>,
    mode: &SlotEval<'_>,
) -> Result<Option<i64>, String> {
    match (slot, mode) {
        (ParamSlot::Literal(v), _) => Ok(Some(*v)),
        (ParamSlot::Param(r), SlotEval::Template(declared)) => {
            check_param_ref(who, field, &r.param, BehaviorParamType::Integer, declared)?;
            Ok(None)
        }
        (ParamSlot::Param(r), SlotEval::Args { declared, args }) => {
            check_param_ref(who, field, &r.param, BehaviorParamType::Integer, declared)?;
            let arg = args.get(&r.param).ok_or_else(|| {
                format!(
                    "{who}.{field}: missing argument for parameter {:?}",
                    r.param
                )
            })?;
            arg.as_i64(who, &r.param).map(Some)
        }
        (ParamSlot::Param(r), SlotEval::Inline) => Err(format!(
            "{who}.{field}: inline movement machine cannot reference template parameter {:?}",
            r.param
        )),
    }
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn eval_movement_body(
    who: &str,
    initial: &str,
    states: &BTreeMap<String, MovementStateSpec>,
    transitions: &[MovementTransitionSpec],
    exposed_actions: &BTreeMap<String, MovementExposedActionSpec>,
    arrival: &MovementArrivalSpec,
    combat: &MovementCombatSpec,
    mode: &SlotEval<'_>,
) -> Result<Option<CompiledMovementMachine>, String> {
    if states.is_empty() {
        return Err(format!("{who}: states must not be empty"));
    }
    if states.len() > MAX_MOVEMENT_STATES {
        return Err(format!(
            "{who}: movement machine defines {} states, exceeding max {MAX_MOVEMENT_STATES}",
            states.len()
        ));
    }

    // 1. Validate state slugs, collect deterministic state indices, events, and exported states.
    let mut state_indices = BTreeMap::new();
    let mut event_set = BTreeSet::new();
    let mut exported_state_set = BTreeSet::new();
    let mut any_rvo_channel = false;

    for (idx, (state_name, state)) in states.iter().enumerate() {
        if !is_valid_skill_slug(state_name) {
            return Err(format!("{who}: invalid state slug {state_name:?}"));
        }
        let state_id = u8::try_from(idx).expect("state count bounded by MAX_MOVEMENT_STATES");
        state_indices.insert(state_name.as_str(), state_id);

        let mut seen_exports = BTreeSet::new();
        for exp in &state.export_states {
            if !is_valid_skill_slug(exp) {
                return Err(format!(
                    "{who}.states.{state_name}: invalid export_states slug {exp:?}"
                ));
            }
            if !seen_exports.insert(exp.as_str()) {
                return Err(format!(
                    "{who}.states.{state_name}: duplicate export_states slug {exp:?}"
                ));
            }
            exported_state_set.insert(exp.clone());
        }

        if state.phase == MovementStatePhase::Resting && !state.overlays.is_empty() {
            return Err(format!(
                "{who}.states.{state_name}: resting state must not declare overlays"
            ));
        }

        let mut has_lock = false;
        let mut has_suspend = false;
        let mut has_rvo = false;
        let mut has_vis = false;
        let mut has_suppress = false;
        for overlay in &state.overlays {
            match overlay {
                MovementOverlaySpec::LockAgent {} => {
                    if state.phase != MovementStatePhase::Transitioning {
                        return Err(format!(
                            "{who}.states.{state_name}: lock_agent overlay is only valid on phase \"transitioning\" states"
                        ));
                    }
                    if has_lock {
                        return Err(format!(
                            "{who}.states.{state_name}: duplicate lock_agent overlay"
                        ));
                    }
                    has_lock = true;
                }
                MovementOverlaySpec::SuspendSkills {} => {
                    if state.phase != MovementStatePhase::Transitioning {
                        return Err(format!(
                            "{who}.states.{state_name}: suspend_skills overlay is only valid on phase \"transitioning\" states"
                        ));
                    }
                    if has_suspend {
                        return Err(format!(
                            "{who}.states.{state_name}: duplicate suspend_skills overlay"
                        ));
                    }
                    has_suspend = true;
                }
                MovementOverlaySpec::RvoChannel { channel } => {
                    if has_rvo {
                        return Err(format!(
                            "{who}.states.{state_name}: duplicate rvo_channel overlay"
                        ));
                    }
                    if let LocomotionRvoChannel::Isolated { channel: slug } = channel
                        && !is_valid_skill_slug(slug)
                    {
                        return Err(format!(
                            "{who}.states.{state_name}.overlays.rvo_channel.channel {slug:?} is not a valid slug"
                        ));
                    }
                    has_rvo = true;
                    any_rvo_channel = true;
                }
                MovementOverlaySpec::Visibility { .. } => {
                    if has_vis {
                        return Err(format!(
                            "{who}.states.{state_name}: duplicate visibility overlay"
                        ));
                    }
                    has_vis = true;
                }
                MovementOverlaySpec::SuppressMainAttack {} => {
                    if state.phase != MovementStatePhase::Active {
                        return Err(format!(
                            "{who}.states.{state_name}: suppress_main_attack overlay is only valid on phase \"active\" states"
                        ));
                    }
                    if has_suppress {
                        return Err(format!(
                            "{who}.states.{state_name}: duplicate suppress_main_attack overlay"
                        ));
                    }
                    has_suppress = true;
                }
            }
        }

        for action in &state.on_enter {
            if let MovementActionSpec::EmitEvent { event } = action {
                if !is_valid_skill_slug(event) {
                    return Err(format!(
                        "{who}.states.{state_name}.on_enter: invalid event slug {event:?}"
                    ));
                }
                event_set.insert(event.clone());
            }
        }
    }

    let Some(&initial_state) = state_indices.get(initial) else {
        return Err(format!(
            "{who}: initial state {initial:?} is not declared in states"
        ));
    };
    if states[initial].phase != MovementStatePhase::Resting {
        return Err(format!(
            "{who}: initial state {initial:?} must have phase \"resting\""
        ));
    }

    if exported_state_set.len() > MAX_MOVEMENT_EXPORTED_STATES {
        return Err(format!(
            "{who}: exported movement states ({}) exceed max {MAX_MOVEMENT_EXPORTED_STATES}",
            exported_state_set.len()
        ));
    }
    let exported_states: Vec<String> = exported_state_set.into_iter().collect();

    for (tr_idx, tr) in transitions.iter().enumerate() {
        for action in &tr.actions {
            if let MovementActionSpec::EmitEvent { event } = action {
                if !is_valid_skill_slug(event) {
                    return Err(format!(
                        "{who}.transitions[{tr_idx}]: invalid event slug {event:?}"
                    ));
                }
                event_set.insert(event.clone());
            }
        }
    }
    if event_set.len() > usize::from(u8::MAX) {
        return Err(format!(
            "{who}: movement machine exports {} events, exceeding u8 limit",
            event_set.len()
        ));
    }
    let events: Vec<String> = event_set.into_iter().collect();
    let event_index = |name: &str| -> u8 {
        u8::try_from(
            events
                .binary_search_by(|s| s.as_str().cmp(name))
                .expect("event registered in set"),
        )
        .expect("event count fits u8")
    };

    // 2. Compile states and validate `on_enter` actions (timers, milestones, events).
    let mut compiled_states = Vec::with_capacity(states.len());
    let mut state_has_timer = vec![false; states.len()];
    let mut state_has_milestone = vec![false; states.len()];
    let mut timed_on_enter_events = BTreeSet::new();
    let mut non_timed_events = BTreeSet::new();

    for (idx, (state_name, state)) in states.iter().enumerate() {
        let mut exported_states_mask = 0_u64;
        for exp in &state.export_states {
            let bit = exported_states
                .binary_search(exp)
                .expect("exported state registered");
            exported_states_mask |= 1_u64 << bit;
        }
        let mut overlays = CompiledMovementOverlays::default();
        for overlay in &state.overlays {
            match overlay {
                MovementOverlaySpec::LockAgent {} => overlays.lock_agent = true,
                MovementOverlaySpec::SuspendSkills {} => overlays.suspend_skills = true,
                MovementOverlaySpec::RvoChannel { channel } => {
                    overlays.rvo_channel = Some(channel.clone());
                }
                MovementOverlaySpec::Visibility { visibility } => {
                    overlays.visibility = Some(*visibility);
                }
                MovementOverlaySpec::SuppressMainAttack {} => overlays.suppress_main_attack = true,
            }
        }

        let mut timer: Option<CompiledMovementTimer> = None;
        let mut seen_start_timer = false;
        let mut on_enter_events = Vec::new();
        let mut seen_enter_events = BTreeSet::new();

        for action in &state.on_enter {
            match action {
                MovementActionSpec::StartTimer {
                    duration,
                    milestone,
                } => {
                    if state.phase != MovementStatePhase::Transitioning {
                        return Err(format!(
                            "{who}.states.{state_name}.on_enter: start_timer is only allowed on phase \"transitioning\" states"
                        ));
                    }
                    if seen_start_timer {
                        return Err(format!(
                            "{who}.states.{state_name}.on_enter: duplicate start_timer action"
                        ));
                    }
                    seen_start_timer = true;
                    state_has_timer[idx] = true;
                    let dur_val = eval_f64_slot(
                        who,
                        &format!("states.{state_name}.on_enter.duration"),
                        duration,
                        BehaviorParamType::Seconds,
                        TIME_UNITS_PER_SECOND,
                        false,
                        mode,
                    )?;
                    let ms_val = if let Some(ms_slot) = milestone {
                        state_has_milestone[idx] = true;
                        let ms = eval_f64_slot(
                            who,
                            &format!("states.{state_name}.on_enter.milestone"),
                            ms_slot,
                            BehaviorParamType::Seconds,
                            TIME_UNITS_PER_SECOND,
                            true,
                            mode,
                        )?;
                        if let (Some(d), Some(m)) = (dur_val, ms)
                            && m > d
                        {
                            return Err(format!(
                                "{who}.states.{state_name}.on_enter: milestone ({m}) must be <= duration ({d})"
                            ));
                        }
                        ms
                    } else {
                        None
                    };
                    if let Some(duration_secs) = dur_val {
                        timer = Some(CompiledMovementTimer {
                            duration_secs,
                            milestone_secs: ms_val,
                        });
                    }
                }
                MovementActionSpec::EmitEvent { event } => {
                    if !seen_enter_events.insert(event.as_str()) {
                        return Err(format!(
                            "{who}.states.{state_name}.on_enter: duplicate emit_event {event:?}"
                        ));
                    }
                    let id = event_index(event);
                    on_enter_events.push(id);
                    if seen_start_timer {
                        timed_on_enter_events.insert(id);
                    } else {
                        non_timed_events.insert(id);
                    }
                }
                MovementActionSpec::KeepAgentLocked {} => {
                    return Err(format!(
                        "{who}.states.{state_name}.on_enter: keep_agent_locked is only valid on fight_exit transitions"
                    ));
                }
            }
        }

        compiled_states.push(CompiledMovementState {
            name: state_name.clone(),
            phase: state.phase,
            exported_states_mask,
            overlays,
            timer,
            on_enter_events,
        });
    }

    // 3. Compile and validate transition edges (deterministic, phase-sound, cycle-free).
    let mut compiled_transitions = Vec::new();
    let mut seen_edges = BTreeSet::new();
    let mut milestone_targets = vec![false; states.len()];
    let mut has_milestone_out = vec![false; states.len()];
    let mut complete_out: Vec<Option<u8>> = vec![None; states.len()];

    for (tr_idx, tr) in transitions.iter().enumerate() {
        let Some(&to_id) = state_indices.get(tr.to.as_str()) else {
            return Err(format!(
                "{who}.transitions[{tr_idx}]: unknown target state {:?}",
                tr.to
            ));
        };
        let to_phase = compiled_states[usize::from(to_id)].phase;

        let from_ids: Vec<u8> = match &tr.from {
            TransitionFrom::Single(s) if s == "*" => {
                (0..u8::try_from(states.len()).expect("bounded")).collect()
            }
            TransitionFrom::Single(s) => {
                let Some(&id) = state_indices.get(s.as_str()) else {
                    return Err(format!(
                        "{who}.transitions[{tr_idx}]: unknown source state {s:?}"
                    ));
                };
                vec![id]
            }
            TransitionFrom::Many(list) => {
                if list.is_empty() {
                    return Err(format!(
                        "{who}.transitions[{tr_idx}]: from list must not be empty"
                    ));
                }
                let mut ids = Vec::with_capacity(list.len());
                for s in list {
                    if s == "*" {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: wildcard \"*\" is not allowed inside a from list"
                        ));
                    }
                    let Some(&id) = state_indices.get(s.as_str()) else {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: unknown source state {s:?}"
                        ));
                    };
                    ids.push(id);
                }
                ids
            }
        };

        let mut emit_events = Vec::new();
        let mut seen_tr_events = BTreeSet::new();
        let mut keep_agent_locked = false;
        for action in &tr.actions {
            match action {
                MovementActionSpec::StartTimer { .. } => {
                    return Err(format!(
                        "{who}.transitions[{tr_idx}]: start_timer is only valid in a state's on_enter"
                    ));
                }
                MovementActionSpec::EmitEvent { event } => {
                    if tr.on == MovementTrigger::FightExit {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: emit_event is not allowed on fight_exit transitions"
                        ));
                    }
                    if tr.on == MovementTrigger::TimerMilestone {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: emit_event is not allowed on timer_milestone transitions"
                        ));
                    }
                    if !seen_tr_events.insert(event.as_str()) {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: duplicate emit_event {event:?}"
                        ));
                    }
                    let id = event_index(event);
                    emit_events.push(id);
                    non_timed_events.insert(id);
                }
                MovementActionSpec::KeepAgentLocked {} => {
                    if tr.on != MovementTrigger::FightExit {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: keep_agent_locked is only valid on fight_exit transitions"
                        ));
                    }
                    keep_agent_locked = true;
                }
            }
        }

        if tr.mode == MovementTransitionMode::PassThrough {
            if tr.on != MovementTrigger::IdleToAttack {
                return Err(format!(
                    "{who}.transitions[{tr_idx}]: mode \"pass_through\" is only valid on idle_to_attack"
                ));
            }
            if !tr.actions.is_empty() {
                return Err(format!(
                    "{who}.transitions[{tr_idx}]: pass_through transitions must not declare actions"
                ));
            }
        } else if tr.on == MovementTrigger::IdleToAttack {
            return Err(format!(
                "{who}.transitions[{tr_idx}]: idle_to_attack transitions must specify mode \"pass_through\""
            ));
        }

        for from_id in from_ids {
            let from_phase = compiled_states[usize::from(from_id)].phase;
            let from_name = &compiled_states[usize::from(from_id)].name;

            if !seen_edges.insert((from_id, tr.on)) {
                return Err(format!(
                    "{who}.transitions[{tr_idx}]: duplicate transition for state {from_name:?} on {:?}",
                    tr.on
                ));
            }

            match tr.on {
                MovementTrigger::EnterMoving => {
                    if from_phase != MovementStatePhase::Resting {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: enter_moving is only valid from phase \"resting\" (got {from_name:?})"
                        ));
                    }
                    if to_phase == MovementStatePhase::Resting {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: enter_moving must target phase \"transitioning\" or \"active\""
                        ));
                    }
                    if to_phase == MovementStatePhase::Transitioning
                        && !state_has_timer[usize::from(to_id)]
                    {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: enter_moving target {:?} has phase \"transitioning\" without start_timer",
                            tr.to
                        ));
                    }
                }
                MovementTrigger::LeaveMoving => {
                    if from_phase != MovementStatePhase::Active {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: leave_moving is only valid from phase \"active\" (got {from_name:?})"
                        ));
                    }
                    if to_phase == MovementStatePhase::Active {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: leave_moving must target phase \"transitioning\" or \"resting\""
                        ));
                    }
                    if to_phase == MovementStatePhase::Transitioning
                        && !state_has_timer[usize::from(to_id)]
                    {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: leave_moving target {:?} has phase \"transitioning\" without start_timer",
                            tr.to
                        ));
                    }
                }
                MovementTrigger::IdleToAttack => {
                    if from_phase != MovementStatePhase::Resting || to_id != from_id {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: idle_to_attack pass_through must be a self-transition on a \"resting\" state"
                        ));
                    }
                }
                MovementTrigger::TimerMilestone => {
                    if from_phase != MovementStatePhase::Transitioning
                        || !state_has_milestone[usize::from(from_id)]
                    {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: timer_milestone requires source state {from_name:?} to declare start_timer with milestone"
                        ));
                    }
                    if to_phase != MovementStatePhase::Transitioning || to_id == from_id {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: timer_milestone must target a distinct phase \"transitioning\" state"
                        ));
                    }
                    if state_has_timer[usize::from(to_id)] {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: timer_milestone target {:?} must not declare start_timer",
                            tr.to
                        ));
                    }
                    if !compiled_states[usize::from(to_id)]
                        .on_enter_events
                        .is_empty()
                    {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: timer_milestone target {:?} must not emit events in on_enter",
                            tr.to
                        ));
                    }
                    has_milestone_out[usize::from(from_id)] = true;
                    milestone_targets[usize::from(to_id)] = true;
                }
                MovementTrigger::TimerComplete => {
                    if from_phase != MovementStatePhase::Transitioning {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: timer_complete is only valid from phase \"transitioning\" (got {from_name:?})"
                        ));
                    }
                    if to_phase == MovementStatePhase::Transitioning {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: timer_complete must target phase \"active\" or \"resting\""
                        ));
                    }
                    complete_out[usize::from(from_id)] = Some(to_id);
                }
                MovementTrigger::Death => {
                    if from_phase != MovementStatePhase::Transitioning {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: death transitions are only valid from phase \"transitioning\" (got {from_name:?})"
                        ));
                    }
                    if to_id != initial_state {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: death transitions must target initial state {initial:?}"
                        ));
                    }
                }
                MovementTrigger::FightExit => {
                    if from_phase != MovementStatePhase::Active {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: fight_exit transitions are only valid from phase \"active\" (got {from_name:?})"
                        ));
                    }
                    if to_id != initial_state {
                        return Err(format!(
                            "{who}.transitions[{tr_idx}]: fight_exit transitions must target initial state {initial:?}"
                        ));
                    }
                }
            }

            compiled_transitions.push(CompiledMovementTransition {
                from: from_id,
                on: tr.on,
                mode: tr.mode,
                emit_events: emit_events.clone(),
                keep_agent_locked,
                to: to_id,
            });
        }
    }

    // 4. Verify global structural soundness across all states and branches:
    //    - Every `Resting` state must declare `enter_moving` (and its timed branch
    //      must complete into `Active`).
    //    - Every `Active` state must declare `leave_moving` (and its timed branch
    //      must complete into `Resting`).
    //    - Every `Transitioning` state must have a timer or milestone incoming edge,
    //      a matching `timer_milestone` if it declares a milestone, and a `timer_complete`.
    for (idx, st) in compiled_states.iter().enumerate() {
        let state_id = u8::try_from(idx).expect("bounded");
        match st.phase {
            MovementStatePhase::Resting => {
                if !compiled_transitions
                    .iter()
                    .any(|tr| tr.from == state_id && tr.on == MovementTrigger::EnterMoving)
                {
                    return Err(format!(
                        "{who}.states.{}: phase \"resting\" state must declare an enter_moving transition",
                        st.name
                    ));
                }
            }
            MovementStatePhase::Active => {
                if !compiled_transitions
                    .iter()
                    .any(|tr| tr.from == state_id && tr.on == MovementTrigger::LeaveMoving)
                {
                    return Err(format!(
                        "{who}.states.{}: phase \"active\" state must declare a leave_moving transition",
                        st.name
                    ));
                }
            }
            MovementStatePhase::Transitioning => {
                if !state_has_timer[idx] && !milestone_targets[idx] {
                    return Err(format!(
                        "{who}.states.{}: phase \"transitioning\" state must either declare start_timer or be targeted by timer_milestone",
                        st.name
                    ));
                }
                if state_has_milestone[idx] && !has_milestone_out[idx] {
                    return Err(format!(
                        "{who}.states.{}: start_timer declares milestone without a matching timer_milestone transition",
                        st.name
                    ));
                }
                if complete_out[idx].is_none() {
                    return Err(format!(
                        "{who}.states.{}: phase \"transitioning\" state must declare a timer_complete transition",
                        st.name
                    ));
                }
            }
        }
    }

    // Verify every enter_moving branch completes into `Active`, every leave_moving
    // branch completes into `Resting`, and milestone siblings share the same target.
    for tr in &compiled_transitions {
        if tr.on == MovementTrigger::EnterMoving
            && compiled_states[usize::from(tr.to)].phase == MovementStatePhase::Transitioning
        {
            let end = complete_out[usize::from(tr.to)].expect("checked above");
            if compiled_states[usize::from(end)].phase != MovementStatePhase::Active {
                return Err(format!(
                    "{who}: enter_moving transition branch must complete into a phase \"active\" state"
                ));
            }
            if let Some(ms_tr) = compiled_transitions
                .iter()
                .find(|m| m.from == tr.to && m.on == MovementTrigger::TimerMilestone)
            {
                let mid_end = complete_out[usize::from(ms_tr.to)].expect("checked above");
                if mid_end != end {
                    return Err(format!(
                        "{who}: enter_moving milestone state must complete into the same target state as its source state"
                    ));
                }
            }
        }
        if tr.on == MovementTrigger::LeaveMoving
            && compiled_states[usize::from(tr.to)].phase == MovementStatePhase::Transitioning
        {
            let end = complete_out[usize::from(tr.to)].expect("checked above");
            if compiled_states[usize::from(end)].phase != MovementStatePhase::Resting {
                return Err(format!(
                    "{who}: leave_moving transition branch must complete into a phase \"resting\" state"
                ));
            }
            if let Some(ms_tr) = compiled_transitions
                .iter()
                .find(|m| m.from == tr.to && m.on == MovementTrigger::TimerMilestone)
            {
                let mid_end = complete_out[usize::from(ms_tr.to)].expect("checked above");
                if mid_end != end {
                    return Err(format!(
                        "{who}: leave_moving milestone state must complete into the same target state as its source state"
                    ));
                }
            }
        }
    }

    // 5. Validate exposed actions (must bind strictly to timed on_enter events).
    if exposed_actions.len() > usize::from(u8::MAX) {
        return Err(format!(
            "{who}: exposed_actions count exceeds u8 index range"
        ));
    }
    let mut compiled_actions = Vec::with_capacity(exposed_actions.len());
    for (action_name, spec) in exposed_actions {
        if !is_valid_skill_slug(action_name) {
            return Err(format!(
                "{who}.exposed_actions: invalid action slug {action_name:?}"
            ));
        }
        if !is_valid_skill_slug(&spec.allowed_on_event) {
            return Err(format!(
                "{who}.exposed_actions.{action_name}: invalid allowed_on_event slug {:?}",
                spec.allowed_on_event
            ));
        }
        let Ok(ev_pos) = events.binary_search(&spec.allowed_on_event) else {
            return Err(format!(
                "{who}.exposed_actions.{action_name}: allowed_on_event {:?} is never emitted by this machine",
                spec.allowed_on_event
            ));
        };
        let ev_id = u8::try_from(ev_pos).expect("event count fits u8");
        match spec.op {
            MovementExposedOp::ScaleActiveTimer => {
                if !timed_on_enter_events.contains(&ev_id) || non_timed_events.contains(&ev_id) {
                    return Err(format!(
                        "{who}.exposed_actions.{action_name}: scale_active_timer event {:?} must be emitted strictly after start_timer in a transitioning state's on_enter",
                        spec.allowed_on_event
                    ));
                }
            }
        }
        compiled_actions.push(CompiledMovementExposedAction {
            name: action_name.clone(),
            op: spec.op,
            allowed_on_event: ev_id,
        });
    }

    // 6. Validate arrival & combat integration policies.
    let exit_range = if let Some(slot) = &arrival.exit_range {
        eval_f64_slot(
            who,
            "arrival.exit_range",
            slot,
            BehaviorParamType::Meters,
            SPACE_UNITS_PER_METER,
            false,
            mode,
        )?
    } else {
        None
    };
    let check_lock_under_waypoint = eval_bool_slot(
        who,
        "arrival.check_lock_under_waypoint",
        &arrival.check_lock_under_waypoint,
        mode,
    )?;
    if arrival.exit_range.is_none() && check_lock_under_waypoint == Some(true) {
        return Err(format!(
            "{who}.arrival.check_lock_under_waypoint requires arrival.exit_range"
        ));
    }

    let idle_touch_mult = if let Some(slot) = &combat.idle_touch_radius_multiplier {
        let val = eval_int_slot(who, "combat.idle_touch_radius_multiplier", slot, mode)?;
        if let Some(m) = val
            && !(2..=100).contains(&m)
        {
            return Err(format!(
                "{who}.combat.idle_touch_radius_multiplier ({m}) must be in 2..=100"
            ));
        }
        val
    } else {
        Some(2)
    };
    let reaches_hidden = eval_bool_slot(
        who,
        "combat.reaches_hidden_non_stealth",
        &combat.reaches_hidden_non_stealth,
        mode,
    )?;
    let wp_research = eval_bool_slot(
        who,
        "combat.waypoint_immediate_research",
        &combat.waypoint_immediate_research,
        mode,
    )?;
    let defer_drain = eval_bool_slot(
        who,
        "combat.defer_fight_end_drain",
        &combat.defer_fight_end_drain,
        mode,
    )?;
    if defer_drain == Some(true) && !any_rvo_channel {
        return Err(format!(
            "{who}.combat.defer_fight_end_drain requires at least one state with an rvo_channel overlay"
        ));
    }

    if matches!(mode, SlotEval::Template(_)) {
        return Ok(None);
    }

    Ok(Some(CompiledMovementMachine {
        initial_state,
        states: compiled_states,
        transitions: compiled_transitions,
        events,
        exported_states,
        exposed_actions: compiled_actions,
        arrival: CompiledMovementArrival {
            exit_range,
            check_lock_under_waypoint: check_lock_under_waypoint.unwrap_or(false),
        },
        combat: CompiledMovementCombat {
            idle_touch_radius_multiplier: idle_touch_mult.unwrap_or(2),
            reaches_hidden_non_stealth: reaches_hidden.unwrap_or(false),
            waypoint_immediate_research: wp_research.unwrap_or(false),
            defer_fight_end_drain: defer_drain.unwrap_or(false),
        },
    }))
}

impl MovementBehaviorTemplateSpec {
    /// Validates template machine kind, parameter declarations, state graph,
    /// typed parameter slot references, literal grid/bounds invariants, and
    /// exposed action soundness fail-closed.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, slug: &str) -> Result<(), String> {
        if !is_valid_skill_slug(slug) {
            return Err(format!("invalid movement behavior template slug {slug:?}"));
        }
        let who = format!("movement behavior template {slug:?}");
        super::locals::check_defaults(&who, &self.params, &self.defaults)?;
        if self.kind != BehaviorTemplateKind::Movement {
            return Err(format!("{who}: kind must be \"movement\""));
        }
        for (param_name, &param_ty) in &self.params {
            if !is_valid_skill_slug(param_name) {
                return Err(format!("{who}: invalid parameter name {param_name:?}"));
            }
            if !matches!(
                param_ty,
                BehaviorParamType::Seconds
                    | BehaviorParamType::Meters
                    | BehaviorParamType::Integer
                    | BehaviorParamType::Boolean
            ) {
                return Err(format!(
                    "{who}: parameter {param_name:?} has unsupported movement template type {} (expected seconds, meters, integer, or boolean)",
                    param_ty.as_str()
                ));
            }
        }
        let _ = eval_movement_body(
            &who,
            &self.initial,
            &self.states,
            &self.transitions,
            &self.exposed_actions,
            &self.arrival,
            &self.combat,
            &SlotEval::Template(&self.params),
        )?;
        Ok(())
    }

    /// Instantiates and compiles this movement state-machine template against
    /// call-site `args` into a canonical [`CompiledMovementMachine`].
    ///
    /// # Errors
    ///
    /// Returns an error if any declared parameter is missing, any undeclared
    /// parameter is supplied, any value violates its parameter dimension, or
    /// the compiled state machine violates any invariant.
    pub fn compile_with_args(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<CompiledMovementMachine, String> {
        if self.kind != BehaviorTemplateKind::Movement {
            return Err(format!(
                "{who}.locomotion: referenced movement template has non-movement kind"
            ));
        }
        super::locals::check_defaults(who, &self.params, &self.defaults)?;
        let mut merged;
        let args = if self.defaults.is_empty() {
            args
        } else {
            merged = self.defaults.clone();
            merged.extend(args.clone());
            &merged
        };
        for (name, &expected_ty) in &self.params {
            let Some(val) = args.get(name) else {
                return Err(format!(
                    "{who}.locomotion: missing required template parameter {name:?}"
                ));
            };
            val.validate_for_type(who, name, expected_ty)?;
        }
        for arg_name in args.keys() {
            if !self.params.contains_key(arg_name) {
                return Err(format!(
                    "{who}.locomotion: unexpected template parameter {arg_name:?}"
                ));
            }
        }
        eval_movement_body(
            who,
            &self.initial,
            &self.states,
            &self.transitions,
            &self.exposed_actions,
            &self.arrival,
            &self.combat,
            &SlotEval::Args {
                declared: &self.params,
                args,
            },
        )?
        .ok_or_else(|| format!("{who}.locomotion: internal error compiling movement template"))
    }
}

impl MovementMachineSpec {
    /// Validates and compiles an inline movement state machine into a canonical
    /// [`CompiledMovementMachine`].
    ///
    /// # Errors
    ///
    /// Returns an error on template parameter references, invalid state slugs,
    /// non-deterministic transitions, missing completion edges, or bad bounds.
    pub fn compile(&self, who: &str) -> Result<CompiledMovementMachine, String> {
        eval_movement_body(
            who,
            &self.initial,
            &self.states,
            &self.transitions,
            &self.exposed_actions,
            &self.arrival,
            &self.combat,
            &SlotEval::Inline,
        )?
        .ok_or_else(|| {
            format!("{who}.locomotion: internal error compiling inline movement machine")
        })
    }
}
