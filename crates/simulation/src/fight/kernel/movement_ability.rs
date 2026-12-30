//! Table-driven runtime executor for compiled declarative movement state
//! machines ([`MovementAbilityDef`]).
//!
//! Units with a compiled [`MovementAbilityDef`] execute declarative state
//! transitions (`Resting` / `Transitioning` / `Active`) with reversible state
//! overlays (`lock_agent`, `suspend_skills`, `rvo_channel`, `visibility`,
//! `suppress_main_attack`), timed transition durations and milestones, and
//! host-bound event/state/action exports. Ordinary units without a movement
//! machine remain on a zero-allocation `Option::None` fast path.

use mechcore_modpack::{MovementStatePhase, MovementTransitionMode, MovementTrigger};

use super::skill::Flow;
use super::*;
use crate::rules::{
    ArrivalPolicy, FightEndDrainPolicy, KernelMovementOp, MovementAbilityDef, MovementActionId,
    MovementEventId, MovementStateId, WaypointTargetLoss,
};

/// Active transition execution state while `MotionState::Transitioning` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTransition {
    /// Zero-duration 1-tick pass-through transition (e.g. `Idle -> Attacking`)
    /// that keeps skills active and agent unlocked, committing on the next motion tick.
    PassThrough,
    /// Timed transition holding per-instance effective duration and optional milestone.
    Timed {
        elapsed_q32: i64,
        duration_q32: i64,
        milestone_q32: Option<i64>,
    },
}

/// Compact per-unit mutable runtime state for a declarative movement machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct MovementAbilityState {
    /// Current state index in `MovementAbilityDef::states`.
    state: u8,
    /// Active timer or pass-through payload while `MotionState::Transitioning`.
    transition: Option<ActiveTransition>,
    /// Retained lock flag applied when a `fight_exit` transition runs `keep_agent_locked`.
    fight_exit_locked: bool,
}

impl MovementAbilityState {
    /// Creates initial resting runtime state when a unit carries a movement machine.
    pub(in crate::fight) fn of_unit(rules: &UnitConfig) -> Option<Self> {
        let def = rules.movement_ability.as_deref()?;
        Some(Self {
            state: def.initial_state,
            transition: None,
            fight_exit_locked: false,
        })
    }

    /// Scales the active timed transition's duration and milestone by
    /// `1 + clamp(rate_q32, -1, 0)` without mutating the immutable definition.
    /// Returns `true` when scaling brings `milestone_q32` to or below
    /// `elapsed_q32` so the caller must fire `TimerMilestone` immediately.
    fn scale_active_timer(&mut self, rate_q32: i64) -> bool {
        let Some(ActiveTransition::Timed {
            elapsed_q32,
            duration_q32,
            milestone_q32,
        }) = &mut self.transition
        else {
            return false;
        };
        let remaining = Q32_ONE.saturating_add(rate_q32.clamp(-Q32_ONE, 0));
        *duration_q32 = q32_mul(*duration_q32, remaining);
        if let Some(milestone) = *milestone_q32 {
            let scaled = q32_mul(milestone, remaining);
            if fpoint_greater_or_equal(*elapsed_q32, scaled) {
                *milestone_q32 = None;
                return true;
            }
            *milestone_q32 = Some(scaled);
        }
        false
    }
}

/// Computes the exact logic-tick count required for `update_transition` to
/// finish a timed movement transition of `duration_q32` under
/// `fpoint_greater_or_equal(elapsed_q32, duration_q32)`.
fn locomotion_duration_ticks(duration_q32: i64) -> u32 {
    if duration_q32 <= 43 {
        return 1;
    }
    let threshold = duration_q32.saturating_sub(43);
    let mut ticks = (threshold - 1) / NATIVE_LOGIC_DELTA_Q32 + 1;
    while ticks > 1
        && !fpoint_less_than(
            (ticks - 1).saturating_mul(NATIVE_LOGIC_DELTA_Q32),
            duration_q32,
        )
    {
        ticks -= 1;
    }
    while fpoint_less_than(ticks.saturating_mul(NATIVE_LOGIC_DELTA_Q32), duration_q32) {
        ticks = ticks.saturating_add(1);
    }
    u32::try_from(ticks.max(1)).unwrap_or(u32::MAX)
}

/// Maps a requested motion change `(from, to)` from the current movement state
/// onto the matching declarative movement transition edge, if any.
fn plan_transition(
    def: &MovementAbilityDef,
    state_idx: u8,
    from: MotionState,
    to: MotionState,
) -> Option<&crate::rules::CompiledSimMovementTransition> {
    let phase = def.states[usize::from(state_idx)].phase;
    match to {
        MotionState::Moving if phase == MovementStatePhase::Resting => {
            def.transition(state_idx, MovementTrigger::EnterMoving)
        }
        MotionState::Attacking | MotionState::Idle
            if from == MotionState::Moving && phase == MovementStatePhase::Active =>
        {
            def.transition(state_idx, MovementTrigger::LeaveMoving)
        }
        MotionState::Attacking
            if from == MotionState::Idle && phase == MovementStatePhase::Resting =>
        {
            def.transition(state_idx, MovementTrigger::IdleToAttack)
        }
        MotionState::Moving
        | MotionState::Attacking
        | MotionState::Idle
        | MotionState::Stopped
        | MotionState::Transitioning => None,
    }
}

/// RVO layer and lock overrides supplied by a movement state or `Stopped` motion.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct AgentOverride {
    pub(in crate::fight) main_layer: Option<i32>,
    pub(in crate::fight) locked: Option<(i32, i64)>,
}

impl Actor {
    fn current_movement_state(&self) -> Option<&crate::rules::CompiledSimMovementState> {
        let def = self.rules.movement_ability.as_deref()?;
        let st = self.movement_ability?;
        def.states.get(usize::from(st.state))
    }

    /// Edge-to-edge touch range in Q32.32 metres while walking toward an idle
    /// skill's lock (2x collision radius by default, policy-configured in `Idle`).
    pub(in crate::fight) fn touch_range_q32(&self, state: MotionState) -> i64 {
        let radii = match (self.rules.movement_ability.as_deref(), state) {
            (Some(def), MotionState::Idle) => def.combat.idle_touch_radius_multiplier,
            _ => 2,
        };
        space_to_q32(self.rules.collision_radius()).saturating_mul(radii)
    }

    /// Active RVO layer and lock overrides from the movement state or `Stopped` motion.
    pub(in crate::fight) fn agent_override(&self) -> AgentOverride {
        let stopped = (self.motion.state == MotionState::Stopped).then(|| {
            (
                super::motion::rvo_profile(&self.rules).collider_priority,
                Q32_ONE,
            )
        });
        let (Some(def), Some(state)) = (
            self.rules.movement_ability.as_deref(),
            self.movement_ability,
        ) else {
            return AgentOverride {
                main_layer: None,
                locked: stopped,
            };
        };
        let overlays = def.states[usize::from(state.state)].overlays;
        let ability_lock = (overlays.lock_agent || state.fight_exit_locked)
            .then_some((def.lock_spec.collider_priority, def.lock_spec.priority_q32));
        AgentOverride {
            main_layer: overlays.rvo_layer,
            locked: ability_lock.or(stopped),
        }
    }

    /// Whether this unit is currently executing a timed movement transition.
    pub(in crate::fight) fn has_active_timed_movement_transition(&self) -> bool {
        self.motion.state == MotionState::Transitioning
            && self.movement_ability.is_some_and(|state| {
                matches!(state.transition, Some(ActiveTransition::Timed { .. }))
            })
    }

    /// Whether the unit's RVO agent is currently locked in place.
    pub(in crate::fight) fn agent_locked(&self) -> bool {
        self.motion.state == MotionState::Stopped
            || self.movement_ability.is_some_and(|state| {
                state.fight_exit_locked
                    || self
                        .rules
                        .movement_ability
                        .as_deref()
                        .is_some_and(|def| def.states[usize::from(state.state)].overlays.lock_agent)
            })
    }

    /// Whether this unit's movement capability grants reach against non-stealth
    /// hidden targets (`Visibility::Hide` / `Visibility::Disappear`).
    pub(in crate::fight) fn movement_reaches_hidden_non_stealth(&self) -> bool {
        self.rules
            .movement_ability
            .as_deref()
            .is_some_and(MovementAbilityDef::reaches_hidden_non_stealth)
    }

    /// Whether this unit performs an immediate lock re-search when clearing
    /// targets into idle under an active waypoint command.
    pub(in crate::fight) fn movement_researches_on_waypoint_target_loss(&self) -> bool {
        self.rules.movement_ability.as_deref().is_some_and(|def| {
            matches!(
                def.combat.waypoint_target_loss,
                WaypointTargetLoss::ImmediateResearch
            )
        })
    }

    /// Whether a moving unit under a waypoint command with no attack target
    /// still checks its main lock against the movement ability's exit range.
    pub(in crate::fight) fn movement_checks_waypoint_exit_reach(&self) -> bool {
        self.rules.movement_ability.as_deref().is_some_and(|def| {
            matches!(
                def.arrival,
                ArrivalPolicy::ExitRange {
                    check_lock_under_waypoint: true,
                    ..
                }
            )
        })
    }

    /// Checks active-phase custom arrival/exit reach when moving in an `Active`
    /// state. Returns `None` to fall back to standard weapon reach.
    pub(in crate::fight) fn movement_active_exit_reached(
        &self,
        edge_distance_q32: i64,
        min_range: i64,
    ) -> Option<bool> {
        let def = self.rules.movement_ability.as_deref()?;
        if !self.movement_ability_is_active() {
            return None;
        }
        match def.arrival {
            ArrivalPolicy::Default => None,
            ArrivalPolicy::ExitRange { range_space, .. } => {
                // If runtime modifiers pushed effective `min_range` to or above
                // `exit_range`, `[min_range, exit_range]` is empty; fall back
                // to the weapon's geometric reach band checked by
                // `exit_weapon_range_reached`.
                if min_range > 0 && range_space <= min_range {
                    return Some(true);
                }
                Some(!fpoint_greater_than(
                    edge_distance_q32,
                    space_to_q32(range_space),
                ))
            }
        }
    }

    /// Whether the current movement state suppresses starting an idle main skill.
    pub(in crate::fight) fn movement_suppresses_main_attack_start(&self) -> bool {
        self.current_movement_state()
            .is_some_and(|st| st.overlays.suppress_main_attack)
    }

    /// Whether this unit defers post-decision fight-end drain teardown
    /// (holding main skill, clock, and lock until final fight exit).
    pub(in crate::fight) fn movement_defers_fight_end_drain(&self) -> bool {
        let Some(def) = self.rules.movement_ability.as_deref() else {
            return false;
        };
        matches!(
            def.combat.fight_end_drain,
            FightEndDrainPolicy::DeferWhileLayerHeld
        ) && self
            .current_movement_state()
            .is_some_and(|st| st.overlays.rvo_layer.is_some())
    }

    /// Evaluates a host-bound read-only movement provider state handle via O(1)
    /// bitmask lookup on the current state.
    pub(in crate::fight) fn eval_movement_state(&self, state_id: MovementStateId) -> bool {
        if usize::from(state_id.0) >= mechcore_modpack::MAX_MOVEMENT_EXPORTED_STATES {
            return false;
        }
        self.current_movement_state()
            .is_some_and(|st| (st.exported_states_mask & (1_u64 << state_id.0)) != 0)
    }

    /// Visibility currently contributed by the current movement state overlay, if any.
    pub(in crate::fight) fn movement_active_visibility(&self) -> Option<Visibility> {
        self.current_movement_state()?.overlays.visibility
    }

    /// Whether this unit is currently in an `Active` movement state.
    pub(in crate::fight) fn movement_ability_is_active(&self) -> bool {
        self.current_movement_state()
            .is_some_and(|st| st.phase == MovementStatePhase::Active)
    }

    /// Applies an overlay transition from `old_state` to `new_state`, updating
    /// `skills_active` and returning whether the movement visibility contribution changed.
    fn apply_movement_state_transition(&mut self, next_state: u8) -> bool {
        let Some(def) = self.rules.movement_ability.clone() else {
            return false;
        };
        let Some(state) = self.movement_ability.as_mut() else {
            return false;
        };
        let old_overlays = def.states[usize::from(state.state)].overlays;
        let new_overlays = def.states[usize::from(next_state)].overlays;
        state.state = next_state;
        if !old_overlays.suspend_skills && new_overlays.suspend_skills {
            self.skills_active = false;
            self.skills.suspend_for_movement_transition();
        } else if old_overlays.suspend_skills && !new_overlays.suspend_skills {
            self.skills_active = true;
        }
        old_overlays.visibility != new_overlays.visibility
    }

    /// Clears any remaining movement state, lock, layer hold, and locomotion
    /// visibility on death so a subsequent `Rebirth` starts from `initial_state`.
    pub(in crate::fight) fn reset_movement_ability_on_death(&mut self) {
        let Some(def) = self.rules.movement_ability.clone() else {
            return;
        };
        let Some(state) = self.movement_ability.as_mut() else {
            return;
        };
        let old_vis = def.states[usize::from(state.state)].overlays.visibility;
        state.state = def.initial_state;
        state.transition = None;
        state.fight_exit_locked = false;
        self.motion.transition_to = None;
        self.skills_active = true;
        if old_vis.is_some_and(|vis| self.visibility == vis) {
            self.visibility = Visibility::Normal;
        }
    }

    /// Completes an active `Transitioning` state without dispatching events
    /// (used during final fight-end cleanup). Returns whether visibility changed.
    pub(in crate::fight) fn finish_movement_transition_state(
        &mut self,
    ) -> (Vec<MovementEventId>, bool) {
        let alive = self.alive();
        let Some(def) = self.rules.movement_ability.clone() else {
            return (Vec::new(), false);
        };
        let Some(cur_state) = self.movement_ability.map(|s| s.state) else {
            return (Vec::new(), false);
        };
        if let Some(st) = self.movement_ability.as_mut() {
            st.transition = None;
        }
        if def.states[usize::from(cur_state)].phase != MovementStatePhase::Transitioning {
            return (Vec::new(), false);
        }
        let trigger = if alive {
            MovementTrigger::TimerComplete
        } else {
            MovementTrigger::Death
        };
        let (next_state, mut emitted) = match def.transition(cur_state, trigger) {
            Some(tr) => (tr.to, tr.emit_events.clone()),
            None => (def.initial_state, Vec::new()),
        };
        if alive {
            emitted.extend_from_slice(&def.states[usize::from(next_state)].on_enter_events);
        }
        let vis_changed = self.apply_movement_state_transition(next_state);
        (emitted, alive && vis_changed)
    }

    /// Final fight-exit cleanup for the movement machine: executes any declared
    /// `fight_exit` transition (e.g. `keep_agent_locked`) and returns to `initial_state`.
    /// Returns `true` if an active timed transition was interrupted.
    pub(in crate::fight) fn clear_movement_ability_on_fight_exit(&mut self) -> bool {
        let Some(def) = self.rules.movement_ability.clone() else {
            return false;
        };
        let Some(cur_state) = self.movement_ability.map(|s| s.state) else {
            return false;
        };
        let was_timed = self.has_active_timed_movement_transition();
        let old_vis = def.states[usize::from(cur_state)].overlays.visibility;
        let keep_locked = def
            .transition(cur_state, MovementTrigger::FightExit)
            .is_some_and(|tr| tr.keep_agent_locked);
        let next_state = def
            .transition(cur_state, MovementTrigger::FightExit)
            .map_or(def.initial_state, |tr| tr.to);
        let _ = self.apply_movement_state_transition(next_state);
        if let Some(state) = self.movement_ability.as_mut() {
            if keep_locked {
                state.fight_exit_locked = true;
            }
            state.transition = None;
        }
        if old_vis.is_some() {
            self.visibility = Visibility::Normal;
        }
        was_timed
    }
}

const fn visibility_rank(vis: Visibility) -> u8 {
    match vis {
        Visibility::Normal => 0,
        Visibility::Disappear => 1,
        Visibility::Stealth => 2,
        Visibility::Hide => 3,
    }
}

impl Simulation {
    /// Recomputes `Actor.visibility` from its two independent visibility owners
    /// (`MovementAbilityState` and `BehaviorSystem::active_visibility`) using
    /// precedence `Hide > Stealth > Disappear > Normal`.
    pub(in crate::fight) fn sync_actor_visibility(&mut self, actor_id: u64) {
        let beh_vis = self.behaviors.active_visibility_of(actor_id);
        let Some(actor) = self.actors.get_mut(&actor_id) else {
            return;
        };
        let move_vis = actor.movement_active_visibility();
        actor.visibility = match (move_vis, beh_vis) {
            (Some(a), Some(b)) => {
                if visibility_rank(a) >= visibility_rank(b) {
                    a
                } else {
                    b
                }
            }
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => Visibility::Normal,
        };
    }

    /// Executes a host-bound, timing-guarded movement provider scaling action,
    /// immediately applying any `TimerMilestone` state/overlay transition if
    /// scaling reduces the milestone to or below the elapsed transition time.
    pub(in crate::fight) fn apply_movement_scale_action(
        &mut self,
        actor_id: u64,
        action_id: MovementActionId,
        current_event_id: MovementEventId,
        rate_q32: i64,
    ) {
        let (milestone_due, updated_duration_q32) = {
            let Some(actor) = self.actors.get_mut(&actor_id) else {
                return;
            };
            let Some(def) = actor.rules.movement_ability.as_deref() else {
                return;
            };
            let Some(exported) = def.exports.action(action_id) else {
                return;
            };
            if exported.allowed_on_event != current_event_id
                || exported.op != KernelMovementOp::ScaleActiveTimer
            {
                return;
            }
            let Some(state) = actor.movement_ability.as_mut() else {
                return;
            };
            if def.states[usize::from(state.state)].phase != MovementStatePhase::Transitioning {
                return;
            }
            let milestone_due = state.scale_active_timer(rate_q32);
            let new_dur = match state.transition {
                Some(ActiveTransition::Timed { duration_q32, .. }) => Some(duration_q32),
                _ => None,
            };
            (milestone_due, new_dur)
        };
        if let Some(duration_q32) = updated_duration_q32
            && let Some(ann) = self.tick_annotations.as_mut()
        {
            ann.locomotion.push(
                mechcore_frame::annotations::LocomotionAnnotation::DurationUpdated {
                    unit_id: actor_id,
                    duration_ticks: locomotion_duration_ticks(duration_q32),
                },
            );
        }
        if milestone_due {
            self.apply_movement_milestone_state(actor_id);
        }
    }

    /// Safely clears any active movement transition or non-initial state before
    /// an external motion override (`MotionStop`, `EnterMotionIdle`, or fight-end /
    /// EMP drain) directly overwrites `actor.motion.state`.
    pub(in crate::fight) fn cancel_movement_ability_for_motion_override(&mut self, actor_id: u64) {
        let (visibility_changed, interrupted_timed) = {
            let Some(actor) = self.actors.get_mut(&actor_id) else {
                return;
            };
            // Always record the explicit behavior motion override and clear any
            // queued completion destination (e.g. if a motion override runs
            // during skills or inside a finish callback after `state` already
            // returned to `initial_state`).
            actor.motion.behavior_motion_override = true;
            actor.motion.transition_to = None;
            let Some(def) = actor.rules.movement_ability.clone() else {
                return;
            };
            let Some(cur) = actor.movement_ability else {
                return;
            };
            if cur.state == def.initial_state && cur.transition.is_none() && !cur.fight_exit_locked
            {
                return;
            }
            let was_timed = matches!(cur.transition, Some(ActiveTransition::Timed { .. }));
            let vis_changed = actor.apply_movement_state_transition(def.initial_state);
            if let Some(st) = actor.movement_ability.as_mut() {
                st.transition = None;
                st.fight_exit_locked = false;
            }
            (vis_changed, was_timed)
        };
        if interrupted_timed && let Some(ann) = self.tick_annotations.as_mut() {
            ann.locomotion
                .push(mechcore_frame::annotations::LocomotionAnnotation::Ended {
                    unit_id: actor_id,
                    reason: mechcore_frame::annotations::LocomotionEndReason::Interrupted,
                });
        }
        if visibility_changed {
            self.sync_actor_visibility(actor_id);
        }
    }

    /// Returns whether switching motion from `from` to `to` invokes a movement
    /// state machine transition.
    pub(in crate::fight) fn transits(
        &self,
        actor_id: u64,
        from: MotionState,
        to: MotionState,
    ) -> bool {
        let actor = &self.actors[&actor_id];
        let (Some(def), Some(state)) = (
            actor.rules.movement_ability.as_deref(),
            actor.movement_ability,
        ) else {
            return false;
        };
        plan_transition(def, state.state, from, to).is_some()
    }
}

struct StartedTransitionPlan {
    is_immediate: bool,
    vis_changed: bool,
    milestone_due: bool,
    tr_emitted: Vec<MovementEventId>,
    enter_emitted: Vec<MovementEventId>,
    started_timed: Option<(mechcore_frame::annotations::LocomotionKind, i64)>,
}

impl Actor {
    fn start_movement_transition(
        &mut self,
        from: MotionState,
        to: MotionState,
    ) -> Option<StartedTransitionPlan> {
        let def = self
            .rules
            .movement_ability
            .clone()
            .expect("only a unit with a movement ability transits");
        let cur_state = self
            .movement_ability
            .expect("movement ability state matches rules")
            .state;
        let cur_phase = def.states[usize::from(cur_state)].phase;
        let tr = plan_transition(&def, cur_state, from, to)?;
        let dest_idx = tr.to;
        let dest_state = &def.states[usize::from(dest_idx)];
        let tr_emitted = tr.emit_events.clone();

        if tr.mode == MovementTransitionMode::PassThrough {
            self.motion.attack_hold_fire = false;
            self.motion.state = MotionState::Transitioning;
            self.motion.transition_to = Some(to);
            if let Some(st) = self.movement_ability.as_mut() {
                st.transition = Some(ActiveTransition::PassThrough);
            }
            return Some(StartedTransitionPlan {
                is_immediate: false,
                vis_changed: false,
                milestone_due: false,
                tr_emitted: Vec::new(),
                enter_emitted: Vec::new(),
                started_timed: None,
            });
        }
        if dest_state.phase == MovementStatePhase::Transitioning {
            self.motion.attack_hold_fire = false;
            self.motion.state = MotionState::Transitioning;
            self.motion.transition_to = Some(to);
            let vis_changed = self.apply_movement_state_transition(dest_idx);
            let timer = dest_state
                .timer
                .expect("validated transitioning entry declares start_timer");
            let mut milestone_q32 = timer.milestone_q32;
            let milestone_due = if milestone_q32.is_some_and(|m| fpoint_greater_or_equal(0, m)) {
                milestone_q32 = None;
                true
            } else {
                false
            };
            if let Some(st) = self.movement_ability.as_mut() {
                st.transition = Some(ActiveTransition::Timed {
                    elapsed_q32: 0,
                    duration_q32: timer.duration_q32,
                    milestone_q32,
                });
            }
            let kind = if cur_phase == MovementStatePhase::Resting {
                mechcore_frame::annotations::LocomotionKind::Enter
            } else {
                mechcore_frame::annotations::LocomotionKind::Exit
            };
            return Some(StartedTransitionPlan {
                is_immediate: false,
                vis_changed,
                milestone_due,
                tr_emitted,
                enter_emitted: dest_state.on_enter_events.clone(),
                started_timed: Some((kind, timer.duration_q32)),
            });
        }
        // Immediate state transition (e.g. asymmetric enter-only or exit-only machine).
        // Preserve `attack_hold_fire` so an immediate `LeaveMoving -> Attacking`
        // transition does not drop an active hold-fire flag set by motion planning.
        let vis_changed = self.apply_movement_state_transition(dest_idx);
        if let Some(st) = self.movement_ability.as_mut() {
            st.transition = None;
        }
        self.motion.transition_to = Some(to);
        Some(StartedTransitionPlan {
            is_immediate: true,
            vis_changed,
            milestone_due: false,
            tr_emitted,
            enter_emitted: dest_state.on_enter_events.clone(),
            started_timed: None,
        })
    }
}

impl Simulation {
    /// Executes the planned movement state-machine transition for `from -> to`
    /// (timed `Transitioning`, 1-tick `PassThrough`, or immediate state change).
    pub(in crate::fight) fn begin_transition(
        &mut self,
        actor_id: u64,
        from: MotionState,
        to: MotionState,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(plan) = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .start_movement_transition(from, to)
        else {
            return Ok(());
        };
        if let Some((kind, duration_q32)) = plan.started_timed
            && let Some(ann) = self.tick_annotations.as_mut()
        {
            ann.locomotion
                .push(mechcore_frame::annotations::LocomotionAnnotation::Started {
                    unit_id: actor_id,
                    kind,
                    duration_ticks: locomotion_duration_ticks(duration_q32),
                });
        }
        if plan.vis_changed {
            self.sync_actor_visibility(actor_id);
        }
        if !self.emit_transition_events(actor_id, &plan.tr_emitted, events)? {
            return Ok(());
        }
        if plan.milestone_due {
            self.apply_movement_milestone_state(actor_id);
        }
        if !self.emit_transition_events(actor_id, &plan.enter_emitted, events)? {
            return Ok(());
        }
        if plan.is_immediate {
            self.commit_motion_transition(actor_id, true);
        }
        Ok(())
    }

    /// Dispatches transition events sequentially, stopping early (returning
    /// `false`) if a callback cancels the pending transition (`transition_to`
    /// cleared by `MotionStop`, `EnterMotionIdle`, or death).
    fn emit_transition_events(
        &mut self,
        actor_id: u64,
        emitted: &[MovementEventId],
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        for &event_id in emitted {
            self.emit_movement_event(actor_id, event_id, false, events)?;
            if self
                .actors
                .get(&actor_id)
                .is_none_or(|a| a.motion.transition_to.is_none())
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Applies the pure state/overlay/visibility update for a `TimerMilestone`
    /// edge (validated event-free so scaling timers never re-enter `BehaviorSystem`).
    fn apply_movement_milestone_state(&mut self, actor_id: u64) {
        let vis_changed = {
            let Some(actor) = self.actors.get_mut(&actor_id) else {
                return;
            };
            let Some(def) = actor.rules.movement_ability.clone() else {
                return;
            };
            let Some(cur_state) = actor.movement_ability.map(|s| s.state) else {
                return;
            };
            let Some(tr) = def.transition(cur_state, MovementTrigger::TimerMilestone) else {
                return;
            };
            actor.apply_movement_state_transition(tr.to)
        };
        if vis_changed {
            self.sync_actor_visibility(actor_id);
        }
    }

    /// Advances an active movement transition, returning `Flow::Done` while the
    /// motion tick is consumed by the transition.
    pub(in crate::fight) fn update_transition(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<Flow> {
        let (milestone_due, finished) = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            if actor.motion.state != MotionState::Transitioning {
                return Ok(Flow::Next);
            }
            let state = actor
                .movement_ability
                .as_mut()
                .expect("movement ability state matches rules");
            match &mut state.transition {
                Some(ActiveTransition::PassThrough) | None => (false, true),
                Some(ActiveTransition::Timed {
                    elapsed_q32,
                    duration_q32,
                    milestone_q32,
                }) => {
                    *elapsed_q32 = elapsed_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                    let mut milestone_due = false;
                    if let Some(m_q32) = *milestone_q32
                        && fpoint_greater_or_equal(*elapsed_q32, m_q32)
                    {
                        *milestone_q32 = None;
                        milestone_due = true;
                    }
                    (
                        milestone_due,
                        fpoint_greater_or_equal(*elapsed_q32, *duration_q32),
                    )
                }
            }
        };
        if milestone_due {
            self.apply_movement_milestone_state(actor_id);
        }
        if !finished {
            return Ok(Flow::Done);
        }
        self.end_transition(actor_id, events)?;
        Ok(Flow::Done)
    }

    /// Completes the transition and commits the queued target motion state,
    /// honoring any motion override (`MotionStop` / `EnterMotionIdle`) applied
    /// during completion event callbacks.
    fn end_transition(&mut self, actor_id: u64, events: &mut Vec<Event>) -> Result<()> {
        self.finish_transition(actor_id, false, events)?;
        self.commit_motion_transition(actor_id, false);
        Ok(())
    }

    fn commit_motion_transition(&mut self, actor_id: u64, allow_non_transitioning: bool) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let Some(next) = actor.motion.transition_to.take() else {
            return;
        };
        if !allow_non_transitioning && actor.motion.state != MotionState::Transitioning {
            return;
        }
        if actor.motion.state == MotionState::Stopped {
            return;
        }
        actor.motion.state = next;
        // Write the zero-speed RVO stop point when entering Idle or Attacking.
        if matches!(next, MotionState::Idle | MotionState::Attacking) {
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        }
    }

    /// Finalizes an active transition interrupted by death (without committing
    /// `transition_to`), executing any declared `death` transition actions.
    pub(in crate::fight) fn exit_transition(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.finish_transition(actor_id, true, events)
    }

    fn finish_transition(
        &mut self,
        actor_id: u64,
        interrupted_by_death: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let (emitted, vis_changed, ended_timed) = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let was_timed = actor
                .movement_ability
                .is_some_and(|st| matches!(st.transition, Some(ActiveTransition::Timed { .. })));
            if interrupted_by_death {
                let Some(def) = actor.rules.movement_ability.clone() else {
                    return Ok(());
                };
                let Some(cur_state) = actor.movement_ability.map(|s| s.state) else {
                    return Ok(());
                };
                if let Some(st) = actor.movement_ability.as_mut() {
                    st.transition = None;
                }
                if def.states[usize::from(cur_state)].phase != MovementStatePhase::Transitioning {
                    return Ok(());
                }
                let (next_state, emitted) = match def.transition(cur_state, MovementTrigger::Death)
                {
                    Some(tr) => (tr.to, tr.emit_events.clone()),
                    None => (def.initial_state, Vec::new()),
                };
                let vis_changed = actor.apply_movement_state_transition(next_state);
                (emitted, vis_changed, was_timed)
            } else {
                let (emitted, vis_changed) = actor.finish_movement_transition_state();
                (emitted, vis_changed, was_timed)
            }
        };
        if ended_timed && let Some(ann) = self.tick_annotations.as_mut() {
            ann.locomotion
                .push(mechcore_frame::annotations::LocomotionAnnotation::Ended {
                    unit_id: actor_id,
                    reason: if interrupted_by_death {
                        mechcore_frame::annotations::LocomotionEndReason::Interrupted
                    } else {
                        mechcore_frame::annotations::LocomotionEndReason::Completed
                    },
                });
        }
        if vis_changed {
            self.sync_actor_visibility(actor_id);
        }
        for event_id in emitted {
            self.emit_movement_event(actor_id, event_id, interrupted_by_death, events)?;
        }
        Ok(())
    }

    /// Emits a provider-exported movement event in deterministic consumer order
    /// (bound production lines first, then bound behavior instances).
    fn emit_movement_event(
        &mut self,
        actor_id: u64,
        event_id: MovementEventId,
        allow_dead: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.trigger_movement_event_productions(actor_id, event_id);
        self.on_behaviors_movement_event(actor_id, event_id, allow_dead, events)
    }
}

#[cfg(test)]
#[path = "movement_ability_tests.rs"]
mod tests;
