//! Underground burrowing movement ability and motion transition state.
//!
//! Units with underground mobility transition into and out of `Moving` via
//! `MotionState::Transitioning`: burrowing when entering movement and surfacing
//! when leaving movement for attacking or idling. While transitioning, skills
//! are deactivated and the RVO agent is locked; while underground, the unit is
//! hidden and untargetable.

use super::skill::{Flow, SkillState};
use super::*;
use crate::modifier::RecoveryState;

/// Phase of a unit's underground movement ability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum AbilityState {
    None,
    /// Burrowing into underground state.
    Enter,
    /// Moving underground.
    Moving,
    /// Surfacing back to ground level.
    Exit,
}

/// Collider priority applied while the move ability locks a unit's RVO agent.
const LOCKED_COLLIDER_PRIORITY: i32 = 11;

/// Per-unit underground movement ability state.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Underground {
    enter_q32: i64,
    exit_q32: i64,
    exit_keep_q32: i64,
    /// Distance (in space units) at which a burrowed unit surfaces to attack.
    exit_range: i64,
    pub(in crate::fight) state: AbilityState,
    /// Elapsed transition time in Q32.32 seconds.
    time_q32: i64,
    /// Total duration of the current burrow or surfacing transition.
    translation_q32: i64,
    /// Elapsed threshold at which a surfacing unit becomes visible again.
    showing_q32: Option<i64>,
    /// Whether the move ability currently locks the unit's RVO agent.
    pub(in crate::fight) agent_locked: bool,
    /// Whether the unit currently occupies the underground RVO layer.
    pub(in crate::fight) below: bool,
}

impl Underground {
    /// Scales surfacing and visibility-reveal durations by an impairment rate.
    fn with_exit_time_rate(mut self, rate_q32: i64) -> Self {
        let remaining_q32 = Q32_ONE + rate_q32.min(0);
        self.exit_q32 = q32_mul(self.exit_q32, remaining_q32);
        self.exit_keep_q32 = q32_mul(self.exit_keep_q32, remaining_q32);
        self
    }

    /// Returns whether a burrowed unit's lock lies within surfacing exit range.
    pub(in crate::fight) fn lock_in_exit_range(&self, edge_distance_q32: i64) -> Option<bool> {
        (self.state == AbilityState::Moving)
            .then(|| !fpoint_greater_than(edge_distance_q32, space_to_q32(self.exit_range)))
    }

    /// Builds underground movement state for units configured with underground
    /// transit timings.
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
    /// Edge-to-edge touch range in Q32.32 metres: 10x collision radius for an
    /// idle unit with an underground move ability, and 2x otherwise.
    pub(in crate::fight) fn touch_range_q32(&self, state: MotionState) -> i64 {
        let radii = if self.underground.is_some() && state == MotionState::Idle {
            10
        } else {
            2
        };
        space_to_q32(self.rules.collision_radius()).saturating_mul(radii)
    }

    /// Active RVO layer and lock overrides from underground or stopped motion.
    pub(in crate::fight) fn agent_override(&self) -> AgentOverride {
        // Stopped state locks the agent at its own collider priority and full
        // RVO priority.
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

    /// Updates underground auto-recovery condition when entering or leaving
    /// underground state.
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

    /// Whether the unit's RVO agent is currently locked in place.
    pub(in crate::fight) fn agent_locked(&self) -> bool {
        self.motion.state == MotionState::Stopped
            || self
                .underground
                .as_ref()
                .is_some_and(|underground| underground.agent_locked)
    }

    /// Deactivates skills for a burrow/surfacing transition, stopping active
    /// attacks and clearing locks while preserving an already-idle attack target.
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
    /// Clears underground state on fight exit: reveals a burrowed unit and
    /// returns it to the ground layer while keeping the agent locked.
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
    /// Returns whether switching motion from `from` to `to` must pass through
    /// `MotionState::Transitioning`.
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

    /// Enters `MotionState::Transitioning` for a burrow or surfacing step.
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
            // Begin burrowing.
            underground.state = AbilityState::Enter;
            underground.translation_q32 = underground.enter_q32;
            underground.time_q32 = 0;
            underground.agent_locked = true;
            actor.deactivate_skills();
            actor.attack_count_condition(false);
        } else if from == MotionState::Moving {
            // Begin surfacing.
            underground.state = AbilityState::Exit;
            underground.time_q32 = 0;
            underground.translation_q32 = underground.exit_q32;
            underground.agent_locked = true;
            underground.showing_q32 = Some(underground.exit_keep_q32);
            actor.deactivate_skills();
            actor.set_underground_recovery(false);
            // Queue a surfacing production creator if the surfacing line is active.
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

    /// Advances an active burrow or surfacing transition, returning `Flow::Done`
    /// while the motion tick is consumed by the transition.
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
        underground.time_q32 = underground.time_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
        if let Some(showing_q32) = underground.showing_q32
            && fpoint_greater_or_equal(underground.time_q32, showing_q32)
        {
            underground.showing_q32 = None;
            actor.visibility = Visibility::Normal;
        }
        if !fpoint_greater_or_equal(underground.time_q32, underground.translation_q32) {
            return Ok(Flow::Done);
        }
        self.end_transition(actor_id)?;
        Ok(Flow::Done)
    }

    /// Completes the transition and switches to the queued target motion state.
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
        // Stop the RVO target when entering Idle or Attacking after transition.
        if matches!(next, MotionState::Idle | MotionState::Attacking) {
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        }
        Ok(())
    }

    /// Finalizes the active burrow or surfacing transition (also invoked if
    /// death interrupts the transition) and spawns surfacing terrain if active.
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
    /// Enables or disables surfacing terrain creation when technologies toggle.
    pub(in crate::fight) fn switch_sand_fog(&mut self, actor_id: u64, on: bool) {
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .sand_fog_held = on;
    }

    /// Enables or disables surfacing unit production when technologies toggle.
    pub(in crate::fight) fn switch_surfacing_line(&mut self, actor_id: u64, on: bool) {
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .surfacing_line_held = on;
    }
}

impl Actor {
    /// Completes burrow or surfacing state flags before entering the next
    /// motion state.
    pub(in crate::fight) fn end_move_ability_transition(&mut self) {
        let alive = self.alive();
        let underground = self
            .underground
            .as_mut()
            .expect("only a unit with a move ability transits");
        match underground.state {
            AbilityState::Exit => {
                // Finish surfacing: release agent lock and restore ground layer.
                underground.state = AbilityState::None;
                underground.agent_locked = false;
                underground.below = false;
                self.skills_active = true;
                self.attack_count_condition(true);
            }
            AbilityState::Enter => {
                // Finish burrowing: hide living unit on underground layer.
                self.skills_active = true;
                underground.agent_locked = false;
                if alive {
                    underground.state = AbilityState::Moving;
                    underground.below = true;
                    self.visibility = Visibility::Hide;
                }
                self.set_underground_recovery(true);
            }
            AbilityState::None | AbilityState::Moving => {}
        }
    }
}
