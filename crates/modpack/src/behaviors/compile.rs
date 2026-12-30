//! Single-pass validation and compilation from the unified behavior AST
//! ([`super::schema`]) into canonical [`CompiledBehavior`] IR.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    pack_rules::{BuffDuration, BuffSpec, ScalarOrByLevel, TerrainKind, decimal_to_q32_trunc},
    skills::is_valid_skill_slug,
};

use super::schema::{
    BehaviorActionSpec, BehaviorCollapseReason, BehaviorDamageBasis, BehaviorDistanceMetric,
    BehaviorDomainRef, BehaviorEffect, BehaviorEmpPolicy, BehaviorGuardSpec, BehaviorHook,
    BehaviorMachineKind, BehaviorMachineSpec, BehaviorOverlaySpec, BehaviorParamType,
    BehaviorParamValue, BehaviorPreemptKind, BehaviorStartPhase, BehaviorStatOverlaySpec,
    BehaviorStateSpec, BehaviorTargetRef, BehaviorTemplate, BehaviorTemplateSpec,
    BehaviorTimerSlot, BehaviorTransitionSpec, BehaviorTrigger, BehaviorVisibility, CompareOp,
    MAX_GUARD_DEPTH, MachineActionParamSlot, MachineEventRef, MachineStateRef, ParamRef, ParamSlot,
    TransitionFrom,
};

// ============================================================================
// Compiled Behavior IR (consumed directly by crates/simulation)
// ============================================================================

/// Compiled transition trigger: either a built-in lifecycle hook or a dense
/// slot index into [`CompiledBehavior::machine_events`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompiledTrigger {
    Hook(BehaviorHook),
    MachineEvent { slot: u16 },
}

/// Pre-validated scalar argument bound into a [`CompiledMachineActionCall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompiledMachineArg {
    Bool(bool),
    Int(i64),
    /// Quantized Q32.32 scalar, preserving the declared template parameter
    /// dimension (`Meters` / `Seconds` / `Rate`) when resolved from a template
    /// parameter so host-time binding can reject dimension mismatches.
    ScalarQ32 {
        q32: i64,
        dimension: Option<BehaviorParamType>,
    },
}

/// Compiled invocation of a provider-exported machine action, indexed by
/// [`CompiledBehaviorAction::MachineAction::slot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMachineActionCall {
    pub machine: BehaviorMachineKind,
    pub action: String,
    pub params: BTreeMap<String, CompiledMachineArg>,
}

/// Right-hand distance operand for [`CompiledGuard::TargetDistance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompiledDistanceRhs {
    MetersQ32(i64),
    MainRange,
}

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
    InState {
        slot: u16,
    },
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
    SlotIs {
        slot: String,
    },
    CanPreempt,
    HasPermanentPreemption,
    MainAtRest,
    SlotTargetInRange {
        slot: String,
    },
    SlotEnemiesInRadius {
        slot: String,
        radius_q32: i64,
        min_count: u32,
    },
    Alive,
    MainSearcherActive,
    HasTarget {
        target: BehaviorTargetRef,
    },
    TargetDistance {
        target: BehaviorTargetRef,
        metric: BehaviorDistanceMetric,
        op: CompareOp,
        rhs: CompiledDistanceRhs,
    },
    HasSlot {
        slot: String,
    },
    DomainIs {
        domain: BehaviorDomainRef,
    },
    HasEnemyInMainRange,
    FromTravel,
    CombatActive,
}

/// Compiled deterministic action executed on state entry or transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledBehaviorAction {
    SetCounter {
        value: i32,
    },
    SetCounterSteps {
        duration_q32: i64,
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
        ignore_disable: bool,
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
    DetonateSelf {
        damage_basis: BehaviorDamageBasis,
        multiplier_q32: i64,
        radius_q32: i64,
        include_allies: bool,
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
    AuthorizeSlotStart,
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
    EnterMotionIdle,
    ApplySelfBuff {
        buff: Box<CompiledBehaviorBuff>,
    },
    MachineAction {
        slot: u16,
    },
    ScheduleTimer {
        delay_q32: i64,
        allow_dead: bool,
    },
    CancelTimers,
    LockSlot {
        slot: String,
    },
    UnlockSlot {
        slot: String,
    },
    SetBodyEnabled {
        enabled: bool,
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
    ClearCommand,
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
    MotionStop,
    ExportSiegeElapsed,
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
    pub on: CompiledTrigger,
    pub guard: CompiledGuard,
    pub actions: Vec<CompiledBehaviorAction>,
    pub to: usize,
}

/// Canonical compiled state machine IR produced identically from either a
/// template reference or an inline machine declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledBehavior {
    pub emp_policy: BehaviorEmpPolicy,
    pub start_phase: BehaviorStartPhase,
    pub initial_state: usize,
    pub states: Vec<CompiledBehaviorState>,
    pub transitions: Vec<CompiledBehaviorTransition>,
    /// Deduplicated table of provider machine events subscribed by transitions.
    pub machine_events: Vec<MachineEventRef>,
    /// Deduplicated table of live provider machine states queried by `InState` guards.
    pub machine_states: Vec<MachineStateRef>,
    /// Per-call-site provider machine action invocations referenced by `MachineAction`.
    pub machine_actions: Vec<CompiledMachineActionCall>,
}

impl CompiledBehavior {
    /// Returns whether this machine holds any cross-machine event, state, or
    /// action references requiring host-time binding.
    #[must_use]
    pub fn has_machine_refs(&self) -> bool {
        !self.machine_events.is_empty()
            || !self.machine_states.is_empty()
            || !self.machine_actions.is_empty()
    }

    /// Returns whether any transition in this machine subscribes to `hook`.
    #[must_use]
    pub fn subscribes_hook(&self, hook: BehaviorHook) -> bool {
        self.transitions
            .iter()
            .any(|tr| tr.on == CompiledTrigger::Hook(hook))
    }

    /// Returns whether any state entry or transition action modifies the unit's
    /// physical or modifier domain (`SetPhysicalDomain` / `SetModifierDomain`).
    #[must_use]
    pub fn changes_domain(&self) -> bool {
        let is_domain = |act: &CompiledBehaviorAction| {
            matches!(
                act,
                CompiledBehaviorAction::SetPhysicalDomain { .. }
                    | CompiledBehaviorAction::SetModifierDomain { .. }
            )
        };
        self.states.iter().any(|s| s.on_enter.iter().any(is_domain))
            || self
                .transitions
                .iter()
                .any(|tr| tr.actions.iter().any(is_domain))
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
                CompiledTrigger::Hook(
                    BehaviorHook::OnHitTargetKilled | BehaviorHook::OnHitTargetDied
                )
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

    /// Returns the Q32.32 unpack delay when this behavior exports `siege_elapsed`.
    #[must_use]
    pub fn siege_unpack_delay_q32(&self) -> Option<i64> {
        let exports_siege = self.states.iter().any(|s| {
            s.overlays
                .iter()
                .any(|o| matches!(o, CompiledBehaviorOverlay::ExportSiegeElapsed))
        });
        if !exports_siege {
            return None;
        }
        let guard_delay = self
            .transitions
            .iter()
            .find_map(|tr| guard_delay_timer_q32(&tr.guard));
        let timer_delay = self.transitions.iter().find_map(|tr| {
            tr.actions.iter().find_map(|act| match act {
                CompiledBehaviorAction::ScheduleTimer { delay_q32, .. } if *delay_q32 > 0 => {
                    Some(*delay_q32)
                }
                _ => None,
            })
        });
        Some(guard_delay.or(timer_delay).unwrap_or(0))
    }

    /// Returns the Q32.32 EMP domain-flip delay when this behavior toggles unit domains.
    #[must_use]
    pub fn domain_transition_delay_q32(&self) -> Option<i64> {
        if !self.changes_domain() {
            return None;
        }
        self.transitions
            .iter()
            .filter(|tr| tr.on == CompiledTrigger::Hook(BehaviorHook::OnEmpDisabled))
            .find_map(|tr| {
                tr.actions.iter().find_map(|act| match act {
                    CompiledBehaviorAction::ScheduleTimer { delay_q32, .. } if *delay_q32 > 0 => {
                        Some(*delay_q32)
                    }
                    _ => None,
                })
            })
    }

    /// Returns the Q32.32 splash radius of any `detonate_self` action in this behavior.
    #[must_use]
    pub fn self_detonation_radius_q32(&self) -> Option<i64> {
        self.transitions.iter().find_map(|tr| {
            tr.actions.iter().find_map(|act| match act {
                CompiledBehaviorAction::DetonateSelf { radius_q32, .. } if *radius_q32 > 0 => {
                    Some(*radius_q32)
                }
                _ => None,
            })
        })
    }

    /// Returns the deduplicated set of sequential Q32.32 `1 + clamp(rate_q32, -1, 0)`
    /// multiplier lists this behavior can apply on a single `movement` provider
    /// `(event, action)` firing across all reachable states under `emp_disabled`.
    ///
    /// An empty inner `Vec<i64>` represents an unscaled firing (no scale action
    /// executed). When the returned outer `Vec` has length 1, that multiplier
    /// sequence is guaranteed unconditionally across all reachable states.
    #[must_use]
    pub fn possible_movement_transition_scale_multipliers_q32(
        &self,
        event: &str,
        action: &str,
        emp_disabled: bool,
    ) -> Vec<Vec<i64>> {
        self.possible_movement_transition_scale_multipliers_q32_with_states(
            event,
            action,
            emp_disabled,
            &[],
        )
    }

    /// Variant of [`Self::possible_movement_transition_scale_multipliers_q32`]
    /// that also evaluates `in_state` guards on exported `movement` provider
    /// states against their known values at `event`.
    #[must_use]
    pub fn possible_movement_transition_scale_multipliers_q32_with_states(
        &self,
        event: &str,
        action: &str,
        emp_disabled: bool,
        known_movement_states: &[(&str, bool)],
    ) -> Vec<Vec<i64>> {
        if (emp_disabled && self.emp_policy != BehaviorEmpPolicy::Explicit)
            || self.states.is_empty()
        {
            return vec![Vec::new()];
        }

        let mut reachable = vec![false; self.states.len()];
        let mut stack = Vec::new();
        if self.initial_state < self.states.len() {
            reachable[self.initial_state] = true;
            stack.push(self.initial_state);
        }
        while let Some(state_idx) = stack.pop() {
            for tr in &self.transitions {
                let from_matches = match &tr.from {
                    CompiledTransitionFrom::Any => true,
                    CompiledTransitionFrom::States(list) => list.contains(&state_idx),
                };
                if from_matches && tr.to < self.states.len() && !reachable[tr.to] {
                    reachable[tr.to] = true;
                    stack.push(tr.to);
                }
            }
        }

        let extract_multipliers = |actions: &[CompiledBehaviorAction], out: &mut Vec<i64>| {
            for act in actions {
                if let CompiledBehaviorAction::MachineAction { slot } = *act
                    && let Some(call) = self.machine_actions.get(usize::from(slot))
                    && call.machine == BehaviorMachineKind::Movement
                    && call.action == action
                    && let Some(rate_arg) = call.params.get("rate")
                {
                    let rate_q32 = match *rate_arg {
                        CompiledMachineArg::ScalarQ32 { q32, .. } => q32,
                        CompiledMachineArg::Int(v) if (-1..=0).contains(&v) => v << 32,
                        CompiledMachineArg::Int(_) | CompiledMachineArg::Bool(_) => continue,
                    };
                    let remaining = crate::fixed::Q32_ONE
                        .saturating_add(rate_q32.clamp(-crate::fixed::Q32_ONE, 0));
                    out.push(remaining);
                }
            }
        };

        let mut outcomes: BTreeSet<Vec<i64>> = BTreeSet::new();
        for (state_idx, is_reachable) in reachable.into_iter().enumerate() {
            if !is_reachable {
                continue;
            }
            let mut guaranteed_match = false;
            for tr in &self.transitions {
                let from_matches = match &tr.from {
                    CompiledTransitionFrom::Any => true,
                    CompiledTransitionFrom::States(list) => list.contains(&state_idx),
                };
                if !from_matches {
                    continue;
                }
                let on_matches = matches!(
                    tr.on,
                    CompiledTrigger::MachineEvent { slot }
                        if self.machine_events.get(usize::from(slot)).is_some_and(|ev| {
                            ev.machine == BehaviorMachineKind::Movement && ev.event == event
                        })
                );
                if !on_matches {
                    continue;
                }
                let eval_state = |slot: u16| -> Option<bool> {
                    let st = self.machine_states.get(usize::from(slot))?;
                    if st.machine != BehaviorMachineKind::Movement {
                        return None;
                    }
                    known_movement_states
                        .iter()
                        .find_map(|&(name, val)| (name == st.state).then_some(val))
                };
                match eval_guard_under_emp_and_states(&tr.guard, emp_disabled, &eval_state) {
                    Some(false) => {}
                    None => {
                        let mut multipliers = Vec::new();
                        extract_multipliers(&tr.actions, &mut multipliers);
                        outcomes.insert(multipliers);
                    }
                    Some(true) => {
                        let mut multipliers = Vec::new();
                        extract_multipliers(&tr.actions, &mut multipliers);
                        outcomes.insert(multipliers);
                        guaranteed_match = true;
                        break;
                    }
                }
            }
            if !guaranteed_match {
                outcomes.insert(Vec::new());
            }
        }
        if outcomes.is_empty() {
            outcomes.insert(Vec::new());
        }
        outcomes.into_iter().collect()
    }

    /// Returns the sequential Q32.32 `1 + clamp(rate_q32, -1, 0)` scaling
    /// multipliers applied unconditionally by this behavior on `movement`
    /// provider `(event, action)` under the given EMP-disabled state.
    ///
    /// Returns an empty `Vec` if suspended under EMP, if the matching
    /// transition in any reachable state has a runtime-dependent guard, or if
    /// reachable states disagree on the resulting multipliers.
    #[must_use]
    pub fn movement_transition_scale_multipliers_q32(
        &self,
        event: &str,
        action: &str,
        emp_disabled: bool,
    ) -> Vec<i64> {
        self.movement_transition_scale_multipliers_q32_with_states(event, action, emp_disabled, &[])
    }

    /// Variant of [`Self::movement_transition_scale_multipliers_q32`] that
    /// evaluates `in_state` guards on exported `movement` provider states
    /// against their known values at `event`.
    #[must_use]
    pub fn movement_transition_scale_multipliers_q32_with_states(
        &self,
        event: &str,
        action: &str,
        emp_disabled: bool,
        known_movement_states: &[(&str, bool)],
    ) -> Vec<i64> {
        let mut outcomes = self.possible_movement_transition_scale_multipliers_q32_with_states(
            event,
            action,
            emp_disabled,
            known_movement_states,
        );
        if outcomes.len() == 1 {
            outcomes.pop().unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    /// Returns whether any state entry or transition in this behavior can execute
    /// `EnterMotionIdle` (interrupting an active movement transition into `Idle`).
    #[must_use]
    pub fn has_enter_motion_idle(&self) -> bool {
        self.states.iter().any(|state| {
            state
                .on_enter
                .iter()
                .any(|act| matches!(act, CompiledBehaviorAction::EnterMotionIdle))
        }) || self.transitions.iter().any(|tr| {
            tr.actions
                .iter()
                .any(|act| matches!(act, CompiledBehaviorAction::EnterMotionIdle))
        })
    }

    /// Returns whether this behavior pairs `EnterMotionIdle` with permanent
    /// preemption (`TryPreempt { mode: Permanent }`).
    #[must_use]
    pub fn has_preemption_enter_motion_idle(&self) -> bool {
        if !self.has_enter_motion_idle() {
            return false;
        }
        let is_perm_preempt = |act: &CompiledBehaviorAction| {
            matches!(
                act,
                CompiledBehaviorAction::TryPreempt {
                    mode: BehaviorPreemptKind::Permanent,
                    ..
                }
            )
        };
        self.states
            .iter()
            .any(|state| state.on_enter.iter().any(is_perm_preempt))
            || self
                .transitions
                .iter()
                .any(|tr| tr.actions.iter().any(is_perm_preempt))
    }

    /// Returns whether any state in this behavior declares a visibility overlay.
    #[must_use]
    pub fn has_visibility_overlay(&self) -> bool {
        self.states.iter().any(|state| {
            state
                .overlays
                .iter()
                .any(|ov| matches!(ov, CompiledBehaviorOverlay::Visibility { .. }))
        })
    }

    /// Returns whether any transition triggered by the named movement-machine
    /// event enters a state carrying a `MotionStop` overlay.
    #[must_use]
    pub fn has_movement_event_motion_stop(&self, event: &str) -> bool {
        self.transitions.iter().any(|tr| {
            let matches_event = matches!(
                tr.on,
                CompiledTrigger::MachineEvent { slot }
                    if self.machine_events.get(usize::from(slot)).is_some_and(|ev| {
                        ev.machine == BehaviorMachineKind::Movement && ev.event == event
                    })
            );
            matches_event
                && self.states.get(tr.to).is_some_and(|state| {
                    state
                        .overlays
                        .iter()
                        .any(|ov| matches!(ov, CompiledBehaviorOverlay::MotionStop))
                })
        })
    }

    /// Returns the combined floating-point transition-time scaling factor for
    /// `movement` provider `(event, action)` when not EMP-disabled, if any.
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        reason = "Q32.32 transition-time rate is a small fractional scalar"
    )]
    pub fn movement_transition_time_factor(&self, event: &str, action: &str) -> Option<f64> {
        let multipliers = self.movement_transition_scale_multipliers_q32(event, action, false);
        (!multipliers.is_empty()).then(|| {
            multipliers.into_iter().fold(1.0_f64, |acc, m| {
                acc * (m as f64 / crate::fixed::Q32_ONE as f64)
            })
        })
    }
}

fn eval_guard_under_emp_and_states(
    guard: &CompiledGuard,
    emp_disabled: bool,
    eval_state: &impl Fn(u16) -> Option<bool>,
) -> Option<bool> {
    match guard {
        CompiledGuard::Always => Some(true),
        CompiledGuard::EmpDisabled => Some(emp_disabled),
        CompiledGuard::InState { slot } => eval_state(*slot),
        CompiledGuard::Not(inner) => {
            eval_guard_under_emp_and_states(inner, emp_disabled, eval_state).map(|v| !v)
        }
        CompiledGuard::All(guards) => {
            let mut all_true = true;
            for g in guards {
                match eval_guard_under_emp_and_states(g, emp_disabled, eval_state) {
                    Some(false) => return Some(false),
                    Some(true) => {}
                    None => all_true = false,
                }
            }
            all_true.then_some(true)
        }
        CompiledGuard::Any(guards) => {
            let mut all_false = true;
            for g in guards {
                match eval_guard_under_emp_and_states(g, emp_disabled, eval_state) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => all_false = false,
                }
            }
            all_false.then_some(false)
        }
        _ => None,
    }
}

fn guard_delay_timer_q32(guard: &CompiledGuard) -> Option<i64> {
    match guard {
        CompiledGuard::Timer {
            slot: BehaviorTimerSlot::Delay,
            after_step: true,
            value_q32,
            ..
        } if *value_q32 > 0 => Some(*value_q32),
        CompiledGuard::All(guards) | CompiledGuard::Any(guards) => {
            guards.iter().find_map(guard_delay_timer_q32)
        }
        CompiledGuard::Not(inner) => guard_delay_timer_q32(inner),
        _ => None,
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
// Unified Single-Pass Validation & Compilation Context
// ============================================================================

#[derive(Clone, Copy)]
enum SlotEval<'a> {
    /// Validate an uninstantiated template: verify declared parameter dimensions
    /// and check all literal bounds; parameter slots return `Ok(None)`.
    Template(&'a BTreeMap<String, BehaviorParamType>),
    /// Compile a template call with concrete arguments (always returns `Some`).
    Args {
        declared: &'a BTreeMap<String, BehaviorParamType>,
        args: &'a BTreeMap<String, BehaviorParamValue>,
    },
    /// Compile an inline machine: reject any `ParamSlot::Param` (always returns `Some`).
    Inline,
}

#[derive(Default)]
struct MachineTables {
    events: Vec<MachineEventRef>,
    states: Vec<MachineStateRef>,
    actions: Vec<CompiledMachineActionCall>,
}

impl MachineTables {
    fn intern_event(&mut self, who: &str, ev: &MachineEventRef) -> Result<u16, String> {
        if let Some(pos) = self.events.iter().position(|existing| existing == ev) {
            return u16::try_from(pos)
                .map_err(|_| format!("{who}: machine event table exceeds u16"));
        }
        let idx = u16::try_from(self.events.len())
            .map_err(|_| format!("{who}: machine event table exceeds u16"))?;
        self.events.push(ev.clone());
        Ok(idx)
    }

    fn intern_state(&mut self, who: &str, st: &MachineStateRef) -> Result<u16, String> {
        if let Some(pos) = self.states.iter().position(|existing| existing == st) {
            return u16::try_from(pos)
                .map_err(|_| format!("{who}: machine state table exceeds u16"));
        }
        let idx = u16::try_from(self.states.len())
            .map_err(|_| format!("{who}: machine state table exceeds u16"))?;
        self.states.push(st.clone());
        Ok(idx)
    }

    fn push_action(&mut self, who: &str, call: CompiledMachineActionCall) -> Result<u16, String> {
        let idx = u16::try_from(self.actions.len())
            .map_err(|_| format!("{who}: machine action table exceeds u16"))?;
        self.actions.push(call);
        Ok(idx)
    }
}

fn compact_machine_states(
    transitions: &mut [CompiledBehaviorTransition],
    states: &mut Vec<MachineStateRef>,
) {
    fn visit(
        guard: &mut CompiledGuard,
        states: &[MachineStateRef],
        remap: &mut [Option<u16>],
        compacted: &mut Vec<MachineStateRef>,
    ) {
        match guard {
            CompiledGuard::All(guards) | CompiledGuard::Any(guards) => {
                for g in guards {
                    visit(g, states, remap, compacted);
                }
            }
            CompiledGuard::Not(inner) => visit(inner, states, remap, compacted),
            CompiledGuard::InState { slot } => {
                let old = usize::from(*slot);
                let new_slot = if let Some(existing) = remap[old] {
                    existing
                } else {
                    let next = u16::try_from(compacted.len()).expect("compacted <= original u16");
                    compacted.push(states[old].clone());
                    remap[old] = Some(next);
                    next
                };
                *slot = new_slot;
            }
            _ => {}
        }
    }
    if states.is_empty() {
        return;
    }
    let mut remap: Vec<Option<u16>> = vec![None; states.len()];
    let mut compacted = Vec::new();
    for tr in transitions {
        visit(&mut tr.guard, states, &mut remap, &mut compacted);
    }
    *states = compacted;
}

impl SlotEval<'_> {
    fn check_declared(
        params: &BTreeMap<String, BehaviorParamType>,
        who: &str,
        field: &str,
        param: &str,
        expected: BehaviorParamType,
    ) -> Result<(), String> {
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

    fn reject_inline_param(who: &str, field: &str, param: &str) -> String {
        format!("{who}.{field}: inline behavior cannot reference template parameter {param:?}")
    }

    fn f64(
        self,
        who: &str,
        field: &str,
        slot: &ParamSlot<f64>,
        expected: BehaviorParamType,
    ) -> Result<Option<(f64, i64)>, String> {
        let val = match (self, slot) {
            (Self::Template(params), ParamSlot::Param(ParamRef { param })) => {
                Self::check_declared(params, who, field, param, expected)?;
                return Ok(None);
            }
            (Self::Args { args, .. }, ParamSlot::Param(ParamRef { param })) => {
                let raw = args
                    .get(param)
                    .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
                raw.as_f64(who, param, expected)?
            }
            (Self::Inline, ParamSlot::Param(ParamRef { param })) => {
                return Err(Self::reject_inline_param(who, field, param));
            }
            (_, ParamSlot::Literal(v)) => *v,
        };
        let q32 = decimal_to_q32_trunc(val).map_err(|e| format!("{who}.{field}: {e}"))?;
        Ok(Some((val, q32)))
    }

    fn i64(self, who: &str, field: &str, slot: &ParamSlot<i64>) -> Result<Option<i64>, String> {
        match (self, slot) {
            (Self::Template(params), ParamSlot::Param(ParamRef { param })) => {
                Self::check_declared(params, who, field, param, BehaviorParamType::Integer)?;
                Ok(None)
            }
            (Self::Args { args, .. }, ParamSlot::Param(ParamRef { param })) => {
                let raw = args
                    .get(param)
                    .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
                Ok(Some(raw.as_i64(who, param)?))
            }
            (Self::Inline, ParamSlot::Param(ParamRef { param })) => {
                Err(Self::reject_inline_param(who, field, param))
            }
            (_, ParamSlot::Literal(v)) => Ok(Some(*v)),
        }
    }

    fn i32(self, who: &str, field: &str, slot: &ParamSlot<i64>) -> Result<Option<i32>, String> {
        let Some(v) = self.i64(who, field, slot)? else {
            return Ok(None);
        };
        let narrowed = i32::try_from(v).map_err(|_| format!("{who}.{field}: out of i32 range"))?;
        Ok(Some(narrowed))
    }

    fn bool(self, who: &str, field: &str, slot: &ParamSlot<bool>) -> Result<Option<bool>, String> {
        match (self, slot) {
            (Self::Template(params), ParamSlot::Param(ParamRef { param })) => {
                Self::check_declared(params, who, field, param, BehaviorParamType::Boolean)?;
                Ok(None)
            }
            (Self::Args { args, .. }, ParamSlot::Param(ParamRef { param })) => {
                let raw = args
                    .get(param)
                    .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
                Ok(Some(raw.as_bool(who, param)?))
            }
            (Self::Inline, ParamSlot::Param(ParamRef { param })) => {
                Err(Self::reject_inline_param(who, field, param))
            }
            (_, ParamSlot::Literal(v)) => Ok(Some(*v)),
        }
    }

    fn int_curve(
        self,
        who: &str,
        field: &str,
        slot: &ParamSlot<ScalarOrByLevel<i64>>,
        require_positive: bool,
    ) -> Result<Option<ScalarOrByLevel<i64>>, String> {
        let curve = match (self, slot) {
            (Self::Template(params), ParamSlot::Param(ParamRef { param })) => {
                Self::check_declared(params, who, field, param, BehaviorParamType::IntegerCurve)?;
                return Ok(None);
            }
            (Self::Args { args, .. }, ParamSlot::Param(ParamRef { param })) => {
                let raw = args
                    .get(param)
                    .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
                raw.as_int_curve(who, param)?
            }
            (Self::Inline, ParamSlot::Param(ParamRef { param })) => {
                return Err(Self::reject_inline_param(who, field, param));
            }
            (_, ParamSlot::Literal(c)) => c.clone(),
        };
        validate_int_curve(who, field, &curve, require_positive)?;
        Ok(Some(curve))
    }
    fn machine_arg(
        self,
        who: &str,
        key: &str,
        slot: &MachineActionParamSlot,
    ) -> Result<Option<CompiledMachineArg>, String> {
        let field = format!("params.{key}");
        match (self, slot) {
            (Self::Template(declared), MachineActionParamSlot::Param(ParamRef { param })) => {
                let Some(&ty) = declared.get(param) else {
                    return Err(format!(
                        "{who}.{field}: references undeclared parameter {param:?}"
                    ));
                };
                if ty == BehaviorParamType::IntegerCurve {
                    return Err(format!(
                        "{who}.{field}: machine_action parameter {param:?} cannot use integer_curve"
                    ));
                }
                Ok(None)
            }
            (Self::Args { declared, args }, MachineActionParamSlot::Param(ParamRef { param })) => {
                let Some(&ty) = declared.get(param) else {
                    return Err(format!(
                        "{who}.{field}: references undeclared parameter {param:?}"
                    ));
                };
                let raw = args
                    .get(param)
                    .ok_or_else(|| format!("{who}: missing parameter {param:?}"))?;
                match ty {
                    BehaviorParamType::Boolean => {
                        Ok(Some(CompiledMachineArg::Bool(raw.as_bool(who, param)?)))
                    }
                    BehaviorParamType::Integer => {
                        Ok(Some(CompiledMachineArg::Int(raw.as_i64(who, param)?)))
                    }
                    BehaviorParamType::Meters
                    | BehaviorParamType::Seconds
                    | BehaviorParamType::Rate => {
                        let f = raw.as_f64(who, param, ty)?;
                        let q32 =
                            decimal_to_q32_trunc(f).map_err(|e| format!("{who}.{field}: {e}"))?;
                        Ok(Some(CompiledMachineArg::ScalarQ32 {
                            q32,
                            dimension: Some(ty),
                        }))
                    }
                    BehaviorParamType::IntegerCurve => Err(format!(
                        "{who}.{field}: machine_action parameter {param:?} cannot use integer_curve"
                    )),
                }
            }
            (Self::Inline, MachineActionParamSlot::Param(ParamRef { param })) => {
                Err(Self::reject_inline_param(who, &field, param))
            }
            (_, MachineActionParamSlot::Bool(b)) => Ok(Some(CompiledMachineArg::Bool(*b))),
            (_, MachineActionParamSlot::Int(v)) => Ok(Some(CompiledMachineArg::Int(*v))),
            (_, MachineActionParamSlot::Float(v)) => {
                let q32 = decimal_to_q32_trunc(*v).map_err(|e| format!("{who}.{field}: {e}"))?;
                Ok(Some(CompiledMachineArg::ScalarQ32 {
                    q32,
                    dimension: None,
                }))
            }
        }
    }
}

fn validate_int_curve(
    who: &str,
    field: &str,
    curve: &ScalarOrByLevel<i64>,
    require_positive: bool,
) -> Result<(), String> {
    let min = i64::from(require_positive);
    let bounds_msg = if require_positive {
        "1..=i32::MAX"
    } else {
        "0..=i32::MAX"
    };
    match curve {
        ScalarOrByLevel::Scalar(v) => {
            if *v < min || i32::try_from(*v).is_err() {
                return Err(format!("{who}.{field}: must be in {bounds_msg}"));
            }
        }
        ScalarOrByLevel::ByLevel(vs) => {
            if vs.is_empty() {
                return Err(format!("{who}.{field}: level array must not be empty"));
            }
            if vs.iter().any(|&v| v < min || i32::try_from(v).is_err()) {
                return Err(format!(
                    "{who}.{field}: all level entries must be in {bounds_msg}"
                ));
            }
        }
    }
    Ok(())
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

fn validate_guard_hook_placement(
    who: &str,
    trigger: &BehaviorTrigger,
    guard: &BehaviorGuardSpec,
) -> Result<(), String> {
    match guard {
        BehaviorGuardSpec::All { guards } | BehaviorGuardSpec::Any { guards } => {
            for g in guards {
                validate_guard_hook_placement(who, trigger, g)?;
            }
        }
        BehaviorGuardSpec::Not { guard } => validate_guard_hook_placement(who, trigger, guard)?,
        BehaviorGuardSpec::SlotIs { .. }
            if !matches!(
                trigger,
                BehaviorTrigger::Hook(
                    BehaviorHook::OnSlotStartCheck
                        | BehaviorHook::OnSlotAttackStarted
                        | BehaviorHook::OnSlotBlowCommitted
                        | BehaviorHook::OnSlotCycleCompleted
                        | BehaviorHook::OnSlotReset
                        | BehaviorHook::OnSlotLeaveIdle
                        | BehaviorHook::OnSlotEnterIdle
                        | BehaviorHook::OnSlotPreUpdate
                )
            ) =>
        {
            return Err(format!(
                "{who}: slot_is guard is only valid on slot lifecycle hooks"
            ));
        }
        _ => {}
    }
    Ok(())
}

/// Validates fail-closed that context- or event-requiring behavior actions are
/// only declared on lifecycle hooks or machine events that supply their
/// required runtime context and event sink (`trigger == None` denotes `on_enter`).
#[allow(
    clippy::too_many_lines,
    reason = "exhaustive per-action hook placement validation table"
)]
fn validate_action_hook_placement(
    who: &str,
    trigger: Option<&BehaviorTrigger>,
    action: &BehaviorActionSpec,
) -> Result<(), String> {
    match action {
        BehaviorActionSpec::HealSelf { .. } => {
            if !matches!(
                trigger,
                Some(
                    BehaviorTrigger::Hook(
                        BehaviorHook::OnPostDeploymentTick
                            | BehaviorHook::OnLateHealingTick
                            | BehaviorHook::OnLethalHit
                            | BehaviorHook::OnHitTargetDied
                            | BehaviorHook::OnPreemptiveCheck
                            | BehaviorHook::OnSlotCycleCompleted
                    ) | BehaviorTrigger::MachineEvent(_)
                )
            ) {
                return Err(format!(
                    "{who}: heal_self requires an event-emitting hook \
                     (on_post_deployment_tick, on_late_healing_tick, on_lethal_hit, on_hit_target_died, on_preemptive_check, on_slot_cycle_completed, or a machine event)"
                ));
            }
        }
        BehaviorActionSpec::HealArea { .. } => {
            if !matches!(
                trigger,
                Some(
                    BehaviorTrigger::Hook(
                        BehaviorHook::OnPostDeploymentTick
                            | BehaviorHook::OnLateHealingTick
                            | BehaviorHook::OnLethalHit
                            | BehaviorHook::OnHitTargetDied
                    ) | BehaviorTrigger::MachineEvent(_)
                )
            ) {
                return Err(format!(
                    "{who}: healing actions require an event-emitting hook \
                     (on_post_deployment_tick, on_late_healing_tick, on_lethal_hit, on_hit_target_died, or a machine event)"
                ));
            }
        }
        BehaviorActionSpec::RecycleWreckageHeal {} => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnHitTargetDied)) {
                return Err(format!(
                    "{who}: recycle_wreckage_heal is only valid on on_hit_target_died transitions"
                ));
            }
        }
        BehaviorActionSpec::DetonateTarget { .. } => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnLethalHit)) {
                return Err(format!(
                    "{who}: detonate_target is only valid on on_lethal_hit transitions"
                ));
            }
        }
        BehaviorActionSpec::DetonateSelf { .. } => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnDeferredDeath)) {
                return Err(format!(
                    "{who}: detonate_self is only valid on on_deferred_death transitions"
                ));
            }
        }
        BehaviorActionSpec::CollapseTeamIfLastAnchor { .. } => {
            if !matches!(
                trigger,
                Some(BehaviorTrigger::Hook(
                    BehaviorHook::OnDeath | BehaviorHook::OnTeamChanged
                ))
            ) {
                return Err(format!(
                    "{who}: collapse_team_if_last_anchor is only valid on on_death or on_team_changed transitions"
                ));
            }
        }
        BehaviorActionSpec::SpawnTerrain { .. } => {
            if !matches!(
                trigger,
                Some(
                    BehaviorTrigger::Hook(BehaviorHook::OnDeath | BehaviorHook::OnDeferredDeath)
                        | BehaviorTrigger::MachineEvent(_)
                )
            ) {
                return Err(format!(
                    "{who}: spawn_terrain is only valid on machine event, on_death, or on_deferred_death transitions"
                ));
            }
        }
        BehaviorActionSpec::ClearTerrain { .. } => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnPostCollisionTick)) {
                return Err(format!(
                    "{who}: clear_terrain is only valid on on_post_collision_tick transitions"
                ));
            }
        }
        BehaviorActionSpec::AuthorizeSlotStart {} => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnSlotStartCheck)) {
                return Err(format!(
                    "{who}: authorize_slot_start is only valid on on_slot_start_check transitions"
                ));
            }
        }
        BehaviorActionSpec::TryPreempt { .. } => {
            if !matches!(
                trigger,
                Some(BehaviorTrigger::Hook(
                    BehaviorHook::OnSlotLeaveIdle
                        | BehaviorHook::OnSlotCycleCompleted
                        | BehaviorHook::OnPreemptiveCheck
                ))
            ) {
                return Err(format!(
                    "{who}: try_preempt is only valid on on_slot_leave_idle, on_slot_cycle_completed, or on_preemptive_check transitions"
                ));
            }
        }
        BehaviorActionSpec::ReleasePreemption { .. } => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnSlotEnterIdle)) {
                return Err(format!(
                    "{who}: release_preemption is only valid on on_slot_enter_idle transitions"
                ));
            }
        }
        BehaviorActionSpec::ResetSlot { .. }
        | BehaviorActionSpec::LockSlot { .. }
        | BehaviorActionSpec::UnlockSlot { .. }
        | BehaviorActionSpec::SetMotionDriver { .. }
        | BehaviorActionSpec::EnterMotionIdle {} => {
            if !matches!(
                trigger,
                Some(BehaviorTrigger::Hook(
                    BehaviorHook::OnPreemptiveCheck
                        | BehaviorHook::OnSlotLeaveIdle
                        | BehaviorHook::OnSlotEnterIdle
                        | BehaviorHook::OnSlotCycleCompleted
                        | BehaviorHook::OnTimerFired
                        | BehaviorHook::OnFightEnd
                ))
            ) {
                return Err(format!(
                    "{who}: slot/motion control actions are only valid on slot, preemptive, timer, or fight-end transitions"
                ));
            }
        }
        BehaviorActionSpec::SetBodyEnabled { .. } => {
            if !matches!(
                trigger,
                Some(BehaviorTrigger::Hook(
                    BehaviorHook::OnPreemptiveCheck
                        | BehaviorHook::OnSlotCycleCompleted
                        | BehaviorHook::OnTimerFired
                        | BehaviorHook::OnDeath
                        | BehaviorHook::OnFightEnd
                ))
            ) {
                return Err(format!(
                    "{who}: set_body_enabled is only valid on preemptive, slot-cycle, timer, death, or fight-end transitions"
                ));
            }
        }
        BehaviorActionSpec::BeginSlotReload { .. }
        | BehaviorActionSpec::FinishSlotReload { .. } => {
            if trigger != Some(&BehaviorTrigger::Hook(BehaviorHook::OnSlotPreUpdate)) {
                return Err(format!(
                    "{who}: begin_slot_reload / finish_slot_reload are only valid on on_slot_pre_update transitions"
                ));
            }
        }
        BehaviorActionSpec::ApplySelfBuff { .. } => {
            if !matches!(
                trigger,
                Some(
                    BehaviorTrigger::Hook(BehaviorHook::OnPreemptiveCheck)
                        | BehaviorTrigger::MachineEvent(_)
                )
            ) {
                return Err(format!(
                    "{who}: apply_self_buff is only valid on on_preemptive_check or machine event transitions"
                ));
            }
        }
        BehaviorActionSpec::MachineAction { machine, .. } => {
            if !matches!(
                trigger,
                Some(BehaviorTrigger::MachineEvent(ev)) if ev.machine == *machine
            ) {
                return Err(format!(
                    "{who}: machine_action for {:?} is only valid on a matching {:?} machine event transition",
                    machine.as_str(),
                    machine.as_str()
                ));
            }
        }
        BehaviorActionSpec::SetCounter { .. }
        | BehaviorActionSpec::AddCounter { .. }
        | BehaviorActionSpec::SetCounterLinear { .. }
        | BehaviorActionSpec::AddCycles { .. }
        | BehaviorActionSpec::SpawnTemporaryShield { .. }
        | BehaviorActionSpec::SetTimer { .. }
        | BehaviorActionSpec::AdvanceTimer { .. }
        | BehaviorActionSpec::ScheduleTimer { .. }
        | BehaviorActionSpec::CancelTimers {}
        | BehaviorActionSpec::SetPhysicalDomain { .. }
        | BehaviorActionSpec::SetModifierDomain { .. }
        | BehaviorActionSpec::SetCounterSteps { .. }
        | BehaviorActionSpec::ClearCommand {} => {}
    }
    Ok(())
}

fn is_const_false(guard: &CompiledGuard) -> bool {
    matches!(
        guard,
        CompiledGuard::Not(inner) if matches!(inner.as_ref(), CompiledGuard::Always)
    )
}

fn fold_not(guard: CompiledGuard) -> CompiledGuard {
    if matches!(guard, CompiledGuard::Always) {
        CompiledGuard::Not(Box::new(CompiledGuard::Always))
    } else if is_const_false(&guard) {
        CompiledGuard::Always
    } else {
        CompiledGuard::Not(Box::new(guard))
    }
}

fn fold_all(guards: Vec<CompiledGuard>) -> CompiledGuard {
    let mut kept = Vec::with_capacity(guards.len());
    for g in guards {
        if is_const_false(&g) {
            return CompiledGuard::Not(Box::new(CompiledGuard::Always));
        }
        if !matches!(g, CompiledGuard::Always) {
            kept.push(g);
        }
    }
    match kept.len() {
        0 => CompiledGuard::Always,
        1 => kept.pop().expect("len == 1"),
        _ => CompiledGuard::All(kept),
    }
}

fn fold_any(guards: Vec<CompiledGuard>) -> CompiledGuard {
    let mut kept = Vec::with_capacity(guards.len());
    for g in guards {
        if matches!(g, CompiledGuard::Always) {
            return CompiledGuard::Always;
        }
        if !is_const_false(&g) {
            kept.push(g);
        }
    }
    match kept.len() {
        0 => CompiledGuard::Not(Box::new(CompiledGuard::Always)),
        1 => kept.pop().expect("len == 1"),
        _ => CompiledGuard::Any(kept),
    }
}

// ============================================================================
// AST Node Evaluation & Compilation
// ============================================================================

impl BehaviorGuardSpec {
    #[allow(clippy::too_many_lines)]
    fn eval(
        &self,
        who: &str,
        eval: SlotEval<'_>,
        tables: &mut Option<&mut MachineTables>,
        depth: usize,
    ) -> Result<Option<CompiledGuard>, String> {
        if depth > MAX_GUARD_DEPTH {
            return Err(format!(
                "{who}: guard nesting depth exceeds maximum {MAX_GUARD_DEPTH}"
            ));
        }
        match self {
            Self::Always {} => Ok(Some(CompiledGuard::Always)),
            Self::HasLockTarget {} => Ok(Some(CompiledGuard::HasLockTarget)),
            Self::EmpDisabled {} => Ok(Some(CompiledGuard::EmpDisabled)),
            Self::LifeBelowMax {} => Ok(Some(CompiledGuard::LifeBelowMax)),
            Self::InState { machine, state } => {
                if !is_valid_skill_slug(state) {
                    return Err(format!(
                        "{who}: in_state guard has invalid state slug {state:?}"
                    ));
                }
                let Some(t) = tables.as_deref_mut() else {
                    return Ok(None);
                };
                let slot = t.intern_state(
                    who,
                    &MachineStateRef {
                        machine: *machine,
                        state: state.clone(),
                    },
                )?;
                Ok(Some(CompiledGuard::InState { slot }))
            }
            Self::OddTick {} => Ok(Some(CompiledGuard::OddTick)),
            Self::All { guards } => {
                if guards.is_empty() {
                    return Err(format!("{who}: `all` guard list must not be empty"));
                }
                let mut compiled = Vec::with_capacity(guards.len());
                let mut all_concrete = true;
                for g in guards {
                    match g.eval(who, eval, tables, depth + 1)? {
                        Some(cg) => compiled.push(cg),
                        None => all_concrete = false,
                    }
                }
                Ok(all_concrete.then(|| fold_all(compiled)))
            }
            Self::Any { guards } => {
                if guards.is_empty() {
                    return Err(format!("{who}: `any` guard list must not be empty"));
                }
                let mut compiled = Vec::with_capacity(guards.len());
                let mut all_concrete = true;
                for g in guards {
                    match g.eval(who, eval, tables, depth + 1)? {
                        Some(cg) => compiled.push(cg),
                        None => all_concrete = false,
                    }
                }
                Ok(all_concrete.then(|| fold_any(compiled)))
            }
            Self::Not { guard } => Ok(guard.eval(who, eval, tables, depth + 1)?.map(fold_not)),
            Self::LockTargetEdgeDistance { op, value } => {
                let resolved = eval.f64(who, "guard.value", value, BehaviorParamType::Meters)?;
                if let Some((_, q32)) = resolved
                    && q32 < 0
                {
                    return Err(format!(
                        "{who}: lock_target_edge_distance value must be >= 0"
                    ));
                }
                Ok(
                    resolved.map(|(_, value_q32)| CompiledGuard::LockTargetEdgeDistance {
                        op: *op,
                        value_q32,
                    }),
                )
            }
            Self::Counter { op, value } => Ok(eval
                .i32(who, "guard.value", value)?
                .map(|value| CompiledGuard::Counter { op: *op, value })),
            Self::Cycles { op, value } => Ok(eval
                .i32(who, "guard.value", value)?
                .map(|value| CompiledGuard::Cycles { op: *op, value })),
            Self::BoolParam { value } => {
                if matches!(eval, SlotEval::Inline) {
                    return Err(format!(
                        "{who}: bool_param guard is only valid inside behavior templates (use bool_literal in inline machines)"
                    ));
                }
                Ok(eval.bool(who, "guard.value", value)?.map(|v| {
                    if v {
                        CompiledGuard::Always
                    } else {
                        CompiledGuard::Not(Box::new(CompiledGuard::Always))
                    }
                }))
            }
            Self::BoolLiteral { value } => {
                if !matches!(eval, SlotEval::Inline) {
                    return Err(format!(
                        "{who}: bool_literal guard is only valid inside inline behavior machines (use bool_param in templates)"
                    ));
                }
                Ok(Some(if *value {
                    CompiledGuard::Always
                } else {
                    CompiledGuard::Not(Box::new(CompiledGuard::Always))
                }))
            }
            Self::LifeRatio { op, value } => {
                let resolved = eval.f64(who, "guard.value", value, BehaviorParamType::Rate)?;
                if let Some((raw, _)) = resolved
                    && !(0.0..=1.0).contains(&raw)
                {
                    return Err(format!("{who}: life_ratio value must be in [0, 1]"));
                }
                Ok(resolved.map(|(_, value_q32)| CompiledGuard::LifeRatio { op: *op, value_q32 }))
            }
            Self::Timer {
                slot,
                op,
                value,
                exact,
                after_step,
            } => Ok(eval
                .f64(who, "guard.value", value, BehaviorParamType::Seconds)?
                .map(|(_, value_q32)| CompiledGuard::Timer {
                    slot: *slot,
                    op: *op,
                    value_q32,
                    exact: *exact,
                    after_step: *after_step,
                })),
            Self::HitContext {
                main_skill,
                extra_skill,
                allow_secondary,
                max_window,
                max_distance,
            } => {
                let main = eval.bool(who, "guard.main_skill", main_skill)?;
                let extra = eval.bool(who, "guard.extra_skill", extra_skill)?;
                let allow_sec = eval.bool(who, "guard.allow_secondary", allow_secondary)?;
                if matches!((main, extra), (Some(false), Some(false))) {
                    return Err(format!(
                        "{who}: hit_context must allow at least one of main_skill or extra_skill"
                    ));
                }
                let win = match max_window {
                    Some(s) => {
                        let r = eval.f64(who, "guard.max_window", s, BehaviorParamType::Seconds)?;
                        if let Some((_, q)) = r
                            && q <= 0
                        {
                            return Err(format!("{who}: hit_context.max_window must be > 0"));
                        }
                        r.map(|(_, q)| Some(q))
                    }
                    None => Some(None),
                };
                let dist = match max_distance {
                    Some(s) => {
                        let r =
                            eval.f64(who, "guard.max_distance", s, BehaviorParamType::Meters)?;
                        if let Some((_, q)) = r
                            && q < 0
                        {
                            return Err(format!("{who}: hit_context.max_distance must be >= 0"));
                        }
                        r.map(|(_, q)| Some(q))
                    }
                    None => Some(None),
                };
                Ok(match (main, extra, allow_sec, win, dist) {
                    (
                        Some(main_skill),
                        Some(extra_skill),
                        Some(allow_secondary),
                        Some(max_window_q32),
                        Some(max_distance_q32),
                    ) => Some(CompiledGuard::HitContext {
                        main_skill,
                        extra_skill,
                        allow_secondary,
                        max_window_q32,
                        max_distance_q32,
                    }),
                    _ => None,
                })
            }
            Self::SlotIs { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledGuard::SlotIs { slot: slot.clone() }))
            }
            Self::CanPreempt {} => Ok(Some(CompiledGuard::CanPreempt)),
            Self::HasPermanentPreemption {} => Ok(Some(CompiledGuard::HasPermanentPreemption)),
            Self::MainAtRest {} => Ok(Some(CompiledGuard::MainAtRest)),
            Self::SlotTargetInRange { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledGuard::SlotTargetInRange {
                    slot: slot.clone(),
                }))
            }
            Self::SlotEnemiesInRadius {
                slot,
                radius,
                min_count,
            } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}: invalid slot slug {slot:?}"));
                }
                let radius = eval.f64(
                    who,
                    "slot_enemies_in_radius.radius",
                    radius,
                    BehaviorParamType::Meters,
                )?;
                if let Some((raw, _)) = radius
                    && (!raw.is_finite() || raw <= 0.0)
                {
                    return Err(format!(
                        "{who}: slot_enemies_in_radius.radius must be positive finite"
                    ));
                }
                let min_count = eval.i32(who, "slot_enemies_in_radius.min_count", min_count)?;
                if let Some(c) = min_count
                    && c < 1
                {
                    return Err(format!(
                        "{who}: slot_enemies_in_radius.min_count must be >= 1"
                    ));
                }
                Ok(match (radius, min_count) {
                    (Some((_, radius_q32)), Some(min_count)) => {
                        Some(CompiledGuard::SlotEnemiesInRadius {
                            slot: slot.clone(),
                            radius_q32,
                            min_count: u32::try_from(min_count).unwrap_or(1),
                        })
                    }
                    _ => None,
                })
            }
            Self::Alive {} => Ok(Some(CompiledGuard::Alive)),
            Self::MainSearcherActive {} => Ok(Some(CompiledGuard::MainSearcherActive)),
            Self::HasTarget { target } => Ok(Some(CompiledGuard::HasTarget { target: *target })),
            Self::TargetDistance {
                target,
                metric,
                op,
                value,
                to_main_range,
            } => {
                if value.is_some() == *to_main_range {
                    return Err(format!(
                        "{who}: target_distance requires exactly one of `value` and `to_main_range: true`"
                    ));
                }
                if *to_main_range {
                    return Ok(Some(CompiledGuard::TargetDistance {
                        target: *target,
                        metric: *metric,
                        op: *op,
                        rhs: CompiledDistanceRhs::MainRange,
                    }));
                }
                let slot = value.as_ref().expect("checked above");
                let resolved = eval.f64(who, "guard.value", slot, BehaviorParamType::Meters)?;
                if let Some((_, q32)) = resolved
                    && q32 < 0
                {
                    return Err(format!("{who}: target_distance value must be >= 0"));
                }
                Ok(resolved.map(|(_, q32)| CompiledGuard::TargetDistance {
                    target: *target,
                    metric: *metric,
                    op: *op,
                    rhs: CompiledDistanceRhs::MetersQ32(q32),
                }))
            }
            Self::HasSlot { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledGuard::HasSlot { slot: slot.clone() }))
            }
            Self::DomainIs { domain } => Ok(Some(CompiledGuard::DomainIs { domain: *domain })),
            Self::HasEnemyInMainRange {} => Ok(Some(CompiledGuard::HasEnemyInMainRange)),
            Self::FromTravel {} => Ok(Some(CompiledGuard::FromTravel)),
            Self::CombatActive {} => Ok(Some(CompiledGuard::CombatActive)),
        }
    }
}

impl BehaviorActionSpec {
    #[allow(clippy::too_many_lines)]
    fn eval(
        &self,
        who: &str,
        eval: SlotEval<'_>,
        tables: &mut Option<&mut MachineTables>,
    ) -> Result<Option<CompiledBehaviorAction>, String> {
        match self {
            Self::SetCounter { value } => Ok(eval
                .i32(who, "value", value)?
                .map(|value| CompiledBehaviorAction::SetCounter { value })),
            Self::SetCounterSteps { duration } => {
                let dur = eval.f64(who, "duration", duration, BehaviorParamType::Seconds)?;
                if let Some((_, q)) = dur
                    && q < 0
                {
                    return Err(format!("{who}.duration: must be >= 0"));
                }
                Ok(dur.map(
                    |(_, duration_q32)| CompiledBehaviorAction::SetCounterSteps { duration_q32 },
                ))
            }
            Self::AddCounter { by } => Ok(eval
                .i32(who, "by", by)?
                .map(|by| CompiledBehaviorAction::AddCounter { by })),
            Self::SetCounterLinear { base, step } => {
                let base = eval.i32(who, "base", base)?;
                let step = eval.i32(who, "step", step)?;
                Ok(base
                    .zip(step)
                    .map(|(base, step)| CompiledBehaviorAction::SetCounterLinear { base, step }))
            }
            Self::AddCycles { by } => Ok(eval
                .i32(who, "by", by)?
                .map(|by| CompiledBehaviorAction::AddCycles { by })),
            Self::SpawnTemporaryShield { radius, energy } => {
                let rad = eval.f64(who, "radius", radius, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rad
                    && q <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                let en = eval.int_curve(who, "energy", energy, true)?;
                Ok(rad.zip(en).map(|((_, radius_q32), energy)| {
                    CompiledBehaviorAction::SpawnTemporaryShield { radius_q32, energy }
                }))
            }
            Self::SetTimer { slot, value } => Ok(eval
                .f64(who, "value", value, BehaviorParamType::Seconds)?
                .map(|(_, value_q32)| CompiledBehaviorAction::SetTimer {
                    slot: *slot,
                    value_q32,
                })),
            Self::AdvanceTimer { slot } => {
                Ok(Some(CompiledBehaviorAction::AdvanceTimer { slot: *slot }))
            }
            Self::HealSelf {
                life_rate,
                flat,
                ignore_disable,
            } => {
                let rate = eval.f64(who, "life_rate", life_rate, BehaviorParamType::Rate)?;
                if let Some((raw, q)) = rate
                    && (q < 0 || raw > 1.0)
                {
                    return Err(format!("{who}.life_rate: must be in [0, 1]"));
                }
                let flat_val = match flat {
                    Some(f) => eval.i64(who, "flat", f)?,
                    None => Some(0),
                };
                if let Some(v) = flat_val
                    && (v < 0 || i32::try_from(v).is_err())
                {
                    return Err(format!("{who}.flat: must be in 0..=i32::MAX"));
                }
                let ign = eval.bool(who, "ignore_disable", ignore_disable)?;
                if let (Some((_, 0)), Some(0)) = (rate, flat_val) {
                    return Err(format!(
                        "{who}: heal_self requires positive life_rate or flat"
                    ));
                }
                Ok(rate.zip(flat_val).zip(ign).map(
                    |(((_, life_rate_q32), flat), ignore_disable)| {
                        CompiledBehaviorAction::HealSelf {
                            life_rate_q32,
                            flat,
                            ignore_disable,
                        }
                    },
                ))
            }
            Self::HealArea {
                range,
                flat_heal,
                max_life_rate,
                units_only,
                include_air,
                include_enemies,
            } => {
                let rng = eval.f64(who, "range", range, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rng
                    && q <= 0
                {
                    return Err(format!("{who}.range: must quantize to > 0"));
                }
                let flat = eval.int_curve(who, "flat_heal", flat_heal, false)?;
                let rate =
                    eval.f64(who, "max_life_rate", max_life_rate, BehaviorParamType::Rate)?;
                if let Some((_, q)) = rate
                    && q < 0
                {
                    return Err(format!("{who}.max_life_rate: must be >= 0"));
                }
                let u_only = eval.bool(who, "units_only", units_only)?;
                if u_only == Some(false) {
                    return Err(format!(
                        "{who}.units_only: heal_area with units_only: false (building healing) is not supported in this simulator stage"
                    ));
                }
                let inc_air = eval.bool(who, "include_air", include_air)?;
                let inc_enemies = eval.bool(who, "include_enemies", include_enemies)?;
                if let (Some(flat_c), Some((_, 0))) = (&flat, rate) {
                    let flat_has_pos = match flat_c {
                        ScalarOrByLevel::Scalar(v) => *v > 0,
                        ScalarOrByLevel::ByLevel(vs) => vs.iter().any(|&v| v > 0),
                    };
                    if !flat_has_pos {
                        return Err(format!(
                            "{who}: heal_area requires positive flat_heal or max_life_rate"
                        ));
                    }
                }
                Ok(match (rng, flat, rate, u_only, inc_air, inc_enemies) {
                    (
                        Some((_, range_q32)),
                        Some(flat_heal),
                        Some((_, max_life_rate_q32)),
                        Some(units_only),
                        Some(include_air),
                        Some(include_enemies),
                    ) => Some(CompiledBehaviorAction::HealArea {
                        range_q32,
                        flat_heal,
                        max_life_rate_q32,
                        units_only,
                        include_air,
                        include_enemies,
                    }),
                    _ => None,
                })
            }
            Self::RecycleWreckageHeal {} => Ok(Some(CompiledBehaviorAction::RecycleWreckageHeal)),
            Self::DetonateTarget {
                damage_base,
                range,
                include_allies,
                scale_with_modifiers,
            } => {
                let dmg = eval.i64(who, "damage_base", damage_base)?;
                if let Some(v) = dmg
                    && (v <= 0 || i32::try_from(v).is_err())
                {
                    return Err(format!("{who}.damage_base: must be in 1..=i32::MAX"));
                }
                let rng = eval.f64(who, "range", range, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rng
                    && q <= 0
                {
                    return Err(format!("{who}.range: must quantize to > 0"));
                }
                let allies = eval.bool(who, "include_allies", include_allies)?;
                let scaled = eval.bool(who, "scale_with_modifiers", scale_with_modifiers)?;
                Ok(match (dmg, rng, allies, scaled) {
                    (
                        Some(damage_base),
                        Some((_, range_q32)),
                        Some(include_allies),
                        Some(scale_with_modifiers),
                    ) => Some(CompiledBehaviorAction::DetonateTarget {
                        damage_base,
                        range_q32,
                        include_allies,
                        scale_with_modifiers,
                    }),
                    _ => None,
                })
            }
            Self::DetonateSelf {
                damage_basis,
                multiplier,
                radius,
                include_allies,
            } => {
                let mult = eval.f64(who, "multiplier", multiplier, BehaviorParamType::Rate)?;
                if let Some((_, q)) = mult
                    && q <= 0
                {
                    return Err(format!("{who}.multiplier: must quantize to > 0"));
                }
                let rad = eval.f64(who, "radius", radius, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rad
                    && q <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                let allies = eval.bool(who, "include_allies", include_allies)?;
                Ok(match (mult, rad, allies) {
                    (Some((_, multiplier_q32)), Some((_, radius_q32)), Some(include_allies)) => {
                        Some(CompiledBehaviorAction::DetonateSelf {
                            damage_basis: *damage_basis,
                            multiplier_q32,
                            radius_q32,
                            include_allies,
                        })
                    }
                    _ => None,
                })
            }
            Self::CollapseTeamIfLastAnchor { reason } => {
                Ok(Some(CompiledBehaviorAction::CollapseTeamIfLastAnchor {
                    reason: *reason,
                }))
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
                let rad = eval.f64(who, "radius", radius, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rad
                    && q <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                if life_time.is_some() == rounds.is_some() {
                    return Err(format!(
                        "{who}: spawn_terrain requires exactly one of life_time and rounds"
                    ));
                }
                let lt = match life_time {
                    Some(s) => {
                        let r = eval.f64(who, "life_time", s, BehaviorParamType::Seconds)?;
                        if let Some((_, q)) = r
                            && q <= 0
                        {
                            return Err(format!("{who}.life_time: must quantize to > 0"));
                        }
                        r.map(|(_, q)| Some(q))
                    }
                    None => Some(None),
                };
                let rds = match rounds {
                    Some(s) => {
                        let r = eval.i64(who, "rounds", s)?;
                        if let Some(v) = r {
                            let narrowed = u32::try_from(v)
                                .ok()
                                .filter(|&n| n > 0)
                                .ok_or_else(|| format!("{who}.rounds: must be in 1..=u32::MAX"))?;
                            Some(Some(narrowed))
                        } else {
                            None
                        }
                    }
                    None => Some(None),
                };
                let red = match remote_damage_reduction {
                    Some(s) => {
                        let r =
                            eval.f64(who, "remote_damage_reduction", s, BehaviorParamType::Rate)?;
                        if let Some((raw, _)) = r
                            && (!raw.is_finite() || raw > 0.0 || raw < -1.0)
                        {
                            return Err(format!(
                                "{who}.remote_damage_reduction: must be in [-1, 0]"
                            ));
                        }
                        r.map(|(_, q)| q)
                    }
                    None => Some(0),
                };
                let compiled_buff = buff
                    .as_deref()
                    .map(|b| CompiledBehaviorBuff::compile(&format!("{who}.buff"), b).map(Box::new))
                    .transpose()?;
                Ok(match (rad, lt, rds, red) {
                    (
                        Some((_, radius_q32)),
                        Some(life_time_q32),
                        Some(rounds),
                        Some(remote_damage_reduction_q32),
                    ) => Some(CompiledBehaviorAction::SpawnTerrain {
                        kind: *terrain,
                        radius_q32,
                        life_time_q32,
                        rounds,
                        remote_damage_reduction_q32,
                        buff: compiled_buff,
                    }),
                    _ => None,
                })
            }
            Self::ClearTerrain {
                radius,
                add_collision_radius,
                kinds,
            } => {
                let rad = eval.f64(who, "radius", radius, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rad
                    && q <= 0
                {
                    return Err(format!("{who}.radius: must quantize to > 0"));
                }
                let add_col = eval.bool(who, "add_collision_radius", add_collision_radius)?;
                if kinds.is_empty() {
                    return Err(format!("{who}.kinds: must not be empty"));
                }
                Ok(rad
                    .zip(add_col)
                    .map(|((_, radius_q32), add_collision_radius)| {
                        CompiledBehaviorAction::ClearTerrain {
                            radius_q32,
                            add_collision_radius,
                            kinds: kinds.clone(),
                        }
                    }))
            }
            Self::AuthorizeSlotStart {} => Ok(Some(CompiledBehaviorAction::AuthorizeSlotStart)),
            Self::TryPreempt { slot, mode } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::TryPreempt {
                    slot: slot.clone(),
                    mode: *mode,
                }))
            }
            Self::ReleasePreemption { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::ReleasePreemption {
                    slot: slot.clone(),
                }))
            }
            Self::ResetSlot { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::ResetSlot {
                    slot: slot.clone(),
                }))
            }
            Self::SetMotionDriver { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::SetMotionDriver {
                    slot: slot.clone(),
                }))
            }
            Self::EnterMotionIdle {} => Ok(Some(CompiledBehaviorAction::EnterMotionIdle)),
            Self::ApplySelfBuff { buff } => {
                let compiled = CompiledBehaviorBuff::compile(&format!("{who}.buff"), buff)?;
                Ok(Some(CompiledBehaviorAction::ApplySelfBuff {
                    buff: Box::new(compiled),
                }))
            }
            Self::MachineAction {
                machine,
                action,
                params,
            } => {
                if !is_valid_skill_slug(action) {
                    return Err(format!(
                        "{who}.action: invalid machine action slug {action:?}"
                    ));
                }
                let mut compiled_params = BTreeMap::new();
                let mut all_concrete = true;
                for (key, slot) in params {
                    if !is_valid_skill_slug(key) {
                        return Err(format!(
                            "{who}.params: invalid machine action parameter name {key:?}"
                        ));
                    }
                    match eval.machine_arg(who, key, slot)? {
                        Some(arg) => {
                            compiled_params.insert(key.clone(), arg);
                        }
                        None => all_concrete = false,
                    }
                }
                if !all_concrete {
                    return Ok(None);
                }
                let Some(t) = tables.as_deref_mut() else {
                    return Ok(None);
                };
                let slot = t.push_action(
                    who,
                    CompiledMachineActionCall {
                        machine: *machine,
                        action: action.clone(),
                        params: compiled_params,
                    },
                )?;
                Ok(Some(CompiledBehaviorAction::MachineAction { slot }))
            }
            Self::ScheduleTimer { delay, allow_dead } => {
                let del = eval.f64(who, "delay", delay, BehaviorParamType::Seconds)?;
                if let Some((_, q)) = del
                    && q < 0
                {
                    return Err(format!("{who}.delay: must be >= 0"));
                }
                let dead = eval.bool(who, "allow_dead", allow_dead)?;
                Ok(del.zip(dead).map(|((_, delay_q32), allow_dead)| {
                    CompiledBehaviorAction::ScheduleTimer {
                        delay_q32,
                        allow_dead,
                    }
                }))
            }
            Self::CancelTimers {} => Ok(Some(CompiledBehaviorAction::CancelTimers)),
            Self::LockSlot { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::LockSlot {
                    slot: slot.clone(),
                }))
            }
            Self::UnlockSlot { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::UnlockSlot {
                    slot: slot.clone(),
                }))
            }
            Self::SetBodyEnabled { enabled } => Ok(eval
                .bool(who, "enabled", enabled)?
                .map(|enabled| CompiledBehaviorAction::SetBodyEnabled { enabled })),
            Self::BeginSlotReload { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::BeginSlotReload {
                    slot: slot.clone(),
                }))
            }
            Self::FinishSlotReload { slot } => {
                if !is_valid_skill_slug(slot) {
                    return Err(format!("{who}.slot: invalid slot slug {slot:?}"));
                }
                Ok(Some(CompiledBehaviorAction::FinishSlotReload {
                    slot: slot.clone(),
                }))
            }
            Self::SetPhysicalDomain { domain } => {
                Ok(Some(CompiledBehaviorAction::SetPhysicalDomain {
                    domain: *domain,
                }))
            }
            Self::SetModifierDomain { domain } => {
                Ok(Some(CompiledBehaviorAction::SetModifierDomain {
                    domain: *domain,
                }))
            }
            Self::ClearCommand {} => Ok(Some(CompiledBehaviorAction::ClearCommand)),
        }
    }
}

impl BehaviorStatOverlaySpec {
    #[allow(clippy::too_many_lines)]
    fn eval(
        &self,
        who: &str,
        eval: SlotEval<'_>,
    ) -> Result<Option<CompiledBehaviorStatOverlay>, String> {
        let mut any = false;
        let mut has_unresolved = false;
        let mut has_non_zero = false;

        let mut eval_dec = |field: &str,
                            slot: &Option<ParamSlot<f64>>,
                            ty: BehaviorParamType|
         -> Result<Option<i64>, String> {
            let Some(s) = slot else {
                return Ok(None);
            };
            any = true;
            if let Some((_, q)) = eval.f64(who, field, s, ty)? {
                if q != 0 {
                    has_non_zero = true;
                }
                Ok(Some(q))
            } else {
                has_unresolved = true;
                Ok(None)
            }
        };

        let max_life_rate_q32 = eval_dec(
            "max_life_rate",
            &self.max_life_rate,
            BehaviorParamType::Rate,
        )?;
        let amplify_damage_rate_q32 = eval_dec(
            "amplify_damage_rate",
            &self.amplify_damage_rate,
            BehaviorParamType::Rate,
        )?;
        let move_speed_add_q32 = eval_dec(
            "move_speed_add",
            &self.move_speed_add,
            BehaviorParamType::Meters,
        )?;
        let move_speed_rate_q32 = eval_dec(
            "move_speed_rate",
            &self.move_speed_rate,
            BehaviorParamType::Rate,
        )?;
        let damage_rate_q32 = eval_dec("damage_rate", &self.damage_rate, BehaviorParamType::Rate)?;
        let attack_range_add_q32 = eval_dec(
            "attack_range_add",
            &self.attack_range_add,
            BehaviorParamType::Meters,
        )?;
        let attack_range_rate_q32 = eval_dec(
            "attack_range_rate",
            &self.attack_range_rate,
            BehaviorParamType::Rate,
        )?;
        let attack_interval_add_q32 = eval_dec(
            "attack_interval_add",
            &self.attack_interval_add,
            BehaviorParamType::Seconds,
        )?;
        let attack_interval_rate_q32 = eval_dec(
            "attack_interval_rate",
            &self.attack_interval_rate,
            BehaviorParamType::Rate,
        )?;
        let splash_range_add_q32 = eval_dec(
            "splash_range_add",
            &self.splash_range_add,
            BehaviorParamType::Meters,
        )?;
        let min_attack_range_add_q32 = eval_dec(
            "min_attack_range_add",
            &self.min_attack_range_add,
            BehaviorParamType::Meters,
        )?;
        let projectile_speed_add_q32 = eval_dec(
            "projectile_speed_add",
            &self.projectile_speed_add,
            BehaviorParamType::Meters,
        )?;
        let projectile_release_interval_add_q32 = eval_dec(
            "projectile_release_interval_add",
            &self.projectile_release_interval_add,
            BehaviorParamType::Seconds,
        )?;
        let projectile_scatter_radius_add_q32 = eval_dec(
            "projectile_scatter_radius_add",
            &self.projectile_scatter_radius_add,
            BehaviorParamType::Meters,
        )?;
        let projectile_life_rate_q32 = eval_dec(
            "projectile_life_rate",
            &self.projectile_life_rate,
            BehaviorParamType::Rate,
        )?;

        let armor_add = match &self.armor_add {
            Some(s) => {
                any = true;
                if let Some(v) = eval.i64(who, "armor_add", s)? {
                    if v < 0 {
                        return Err(format!("{who}.armor_add: must be >= 0"));
                    }
                    if v != 0 {
                        has_non_zero = true;
                    }
                    Some(v)
                } else {
                    has_unresolved = true;
                    None
                }
            }
            None => None,
        };

        let projectile_count_add = match &self.projectile_count_add {
            Some(s) => {
                any = true;
                if let Some(v) = eval.i64(who, "projectile_count_add", s)? {
                    if i32::try_from(v).is_err() {
                        return Err(format!("{who}.projectile_count_add: out of i32 range"));
                    }
                    if v != 0 {
                        has_non_zero = true;
                    }
                    Some(v)
                } else {
                    has_unresolved = true;
                    None
                }
            }
            None => None,
        };

        if !any || (!has_unresolved && !has_non_zero) {
            return Err(format!(
                "{who}: stat_modifiers overlay must specify at least one non-zero modifier"
            ));
        }

        if has_unresolved {
            return Ok(None);
        }

        Ok(Some(CompiledBehaviorStatOverlay {
            max_life_rate_q32,
            armor_add,
            amplify_damage_rate_q32,
            move_speed_add_q32,
            move_speed_rate_q32,
            damage_rate_q32,
            attack_range_add_q32,
            attack_range_rate_q32,
            attack_interval_add_q32,
            attack_interval_rate_q32,
            splash_range_add_q32,
            min_attack_range_add_q32,
            projectile_speed_add_q32,
            projectile_count_add,
            projectile_release_interval_add_q32,
            projectile_scatter_radius_add_q32,
            projectile_life_rate_q32,
        }))
    }
}

impl BehaviorOverlaySpec {
    fn eval(
        &self,
        who: &str,
        eval: SlotEval<'_>,
    ) -> Result<Option<CompiledBehaviorOverlay>, String> {
        match self {
            Self::RvoTeamRadius { radius } => {
                let rad = eval.f64(who, "radius", radius, BehaviorParamType::Meters)?;
                if let Some((_, q)) = rad
                    && q <= 0
                {
                    return Err(format!("{who}: rvo_team_radius.radius must be > 0"));
                }
                Ok(
                    rad.map(|(_, radius_q32)| CompiledBehaviorOverlay::RvoTeamRadius {
                        radius_q32,
                    }),
                )
            }
            Self::StatModifiers(stats) => Ok(stats
                .eval(who, eval)?
                .map(|c| CompiledBehaviorOverlay::StatModifiers(Box::new(c)))),
            Self::Visibility { visibility } => Ok(Some(CompiledBehaviorOverlay::Visibility {
                visibility: *visibility,
            })),
            Self::ScaledStatModifiers {
                damage_rate_per_counter,
            } => {
                let rate = eval.f64(
                    who,
                    "damage_rate_per_counter",
                    damage_rate_per_counter,
                    BehaviorParamType::Rate,
                )?;
                if let Some((_, q)) = rate
                    && q == 0
                {
                    return Err(format!(
                        "{who}: scaled_stat_modifiers.damage_rate_per_counter must be non-zero"
                    ));
                }
                Ok(rate.map(|(_, damage_rate_per_counter_q32)| {
                    CompiledBehaviorOverlay::ScaledStatModifiers {
                        damage_rate_per_counter_q32,
                    }
                }))
            }
            Self::TeamAnchor {} => Ok(Some(CompiledBehaviorOverlay::TeamAnchor)),
            Self::MotionStop {} => Ok(Some(CompiledBehaviorOverlay::MotionStop)),
            Self::ExportSiegeElapsed {} => Ok(Some(CompiledBehaviorOverlay::ExportSiegeElapsed)),
        }
    }
}

/// Validates and (when `eval` is `Args` or `Inline`) compiles a behavior machine
/// body in a single shared pass so template validation, template compilation,
/// and inline compilation enforce identical invariants.
#[allow(clippy::too_many_lines)]
fn eval_machine_body(
    who: &str,
    initial: &str,
    emp_policy: BehaviorEmpPolicy,
    start_phase: BehaviorStartPhase,
    states_map: &BTreeMap<String, BehaviorStateSpec>,
    transition_specs: &[BehaviorTransitionSpec],
    eval: SlotEval<'_>,
) -> Result<Option<CompiledBehavior>, String> {
    if states_map.is_empty() {
        return Err(format!("{who}: behavior states must not be empty"));
    }
    let build_ir = !matches!(eval, SlotEval::Template(_));
    let mut tables = MachineTables::default();
    let mut state_indices: BTreeMap<&str, usize> = BTreeMap::new();
    let mut compiled_states = Vec::with_capacity(if build_ir { states_map.len() } else { 0 });

    for (state_slug, state) in states_map {
        if !is_valid_skill_slug(state_slug) {
            return Err(format!("{who}: invalid behavior state slug {state_slug:?}"));
        }
        let idx = state_indices.len();
        state_indices.insert(state_slug.as_str(), idx);

        let (
            mut rvo_count,
            mut vis_count,
            mut anchor_count,
            mut stop_count,
            mut siege_elapsed_count,
        ) = (0usize, 0usize, 0usize, 0usize, 0usize);
        let mut overlays = Vec::with_capacity(if build_ir { state.overlays.len() } else { 0 });
        for (ov_idx, ov) in state.overlays.iter().enumerate() {
            match ov {
                BehaviorOverlaySpec::RvoTeamRadius { .. } => {
                    rvo_count += 1;
                    if rvo_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple rvo_team_radius overlays"
                        ));
                    }
                }
                BehaviorOverlaySpec::Visibility { .. } => {
                    vis_count += 1;
                    if vis_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple visibility overlays"
                        ));
                    }
                }
                BehaviorOverlaySpec::TeamAnchor {} => {
                    anchor_count += 1;
                    if anchor_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple team_anchor overlays"
                        ));
                    }
                }
                BehaviorOverlaySpec::MotionStop {} => {
                    stop_count += 1;
                    if stop_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple motion_stop overlays"
                        ));
                    }
                }
                BehaviorOverlaySpec::ExportSiegeElapsed {} => {
                    siege_elapsed_count += 1;
                    if siege_elapsed_count > 1 {
                        return Err(format!(
                            "{who} state {state_slug:?}: cannot declare multiple export_siege_elapsed overlays"
                        ));
                    }
                }
                _ => {}
            }
            let compiled = ov.eval(
                &format!("{who} state {state_slug:?} overlay[{ov_idx}]"),
                eval,
            )?;
            if build_ir {
                overlays.push(compiled.expect("concrete overlay compiled"));
            }
        }

        let mut on_enter = Vec::with_capacity(if build_ir { state.on_enter.len() } else { 0 });
        for (act_idx, act) in state.on_enter.iter().enumerate() {
            let act_who = format!("{who} state {state_slug:?} on_enter[{act_idx}]");
            validate_action_hook_placement(&act_who, None, act)?;
            let mut tables_ref = build_ir.then_some(&mut tables);
            let compiled = act.eval(&act_who, eval, &mut tables_ref)?;
            if build_ir {
                on_enter.push(compiled.expect("concrete on_enter action compiled"));
            }
        }

        if build_ir {
            compiled_states.push(CompiledBehaviorState {
                name: state_slug.clone(),
                overlays,
                on_enter,
            });
        }
    }

    let Some(&initial_state) = state_indices.get(initial) else {
        return Err(format!(
            "{who}: initial state {initial:?} is not declared in states"
        ));
    };

    let state_names: BTreeSet<&str> = state_indices.keys().copied().collect();
    let mut compiled_transitions =
        Vec::with_capacity(if build_ir { transition_specs.len() } else { 0 });

    for (idx, tr) in transition_specs.iter().enumerate() {
        let tr_who = format!("{who} transition[{idx}]");
        validate_transition_from_names(&tr_who, &tr.from, &state_names)?;
        if let BehaviorTrigger::MachineEvent(ev) = &tr.on
            && !is_valid_skill_slug(&ev.event)
        {
            return Err(format!(
                "{tr_who}: machine event trigger has invalid event slug {:?}",
                ev.event
            ));
        }
        let Some(&to) = state_indices.get(tr.to.as_str()) else {
            return Err(format!("{tr_who}: unknown target state {:?}", tr.to));
        };
        let compiled_guard = match &tr.guard {
            Some(g) => {
                validate_guard_hook_placement(&tr_who, &tr.on, g)?;
                let mut tables_ref = build_ir.then_some(&mut tables);
                g.eval(&tr_who, eval, &mut tables_ref, 0)?
            }
            None => Some(CompiledGuard::Always),
        };
        let transition_dead = build_ir && compiled_guard.as_ref().is_some_and(is_const_false);
        let record_tables = build_ir && !transition_dead;
        let mut compiled_actions =
            Vec::with_capacity(if record_tables { tr.actions.len() } else { 0 });
        for (act_idx, act) in tr.actions.iter().enumerate() {
            let act_who = format!("{tr_who} action[{act_idx}]");
            validate_action_hook_placement(&act_who, Some(&tr.on), act)?;
            let mut tables_ref = record_tables.then_some(&mut tables);
            let compiled = act.eval(&act_who, eval, &mut tables_ref)?;
            if record_tables {
                compiled_actions.push(compiled.expect("concrete transition action compiled"));
            }
        }
        if record_tables {
            let on = match &tr.on {
                BehaviorTrigger::Hook(h) => CompiledTrigger::Hook(*h),
                BehaviorTrigger::MachineEvent(ev) => CompiledTrigger::MachineEvent {
                    slot: tables.intern_event(&tr_who, ev)?,
                },
            };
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
            compiled_transitions.push(CompiledBehaviorTransition {
                from,
                on,
                guard: compiled_guard.expect("concrete guard compiled"),
                actions: compiled_actions,
                to,
            });
        }
    }

    if build_ir {
        compact_machine_states(&mut compiled_transitions, &mut tables.states);
    }

    Ok(build_ir.then_some(CompiledBehavior {
        emp_policy,
        start_phase,
        initial_state,
        states: compiled_states,
        transitions: compiled_transitions,
        machine_events: tables.events,
        machine_states: tables.states,
        machine_actions: tables.actions,
    }))
}

fn visit_machine_buffs<'a>(
    states: &'a BTreeMap<String, BehaviorStateSpec>,
    transitions: &'a [BehaviorTransitionSpec],
    mut visit: impl FnMut(&'a BuffSpec),
) {
    let mut visit_action = |act: &'a BehaviorActionSpec| match act {
        BehaviorActionSpec::SpawnTerrain { buff: Some(b), .. }
        | BehaviorActionSpec::ApplySelfBuff { buff: b } => visit(b),
        _ => {}
    };
    for state in states.values() {
        for act in &state.on_enter {
            visit_action(act);
        }
    }
    for tr in transitions {
        for act in &tr.actions {
            visit_action(act);
        }
    }
}

impl BehaviorTemplateSpec {
    /// Validates template parameter declarations, state graph, typed slot references,
    /// hook placements, and literal bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, slug: &str) -> Result<(), String> {
        let who = format!("behavior template {slug:?}");
        if !is_valid_skill_slug(slug) {
            return Err(format!("invalid behavior template slug {slug:?}"));
        }
        if self.kind != super::schema::BehaviorTemplateKind::Skill {
            return Err(format!(
                "{who}: skill behavior template must declare kind \"skill\""
            ));
        }
        for param_name in self.params.keys() {
            if !is_valid_skill_slug(param_name) {
                return Err(format!("{who}: invalid parameter name {param_name:?}"));
            }
        }
        let _ = eval_machine_body(
            &who,
            &self.initial,
            self.emp_policy,
            self.start_phase,
            &self.states,
            &self.transitions,
            SlotEval::Template(&self.params),
        )?;
        Ok(())
    }

    /// Instantiates and compiles this template directly into [`CompiledBehavior`] IR
    /// in one pass with strict call-site argument checking.
    ///
    /// # Errors
    ///
    /// Returns an error if any declared parameter is missing, any undeclared
    /// parameter is provided, any argument violates its declared dimension, or
    /// the resulting machine violates any invariant.
    pub fn compile_with_args(
        &self,
        who: &str,
        args: &BTreeMap<String, BehaviorParamValue>,
    ) -> Result<CompiledBehavior, String> {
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
        eval_machine_body(
            who,
            &self.initial,
            self.emp_policy,
            self.start_phase,
            &self.states,
            &self.transitions,
            SlotEval::Args {
                declared: &self.params,
                args,
            },
        )?
        .ok_or_else(|| format!("{who}: internal error compiling template"))
    }

    /// Visits every [`BuffSpec`] declared inside this template's actions.
    pub fn visit_buffs<'a>(&'a self, visit: impl FnMut(&'a BuffSpec)) {
        visit_machine_buffs(&self.states, &self.transitions, visit);
    }
}

impl BehaviorMachineSpec {
    /// Validates and compiles an inline behavior machine into [`CompiledBehavior`].
    ///
    /// # Errors
    ///
    /// Returns an error on parameter references, invalid state slugs/references,
    /// empty states, bad guard/overlay/action bounds, invalid hook placements,
    /// or duplicate exclusive overlays in one state.
    pub fn compile(&self, who: &str) -> Result<CompiledBehavior, String> {
        eval_machine_body(
            who,
            &self.initial,
            self.emp_policy,
            self.start_phase,
            &self.states,
            &self.transitions,
            SlotEval::Inline,
        )?
        .ok_or_else(|| format!("{who}: internal error compiling inline behavior"))
    }
}

impl BehaviorEffect {
    /// Visits every [`BuffSpec`] declared inside an inline behavior machine.
    pub fn visit_inline_buffs<'a>(&'a self, visit: impl FnMut(&'a BuffSpec)) {
        if let Self::Inline(machine) = self {
            visit_machine_buffs(&machine.states, &machine.transitions, visit);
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
        templates: &BTreeMap<String, BehaviorTemplate>,
    ) -> Result<CompiledBehavior, String> {
        match self {
            Self::Template(inv) => {
                if !is_valid_skill_slug(&inv.template) {
                    return Err(format!(
                        "{who}: invalid behavior template slug {:?}",
                        inv.template
                    ));
                }
                match templates.get(&inv.template) {
                    Some(BehaviorTemplate::Skill(tpl)) => tpl.compile_with_args(who, &inv.params),
                    Some(BehaviorTemplate::Movement(_)) => Err(format!(
                        "{who}: behavior template {:?} has kind \"movement\" and cannot be used in Effect::Behavior (expected kind \"skill\")",
                        inv.template
                    )),
                    None => Err(format!(
                        "{who}: references unknown behavior template {:?}",
                        inv.template
                    )),
                }
            }
            Self::Inline(machine) => machine.compile(who),
        }
    }
}
