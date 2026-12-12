//! `UndergroundMoveAbility`: a unit that burrows to move and surfaces to
//! attack, and the `TransitionState` its motion holds while it does.
//!
//! `MotionController` changes to `MotionMoveState`, and from it, through the
//! `TransitionState` of its `MotionFSM` whenever the unit has a move ability
//! (`ChangeToMoveState` unless already underground, `ChangeToAttackState`
//! always, `MotionMoveState.ChangeToIdle` always). The state's `Enter` hands
//! the ability the state left and the one to come (`OnTransitionBegin`): into
//! the move state it burrows (`EnterMoveBegin`), out of it it surfaces
//! (`ExitMoveBegin`), and otherwise it does nothing. The state's `Update`
//! asks the ability's `Update` whether its time is up, and its `Exit` ends
//! the burrow or the surfacing (`OnTransitionEnd`) before the next state is
//! entered, which is not updated on that tick.
//!
//! Both ends stop the unit's skills (`SkillManager.Deactive`) and lock its
//! agent, and a burrowed unit is hidden, which makes it no target. Neither is
//! updated by the motion while it lasts. `docs/rules/mobility.md` says what
//! the recordings showed.

use super::skill::{Flow, SkillState};
use super::*;
use crate::modifier::RecoveryState;

/// `MoveAbility.MoveState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum AbilityState {
    None,
    /// Burrowing: `EnterMoveBegin` to `EnterMoveEnd`.
    Enter,
    /// Underground.
    Moving,
    /// Surfacing: `ExitMoveBegin` to `ExitMoveEnd`.
    Exit,
}

/// `RVOControllerFixed.Lock(false, false)`: the agent stands still on collider
/// priority 11 at full priority until the move ability lets it go.
const LOCKED_COLLIDER_PRIORITY: i32 = 11;

/// One unit's `UndergroundMoveAbility`.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Underground {
    enter_q32: i64,
    exit_q32: i64,
    exit_keep_q32: i64,
    /// `undergroundExitRange`, space units: how near its lock a unit moving
    /// below surfaces.
    exit_range: i64,
    pub(in crate::fight) state: AbilityState,
    /// `time`, Q32.32 seconds since the burrow or the surfacing began.
    time_q32: i64,
    /// `translationTime`: how long the burrow or the surfacing lasts.
    translation_q32: i64,
    /// `NormalExitMoveBehviour.exitKeepTime` while one is surfacing: the unit
    /// shows itself once `time` reaches it.
    showing_q32: Option<i64>,
    /// `RVOControllerFixed`'s collider record: the agent is locked.
    pub(in crate::fight) agent_locked: bool,
    /// `RVOAgentFixed.mainLayer` is `Underground`.
    pub(in crate::fight) below: bool,
}

impl Underground {
    /// `UndergroundMoveAbility.GetMoveAbilityExitTime` and `GetExitKeepTime`:
    /// both times are the row's times the remainder of the unit's
    /// `MechDataChangeFloatRate.MoveAbilityExitTimeChangeRate`, which a rate
    /// below zero impairs, and which `MoveAbilityAttackIntensifyProvider.
    /// DoActive` writes.
    fn with_exit_time_rate(mut self, rate_q32: i64) -> Self {
        let remaining_q32 = Q32_ONE + rate_q32.min(0);
        self.exit_q32 = q32_mul(self.exit_q32, remaining_q32);
        self.exit_keep_q32 = q32_mul(self.exit_keep_q32, remaining_q32);
        self
    }

    /// `UndergroundMoveAbility.IsLockTargetInRange` for a unit moving below:
    /// whether its lock, `edge_distance_q32` off, is within the exit range.
    pub(in crate::fight) fn lock_in_exit_range(&self, edge_distance_q32: i64) -> Option<bool> {
        (self.state == AbilityState::Moving)
            .then(|| !rvo::fpoint_greater_than(edge_distance_q32, space_to_q32(self.exit_range)))
    }

    /// The move ability `MoveAbility.Create` gives a unit whose row moves
    /// underground, none otherwise.
    pub(in crate::fight) fn of_unit(rules: &UnitConfig, placement: &Placement) -> Option<Self> {
        let config = rules.underground.as_ref()?;
        Some(Self::of(config, placement.effects.move_ability_attack))
    }

    fn of(
        config: &crate::rules::UndergroundConfig,
        attack: Option<crate::modifier::MoveAbilityAttack>,
    ) -> Self {
        // Time units, two thousand a second, as Q32.32 seconds.
        let seconds = |units: u64| {
            i64::try_from(
                i128::from(units) * i128::from(Q32_ONE)
                    / i128::from(crate::rules::TIME_UNITS_PER_SECOND_SCALE),
            )
            .expect("a configured time fits Q32.32")
        };
        let underground = Self {
            enter_q32: seconds(config.enter_time_units()),
            exit_q32: seconds(config.exit_time_units()),
            exit_keep_q32: seconds(config.exit_keep_time_units()),
            exit_range: config.attack_range(),
            state: AbilityState::None,
            time_q32: 0,
            translation_q32: 0,
            showing_q32: None,
            agent_locked: false,
            below: false,
        };
        match attack {
            Some(attack) => underground.with_exit_time_rate(attack.exit_time_rate_q32),
            None => underground,
        }
    }
}

/// What the agent of a unit with a move ability reads instead of its own
/// profile while the ability holds it.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct AgentOverride {
    pub(in crate::fight) main_layer: Option<i32>,
    pub(in crate::fight) locked: Option<(i32, i64)>,
}

impl Actor {
    /// How far a lock may stand, edge to edge in whole metres, and be in
    /// touch (`AutoMoveBehaviour.IsLockTargetInTouchRange`): twice the unit's
    /// radius, and ten times it for a unit with a move ability standing idle
    /// (`MotionController.moveAbility` set, the state a `MotionIdleState`).
    /// An idle Sandworm whose only enemies are aircraft stays where it is
    /// with one 49 metres off, where a walking one closes to 26.
    pub(in crate::fight) fn touch_range_q32(&self, state: MotionState) -> i64 {
        let radii = if self.underground.is_some() && state == MotionState::Idle {
            10
        } else {
            2
        };
        space_to_q32(self.rules.collision_radius()).saturating_mul(radii)
    }

    /// The agent overrides the move ability or a stopped motion holds, if
    /// any.
    pub(in crate::fight) fn agent_override(&self) -> AgentOverride {
        // `MotionStopState.Enter` locks the agent where it keeps its own
        // collider priority, at full priority
        // (`RVOControllerFixed.Lock(true, false)`), and `Exit` lets it go.
        let stopped = (self.motion.state == MotionState::Stopped).then(|| {
            (
                super::motion::rvo_profile(&self.rules).collider_priority,
                Q32_ONE,
            )
        });
        let Some(underground) = &self.underground else {
            return AgentOverride {
                main_layer: None,
                locked: stopped,
            };
        };
        AgentOverride {
            main_layer: underground.below.then_some(0),
            locked: underground
                .agent_locked
                .then_some((LOCKED_COLLIDER_PRIORITY, Q32_ONE))
                .or(stopped),
        }
    }

    /// `TeamAutoRecoveryManager.MechEnterMoveEnd` and `MechExitMoveBegin`,
    /// which `AddMech` registers with the move ability of a unit whose
    /// repair is `AutoRecoveryStateType.Underground`: its controller's
    /// `isCondition` set or cleared.
    fn set_underground_recovery(&mut self, below: bool) {
        let underground = self
            .placement
            .effects
            .auto_recovery
            .is_some_and(|source| source.state == RecoveryState::Underground);
        if let Some(clock) = self.recovery.as_mut().filter(|_| underground) {
            clock.condition = below;
        }
    }

    /// Whether the unit's agent is locked: it stands where it is.
    pub(in crate::fight) fn agent_locked(&self) -> bool {
        self.motion.state == MotionState::Stopped
            || self
                .underground
                .as_ref()
                .is_some_and(|underground| underground.agent_locked)
    }

    /// `SkillManager.Deactive`: every skill stops its attack and is left idle
    /// with no lock, and none updates until the manager is active again.
    /// `StopAttack` leaves the actor attack target. A skill already idle
    /// keeps it; every other state enters Idle with `needClearTarget` true.
    fn deactivate_skills(&mut self) {
        self.skills_active = false;
        let was_idle = matches!(self.skills.main.state, SkillState::Idle { .. });
        self.skills.main.attack_target_left =
            was_idle.then(|| self.skills.main.attack_target()).flatten();
        self.skills.main.set_pending(None);
        self.skills.main.drop_lock();
        if !was_idle {
            self.skills
                .main
                .enter(SkillState::Idle { ready_step: None });
        }
        self.skills.main.clear_slots();
        self.skills.main.performer.stop();
    }
}

impl Actor {
    /// `UndergroundMoveAbility.Clear` ends a burrow there and then
    /// (`DoExitMoveBegin(false)` and `DoExitMoveEnd(false)`): the unit shows
    /// itself and its agent is back on the ground. `DoExitMoveBegin` locked the agent, and `DoExitMoveEnd`
    /// lets it go only on a normal exit, so a cleared burrow stays locked.
    /// `SimpleFSM.ChangeState` has already exited any transition before this
    /// is called from `MotionController.ExitFight`.
    pub(in crate::fight) fn clear_move_ability(&mut self) {
        if self.underground.is_none() {
            return;
        }
        let underground = self.underground.as_mut().expect("checked above");
        if underground.state == AbilityState::Moving {
            self.visibility = Visibility::Normal;
            underground.agent_locked = true;
            underground.below = false;
            underground.showing_q32 = None;
        }
        underground.state = AbilityState::None;
        underground.time_q32 = 0;
        underground.translation_q32 = 0;
    }
}

impl Simulation {
    /// Whether changing the motion from `from` to `to` passes through the
    /// `TransitionState`: `MotionController.ChangeToMoveState` unless the unit
    /// is already underground, `ChangeToAttackState` always, and
    /// `MotionMoveState.ChangeToIdle`.
    pub(in crate::fight) fn transits(
        &self,
        actor_id: u64,
        from: MotionState,
        to: MotionState,
    ) -> bool {
        let Some(underground) = &self.actors[&actor_id].underground else {
            return false;
        };
        match to {
            MotionState::Moving => underground.state != AbilityState::Moving,
            MotionState::Attacking => true,
            MotionState::Idle => from == MotionState::Moving,
            MotionState::Stopped | MotionState::Transitioning => false,
        }
    }

    /// `MotionFSM`'s change into its `TransitionState`, whose `Enter` hands
    /// the ability the state left and the one to come.
    pub(in crate::fight) fn begin_transition(
        &mut self,
        actor_id: u64,
        from: MotionState,
        to: MotionState,
    ) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        actor.motion.state = MotionState::Transitioning;
        actor.motion.transition_to = Some(to);
        actor.motion.attack_hold_fire = false;
        let underground = actor
            .underground
            .as_mut()
            .expect("only a unit with a move ability transits");
        if to == MotionState::Moving {
            // `UndergroundMoveAbility.EnterMoveBegin`.
            underground.state = AbilityState::Enter;
            underground.translation_q32 = underground.enter_q32;
            underground.time_q32 = 0;
            underground.agent_locked = true;
            actor.deactivate_skills();
            // `OnEnterMoveBegin`.
            actor.attack_count_condition(false);
        } else if from == MotionState::Moving {
            // `MoveAbility.ExitMoveBegin` and `DoExitMoveBegin(true)`.
            underground.state = AbilityState::Exit;
            underground.time_q32 = 0;
            underground.translation_q32 = underground.exit_q32;
            underground.agent_locked = true;
            underground.showing_q32 = Some(underground.exit_keep_q32);
            actor.deactivate_skills();
            actor.set_underground_recovery(false);
            // `OnExitMoveBegin`: `MoveAbilitySummonSystem` hands the side a
            // creator of the unit's surfacing line.
            if let Some(production) = actor
                .placement
                .surfacing
                .as_ref()
                .filter(|_| actor.surfacing_line_held)
            {
                let creator = super::support_unit::Creator::surfacing(actor, production);
                self.support.creators.push(creator);
            }
        }
    }

    /// `TransitionState.Update`: the ability's `Update`, and once its time is
    /// up the change to the next state. `Done` while the unit is in the
    /// state, which is the whole of its motion's update.
    pub(in crate::fight) fn update_transition(&mut self, actor_id: u64) -> Result<Flow> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.motion.state != MotionState::Transitioning {
            return Ok(Flow::Next);
        }
        let underground = actor
            .underground
            .as_mut()
            .expect("only a unit with a move ability transits");
        // `UndergroundMoveAbility.Update`.
        underground.time_q32 = underground.time_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
        if let Some(showing_q32) = underground.showing_q32
            && rvo::fpoint_greater_or_equal(underground.time_q32, showing_q32)
        {
            underground.showing_q32 = None;
            actor.visibility = Visibility::Normal;
        }
        if !rvo::fpoint_greater_or_equal(underground.time_q32, underground.translation_q32) {
            return Ok(Flow::Done);
        }
        self.end_transition(actor_id)?;
        Ok(Flow::Done)
    }

    /// Finish the queued change after exiting the transition.
    fn end_transition(&mut self, actor_id: u64) -> Result<()> {
        self.exit_transition(actor_id)?;
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let next = actor
            .motion
            .transition_to
            .take()
            .expect("a transition knows the state it leads to");
        actor.motion.state = next;
        // `MotionIdleState.Enter` and `MotionAttackState.Enter` stop the
        // agent where it stands after the old transition has exited.
        if matches!(next, MotionState::Idle | MotionState::Attacking) {
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        }
        Ok(())
    }

    /// `TransitionState.Exit` invokes the ability's `OnTransitionEnd`, even
    /// when death interrupts the transition before its queued state enters.
    /// `OnExitMoveEnd` leaves sand fog while its provider is still registered.
    pub(in crate::fight) fn exit_transition(&mut self, actor_id: u64) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let surfaced = actor
            .underground
            .as_ref()
            .is_some_and(|underground| underground.state == AbilityState::Exit);
        actor.end_move_ability_transition();
        let fog = actor
            .placement
            .effects
            .move_ability_range_item
            .filter(|_| actor.sand_fog_held);
        if let (true, Some(spec)) = (surfaced, fog) {
            let position = (actor.x_q32, 0, actor.z_q32);
            let team = actor.placement.team;
            self.add_terrain(
                (team, &format!("unit {actor_id}")),
                team,
                spec,
                position,
                mechcore_mcfr::TerrainOrigin::Unit {
                    owner: ObjectRef::new(ObjectKind::Unit, actor_id),
                },
            )?;
        }
        Ok(())
    }
}

impl Simulation {
    /// `MoveAbilityRangeItemProvider.DisableEffect` and `EnableEffect`: off,
    /// `MoveAbilityRangeItemSystem.RemoveMech` takes the sand fog's action off
    /// the unit's move ability (and the provider stops hearing the unit's
    /// ability change); on, `AddMech` puts it back, so a surfacing that ends
    /// while the technologies are off leaves no sand fog.
    pub(in crate::fight) fn switch_sand_fog(&mut self, actor_id: u64, on: bool) {
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .sand_fog_held = on;
    }

    /// `MoveAbilitySummonProvider.DisableEffect` and `EnableEffect`: off, it
    /// stops hearing the unit's ability change and
    /// `MoveAbilitySummonSystem` takes the line's action off the move
    /// ability; on, both are put back, so a surfacing that begins while the
    /// technologies are off makes no creator.
    pub(in crate::fight) fn switch_surfacing_line(&mut self, actor_id: u64, on: bool) {
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .surfacing_line_held = on;
    }
}

impl Actor {
    /// `MoveAbility.IStateTransitionBehaviour.OnTransitionEnd`, called by
    /// `TransitionState.Exit` before the next motion state is entered.
    pub(in crate::fight) fn end_move_ability_transition(&mut self) {
        let alive = self.alive();
        let underground = self
            .underground
            .as_mut()
            .expect("only a unit with a move ability transits");
        match underground.state {
            AbilityState::Exit => {
                // `ExitMoveEnd` and `DoExitMoveEnd(true)`: the agent let go
                // and back on the ground.
                underground.state = AbilityState::None;
                underground.agent_locked = false;
                underground.below = false;
                self.skills_active = true;
                // `OnExitMoveEnd`.
                self.attack_count_condition(true);
            }
            AbilityState::Enter => {
                // `UndergroundMoveAbility.EnterMoveEnd(IsAlive)`.
                self.skills_active = true;
                underground.agent_locked = false;
                if alive {
                    underground.state = AbilityState::Moving;
                    underground.below = true;
                    self.visibility = Visibility::Hide;
                }
                // `OnEnterMoveEnd`, invoked alive or not.
                self.set_underground_recovery(true);
            }
            AbilityState::None | AbilityState::Moving => {}
        }
    }
}
