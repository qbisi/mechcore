//! Compiled simulation rules derived from a `ModPack` v2 [`CompiledCatalog`].
//!
//! Converts human-readable SI rule values (metres, seconds, degrees, decimals)
//! into the deterministic integer/Q32.32 representations consumed by the combat
//! kernel.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mechcore_document::CompiledCatalog;
use mechcore_mcfr::Visibility;
use mechcore_modpack::{fixed::Q32_ONE, pack_rules as pr, skills as sk};

use crate::{Error, Result};

/// Building type ID assigned to deployed fortification structures (distinct
/// from map towers, which occupy pack-defined tower IDs 1 and 2).
pub(crate) const CONSTRUCTION_BUILDING_TYPE: u32 = 3;

/// The integer form of [`SPACE_UNITS_PER_METER`], for whole-meter checks on
/// values that have already been quantized.
pub(crate) const SPACE_UNITS_PER_METER_SCALE: i64 = 1_000;
#[allow(
    clippy::cast_precision_loss,
    reason = "the scale is a small power of ten and is exact in f64"
)]
const SPACE_UNITS_PER_METER: f64 = SPACE_UNITS_PER_METER_SCALE as f64;
const Q32_UNITS_PER_ONE: f64 = 4_294_967_296.0;
/// The integer form of [`TIME_UNITS_PER_SECOND`].
pub(crate) const TIME_UNITS_PER_SECOND_SCALE: i64 = 2_000;
#[allow(clippy::cast_precision_loss, reason = "2000 is exact in f64")]
const TIME_UNITS_PER_SECOND: f64 = TIME_UNITS_PER_SECOND_SCALE as f64;
const MILLIDEGREES_PER_DEGREE: f64 = 1_000.0;

/// The catalog stores metres. Keep the validated millimetres shared by all
/// searches and movement checks instead of rounding every candidate again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CollisionRadius(i64);

impl TryFrom<f64> for CollisionRadius {
    type Error = Error;

    fn try_from(metres: f64) -> Result<Self> {
        validate_scaled(metres, SPACE_UNITS_PER_METER, "collision_radius", true)?;
        Ok(Self(quantize_i64(metres, SPACE_UNITS_PER_METER)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UnitConfig {
    pub(crate) type_name: String,
    pub(crate) unit_type_id: u32,
    pub(crate) formation: FormationConfig,
    pub(crate) domain: UnitDomain,
    /// Unit size classification.
    pub(crate) size: UnitSize,
    pub(crate) max_life: i64,
    collision_radius: CollisionRadius,
    pub(crate) move_speed: f64,
    pub(crate) rotate_speed: f64,
    pub(crate) has_body: bool,
    /// When `true`, the unit moves at full speed regardless of facing direction.
    pub(crate) free_move: bool,
    /// When `true`, the unit runs an independent unit-level target search that
    /// drives movement separately from individual skills.
    pub(crate) mech_search: bool,
    pub(crate) rvo: RvoConfig,
    /// Special transition-gated movement ability definition (e.g. burrowing or
    /// declarative transition locomotion), compiled once from unit rules and
    /// shared read-only across instances.
    pub(crate) movement_ability: Option<Arc<MovementAbilityDef>>,
    /// Execution ordering index of the unit's primary (`main`) skill slot.
    pub(crate) main_order: i32,
    pub(crate) attack: AttackConfig,
    /// Deferred main-skill or always-on unit feature reason, refused in [`Self::fired`].
    unsupported_reason: Option<String>,
}

/// Core timed stat-overlay buff descriptor for active round combat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BuffSpec {
    pub(crate) id: u32,
    pub(crate) divide: i32,
    pub(crate) additive: bool,
}

impl BuffSpec {
    /// Builds a [`BuffSpec`] from a tower destruction buff row.
    pub(crate) const fn from_destroyed_buff(id: u32, row: &DestroyedBuff) -> Self {
        Self {
            id,
            divide: row.buff_divide,
            additive: row.additive,
        }
    }
}

/// Collider priority applied while a movement transition locks a unit's RVO agent.
pub(crate) const MOVEMENT_LOCKED_COLLIDER_PRIORITY: i32 = 11;

/// First non-conflicting RVO `main_layer` assigned to isolated locomotion
/// channels (`0` = subterranean, `1` = ground, `2` = air).
pub(crate) const FIRST_ISOLATED_RVO_LAYER: i32 = 3;

/// Canonical controlled operations a movement provider may expose to consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum KernelMovementOp {
    /// Scales the active timed transition's total duration and milestone
    /// by `1 + clamp(rate_q32, -1, 0)` on the current transition instance only.
    ScaleActiveTimer,
}

/// Dense provider-local event handle resolved at host binding time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MovementEventId(pub(crate) u8);

/// Dense provider-local read-only state handle resolved at host binding time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MovementStateId(pub(crate) u8);

/// Dense provider-local controlled action handle resolved at host binding time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MovementActionId(pub(crate) u8);

/// Public controlled action exported by a movement ability provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportedMovementAction {
    pub(crate) name: String,
    pub(crate) op: KernelMovementOp,
    /// Public event during whose synchronous dispatch window consumers may invoke this action.
    pub(crate) allowed_on_event: MovementEventId,
}

/// Public contract exported by a movement provider for host-time consumer binding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MovementProviderExports {
    /// Public event names indexed 1-to-1 by [`MovementEventId`].
    pub(crate) events: Vec<String>,
    /// Public read-only state names indexed 1-to-1 by [`MovementStateId`] (and state bitmask).
    pub(crate) states: Vec<String>,
    /// Public controlled actions indexed 1-to-1 by [`MovementActionId`].
    pub(crate) actions: Vec<ExportedMovementAction>,
}

impl MovementProviderExports {
    pub(crate) fn resolve_event(&self, name: &str) -> Option<MovementEventId> {
        self.events.iter().enumerate().find_map(|(index, entry)| {
            (entry == name)
                .then(|| MovementEventId(u8::try_from(index).expect("export count fits u8")))
        })
    }

    pub(crate) fn resolve_state(&self, name: &str) -> Option<MovementStateId> {
        self.states.iter().enumerate().find_map(|(index, entry)| {
            (entry == name)
                .then(|| MovementStateId(u8::try_from(index).expect("export count fits u8")))
        })
    }

    pub(crate) fn resolve_action(&self, name: &str) -> Option<MovementActionId> {
        self.actions.iter().enumerate().find_map(|(index, entry)| {
            (entry.name == name)
                .then(|| MovementActionId(u8::try_from(index).expect("export count fits u8")))
        })
    }

    pub(crate) fn action(&self, id: MovementActionId) -> Option<&ExportedMovementAction> {
        self.actions.get(usize::from(id.0))
    }

    fn validate(&self) -> Result<()> {
        if self.events.len() > usize::from(u8::MAX)
            || self.states.len() > mechcore_modpack::MAX_MOVEMENT_EXPORTED_STATES
            || self.actions.len() > usize::from(u8::MAX)
        {
            return Err(Error::new(
                "movement provider exports exceed compact index range",
            ));
        }
        let mut seen = BTreeSet::new();
        for name in &self.events {
            if name.is_empty() || !seen.insert(name.as_str()) {
                return Err(Error::new(
                    "movement provider exported events must have unique non-empty names",
                ));
            }
        }
        seen.clear();
        for name in &self.states {
            if name.is_empty() || !seen.insert(name.as_str()) {
                return Err(Error::new(
                    "movement provider exported states must have unique non-empty names",
                ));
            }
        }
        seen.clear();
        for entry in &self.actions {
            if entry.name.is_empty() || !seen.insert(entry.name.as_str()) {
                return Err(Error::new(
                    "movement provider exported actions must have unique non-empty names",
                ));
            }
            if usize::from(entry.allowed_on_event.0) >= self.events.len() {
                return Err(Error::new(
                    "movement provider exported action references an unexported event",
                ));
            }
        }
        Ok(())
    }
}

/// Host-bound concrete parameter payload for a movement provider action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundMovementOp {
    ScaleActiveTimer { rate_q32: i64 },
}

/// Host-resolved provider-local action handle and validated parameter payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundMovementAction {
    pub(crate) action_id: MovementActionId,
    pub(crate) op: BoundMovementOp,
}

/// Dense host-bound handles mapping a [`mechcore_modpack::CompiledBehavior`]'s
/// symbolic `machine_events` / `machine_states` / `machine_actions` tables onto
/// the host unit's [`MovementProviderExports`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BehaviorMovementBindings {
    /// 1-to-1 with `CompiledBehavior::machine_events`.
    pub(crate) events: Vec<MovementEventId>,
    /// 1-to-1 with `CompiledBehavior::machine_states`.
    pub(crate) states: Vec<MovementStateId>,
    /// 1-to-1 with `CompiledBehavior::machine_actions`.
    pub(crate) actions: Vec<BoundMovementAction>,
}

fn bind_movement_action_op(
    who: &str,
    tr_idx: usize,
    action_name: &str,
    op: KernelMovementOp,
    params: &std::collections::BTreeMap<String, mechcore_modpack::CompiledMachineArg>,
) -> Result<BoundMovementOp> {
    use mechcore_modpack::{BehaviorParamType, CompiledMachineArg, fixed::Q32_ONE};

    match op {
        KernelMovementOp::ScaleActiveTimer => {
            if params.len() != 1 {
                return Err(Error::new(format!(
                    "{who} transition[{tr_idx}]: movement action {action_name:?} requires exactly one parameter \"rate\""
                )));
            }
            let Some(rate_arg) = params.get("rate") else {
                return Err(Error::new(format!(
                    "{who} transition[{tr_idx}]: movement action {action_name:?} requires parameter \"rate\""
                )));
            };
            let rate_q32 = match *rate_arg {
                CompiledMachineArg::ScalarQ32 { q32, dimension } => {
                    if let Some(dim) = dimension
                        && dim != BehaviorParamType::Rate
                    {
                        return Err(Error::new(format!(
                            "{who} transition[{tr_idx}]: movement action {action_name:?} parameter \"rate\" has dimension {}, expected rate",
                            dim.as_str()
                        )));
                    }
                    if !(-Q32_ONE..=0).contains(&q32) {
                        return Err(Error::new(format!(
                            "{who} transition[{tr_idx}]: movement action {action_name:?} parameter \"rate\" must be in [-1, 0]"
                        )));
                    }
                    q32
                }
                CompiledMachineArg::Int(v) => {
                    if !(-1..=0).contains(&v) {
                        return Err(Error::new(format!(
                            "{who} transition[{tr_idx}]: movement action {action_name:?} parameter \"rate\" must be in [-1, 0]"
                        )));
                    }
                    v << 32
                }
                CompiledMachineArg::Bool(_) => {
                    return Err(Error::new(format!(
                        "{who} transition[{tr_idx}]: movement action {action_name:?} parameter \"rate\" expected rate, got boolean"
                    )));
                }
            };
            Ok(BoundMovementOp::ScaleActiveTimer { rate_q32 })
        }
    }
}

/// Resolves and validates all cross-machine movement references in `machine`
/// against `movement_ability` fail-closed at host-binding time.
///
/// Returns `Ok(None)` immediately with zero allocations when `machine` declares
/// no machine references.
#[allow(
    clippy::too_many_lines,
    reason = "sequential event, state, on_enter, and transition action binding pass"
)]
pub(crate) fn bind_behavior_to_movement(
    who: &str,
    machine: &mechcore_modpack::CompiledBehavior,
    movement_ability: Option<&MovementAbilityDef>,
) -> Result<Option<BehaviorMovementBindings>> {
    use mechcore_modpack::{BehaviorMachineKind, CompiledBehaviorAction, CompiledTrigger};

    if !machine.has_machine_refs() {
        return Ok(None);
    }
    let Some(def) = movement_ability else {
        return Err(Error::new(format!(
            "{who}: references movement provider symbols, but host unit has no movement ability"
        )));
    };

    let mut events = Vec::with_capacity(machine.machine_events.len());
    for ev in &machine.machine_events {
        match ev.machine {
            BehaviorMachineKind::Movement => {
                let Some(event_id) = def.exports.resolve_event(&ev.event) else {
                    return Err(Error::new(format!(
                        "{who}: references unknown movement event {:?}",
                        ev.event
                    )));
                };
                events.push(event_id);
            }
        }
    }

    let mut states = Vec::with_capacity(machine.machine_states.len());
    for st in &machine.machine_states {
        match st.machine {
            BehaviorMachineKind::Movement => {
                let Some(state_id) = def.exports.resolve_state(&st.state) else {
                    return Err(Error::new(format!(
                        "{who}: references unknown movement state {:?}",
                        st.state
                    )));
                };
                states.push(state_id);
            }
        }
    }

    for (state_idx, state) in machine.states.iter().enumerate() {
        for act in &state.on_enter {
            if matches!(act, CompiledBehaviorAction::MachineAction { .. }) {
                return Err(Error::new(format!(
                    "{who} state[{state_idx}] on_enter: machine_action is not allowed in on_enter"
                )));
            }
        }
    }

    let mut resolved_actions: Vec<Option<BoundMovementAction>> =
        vec![None; machine.machine_actions.len()];
    for (tr_idx, tr) in machine.transitions.iter().enumerate() {
        for act in &tr.actions {
            let CompiledBehaviorAction::MachineAction { slot } = *act else {
                continue;
            };
            let Some(call) = machine.machine_actions.get(usize::from(slot)) else {
                return Err(Error::new(format!(
                    "{who} transition[{tr_idx}]: machine_action slot {slot} is out of bounds"
                )));
            };
            let CompiledTrigger::MachineEvent { slot: ev_slot } = tr.on else {
                return Err(Error::new(format!(
                    "{who} transition[{tr_idx}]: movement action {:?} must run on a movement event transition",
                    call.action
                )));
            };
            let Some(&tr_event_id) = events.get(usize::from(ev_slot)) else {
                return Err(Error::new(format!(
                    "{who} transition[{tr_idx}]: movement event slot {ev_slot} is out of bounds"
                )));
            };
            let ev_name = machine
                .machine_events
                .get(usize::from(ev_slot))
                .map_or("", |ev| ev.event.as_str());
            match call.machine {
                BehaviorMachineKind::Movement => {
                    let Some(action_id) = def.exports.resolve_action(&call.action) else {
                        return Err(Error::new(format!(
                            "{who} transition[{tr_idx}]: references unknown movement action {:?}",
                            call.action
                        )));
                    };
                    let exported = def
                        .exports
                        .action(action_id)
                        .expect("resolved movement action exists");
                    if exported.allowed_on_event != tr_event_id {
                        return Err(Error::new(format!(
                            "{who} transition[{tr_idx}]: movement action {:?} is not allowed during movement event {ev_name:?}",
                            call.action
                        )));
                    }
                    let op = bind_movement_action_op(
                        who,
                        tr_idx,
                        &call.action,
                        exported.op,
                        &call.params,
                    )?;
                    resolved_actions[usize::from(slot)] =
                        Some(BoundMovementAction { action_id, op });
                }
            }
        }
    }

    let mut actions = Vec::with_capacity(resolved_actions.len());
    for (slot, bound) in resolved_actions.into_iter().enumerate() {
        let Some(bound) = bound else {
            return Err(Error::new(format!(
                "{who}: unbound machine_action entry at slot {slot}"
            )));
        };
        actions.push(bound);
    }

    Ok(Some(BehaviorMovementBindings {
        events,
        states,
        actions,
    }))
}

/// RVO agent lock parameters applied while a movement state locks the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AgentLockSpec {
    pub(crate) collider_priority: i32,
    pub(crate) priority_q32: i64,
}

/// Compiled reversible overlay set active while occupying one movement state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MovementStateOverlays {
    pub(crate) lock_agent: bool,
    pub(crate) suspend_skills: bool,
    pub(crate) rvo_layer: Option<i32>,
    pub(crate) visibility: Option<Visibility>,
    pub(crate) suppress_main_attack: bool,
}

/// Compiled Q32.32 transition timer started on entering a `Transitioning` state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MovementStateTimer {
    pub(crate) duration_q32: i64,
    pub(crate) milestone_q32: Option<i64>,
}

/// Compiled simulation-layer state inside a [`MovementAbilityDef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledSimMovementState {
    pub(crate) phase: mechcore_modpack::MovementStatePhase,
    pub(crate) exported_states_mask: u64,
    pub(crate) overlays: MovementStateOverlays,
    pub(crate) timer: Option<MovementStateTimer>,
    pub(crate) on_enter_events: Vec<MovementEventId>,
}

/// Compiled simulation-layer transition edge inside a [`MovementAbilityDef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledSimMovementTransition {
    pub(crate) from: u8,
    pub(crate) on: mechcore_modpack::MovementTrigger,
    pub(crate) mode: mechcore_modpack::MovementTransitionMode,
    pub(crate) emit_events: Vec<MovementEventId>,
    pub(crate) keep_agent_locked: bool,
    pub(crate) to: u8,
}

/// Target arrival / exit trigger rule while moving in an `Active` state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "non-burrow policy variants are exercised in tests and reserved for future movement abilities"
)]
pub(crate) enum ArrivalPolicy {
    /// Use the unit's standard weapon reach checks.
    Default,
    /// Trigger exit transition when walked-on lock edge distance is `<= range_space`.
    ExitRange {
        range_space: i64,
        /// Whether a unit moving under a waypoint command without an attack target
        /// still tests its main lock against `range_space`.
        check_lock_under_waypoint: bool,
    },
}

/// Hidden-target reachability granted by the movement capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "non-burrow policy variants are exercised in tests and reserved for future movement abilities"
)]
pub(crate) enum HiddenTargetReach {
    NormalOnly,
    /// Can reach non-stealth hidden targets (`Visibility::Hide` and `Disappear`).
    NonStealth,
}

/// Behavior when a unit clears skill targets into idle under an active waypoint command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "non-burrow policy variants are exercised in tests and reserved for future movement abilities"
)]
pub(crate) enum WaypointTargetLoss {
    Standard,
    ImmediateResearch,
}

/// Fight-end drain policy while a special RVO layer is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "non-burrow policy variants are exercised in tests and reserved for future movement abilities"
)]
pub(crate) enum FightEndDrainPolicy {
    Standard,
    /// Keep main skill/clock/lock active during post-decision drain until final exit.
    DeferWhileLayerHeld,
}

/// Combat, targeting, waypoint, and fight-end integration rules owned by the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CombatIntegrationPolicy {
    pub(crate) idle_touch_radius_multiplier: i64,
    pub(crate) hidden_target_reach: HiddenTargetReach,
    pub(crate) waypoint_target_loss: WaypointTargetLoss,
    pub(crate) fight_end_drain: FightEndDrainPolicy,
}

/// Immutable, compiled definition of a unit's declarative movement state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MovementAbilityDef {
    pub(crate) initial_state: u8,
    pub(crate) states: Vec<CompiledSimMovementState>,
    pub(crate) transitions: Vec<CompiledSimMovementTransition>,
    pub(crate) lock_spec: AgentLockSpec,
    pub(crate) arrival: ArrivalPolicy,
    pub(crate) combat: CombatIntegrationPolicy,
    pub(crate) exports: MovementProviderExports,
}

impl MovementAbilityDef {
    /// Looks up the deterministic transition edge for `(from, on)`.
    #[must_use]
    pub(crate) fn transition(
        &self,
        from: u8,
        on: mechcore_modpack::MovementTrigger,
    ) -> Option<&CompiledSimMovementTransition> {
        self.transitions
            .iter()
            .find(|tr| tr.from == from && tr.on == on)
    }

    /// Compiles a validated `ModPack` [`mechcore_modpack::CompiledMovementMachine`]
    /// into an immutable simulation-layer [`MovementAbilityDef`].
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_compiled(
        machine: &mechcore_modpack::CompiledMovementMachine,
        isolated_rvo_layers: &BTreeMap<&str, i32>,
    ) -> Result<Self> {
        let quantize_time_q32 = |secs: f64, label: &str, allow_zero: bool| -> Result<i64> {
            validate_scaled(secs, TIME_UNITS_PER_SECOND, label, allow_zero)?;
            let units = quantize_u64(secs, TIME_UNITS_PER_SECOND);
            i64::try_from(
                i128::from(units) * i128::from(Q32_ONE) / i128::from(TIME_UNITS_PER_SECOND_SCALE),
            )
            .map_err(|_| Error::new(format!("{label} exceeds Q32.32 range")))
        };

        let mut states = Vec::with_capacity(machine.states.len());
        for st in &machine.states {
            let rvo_layer = match &st.overlays.rvo_channel {
                None => None,
                Some(pr::LocomotionRvoChannel::Subterranean {}) => Some(0),
                Some(pr::LocomotionRvoChannel::Ground {}) => Some(1),
                Some(pr::LocomotionRvoChannel::Air {}) => Some(2),
                Some(pr::LocomotionRvoChannel::Isolated { channel }) => {
                    let &layer = isolated_rvo_layers.get(channel.as_str()).ok_or_else(|| {
                        Error::new(format!(
                            "locomotion.rvo_channel {channel:?} was not assigned an RVO layer"
                        ))
                    })?;
                    Some(layer)
                }
            };
            let visibility = st.overlays.visibility.map(|vis| match vis {
                pr::LocomotionVisibility::Hide => Visibility::Hide,
                pr::LocomotionVisibility::Disappear => Visibility::Disappear,
                pr::LocomotionVisibility::Stealth => Visibility::Stealth,
            });
            let timer = match st.timer {
                None => None,
                Some(t) => Some(MovementStateTimer {
                    duration_q32: quantize_time_q32(t.duration_secs, "locomotion.duration", false)?,
                    milestone_q32: t
                        .milestone_secs
                        .map(|m| quantize_time_q32(m, "locomotion.milestone", true))
                        .transpose()?,
                }),
            };
            states.push(CompiledSimMovementState {
                phase: st.phase,
                exported_states_mask: st.exported_states_mask,
                overlays: MovementStateOverlays {
                    lock_agent: st.overlays.lock_agent,
                    suspend_skills: st.overlays.suspend_skills,
                    rvo_layer,
                    visibility,
                    suppress_main_attack: st.overlays.suppress_main_attack,
                },
                timer,
                on_enter_events: st
                    .on_enter_events
                    .iter()
                    .copied()
                    .map(MovementEventId)
                    .collect(),
            });
        }

        let transitions = machine
            .transitions
            .iter()
            .map(|tr| CompiledSimMovementTransition {
                from: tr.from,
                on: tr.on,
                mode: tr.mode,
                emit_events: tr
                    .emit_events
                    .iter()
                    .copied()
                    .map(MovementEventId)
                    .collect(),
                keep_agent_locked: tr.keep_agent_locked,
                to: tr.to,
            })
            .collect();

        let exports = MovementProviderExports {
            events: machine.events.clone(),
            states: machine.exported_states.clone(),
            actions: machine
                .exposed_actions
                .iter()
                .map(|act| ExportedMovementAction {
                    name: act.name.clone(),
                    op: match act.op {
                        mechcore_modpack::MovementExposedOp::ScaleActiveTimer => {
                            KernelMovementOp::ScaleActiveTimer
                        }
                    },
                    allowed_on_event: MovementEventId(act.allowed_on_event),
                })
                .collect(),
        };

        let arrival = match machine.arrival.exit_range {
            None => ArrivalPolicy::Default,
            Some(range) => {
                validate_scaled(
                    range,
                    SPACE_UNITS_PER_METER,
                    "locomotion.arrival.exit_range",
                    false,
                )?;
                ArrivalPolicy::ExitRange {
                    range_space: quantize_i64(range, SPACE_UNITS_PER_METER),
                    check_lock_under_waypoint: machine.arrival.check_lock_under_waypoint,
                }
            }
        };

        let def = Self {
            initial_state: machine.initial_state,
            states,
            transitions,
            lock_spec: AgentLockSpec {
                collider_priority: MOVEMENT_LOCKED_COLLIDER_PRIORITY,
                priority_q32: Q32_ONE,
            },
            arrival,
            combat: CombatIntegrationPolicy {
                idle_touch_radius_multiplier: machine.combat.idle_touch_radius_multiplier,
                hidden_target_reach: if machine.combat.reaches_hidden_non_stealth {
                    HiddenTargetReach::NonStealth
                } else {
                    HiddenTargetReach::NormalOnly
                },
                waypoint_target_loss: if machine.combat.waypoint_immediate_research {
                    WaypointTargetLoss::ImmediateResearch
                } else {
                    WaypointTargetLoss::Standard
                },
                fight_end_drain: if machine.combat.defer_fight_end_drain {
                    FightEndDrainPolicy::DeferWhileLayerHeld
                } else {
                    FightEndDrainPolicy::Standard
                },
            },
            exports,
        };
        def.validate()?;
        Ok(def)
    }

    /// Returns whether this movement capability can reach non-stealth hidden targets.
    #[must_use]
    pub(crate) const fn reaches_hidden_non_stealth(&self) -> bool {
        matches!(
            self.combat.hidden_target_reach,
            HiddenTargetReach::NonStealth
        )
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.states.is_empty() || usize::from(self.initial_state) >= self.states.len() {
            return Err(Error::new(
                "movement_ability must have a valid initial_state",
            ));
        }
        let state_count = self.states.len();
        let event_count = self.exports.events.len();
        for (idx, st) in self.states.iter().enumerate() {
            for &ev in &st.on_enter_events {
                if usize::from(ev.0) >= event_count {
                    return Err(Error::new(format!(
                        "movement_ability state[{idx}] on_enter event {} is out of bounds",
                        ev.0
                    )));
                }
            }
            if let Some(timer) = st.timer {
                if timer.duration_q32 <= 0 {
                    return Err(Error::new(format!(
                        "movement_ability state[{idx}] timer duration must be positive"
                    )));
                }
                if let Some(ms) = timer.milestone_q32
                    && (ms < 0 || ms > timer.duration_q32)
                {
                    return Err(Error::new(format!(
                        "movement_ability state[{idx}] timer milestone must be in [0, duration]"
                    )));
                }
            }
        }
        for (idx, tr) in self.transitions.iter().enumerate() {
            if usize::from(tr.from) >= state_count || usize::from(tr.to) >= state_count {
                return Err(Error::new(format!(
                    "movement_ability transition[{idx}] state index out of bounds"
                )));
            }
            for &ev in &tr.emit_events {
                if usize::from(ev.0) >= event_count {
                    return Err(Error::new(format!(
                        "movement_ability transition[{idx}] emit event {} is out of bounds",
                        ev.0
                    )));
                }
            }
            if matches!(
                tr.on,
                mechcore_modpack::MovementTrigger::EnterMoving
                    | mechcore_modpack::MovementTrigger::LeaveMoving
            ) && self.states[usize::from(tr.to)].phase
                == mechcore_modpack::MovementStatePhase::Transitioning
                && self.states[usize::from(tr.to)].timer.is_none()
            {
                return Err(Error::new(format!(
                    "movement_ability transition[{idx}] targets transitioning state without timer"
                )));
            }
        }
        let any_rvo_layer = self.states.iter().any(|st| st.overlays.rvo_layer.is_some());
        if !any_rvo_layer
            && matches!(
                self.combat.fight_end_drain,
                FightEndDrainPolicy::DeferWhileLayerHeld
            )
        {
            return Err(Error::new(
                "movement_ability.combat.fight_end_drain DeferWhileLayerHeld requires an rvo_layer overlay",
            ));
        }
        if let ArrivalPolicy::ExitRange { range_space, .. } = self.arrival
            && range_space <= 0
        {
            return Err(Error::new(
                "movement_ability.arrival.exit_range must be positive",
            ));
        }
        if self.combat.idle_touch_radius_multiplier < 2 {
            return Err(Error::new(
                "movement_ability.combat.idle_touch_radius_multiplier must be >= 2",
            ));
        }
        self.exports.validate()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RvoConfig {
    pub(crate) outer_radius: f64,
    pub(crate) inner_radius: f64,
    pub(crate) size: RvoSize,
    pub(crate) collider_priority: i32,
    pub(crate) priority: f64,
}

impl RvoConfig {
    pub(crate) fn outer_radius(&self) -> i64 {
        quantize_i64(self.outer_radius, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn inner_radius(&self) -> i64 {
        quantize_i64(self.inner_radius, SPACE_UNITS_PER_METER)
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn priority_q32(&self) -> i64 {
        (self.priority * Q32_UNITS_PER_ONE).trunc() as i64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RvoSize {
    Xs,
    S,
    M,
    L,
    Xl,
    Xxl,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FormationConfig {
    pub(crate) members: u32,
    pub(crate) slot_size: f64,
    pub(crate) footprint: FormationFootprint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FormationFootprint {
    pub(crate) width: f64,
    pub(crate) depth: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum UnitDomain {
    Ground,
    Air,
}

pub(crate) use mechcore_modpack::UnitSize;

#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the skill row's flags are independent fields"
)]
pub(crate) struct AttackConfig {
    /// Projectile collision resistance strength against destructible crystals.
    pub(crate) projectile_strength: i32,
    pub(crate) base_damage: i64,
    pub(crate) min_range: f64,
    pub(crate) range: f64,
    pub(crate) extra_shield_range: f64,
    pub(crate) attack_half_angle: f64,
    pub(crate) targets: AttackTargets,
    pub(crate) lock_target: bool,
    pub(crate) quick_switch_target: bool,
    pub(crate) timing: AttackTiming,
    /// Optional magazine capacity and reload duration for magazine-fed skills.
    pub(crate) magazine: Option<Magazine>,
    pub(crate) splash_radius: f64,
    /// Whether hits carry the fire-damage flag.
    pub(crate) fire_damage: bool,
    pub(crate) weapons: WeaponTopology,
    /// Whether this skill is a melee attack (also determines melee vs. ranged
    /// targeting category membership).
    pub(crate) melee: bool,
    /// Whether hits pass through shields.
    pub(crate) crosses_shields: bool,
    /// When `true`, target search scores candidates relative to each weapon's
    /// default rest rotation.
    pub(crate) default_rotation_search: bool,
    /// Impact center, windup interruption, and stealth-retention flags.
    pub(crate) impact: SkillImpact,
    /// Side-arm alternation parameters when `scheduling.kind == "side_arm"`.
    pub(crate) side_arm: Option<SideArmConfig>,
    pub(crate) path: AttackPath,
}

/// Compiled expanding-wave parameters on an `instant` impact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImpactWave {
    pub(crate) interval: f64,
    pub(crate) step_radius: f64,
}

impl ImpactWave {
    pub(crate) fn step_radius(self) -> i64 {
        quantize_i64(self.step_radius, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn interval_q32(self) -> i64 {
        pr::decimal_to_q32_trunc(self.interval).expect("validated finite wave interval")
    }
}

/// Compiled impact geometry and visibility flags from [`sk::SkillImpact`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SkillImpact {
    pub(crate) origin: sk::ImpactOrigin,
    pub(crate) windup_interrupt: sk::WindupInterrupt,
    pub(crate) retained_reaches_stealth: bool,
    pub(crate) shield_blocks_center: bool,
    pub(crate) wave: Option<ImpactWave>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttackTargets {
    pub(crate) ground: bool,
    pub(crate) air: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AttackTiming {
    pub(crate) interval: f64,
    pub(crate) interval_offset: f64,
    pub(crate) prepare: f64,
    pub(crate) attack_point: f64,
    pub(crate) backswing: f64,
    pub(crate) cooling: f64,
}

/// Magazine parameters: rounds fired before reloading and reload duration in
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Magazine {
    pub(crate) capacity: u32,
    pub(crate) reload: f64,
}

impl Magazine {
    pub(crate) fn reload_time_units(self) -> u64 {
        quantize_u64(self.reload, TIME_UNITS_PER_SECOND)
    }
}

pub(crate) use mechcore_modpack::skills::WeaponLayout;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WeaponTopology {
    pub(crate) layout: WeaponLayout,
    /// Whether this slot is scheduled as a side arm alternating with the main skill.
    pub(crate) is_side_arm: bool,
    /// Pack-defined weapon indices in firing order.
    pub(crate) indices: Vec<i32>,
    pub(crate) per_skill: u32,
    pub(crate) fusillade: Option<bool>,
    pub(crate) allow_same_target: Option<bool>,
    pub(crate) rotation_speed: Option<f64>,
    /// When `true`, each weapon has a fixed transform parented to the unit and
    /// updates its rotation only when explicitly synced to the unit's facing.
    pub(crate) fixed_to_body: bool,
    /// Per-weapon default rest angle and left/right traversal limits in the
    /// order of `indices`; `None` when all weapons rotate freely.
    pub(crate) arcs: Option<Vec<WeaponArc>>,
    /// Mount reference frame for weapon arcs: the unit body/turret when
    /// [`WeaponMount::MechBody`], or the unit root otherwise.
    pub(crate) mount: WeaponMount,
}

/// Reference frame on which a skill's weapons are mounted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WeaponMount {
    #[default]
    Default,
    MechBody,
}

/// One weapon's rotation in degrees: where it rests from the unit's rotation,
/// and how far it may turn to either side, a side that is absent turning
/// freely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WeaponArc {
    pub(crate) default: i32,
    pub(crate) left: Option<i32>,
    pub(crate) right: Option<i32>,
}

/// Persistent unit production line gated by a `gate_production` extra skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledGateProduction {
    pub(crate) source_id: i32,
    pub(crate) unit_type_id: u32,
    pub(crate) parent_level: bool,
    pub(crate) max_batch: u32,
    pub(crate) max_alive: u32,
    pub(crate) per_time: u32,
    pub(crate) interval_q32: i64,
    pub(crate) appear_q32: i64,
    pub(crate) body_frame: bool,
    pub(crate) offsets: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AttackPath {
    Projectile {
        count: u32,
        release_interval: f64,
        speed: f64,
        target_offset_radius: f64,
        evenly_allocate_targets: bool,
        extra_search_range: f64,
        pre_flight_height: f64,
        simulated_motion: bool,
        interceptible: bool,
        max_life: i64,
    },
    Direct,
    Laser {
        damage_multipliers: Vec<f64>,
    },
    ControlBeam {
        warmup_attack_count: u32,
        warmup_damage_multiplier: f64,
        /// Buff IDs preserved on a unit when team-conversion clears its buffs.
        keeps_buffs: Vec<u32>,
    },
    /// Sweeping area attack: a `length` by `width` metre strip swept across the
    /// target for `damage_times` hits spaced `damage_interval` seconds apart
    /// after `damage_delay`, with per-target-radius hit caps in `hit_caps`.
    Sweep {
        perpendicular: bool,
        length: u32,
        width: u32,
        sweeps: u32,
        damage_times: u32,
        damage_interval: f64,
        damage_delay: f64,
        hit_caps: Vec<SweepHitCap>,
    },
    /// Self-centered proximity-gated area strike (`cadence.gate = around_enemy_count`).
    Around {
        select_radius: f64,
        target_count: u32,
    },
    /// Self-destructing melee cast (`on_cast: [{ type: "self_destruct", ... }]`).
    Suicide {
        /// Level-1 static attack base carried for MCFR `attack_damage` snapshots.
        attack_base: i64,
        /// Stat basis used to compute deferred detonation damage.
        damage_basis: mechcore_modpack::BehaviorDamageBasis,
        /// Multiplier in Q32.32 applied to `damage_basis`.
        multiplier_q32: i64,
        /// Whether the detonation damages friendly actors.
        friendly_fire: bool,
        /// Optional ground fire `(radius_q32, life_time_q32)` spawned on detonation.
        dead_fire: Option<(i64, i64)>,
    },
    /// Skill-gated unit production line (`delivery.type = "gate_production"`).
    GateProduction(Box<CompiledGateProduction>),
    /// Delivery path deferred in the current simulator stage, refused in [`UnitConfig::fired`].
    Unsupported {
        reason: &'static str,
    },
}

/// Side-arm extra-skill alternation parameters (`scheduling.kind = "side_arm"`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SideArmConfig {
    pub(crate) search_range: f64,
    pub(crate) fire_delay: f64,
}

impl SideArmConfig {
    pub(crate) fn search_range_units(self) -> i64 {
        quantize_i64(self.search_range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn fire_delay_time_units(self) -> u64 {
        quantize_u64(self.fire_delay, TIME_UNITS_PER_SECOND)
    }
}

/// Maximum sweep hits allowed against a target of the given radius threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SweepHitCap {
    pub(crate) radius: f64,
    pub(crate) hits: u32,
}

pub(crate) struct UnitConfigs {
    units: BTreeMap<String, UnitConfig>,
}

/// Delayed flank/ambush deployment parameters compiled from `rules/world.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SuperDeploymentConfig {
    /// Base travel duration in Q32.32 seconds.
    pub(crate) travel_time_q32: i64,
    /// Initial life share on fight start in Q32.32 (in `(0, 1]`).
    pub(crate) life_rate_q32: i64,
}

impl SuperDeploymentConfig {
    fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let spec = doc.rules.world.super_deployment;
        let travel_time_q32 = pr::decimal_to_q32_trunc(spec.travel_time).map_err(Error::new)?;
        let life_rate_q32 = pr::decimal_to_q32_trunc(spec.life_rate).map_err(Error::new)?;
        let q32_one = mechcore_modpack::fixed::Q32_ONE;
        if travel_time_q32 <= 0 {
            return Err(Error::new(
                "world.super_deployment.travel_time must be positive",
            ));
        }
        if !(1..=q32_one).contains(&life_rate_q32) {
            return Err(Error::new(
                "world.super_deployment.life_rate must be in (0, 1]",
            ));
        }
        Ok(Self {
            travel_time_q32,
            life_rate_q32,
        })
    }
}

/// Global ground-fire damage and periodic tick interval compiled from
/// `rules/world.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GroundFireConfig {
    pub(crate) damage: i64,
    pub(crate) interval_steps: u32,
}

impl GroundFireConfig {
    fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let spec = doc.rules.world.ground_fire;
        if spec.damage <= 0 {
            return Err(Error::new("world.ground_fire.damage must be positive"));
        }
        let interval_q32 = pr::decimal_to_q32_trunc(spec.interval).map_err(Error::new)?;
        let steps = crate::fight::seconds_q32_to_steps(interval_q32);
        let interval_steps = u32::try_from(steps)
            .ok()
            .filter(|&s| s >= 1)
            .ok_or_else(|| Error::new("world.ground_fire.interval must resolve to >= 1 tick"))?;
        Ok(Self {
            damage: spec.damage,
            interval_steps,
        })
    }
}

/// Compiled `on_hit.spawn_terrain` effect on an extra skill slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledSkillTerrain {
    pub(crate) kind: pr::TerrainKind,
    pub(crate) radius_q32: i64,
    pub(crate) life_time_q32: Option<i64>,
    pub(crate) fire_life_time_q32: Option<i64>,
    pub(crate) rounds: u32,
    pub(crate) buff: Option<crate::modifier::CompiledBuff>,
}

/// Per-slot range and attack-angle overrides for a `join_group` slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JoinOverrides {
    /// Additional range beyond the main skill's effective range, in millimetres.
    pub(crate) range_offset_mm: i64,
    /// Optional attack half-angle override in millidegrees.
    pub(crate) attack_half_angle_mdeg: Option<i64>,
}

/// Compiled autonomous extra-skill slot payload.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CompiledExtraSlot {
    pub(crate) initial_state: sk::SlotInitialState,
    pub(crate) transient_preemptive: bool,
    pub(crate) policy: sk::ResolvedSlotPolicy,
    pub(crate) damage_amount: Option<sk::DamageAmount>,
    pub(crate) shield_override: Option<i64>,
    pub(crate) attack: AttackConfig,
    pub(crate) direct_buff: Option<crate::modifier::CompiledBuff>,
    pub(crate) spawn_terrain: Option<CompiledSkillTerrain>,
    /// Independent skill-local attribute corrections for `AttributeChannelScope::Own`.
    pub(crate) skill_corrections: Vec<crate::data::Entry>,
}

/// Compiled payload for one unlocked extra skill slot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CompiledSlotKind {
    /// Appends additional weapon slots directly into the unit's `main` weapon group.
    JoinMainGroup {
        indices: Vec<i32>,
        overrides: JoinOverrides,
    },
    /// Runs as an autonomous extra skill (single, standalone subslots, or grouped).
    Extra(Box<CompiledExtraSlot>),
}

/// Compiled extra skill slot unlocked by a unit technology.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExtraSkillConfig {
    pub(crate) slot_id: String,
    pub(crate) order: i32,
    pub(crate) tech_id: Option<i32>,
    pub(crate) emp_immune: bool,
    pub(crate) deferred_on_travel: bool,
    /// `DamageReduceRateBase` entries contributed by the owning technology,
    /// retained by an EMP-disabled skill while finishing an in-flight attack.
    pub(crate) tech_damage_reduce_rate_base: Vec<crate::data::Entry>,
    pub(crate) kind: CompiledSlotKind,
}

/// Compiles one technology-unlocked extra skill slot, failing closed on any
/// scheduling, topology, policy, or delivery outside the active simulator stage.
#[allow(clippy::too_many_lines)]
pub(crate) fn compile_extra_skill_slot(
    doc: &CompiledCatalog,
    unit_slug: &str,
    slot_id: &str,
    slot: &sk::SkillSlotSpec,
    tech_id: Option<i32>,
    emp_immune: bool,
) -> std::result::Result<ExtraSkillConfig, String> {
    let ctx = format!("unit {unit_slug:?} extra skill slot {slot_id:?}");
    match &slot.scheduling {
        sk::SlotScheduling::JoinGroup { target_slot } => {
            if slot.deferred_on_travel {
                return Err(format!(
                    "{ctx}: join_group slot does not support deferred_on_travel"
                ));
            }
            if slot.initial_state != sk::SlotInitialState::Active {
                return Err(format!(
                    "{ctx}: join_group slot requires initial_state \"active\""
                ));
            }
            if target_slot != "main" {
                return Err(format!(
                    "{ctx}: join_group target_slot {target_slot:?} is not supported"
                ));
            }
            if slot.skill.is_some() {
                return Err(format!(
                    "{ctx}: join_group slot must not carry an inline skill"
                ));
            }
            if slot.topology.layout != sk::WeaponLayout::Group || slot.topology.indices.is_empty() {
                return Err(format!(
                    "{ctx}: join_group slot requires non-empty group topology"
                ));
            }
            let overrides = slot.overrides.unwrap_or_default();
            let range_offset_mm =
                quantize_signed_space(overrides.range_offset, "overrides.range_offset")
                    .map_err(|e| format!("{ctx}: {e}"))?;
            let attack_half_angle_mdeg = overrides
                .attack_half_angle
                .map(|angle| quantize_millidegrees(angle, "overrides.attack_half_angle", true))
                .transpose()
                .map_err(|e| format!("{ctx}: {e}"))?;
            Ok(ExtraSkillConfig {
                slot_id: slot_id.to_owned(),
                order: slot.order,
                tech_id,
                emp_immune,
                deferred_on_travel: false,
                tech_damage_reduce_rate_base: Vec::new(),
                kind: CompiledSlotKind::JoinMainGroup {
                    indices: slot.topology.indices.clone(),
                    overrides: JoinOverrides {
                        range_offset_mm,
                        attack_half_angle_mdeg,
                    },
                },
            })
        }
        sk::SlotScheduling::Independent
        | sk::SlotScheduling::SideArm { .. }
        | sk::SlotScheduling::TransientPreemptive { .. }
        | sk::SlotScheduling::FsmControlled => {
            if let sk::SlotScheduling::SideArm { anchor_slot, .. } = &slot.scheduling
                && anchor_slot != "main"
            {
                return Err(format!(
                    "{ctx}: side_arm anchor_slot {anchor_slot:?} is not supported"
                ));
            }
            let transient_preemptive = match &slot.scheduling {
                sk::SlotScheduling::TransientPreemptive { preempts } => {
                    if preempts != "main" {
                        return Err(format!(
                            "{ctx}: transient_preemptive target {preempts:?} is not supported"
                        ));
                    }
                    true
                }
                _ => false,
            };
            let policy = slot.effective_policy();
            let skill = slot
                .skill
                .as_ref()
                .ok_or_else(|| format!("{ctx}: missing inline skill specification"))?;
            if skill
                .effects
                .on_cast
                .iter()
                .any(|e| !matches!(e, sk::SkillEffectEntry::SelfDestruct { .. }))
            {
                return Err(format!(
                    "{ctx}: unsupported on_cast effect in extra skill slot"
                ));
            }
            let damage_amount = skill.damage_effect().map(|d| d.amount.clone());
            let shield_override = skill.shield_override();
            let attack = attack_config_from_slot_and_skill(
                doc,
                unit_slug,
                Some((slot_id, tech_id)),
                slot,
                skill,
            )
            .map_err(|e| format!("{ctx}: {e}"))?;
            attack.validate().map_err(|e| format!("{ctx}: {e}"))?;
            let direct_buff = skill
                .direct_buff_effect()
                .map(|b| crate::modifier::CompiledBuff::compile(b, doc))
                .transpose()
                .map_err(|e| format!("{ctx}: {e}"))?;
            let spawn_terrain = skill
                .terrain_effect()
                .map(|t| compile_skill_terrain(t, skill.impact.splash_radius, doc))
                .transpose()
                .map_err(|e| format!("{ctx}: {e}"))?;
            Ok(ExtraSkillConfig {
                slot_id: slot_id.to_owned(),
                order: slot.order,
                tech_id,
                emp_immune,
                deferred_on_travel: slot.deferred_on_travel,
                tech_damage_reduce_rate_base: Vec::new(),
                kind: CompiledSlotKind::Extra(Box::new(CompiledExtraSlot {
                    initial_state: slot.initial_state,
                    transient_preemptive,
                    policy,
                    damage_amount,
                    shield_override,
                    attack,
                    direct_buff,
                    spawn_terrain,
                    skill_corrections: Vec::new(),
                })),
            })
        }
        other @ sk::SlotScheduling::Primary => Err(format!(
            "{ctx}: scheduling {other:?} is not enabled in this simulator stage"
        )),
    }
}

fn compile_skill_terrain(
    spec: &sk::SpawnTerrainEffect,
    default_splash: f64,
    doc: &CompiledCatalog,
) -> std::result::Result<CompiledSkillTerrain, String> {
    let kind = match spec.kind {
        sk::SkillTerrainKind::Fire => pr::TerrainKind::Fire,
        sk::SkillTerrainKind::Oil => pr::TerrainKind::Oil,
        sk::SkillTerrainKind::Fog => pr::TerrainKind::Fog,
        sk::SkillTerrainKind::Acid => pr::TerrainKind::Acid,
    };
    let radius = spec.radius.unwrap_or(default_splash);
    let radius_q32 = pr::decimal_to_q32_trunc(radius)?;
    if radius_q32 <= 0 {
        return Err("spawn_terrain radius must quantize to > 0".to_owned());
    }
    let life_time_q32 = spec.life_time.map(pr::decimal_to_q32_trunc).transpose()?;
    let fire_life_time_q32 = spec
        .fire_life_time
        .map(pr::decimal_to_q32_trunc)
        .transpose()?;
    let buff = spec
        .buff
        .as_ref()
        .map(|b| crate::modifier::CompiledBuff::compile(b, doc))
        .transpose()?;
    Ok(CompiledSkillTerrain {
        kind,
        radius_q32,
        life_time_q32,
        fire_life_time_q32,
        rounds: spec.rounds,
        buff,
    })
}

pub(crate) struct SimulationConfig {
    pub(crate) game_build: String,
    pub(crate) units: UnitConfigs,
    pub(crate) structures: crate::layout::StructureConfigs,
    pub(crate) contraptions: crate::layout::ContraptionConfigs,
    pub(crate) powers: crate::layout::PowerConfigs,
    pub(crate) towers: TowersConfig,
    pub(crate) maps: MapsConfig,
    pub(crate) super_deployment: SuperDeploymentConfig,
    pub(crate) ground_fire: GroundFireConfig,
}

/// One building placed on a map: a fixed side tower or a destructible neutral crystal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MapBuilding {
    Tower {
        team_id: u32,
        building_type_id: u32,
        /// Whole metres.
        x: i64,
        /// Whole metres.
        z: i64,
    },
    Crystal {
        /// Raw Q32.32 metres.
        x: i64,
        /// Raw Q32.32 metres.
        z: i64,
        /// Raw Q32.32 metres.
        radius: i64,
        collider_priority: i32,
        life: i64,
        strength: i32,
    },
}

/// Map datasets keyed by scenario map ID.
#[derive(Debug, Clone)]
pub(crate) struct MapsConfig {
    /// Map dataset slug keyed by map ID; multiple map IDs may share one dataset.
    maps: BTreeMap<i32, String>,
    /// Neutral and tower buildings for each map dataset in creation order.
    map_data: BTreeMap<String, Vec<MapBuilding>>,
}

/// One tower strengthen level (level 0 upwards).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TowerLevel {
    pub(crate) level: u8,
    pub(crate) life: i64,
    pub(crate) buff: u32,
    /// Debuff duration in whole seconds.
    pub(crate) duration: u32,
}

/// Quantized tower-destruction debuff rates and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DestroyedBuff {
    pub(crate) buff_divide: i32,
    pub(crate) additive: bool,
    pub(crate) affects_structures: bool,
    pub(crate) move_speed_rate: i64,
    pub(crate) damage_rate: i64,
    pub(crate) amplify_damage_rate: i64,
}

/// Map tower buildings, strengthen levels, and tower-destruction debuff rules.
#[derive(Debug, Clone)]
pub(crate) struct TowersConfig {
    /// Map tower building descriptors.
    pub(crate) buildings: Vec<BuildingConfig>,
    /// Pack-defined tower names keyed by `building_type_id` (1-based).
    pub(crate) names: BTreeMap<u32, String>,
    /// Buff applied to a side when one of its towers is destroyed.
    pub(crate) destroyed_buff: DestroyedBuff,
    /// Tower strengthen levels starting at level 0.
    pub(crate) levels: Vec<TowerLevel>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BuildingConfig {
    pub(crate) team_id: u32,
    pub(crate) building_type_id: u32,
    pub(crate) position: BuildingPosition,
    pub(crate) life: i64,
    /// Experience awarded to the attacking unit when this tower is destroyed.
    pub(crate) exp: i64,
    pub(crate) radius: f64,
    pub(crate) collision_enabled: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BuildingPosition {
    x: f64,
    z: f64,
}

impl SimulationConfig {
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let towers = TowersConfig::from_document(doc)?;
        let maps = MapsConfig::from_document(doc, &towers)?;
        let units = UnitConfigs::from_document(doc)?;
        let structures = crate::layout::StructureConfigs::from_document(doc)?;
        let contraptions = crate::layout::ContraptionConfigs::from_document(doc)?;
        let powers = crate::layout::PowerConfigs::from_document(doc)?;
        let super_deployment = SuperDeploymentConfig::from_document(doc)?;
        let ground_fire = GroundFireConfig::from_document(doc)?;
        Ok(Self {
            game_build: doc.build.clone(),
            units,
            structures,
            contraptions,
            powers,
            towers,
            maps,
            super_deployment,
            ground_fire,
        })
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        Self::from_document(CompiledCatalog::test_mechabellum())
    }
}

impl TowersConfig {
    #[allow(
        clippy::too_many_lines,
        reason = "compiles tower slots, destruction debuffs, and levels from world rules"
    )]
    fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let rules = &doc.rules;
        let ids = &doc.ids;
        let mut names = BTreeMap::new();
        for slug in &rules.world.tower_slots {
            let &type_id = ids
                .towers
                .get(slug)
                .ok_or_else(|| Error::new(format!("tower slot {slug:?} has no resolved id")))?;
            names.insert(type_id, slug.clone());
        }

        let default_map_slug = rules
            .primary_mode()
            .and_then(|mode| mode.opening.scenarios.get(&mode.opening.default_scenario))
            .map(|scenario| scenario.map.as_str())
            .or_else(|| rules.maps.keys().next().map(String::as_str))
            .ok_or_else(|| Error::new("pack defines no map for tower placement"))?;
        let default_map = rules.maps.get(default_map_slug).ok_or_else(|| {
            Error::new(format!(
                "default scenario map {default_map_slug:?} is missing from rules.maps"
            ))
        })?;

        let default_towers = rules.map_towers(default_map);
        let mut buildings = Vec::with_capacity(default_towers.len());
        for placed in default_towers {
            let &building_type_id = ids.towers.get(&placed.structure).ok_or_else(|| {
                Error::new(format!(
                    "map tower structure {:?} has no resolved id",
                    placed.structure
                ))
            })?;
            let Some(pr::StructureSpec::Tower {
                max_life,
                exp,
                radius,
                collision_enabled,
                ..
            }) = rules.structures.get(&placed.structure)
            else {
                return Err(Error::new(format!(
                    "map tower {:?} is not a tower structure in rules.structures",
                    placed.structure
                )));
            };
            #[allow(
                clippy::cast_precision_loss,
                reason = "tower coordinates are small whole-metre integers"
            )]
            buildings.push(BuildingConfig {
                team_id: placed.team,
                building_type_id,
                position: BuildingPosition {
                    x: placed.x as f64,
                    z: placed.z as f64,
                },
                life: *max_life,
                exp: *exp,
                radius: *radius,
                collision_enabled: *collision_enabled,
            });
        }

        let tb = &rules.world.tower_destroyed_buff;
        let destroyed_buff = DestroyedBuff {
            buff_divide: tb.divide,
            additive: tb.additive,
            affects_structures: tb.affects_structures,
            move_speed_rate: pr::decimal_to_q32_trunc(tb.move_speed_rate).map_err(Error::new)?,
            damage_rate: pr::decimal_to_q32_trunc(tb.damage_rate).map_err(Error::new)?,
            amplify_damage_rate: pr::decimal_to_q32_trunc(tb.amplify_damage_rate)
                .map_err(Error::new)?,
        };

        let mut levels = Vec::with_capacity(rules.world.tower_levels.len());
        for (idx, lvl) in rules.world.tower_levels.iter().enumerate() {
            let level = u8::try_from(idx)
                .map_err(|_| Error::new(format!("tower level {idx} exceeds u8")))?;
            let buff = doc.buff_id(&lvl.loss_buff).ok_or_else(|| {
                Error::new(format!(
                    "tower level {idx} loss_buff {:?} has no resolved buff id",
                    lvl.loss_buff
                ))
            })?;
            validate_scaled(lvl.duration, 1.0, "tower_levels.duration", true)?;
            let duration = u32::try_from(quantize_u64(lvl.duration, 1.0)).map_err(|_| {
                Error::new(format!(
                    "tower level {idx} duration {} exceeds u32",
                    lvl.duration
                ))
            })?;
            levels.push(TowerLevel {
                level,
                life: lvl.life,
                buff,
                duration,
            });
        }

        let towers = Self {
            buildings,
            names,
            destroyed_buff,
            levels,
        };
        towers.validate()?;
        Ok(towers)
    }

    pub(crate) fn building_name(&self, building_type_id: u32) -> Option<&str> {
        self.names.get(&building_type_id).map(String::as_str)
    }

    fn validate(&self) -> Result<()> {
        if self.buildings.is_empty() {
            return Err(Error::new("tower config must contain tower building rows"));
        }
        if !self
            .levels
            .iter()
            .enumerate()
            .all(|(index, level)| usize::from(level.level) == index)
        {
            return Err(Error::new("the tower levels are not 0 onwards in order"));
        }
        for building in &self.buildings {
            if building.team_id > 1 || building.building_type_id == 0 || building.life <= 0 {
                return Err(Error::new(
                    "a tower building contains invalid identities or life",
                ));
            }
            validate_signed_scaled(building.position.x, SPACE_UNITS_PER_METER, "position.x")?;
            validate_signed_scaled(building.position.z, SPACE_UNITS_PER_METER, "position.z")?;
            validate_scaled(building.radius, SPACE_UNITS_PER_METER, "radius", false)?;
        }
        Ok(())
    }
}

impl MapsConfig {
    fn from_document(doc: &CompiledCatalog, towers: &TowersConfig) -> Result<Self> {
        let rules = &doc.rules;
        let ids = &doc.ids;
        let mut maps = BTreeMap::new();
        if let Some(mode) = rules.primary_mode() {
            for (scenario_slug, scenario) in &mode.opening.scenarios {
                let &map_id = ids.scenarios.get(scenario_slug).ok_or_else(|| {
                    Error::new(format!("scenario {scenario_slug:?} has no resolved map id"))
                })?;
                maps.insert(map_id, scenario.map.clone());
            }
        } else {
            for (map_slug, &map_id) in &ids.scenarios {
                maps.insert(map_id, map_slug.clone());
            }
        }

        let mut map_data = BTreeMap::new();
        for (map_slug, spec) in &rules.maps {
            let map_towers = rules.map_towers(spec);
            let mut buildings = Vec::with_capacity(map_towers.len() + spec.crystals.len());
            for tower in map_towers {
                let &building_type_id = ids.towers.get(&tower.structure).ok_or_else(|| {
                    Error::new(format!(
                        "map {map_slug:?} tower {:?} has no resolved id",
                        tower.structure
                    ))
                })?;
                buildings.push(MapBuilding::Tower {
                    team_id: tower.team,
                    building_type_id,
                    x: tower.x,
                    z: tower.z,
                });
            }
            for crystal in &spec.crystals {
                buildings.push(MapBuilding::Crystal {
                    x: pr::int_to_q32(crystal.x),
                    z: pr::int_to_q32(crystal.z),
                    radius: pr::int_to_q32(crystal.radius),
                    collider_priority: crystal.collider_priority,
                    life: crystal.life,
                    strength: crystal.strength,
                });
            }
            map_data.insert(map_slug.clone(), buildings);
        }

        let config = Self { maps, map_data };
        config.validate(towers)?;
        Ok(config)
    }

    /// The buildings map `map_id` places, in the order the map declares them.
    ///
    /// # Errors
    ///
    /// Returns an error naming a map id that is not a configured 1v1 map.
    pub(crate) fn buildings(&self, map_id: i32) -> Result<&[MapBuilding]> {
        let name = self.maps.get(&map_id).ok_or_else(|| {
            Error::new(format!(
                "map_id {map_id} is not a standard 1v1 map; the maps are {}",
                self.maps
                    .keys()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        Ok(&self.map_data[name])
    }

    /// Validates that every configured map exists, stands towers matching
    /// `towers`, and gives each crystal an RVO-valid collider priority.
    fn validate(&self, towers: &TowersConfig) -> Result<()> {
        let expected = towers
            .buildings
            .iter()
            .map(|tower| {
                (
                    tower.team_id,
                    tower.building_type_id,
                    tower.x() / SPACE_UNITS_PER_METER_SCALE,
                    tower.z() / SPACE_UNITS_PER_METER_SCALE,
                )
            })
            .collect::<Vec<_>>();
        for (map_id, name) in &self.maps {
            let buildings = self.map_data.get(name).ok_or_else(|| {
                Error::new(format!(
                    "map {map_id} names map data {name}, which is not in the config"
                ))
            })?;
            let placed = buildings
                .iter()
                .filter_map(|building| match *building {
                    MapBuilding::Tower {
                        team_id,
                        building_type_id,
                        x,
                        z,
                    } => Some((team_id, building_type_id, x, z)),
                    MapBuilding::Crystal { .. } => None,
                })
                .collect::<Vec<_>>();
            if placed != expected {
                return Err(Error::new(format!(
                    "map data {name} does not stand tower config's towers"
                )));
            }
            if buildings.iter().any(|building| {
                matches!(building, MapBuilding::Crystal { collider_priority, .. }
                    if !(1..=16).contains(collider_priority))
            }) {
                return Err(Error::new(format!(
                    "map data {name} has a crystal whose collider priority no RVO layer holds"
                )));
            }
        }
        Ok(())
    }
}

impl BuildingConfig {
    pub(crate) fn x(&self) -> i64 {
        quantize_i64(self.position.x, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn z(&self) -> i64 {
        quantize_i64(self.position.z, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn radius(&self) -> i64 {
        quantize_i64(self.radius, SPACE_UNITS_PER_METER)
    }
}

impl UnitConfigs {
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let mut isolated_channels = BTreeSet::new();
        for name in doc.rules.units.keys() {
            if let Some(machine) = doc.resolved_unit_locomotion(name) {
                isolated_channels.extend(machine.isolated_rvo_channels());
            }
        }
        let mut isolated_rvo_layers = BTreeMap::new();
        for (idx, channel) in isolated_channels.into_iter().enumerate() {
            let layer = i32::try_from(idx)
                .ok()
                .and_then(|n| FIRST_ISOLATED_RVO_LAYER.checked_add(n))
                .ok_or_else(|| Error::new("too many isolated locomotion RVO channels"))?;
            isolated_rvo_layers.insert(channel, layer);
        }

        let configs = doc
            .rules
            .units
            .iter()
            .map(|(name, spec)| unit_config_from_document(doc, name, spec, &isolated_rvo_layers))
            .collect::<Result<Vec<_>>>()?;
        Self::from_configs(configs)
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        Self::from_document(CompiledCatalog::test_mechabellum())
    }

    pub(crate) fn get(&self, type_name: &str) -> Option<&UnitConfig> {
        self.units.get(type_name)
    }

    pub(crate) fn by_type_id(&self, id: u32) -> Option<&UnitConfig> {
        self.units.values().find(|unit| unit.unit_type_id == id)
    }

    fn from_configs(configs: Vec<UnitConfig>) -> Result<Self> {
        if configs.is_empty() {
            return Err(Error::new("no unit configuration is embedded"));
        }
        let mut ids = BTreeSet::new();
        let mut units = BTreeMap::new();
        for config in configs {
            config.validate()?;
            if !ids.insert(config.unit_type_id)
                || units.insert(config.type_name.clone(), config).is_some()
            {
                return Err(Error::new("unit configs contain duplicate identities"));
            }
        }
        Ok(Self { units })
    }
}

impl UnitConfig {
    /// Targeting category metadata for this unit type.
    pub(crate) fn category(&self) -> mechcore_modpack::Category<'_> {
        mechcore_modpack::Category {
            type_name: &self.type_name,
            melee: self.attack.melee,
            ground: self.domain == UnitDomain::Ground,
            size: self.size,
        }
    }

    fn validate(&self) -> Result<()> {
        if self.type_name.trim().is_empty()
            || self.unit_type_id == 0
            || self.max_life <= 0
            || self.formation.members == 0
            || self.attack.base_damage <= 0
        {
            return Err(Error::new(format!(
                "unit config for {:?} contains invalid values",
                self.type_name
            )));
        }
        validate_scaled(self.move_speed, SPACE_UNITS_PER_METER, "move_speed", true)?;
        validate_scaled(
            self.rotate_speed,
            MILLIDEGREES_PER_DEGREE,
            "rotate_speed",
            true,
        )?;
        validate_scaled(
            self.formation.slot_size,
            SPACE_UNITS_PER_METER,
            "formation.slot_size",
            false,
        )?;
        let _ = self.formation_slot_size_meters()?;
        validate_scaled(
            self.formation.footprint.width,
            SPACE_UNITS_PER_METER,
            "formation.footprint.width",
            false,
        )?;
        validate_scaled(
            self.formation.footprint.depth,
            SPACE_UNITS_PER_METER,
            "formation.footprint.depth",
            false,
        )?;
        validate_scaled(
            self.rvo.outer_radius,
            SPACE_UNITS_PER_METER,
            "rvo.outer_radius",
            false,
        )?;
        validate_scaled(
            self.rvo.inner_radius,
            SPACE_UNITS_PER_METER,
            "rvo.inner_radius",
            false,
        )?;
        if self.rvo.inner_radius > self.rvo.outer_radius {
            return Err(Error::new(
                "rvo.inner_radius cannot exceed rvo.outer_radius",
            ));
        }
        if !(1..=10).contains(&self.rvo.collider_priority)
            || !(0.0..=1.0).contains(&self.rvo.priority)
        {
            return Err(Error::new(
                "rvo collider_priority or priority is outside its valid range",
            ));
        }
        if let Some(movement_ability) = &self.movement_ability {
            movement_ability.validate()?;
        }
        self.attack.validate()
    }

    /// Whether the kernel can fire this unit's main skill in the active stage.
    pub(crate) fn fired(&self) -> Result<()> {
        if let Some(reason) = &self.unsupported_reason {
            return Err(Error::new(format!(
                "unit {:?} {reason}, which is not enabled in this simulator stage",
                self.type_name
            )));
        }
        if let AttackPath::Unsupported { reason } = self.attack.path {
            return Err(Error::new(format!(
                "unit {:?} {reason}, which is not enabled in this simulator stage",
                self.type_name
            )));
        }
        if matches!(self.attack.path, AttackPath::GateProduction(_)) {
            return Err(Error::new(format!(
                "unit {:?} uses a gate-production main skill, which is not enabled",
                self.type_name
            )));
        }
        let weapons = &self.attack.weapons;
        let why = match (&self.attack.path, weapons.layout) {
            _ if weapons.is_side_arm => "fires a side arm as its main skill",
            // A single-weapon group fires one attack regardless of topology.
            (_, WeaponLayout::Group) if weapons.count() == 1 => return Ok(()),
            // Supported grouped topologies: direct-attack fusillades and
            // non-fusillade projectile groups that distribute targets.
            (AttackPath::Direct, WeaponLayout::Group) if weapons.fusillade == Some(true) => {
                return Ok(());
            }
            (AttackPath::Projectile { .. }, WeaponLayout::Group)
                if weapons.fusillade == Some(false) =>
            {
                return Ok(());
            }
            // Single-slot skills and standalone multi-weapon projectile skills.
            (_, WeaponLayout::Single)
            | (AttackPath::Projectile { .. }, WeaponLayout::Standalone) => {
                return Ok(());
            }
            (_, WeaponLayout::Group) if weapons.fusillade == Some(true) => {
                "fires a fusillade of weapons that do not strike"
            }
            (_, WeaponLayout::Group) => "groups weapons that fire no projectile",
            (_, WeaponLayout::Standalone) => "fires standalone weapons",
        };
        Err(Error::new(format!(
            "unit {:?} {why}, which the kernel does not",
            self.type_name
        )))
    }

    pub(crate) fn collision_radius(&self) -> i64 {
        self.collision_radius.0
    }

    pub(crate) fn formation_footprint_meters(&self) -> Result<(i64, i64)> {
        fn whole_meters(value: f64, field: &str) -> Result<i64> {
            let raw = quantize_i64(value, SPACE_UNITS_PER_METER);
            let scale = SPACE_UNITS_PER_METER_SCALE;
            if raw.rem_euclid(scale) != 0 {
                return Err(Error::new(format!(
                    "unit config field {field} must use whole meters for layout placement"
                )));
            }
            Ok(raw / scale)
        }

        Ok((
            whole_meters(self.formation.footprint.width, "formation.footprint.width")?,
            whole_meters(self.formation.footprint.depth, "formation.footprint.depth")?,
        ))
    }

    pub(crate) fn formation_slot_size_meters(&self) -> Result<i64> {
        let raw = quantize_i64(self.formation.slot_size, SPACE_UNITS_PER_METER);
        let scale = SPACE_UNITS_PER_METER_SCALE;
        if raw.rem_euclid(scale) != 0 {
            return Err(Error::new(
                "unit config field formation.slot_size must use whole meters for member generation",
            ));
        }
        Ok(raw / scale)
    }

    pub(crate) fn move_speed(&self) -> i64 {
        quantize_i64(self.move_speed, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn rotate_speed_mdeg_per_second(&self) -> i64 {
        quantize_i64(self.rotate_speed, MILLIDEGREES_PER_DEGREE)
    }
}

impl WeaponTopology {
    /// The skill's own weapon rotation speed, where it has one.
    pub(crate) fn rotation_speed_mdeg_per_second(&self) -> Option<i64> {
        self.rotation_speed
            .map(|speed| quantize_i64(speed, MILLIDEGREES_PER_DEGREE))
    }
}

impl AttackConfig {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn validate(&self) -> Result<()> {
        if !self.targets.ground
            && !self.targets.air
            && !matches!(
                self.path,
                AttackPath::Unsupported { .. } | AttackPath::GateProduction(_)
            )
        {
            return Err(Error::new("attack must target ground, air, or both"));
        }
        validate_scaled(self.min_range, SPACE_UNITS_PER_METER, "min_range", true)?;
        validate_scaled(self.range, SPACE_UNITS_PER_METER, "range", true)?;
        validate_scaled(
            self.extra_shield_range,
            SPACE_UNITS_PER_METER,
            "extra_shield_range",
            true,
        )?;
        if self.min_range > self.range {
            return Err(Error::new("attack min_range must not exceed range"));
        }
        validate_scaled(
            self.attack_half_angle,
            MILLIDEGREES_PER_DEGREE,
            "attack_half_angle",
            true,
        )?;
        if self.attack_half_angle > 360.0 {
            return Err(Error::new("attack_half_angle must not exceed 360 degrees"));
        }
        validate_scaled(
            self.timing.interval,
            TIME_UNITS_PER_SECOND,
            "timing.interval",
            matches!(
                self.path,
                AttackPath::Unsupported { .. }
                    | AttackPath::Suicide { .. }
                    | AttackPath::GateProduction(_)
            ),
        )?;
        validate_scaled(
            self.timing.interval_offset,
            TIME_UNITS_PER_SECOND,
            "timing.interval_offset",
            true,
        )?;
        for (value, field) in [
            (self.timing.prepare, "timing.prepare"),
            (self.timing.attack_point, "timing.attack_point"),
            (self.timing.backswing, "timing.backswing"),
            (self.timing.cooling, "timing.cooling"),
        ] {
            validate_scaled(value, TIME_UNITS_PER_SECOND, field, true)?;
        }
        if let Some(magazine) = self.magazine {
            if magazine.capacity == 0 {
                return Err(Error::new("magazine capacity must be positive"));
            }
            validate_scaled(
                magazine.reload,
                TIME_UNITS_PER_SECOND,
                "magazine.reload",
                false,
            )?;
        }
        validate_scaled(
            self.splash_radius,
            SPACE_UNITS_PER_METER,
            "splash_radius",
            true,
        )?;
        if let Some(side_arm) = self.side_arm {
            validate_scaled(
                side_arm.search_range,
                SPACE_UNITS_PER_METER,
                "side_arm.search_range",
                true,
            )?;
            validate_scaled(
                side_arm.fire_delay,
                TIME_UNITS_PER_SECOND,
                "side_arm.fire_delay",
                true,
            )?;
        }
        self.weapons.validate()?;
        match &self.path {
            AttackPath::Projectile {
                count,
                release_interval,
                speed,
                target_offset_radius,
                extra_search_range,
                pre_flight_height,
                interceptible,
                max_life,
                ..
            } => {
                if *count == 0 || *max_life < 0 || (*interceptible && *max_life == 0) {
                    return Err(Error::new(
                        "projectile path requires a count and valid projectile life",
                    ));
                }
                validate_scaled(
                    *release_interval,
                    TIME_UNITS_PER_SECOND,
                    "path.release_interval",
                    true,
                )?;
                validate_scaled(*speed, SPACE_UNITS_PER_METER, "path.speed", false)?;
                validate_scaled(
                    *target_offset_radius,
                    SPACE_UNITS_PER_METER,
                    "path.target_offset_radius",
                    true,
                )?;
                let target_offset_space =
                    quantize_i64(*target_offset_radius, SPACE_UNITS_PER_METER);
                if target_offset_space != 0 && target_offset_space < 10 {
                    return Err(Error::new(
                        "path.target_offset_radius must be zero or at least one centimeter",
                    ));
                }
                validate_scaled(
                    *extra_search_range,
                    SPACE_UNITS_PER_METER,
                    "path.extra_search_range",
                    true,
                )?;
                validate_scaled(
                    *pre_flight_height,
                    SPACE_UNITS_PER_METER,
                    "path.pre_flight_height",
                    true,
                )
            }
            AttackPath::Direct
            | AttackPath::Unsupported { .. }
            | AttackPath::Suicide { .. }
            | AttackPath::GateProduction(_) => Ok(()),
            AttackPath::Laser { damage_multipliers } => {
                if damage_multipliers.is_empty()
                    || damage_multipliers
                        .iter()
                        .any(|value| !value.is_finite() || *value <= 0.0)
                {
                    return Err(Error::new(
                        "laser path requires positive finite damage multipliers",
                    ));
                }
                Ok(())
            }
            AttackPath::Sweep {
                damage_times,
                damage_interval,
                ..
            } => {
                if *damage_times == 0 || !damage_interval.is_finite() || *damage_interval <= 0.0 {
                    return Err(Error::new("sweep path requires positive strikes"));
                }
                Ok(())
            }
            AttackPath::ControlBeam {
                warmup_attack_count,
                warmup_damage_multiplier,
                ..
            } => {
                if *warmup_attack_count == 0
                    || !warmup_damage_multiplier.is_finite()
                    || *warmup_damage_multiplier <= 0.0
                {
                    return Err(Error::new(
                        "control beam path requires a positive warmup definition",
                    ));
                }
                Ok(())
            }
            AttackPath::Around {
                select_radius,
                target_count,
            } => {
                validate_scaled(
                    *select_radius,
                    SPACE_UNITS_PER_METER,
                    "path.select_radius",
                    false,
                )?;
                if *target_count == 0 {
                    return Err(Error::new("around path requires target_count >= 1"));
                }
                Ok(())
            }
        }
    }

    pub(crate) fn min_range(&self) -> i64 {
        quantize_i64(self.min_range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn range(&self) -> i64 {
        quantize_i64(self.range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn extra_shield_range(&self) -> i64 {
        quantize_i64(self.extra_shield_range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn attack_half_angle_mdeg(&self) -> i64 {
        quantize_i64(self.attack_half_angle, MILLIDEGREES_PER_DEGREE)
    }

    pub(crate) fn splash_radius(&self) -> i64 {
        quantize_i64(self.splash_radius, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn interval_time_units(&self) -> u64 {
        quantize_u64(self.timing.interval, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn interval_offset_time_units(&self) -> u64 {
        quantize_u64(self.timing.interval_offset, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn prepare_time_units(&self) -> u64 {
        quantize_u64(self.timing.prepare, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn attack_point_time_units(&self) -> u64 {
        quantize_u64(self.timing.attack_point, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn cooling_time_units(&self) -> u64 {
        quantize_u64(self.timing.cooling, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn backswing_time_units(&self) -> u64 {
        quantize_u64(self.timing.backswing, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn projectile_speed(&self) -> i64 {
        let AttackPath::Projectile { speed, .. } = self.path else {
            unreachable!("the current kernel validates the projectile path")
        };
        quantize_i64(speed, SPACE_UNITS_PER_METER)
    }

    /// How high a projectile climbs straight up before it flies at its
    /// target, in space units; zero for one that flies at once.
    pub(crate) fn projectile_pre_flight_height(&self) -> i64 {
        let AttackPath::Projectile {
            pre_flight_height, ..
        } = self.path
        else {
            unreachable!("pre-flight height requires the projectile attack path")
        };
        quantize_i64(pre_flight_height, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn projectile_life(&self) -> i64 {
        let AttackPath::Projectile { max_life, .. } = self.path else {
            unreachable!("projectile life requires the projectile attack path")
        };
        max_life.max(1)
    }

    pub(crate) fn projectile_interceptible(&self) -> bool {
        matches!(
            self.path,
            AttackPath::Projectile {
                interceptible: true,
                ..
            }
        )
    }

    pub(crate) fn projectile_count(&self) -> u32 {
        let AttackPath::Projectile { count, .. } = self.path else {
            unreachable!("projectile count requires the projectile attack path")
        };
        count
    }

    pub(crate) fn projectile_release_interval_time_units(&self) -> u64 {
        let AttackPath::Projectile {
            release_interval, ..
        } = self.path
        else {
            unreachable!("projectile interval requires the projectile attack path")
        };
        quantize_u64(release_interval, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn projectile_target_offset_radius(&self) -> i64 {
        let AttackPath::Projectile {
            target_offset_radius,
            ..
        } = self.path
        else {
            unreachable!("projectile target offset requires the projectile attack path")
        };
        quantize_i64(target_offset_radius, SPACE_UNITS_PER_METER)
    }
}

impl AttackTargets {
    /// Whether this target mask accepts a unit in `domain`. A skill that does
    /// not target air defaults to targeting ground even if `ground` is unset;
    /// an air-targeting skill targets ground only when `ground` is explicitly
    /// set.
    pub(crate) const fn accepts(self, domain: UnitDomain) -> bool {
        match domain {
            UnitDomain::Ground => self.ground || !self.air,
            UnitDomain::Air => self.air,
        }
    }
}

impl WeaponTopology {
    /// How many weapons the skill fires.
    pub(crate) fn count(&self) -> u32 {
        u32::try_from(self.indices.len()).expect("a weapon list fits u32")
    }

    /// The pack-defined weapon index at this position.
    pub(crate) fn index(&self, position: usize) -> i32 {
        self.indices[position]
    }

    fn validate(&self) -> Result<()> {
        let count = self.count();
        if count == 0 {
            if self.layout != WeaponLayout::Single || self.per_skill != 0 {
                return Err(Error::new("weapon topology contains invalid counts"));
            }
        } else {
            if self.per_skill == 0 || self.per_skill > count {
                return Err(Error::new("weapon topology contains invalid counts"));
            }
            let mut distinct = self.indices.clone();
            distinct.sort_unstable();
            distinct.dedup();
            if distinct.len() != self.indices.len() || distinct[0] < 0 {
                return Err(Error::new(
                    "weapon indices must be distinct and non-negative",
                ));
            }
        }
        let group_fields_are_complete =
            self.fusillade.is_some() && self.allow_same_target.is_some();
        let has_any_group_field = self.fusillade.is_some() || self.allow_same_target.is_some();
        if (self.layout == WeaponLayout::Group && !group_fields_are_complete)
            || (self.layout != WeaponLayout::Group && has_any_group_field)
        {
            return Err(Error::new(
                "group weapon topology requires fusillade and allow_same_target only for group mode",
            ));
        }
        if let Some(rotation_speed) = self.rotation_speed {
            validate_scaled(
                rotation_speed,
                MILLIDEGREES_PER_DEGREE,
                "weapons.rotation_speed",
                false,
            )?;
        }
        Ok(())
    }
}

fn validate_scaled(value: f64, scale: f64, field: &str, allow_zero: bool) -> Result<()> {
    let scaled = value * scale;
    if !value.is_finite()
        || value < 0.0
        || (!allow_zero && value == 0.0)
        || scaled > 9_000_000_000_000_000.0
        || (scaled - scaled.round()).abs() > 1.0e-9
    {
        return Err(Error::new(format!(
            "unit config field {field} cannot be represented exactly by the kernel"
        )));
    }
    Ok(())
}

fn validate_signed_scaled(value: f64, scale: f64, field: &str) -> Result<()> {
    let scaled = value * scale;
    if !value.is_finite()
        || scaled.abs() > 9_000_000_000_000_000.0
        || (scaled - scaled.round()).abs() > 1.0e-9
    {
        return Err(Error::new(format!(
            "tower config field {field} cannot be represented exactly by the kernel"
        )));
    }
    Ok(())
}

#[allow(clippy::cast_possible_truncation)]
fn quantize_i64(value: f64, scale: f64) -> i64 {
    (value * scale).round() as i64
}

/// Validates and quantizes a non-negative SI length (metres) to kernel space
/// units (millimetres).
pub(crate) fn quantize_space(metres: f64, field: &str, allow_zero: bool) -> Result<i64> {
    validate_scaled(metres, SPACE_UNITS_PER_METER, field, allow_zero)?;
    Ok(quantize_i64(metres, SPACE_UNITS_PER_METER))
}

/// Validates and quantizes a signed SI length (metres) to kernel space units
/// (millimetres).
pub(crate) fn quantize_signed_space(metres: f64, field: &str) -> Result<i64> {
    validate_signed_scaled(metres, SPACE_UNITS_PER_METER, field)?;
    Ok(quantize_i64(metres, SPACE_UNITS_PER_METER))
}

/// Validates and quantizes a non-negative angular speed (degrees/s) to
/// millidegrees per second.
pub(crate) fn quantize_millidegrees(degrees: f64, field: &str, allow_zero: bool) -> Result<i64> {
    validate_scaled(degrees, MILLIDEGREES_PER_DEGREE, field, allow_zero)?;
    Ok(quantize_i64(degrees, MILLIDEGREES_PER_DEGREE))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quantize_u64(value: f64, scale: f64) -> u64 {
    (value * scale).round() as u64
}

#[allow(clippy::cast_possible_truncation)]
fn unit_config_from_document(
    doc: &CompiledCatalog,
    type_name: &str,
    src: &pr::UnitSpec,
    isolated_rvo_layers: &BTreeMap<&str, i32>,
) -> Result<UnitConfig> {
    let unit_type_id = doc
        .ids
        .unit_id(type_name)
        .ok_or_else(|| Error::new(format!("unit {type_name:?} has no resolved unit type id")))?;
    let (_, main_slot, main_skill) = src
        .main_skill()
        .ok_or_else(|| Error::new(format!("unit {type_name:?} declares no main skill")))?;

    let mut unsupported_reason = None;
    if src.skill_slots.values().any(|slot| {
        slot.role() == sk::SkillSlotRole::Extra && slot.unlock == sk::SlotUnlock::Always
    }) {
        unsupported_reason = Some("has an always-active extra skill slot".to_owned());
    } else if main_skill.direct_buff_effect().is_some() {
        unsupported_reason = Some("applies a direct on-hit buff on its main skill".to_owned());
    } else if main_skill.terrain_effect().is_some() {
        unsupported_reason = Some("spawns terrain on its main skill".to_owned());
    } else if main_skill.impact.wave.is_some() {
        unsupported_reason = Some("uses an expanding impact wave on its main skill".to_owned());
    }

    let attack = attack_config_from_slot_and_skill(doc, type_name, None, main_slot, main_skill)?;

    Ok(UnitConfig {
        type_name: type_name.to_owned(),
        unit_type_id,
        formation: FormationConfig {
            members: src.formation.members,
            slot_size: src.formation.slot_size,
            footprint: FormationFootprint {
                width: src.formation.footprint.width,
                depth: src.formation.footprint.depth,
            },
        },
        domain: match src.domain {
            pr::UnitDomain::Ground => UnitDomain::Ground,
            pr::UnitDomain::Air => UnitDomain::Air,
        },
        size: src.size,
        max_life: src.max_life,
        collision_radius: src.collision_radius.try_into()?,
        move_speed: src.move_speed,
        rotate_speed: src.rotate_speed,
        has_body: src.has_body,
        free_move: src.free_move,
        mech_search: src.mech_search,
        rvo: RvoConfig {
            outer_radius: src.rvo.outer_radius,
            inner_radius: src.rvo.inner_radius,
            size: match src.rvo.size {
                pr::RvoSize::Xs => RvoSize::Xs,
                pr::RvoSize::S => RvoSize::S,
                pr::RvoSize::M => RvoSize::M,
                pr::RvoSize::L => RvoSize::L,
                pr::RvoSize::Xl => RvoSize::Xl,
                pr::RvoSize::Xxl => RvoSize::Xxl,
            },
            collider_priority: src.rvo.collider_priority,
            priority: src.rvo.priority,
        },
        movement_ability: doc
            .resolved_unit_locomotion(type_name)
            .map(|loco| {
                let def = MovementAbilityDef::from_compiled(loco, isolated_rvo_layers)?;
                let min_range = attack.min_range();
                if let ArrivalPolicy::ExitRange { range_space, .. } = def.arrival
                    && min_range > 0
                    && range_space <= min_range
                {
                    return Err(Error::new(format!(
                        "unit {type_name:?} locomotion exit_range ({range_space}) must be > positive main skill min_range ({min_range})"
                    )));
                }
                if src.mech_search
                    && attack.weapons.layout != WeaponLayout::Single
                    && attack.range().saturating_sub(1_000) <= min_range
                {
                    return Err(Error::new(format!(
                        "unit {type_name:?} self-searching reach (range {} - 1000) must be > main skill min_range ({min_range})",
                        attack.range()
                    )));
                }
                Ok(Arc::new(def))
            })
            .transpose()?,
        main_order: main_slot.order,
        attack,
        unsupported_reason,
    })
}

#[allow(clippy::too_many_lines, clippy::cast_possible_truncation)]
pub(crate) fn attack_config_from_slot_and_skill(
    doc: &CompiledCatalog,
    unit_slug: &str,
    extra_slot_id: Option<(&str, Option<i32>)>,
    slot: &sk::SkillSlotSpec,
    skill: &sk::SkillSpec,
) -> Result<AttackConfig> {
    let t = &skill.targeting;
    let tm = &skill.cadence.timing;
    let topo = &slot.topology;
    let (is_side_arm, side_arm) = match slot.scheduling {
        sk::SlotScheduling::SideArm {
            search_range,
            fire_delay,
            ..
        } => (
            true,
            Some(SideArmConfig {
                search_range,
                fire_delay,
            }),
        ),
        _ => (false, None),
    };
    let path = match &skill.delivery {
        sk::SkillDelivery::Projectile {
            count,
            release_interval,
            speed,
            target_offset_radius,
            evenly_allocate_targets,
            extra_search_range,
            pre_flight_height,
            simulated_motion,
            interceptible,
            max_life,
            ..
        } => AttackPath::Projectile {
            count: *count,
            release_interval: *release_interval,
            speed: *speed,
            target_offset_radius: *target_offset_radius,
            evenly_allocate_targets: *evenly_allocate_targets,
            extra_search_range: *extra_search_range,
            pre_flight_height: *pre_flight_height,
            simulated_motion: *simulated_motion,
            interceptible: *interceptible,
            max_life: *max_life,
        },
        sk::SkillDelivery::Instant => {
            if let Some(explosion) = skill.self_destruct_effect() {
                match explosion.amount {
                    sk::ExplosionAmount::OwnerStat { basis, multiplier } => {
                        let damage_basis = match basis {
                            pr::ExplosionDamage::Attack => {
                                mechcore_modpack::BehaviorDamageBasis::Attack
                            }
                            pr::ExplosionDamage::MaxLife => {
                                mechcore_modpack::BehaviorDamageBasis::MaxLife
                            }
                            pr::ExplosionDamage::CurrentLife => {
                                mechcore_modpack::BehaviorDamageBasis::CurrentLife
                            }
                        };
                        let multiplier_q32 = pr::decimal_to_q32_trunc(multiplier).map_err(|e| {
                            Error::new(format!(
                                "unit {unit_slug:?}: invalid self_destruct multiplier: {e}"
                            ))
                        })?;
                        let dead_fire = match explosion.dead_fire {
                            Some(fire) => Some((
                                pr::decimal_to_q32_trunc(fire.radius).map_err(|e| {
                                    Error::new(format!(
                                        "unit {unit_slug:?}: invalid self_destruct dead_fire radius: {e}"
                                    ))
                                })?,
                                pr::decimal_to_q32_trunc(fire.life_time).map_err(|e| {
                                    Error::new(format!(
                                        "unit {unit_slug:?}: invalid self_destruct dead_fire life_time: {e}"
                                    ))
                                })?,
                            )),
                            None => None,
                        };
                        AttackPath::Suicide {
                            attack_base: explosion.attack_base,
                            damage_basis,
                            multiplier_q32,
                            friendly_fire: explosion.friendly_fire,
                            dead_fire,
                        }
                    }
                    sk::ExplosionAmount::Flat { .. } => AttackPath::Unsupported {
                        reason: "flat self_destruct explosion amount is not supported",
                    },
                }
            } else if let Some(sk::CadenceGate::AroundEnemyCount {
                select_radius,
                target_count,
            }) = skill.cadence.gate
            {
                AttackPath::Around {
                    select_radius,
                    target_count,
                }
            } else {
                AttackPath::Direct
            }
        }
        sk::SkillDelivery::Laser { damage_multipliers } => AttackPath::Laser {
            damage_multipliers: damage_multipliers.clone(),
        },
        sk::SkillDelivery::ControlBeam {
            warmup_attack_count,
            warmup_damage_multiplier,
            keeps_buffs,
        } => {
            let mut resolved = Vec::with_capacity(keeps_buffs.len());
            for slug in keeps_buffs {
                let id = doc.buff_id(slug).ok_or_else(|| {
                    Error::new(format!(
                        "unit {unit_slug:?} control_beam keeps_buffs references unknown buff {slug:?}"
                    ))
                })?;
                resolved.push(id);
            }
            AttackPath::ControlBeam {
                warmup_attack_count: *warmup_attack_count,
                warmup_damage_multiplier: *warmup_damage_multiplier,
                keeps_buffs: resolved,
            }
        }
        sk::SkillDelivery::Sweep {
            perpendicular,
            length,
            width,
            sweeps,
            damage_times,
            damage_interval,
            damage_delay,
            hit_caps,
        } => AttackPath::Sweep {
            perpendicular: *perpendicular,
            length: *length,
            width: *width,
            sweeps: *sweeps,
            damage_times: *damage_times,
            damage_interval: *damage_interval,
            damage_delay: *damage_delay,
            hit_caps: hit_caps
                .iter()
                .map(|cap| SweepHitCap {
                    radius: cap.radius,
                    hits: cap.hits,
                })
                .collect(),
        },
        sk::SkillDelivery::GateProduction { line } => {
            if let Some((slot_id, tech_id)) = extra_slot_id {
                let unit_type_id = doc.ids.units.get(&line.unit).copied().ok_or_else(|| {
                    Error::new(format!(
                        "unit {unit_slug:?} slot {slot_id:?} gate_production references unknown unit {:?}",
                        line.unit
                    ))
                })?;
                let source_id = doc
                    .ids
                    .skill_production_source_id(unit_slug, slot_id)
                    .unwrap_or_else(|| tech_id.unwrap_or(slot.order));
                let interval_q32 = pr::decimal_to_q32_trunc(line.interval).map_err(Error::new)?;
                let appear_q32 = pr::decimal_to_q32_trunc(line.appear).map_err(Error::new)?;
                let mut offsets = Vec::with_capacity(line.offsets.len());
                for offset in &line.offsets {
                    offsets.push((
                        pr::decimal_to_q32_trunc(offset.x).map_err(Error::new)?,
                        pr::decimal_to_q32_trunc(offset.y).map_err(Error::new)?,
                    ));
                }
                let parent_level = match line.level {
                    sk::ProductionLevel::Parent => true,
                    sk::ProductionLevel::Fixed(1) => false,
                    sk::ProductionLevel::Fixed(other) => {
                        return Err(Error::new(format!(
                            "unit {unit_slug:?} slot {slot_id:?} gate_production fixed level {other} is not supported (expected 1 or \"parent\")"
                        )));
                    }
                };
                AttackPath::GateProduction(Box::new(CompiledGateProduction {
                    source_id,
                    unit_type_id,
                    parent_level,
                    max_batch: line.max_batch,
                    max_alive: line.max_alive,
                    per_time: line.per_time,
                    interval_q32,
                    appear_q32,
                    body_frame: line.frame == sk::ProductionFrame::ParentBody,
                    offsets,
                }))
            } else {
                AttackPath::Unsupported {
                    reason: "uses a gate-production main skill",
                }
            }
        }
    };

    let arcs = topo.arcs.as_ref().map(|arcs| {
        arcs.iter()
            .map(|arc| WeaponArc {
                default: quantize_i64(arc.default, 1.0) as i32,
                left: arc.left.map(|v| quantize_i64(v, 1.0) as i32),
                right: arc.right.map(|v| quantize_i64(v, 1.0) as i32),
            })
            .collect()
    });

    Ok(AttackConfig {
        projectile_strength: skill.projectile_strength(),
        base_damage: skill.static_base_damage(),
        min_range: t.min_range,
        range: t.range,
        extra_shield_range: t.extra_shield_range,
        attack_half_angle: t.attack_half_angle,
        targets: AttackTargets {
            ground: t.targets.ground,
            air: t.targets.air,
        },
        lock_target: t.lock_target,
        quick_switch_target: t.quick_switch_target,
        timing: AttackTiming {
            interval: tm.interval,
            interval_offset: tm.interval_offset,
            prepare: tm.prepare,
            attack_point: tm.attack_point,
            backswing: tm.backswing,
            cooling: tm.cooling,
        },
        magazine: skill.cadence.magazine.map(|magazine| Magazine {
            capacity: magazine.capacity,
            reload: magazine.reload,
        }),
        splash_radius: skill.impact.splash_radius,
        fire_damage: skill.ignites_oil(),
        weapons: WeaponTopology {
            layout: topo.layout,
            is_side_arm,
            indices: topo.indices.clone(),
            per_skill: topo.effective_per_skill(),
            fusillade: topo.fusillade,
            allow_same_target: topo.allow_same_target,
            rotation_speed: topo.rotation_speed,
            fixed_to_body: topo.fixed_to_body,
            arcs,
            mount: match topo.mount {
                pr::WeaponMount::Default => WeaponMount::Default,
                pr::WeaponMount::MechBody => WeaponMount::MechBody,
            },
        },
        melee: t.melee,
        crosses_shields: t.crosses_shields,
        default_rotation_search: topo.default_rotation_search,
        impact: SkillImpact {
            origin: skill.impact.origin,
            windup_interrupt: skill.impact.windup_interrupt,
            retained_reaches_stealth: skill.impact.retained_reaches_stealth,
            shield_blocks_center: skill.impact.shield_blocks_center,
            wave: skill.impact.wave.map(|w| ImpactWave {
                interval: w.interval,
                step_radius: w.step_radius,
            }),
        },
        side_arm,
        path,
    })
}

#[cfg(test)]
mod pure_tests {
    use super::CollisionRadius;

    #[test]
    fn collision_radius_preserves_catalog_metres_and_rejects_off_grid_values() {
        for (metres, millimetres) in [(0.0, 0), (0.001, 1), (4.125, 4_125)] {
            let radius = CollisionRadius::try_from(metres).unwrap();
            assert_eq!(radius.0, millimetres);
        }
        for invalid in [-0.001, 0.0005, f64::NAN, f64::INFINITY, 1e14] {
            assert!(CollisionRadius::try_from(invalid).is_err());
        }
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    #[test]
    fn si_values_quantize_to_the_internal_integer_grid() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        assert_eq!(
            config.game_build,
            CompiledCatalog::test_mechabellum().build.as_str()
        );
        assert_eq!(config.units.units.len(), 35);
        let arclight = config.units.get("arclight").unwrap();
        assert_eq!(arclight.collision_radius(), 9_000);
        assert_eq!(arclight.move_speed(), 7_000);
        assert_eq!(arclight.attack.interval_time_units(), 1_800);
        assert_eq!(arclight.attack.interval_offset_time_units(), 600);
        assert!(arclight.has_body);
        assert!(config.units.get("marksman").unwrap().has_body);
        assert_eq!(config.towers.buildings.len(), 4);
        assert_eq!(config.towers.buildings[0].x(), -140_000);
        assert_eq!(config.towers.buildings[0].radius(), 10_000);
    }

    #[test]
    fn formation_slot_size_is_required_whole_meter_data() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let marksman = UnitConfigs::load()
            .unwrap()
            .get("marksman")
            .unwrap()
            .clone();
        let mut zero = marksman.clone();
        zero.formation.slot_size = 0.0;
        assert!(zero.validate().is_err());

        let mut fractional = marksman;
        fractional.formation.slot_size = 20.5;
        assert!(fractional.validate().is_err());
    }

    #[test]
    fn rvo_profile_is_required_and_inner_radius_cannot_exceed_outer_radius() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let marksman = UnitConfigs::load()
            .unwrap()
            .get("marksman")
            .unwrap()
            .clone();
        let mut invalid = marksman.clone();
        invalid.rvo.inner_radius = invalid.rvo.outer_radius + 0.5;
        assert!(invalid.validate().is_err());

        let mut invalid = marksman;
        invalid.rvo.collider_priority = 11;
        assert!(invalid.validate().is_err());
        invalid.rvo.collider_priority = 10;
        invalid.rvo.priority = 1.000_001;
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn readable_rvo_priorities_preserve_exact_q32_values() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        let expected = [
            ("marksman", 25_769_803),
            ("rhino", 4_294_967_296),
            ("wasp", 17_179_869),
            ("mustang", 8_589_934),
            ("steel_ball", 21_474_836),
            ("fang", 4_294_967),
            ("crawler", 8_589_934),
            ("stormcaller", 17_179_869),
            ("sledgehammer", 858_993_459),
            ("hacker", 30_064_771),
            ("arclight", 2_147_483_648),
            ("phoenix", 25_769_803),
            ("wraith", 3_435_973),
            ("scorpion", 34_359_738),
            ("fire_badger", 1_717_986_918),
            ("sabertooth", 1_288_490_188),
            ("typhoon", 429_496_729),
            ("tarantula", 2_147_483_648),
            ("phantom_ray", 25_769_803),
            ("farseer", 858_993_459),
            ("hound", 21_474_836),
            ("void_eye", 21_474_836),
            ("vortex", 2_147_483_648),
        ];
        for (unit, priority_q32) in expected {
            assert_eq!(
                config.units.get(unit).unwrap().rvo.priority_q32(),
                priority_q32
            );
        }
    }

    #[test]
    fn p0_configs_preserve_path_and_topology_discriminants() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        let rhino = config.units.get("rhino").unwrap();
        assert_eq!(rhino.formation.members, 1);
        assert_eq!(rhino.formation_slot_size_meters().unwrap(), 30);
        assert!(!rhino.has_body);
        assert!(matches!(rhino.attack.path, AttackPath::Direct));
        assert!(rhino.attack.melee);

        let wraith = config.units.get("wraith").unwrap();
        assert_eq!(wraith.attack.weapons.layout, WeaponLayout::Group);
        assert_eq!(wraith.attack.weapons.indices, [0, 1, 2, 3]);
        assert_eq!(wraith.attack.weapons.fusillade, Some(false));
        assert_eq!(wraith.attack.weapons.allow_same_target, Some(true));
        assert_eq!(wraith.attack.weapons.rotation_speed, Some(90.0));
        assert!(matches!(
            wraith.attack.path,
            AttackPath::Projectile { count: 1, .. }
        ));

        let vortex = config.units.get("vortex").unwrap();
        assert_eq!(vortex.attack.weapons.layout, WeaponLayout::Group);
        assert_eq!(vortex.attack.weapons.fusillade, Some(true));
        assert_eq!(vortex.attack.weapons.allow_same_target, Some(false));
        assert!(matches!(vortex.attack.path, AttackPath::Direct));
        assert!(!vortex.attack.melee);

        let crawler = config.units.get("crawler").unwrap();
        assert_eq!(crawler.formation.members, 24);
        assert_eq!(crawler.formation_slot_size_meters().unwrap(), 6);
    }

    #[test]
    fn projectile_target_offset_radius_is_zero_or_at_least_one_centimeter() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        let mut stormcaller = config.units.get("stormcaller").unwrap().clone();
        for (radius, valid) in [(0.009, false), (0.01, true), (0.0, true)] {
            let AttackPath::Projectile {
                target_offset_radius,
                ..
            } = &mut stormcaller.attack.path
            else {
                panic!("stormcaller uses the projectile path");
            };
            *target_offset_radius = radius;
            assert_eq!(stormcaller.validate().is_ok(), valid, "radius {radius}");
        }
    }

    #[test]
    fn steel_ball_laser_damage_truncates_and_caps_the_multiplier_sequence() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        let rules = config.units.get("steel_ball").unwrap();
        let stats = crate::data::Stats::of(rules).unwrap();
        let damage = (0..7)
            .map(|attack_count| stats.laser_damage(rules, attack_count, UnitDomain::Ground))
            .collect::<Vec<_>>();

        assert_eq!(damage, [2, 3, 8, 17, 31, 51, 77]);
        assert_eq!(
            stats.laser_damage(rules, usize::MAX, UnitDomain::Ground),
            2_604
        );
    }

    /// Supported main-skill shapes (`Single`, standalone projectiles, direct
    /// fusillade groups, and non-fusillade projectile groups) are accepted,
    /// while unsupported combinations are refused by unit name.
    #[test]
    fn a_main_skill_the_kernel_cannot_fire_is_refused_by_unit() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        for fired in [
            "marksman",
            "rhino",
            "steel_ball",
            "wraith",
            "melting_point",
            "vortex",
            "raiden",
            "hacker",
            "mountain",
            "abyss",
            "spider_mine",
        ] {
            assert!(config.units.get(fired).unwrap().fired().is_ok(), "{fired}");
        }

        let mut unsupported = config.units.get("marksman").unwrap().clone();
        unsupported.attack.path = AttackPath::Unsupported {
            reason: "synthetic unsupported path",
        };
        let err = unsupported.fired().unwrap_err().to_string();
        assert!(err.contains("marksman"), "{err}");

        let mut side_arm = config.units.get("marksman").unwrap().clone();
        side_arm.attack.weapons.is_side_arm = true;
        let err = side_arm.fired().unwrap_err().to_string();
        assert!(
            err.contains("marksman") && err.contains("side arm"),
            "{err}"
        );

        let mut projectile_fusillade = config.units.get("wraith").unwrap().clone();
        projectile_fusillade.attack.weapons.fusillade = Some(true);
        let err = projectile_fusillade.fired().unwrap_err().to_string();
        assert!(err.contains("wraith") && err.contains("fusillade"), "{err}");

        let mut direct_group_no_fusillade = config.units.get("wraith").unwrap().clone();
        direct_group_no_fusillade.attack.path = AttackPath::Direct;
        direct_group_no_fusillade.attack.weapons.fusillade = Some(false);
        let err = direct_group_no_fusillade.fired().unwrap_err().to_string();
        assert!(
            err.contains("wraith") && err.contains("no projectile"),
            "{err}"
        );

        let mut direct_standalone = config.units.get("rhino").unwrap().clone();
        direct_standalone.attack.weapons.layout = WeaponLayout::Standalone;
        let err = direct_standalone.fired().unwrap_err().to_string();
        assert!(err.contains("rhino") && err.contains("standalone"), "{err}");
    }

    #[test]
    fn weapon_arc_distinguishes_free_rotation_from_zero_lock() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let catalog = CompiledCatalog::active().unwrap();
        let config = SimulationConfig::load().unwrap();

        let mountain_arcs = config
            .units
            .get("mountain")
            .unwrap()
            .attack
            .weapons
            .arcs
            .as_ref()
            .expect("mountain has arcs");
        assert_eq!(mountain_arcs[0].default, 10);
        assert_eq!(mountain_arcs[0].left, None);
        assert_eq!(mountain_arcs[0].right, None);
        assert_eq!(mountain_arcs[1].left, Some(10));
        assert_eq!(mountain_arcs[1].right, Some(10));

        let mut locked_slot = catalog
            .rules
            .units
            .get("abyss")
            .unwrap()
            .skill_slots
            .get("main")
            .unwrap()
            .clone();
        locked_slot.topology.arcs = Some(vec![mechcore_modpack::pack_rules::WeaponArc {
            default: 0.0,
            left: Some(0.0),
            right: Some(0.0),
        }]);
        let locked_attack = attack_config_from_slot_and_skill(
            &catalog,
            "abyss",
            None,
            &locked_slot,
            locked_slot.skill.as_ref().unwrap(),
        )
        .unwrap();
        let compiled_arcs = locked_attack.weapons.arcs.as_ref().unwrap();
        assert_eq!(compiled_arcs.len(), 1);
        assert_eq!(compiled_arcs[0].default, 0);
        assert_eq!(compiled_arcs[0].left, Some(0));
        assert_eq!(compiled_arcs[0].right, Some(0));
    }

    #[test]
    fn group_fields_are_all_or_nothing_and_group_only() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let config = SimulationConfig::load().unwrap();
        let mut partial_group = config.units.get("wraith").unwrap().clone();
        partial_group.attack.weapons.allow_same_target = None;
        assert!(partial_group.validate().is_err());

        let mut group_field_on_normal = config.units.get("marksman").unwrap().clone();
        group_field_on_normal.attack.weapons.fusillade = Some(false);
        assert!(group_field_on_normal.validate().is_err());
    }
}
