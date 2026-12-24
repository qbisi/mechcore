//! Distance-gated cloaking state machine.
//!
//! Units with a cloak modifier update first each tick, ordered by
//! `(team, z_q32, x_q32)`. A unit is ready to cloak while its main searcher
//! skill is not idle and its nearest detected actor (if any) lies strictly
//! beyond its main attack range edge-to-edge.
//!
//! State transitions:
//! - `None` -> `Entering` when ready;
//! - `Entering` increments `enter` while ready (resetting to 0 when not
//!   ready) and enters `Cloaked` (`Visibility::Disappear`) upon reaching
//!   `enter_steps`;
//! - `Cloaked` -> `Leaving` when not ready;
//! - `Leaving` increments `exit` unconditionally and returns to `None`
//!   (`Visibility::Normal`) upon reaching `exit_steps`.
//!
//! Performing any skill attack breaks cloak (`Cloaked` -> `Leaving`, or resets
//! `Entering` progress to 0). Disabling technologies breaks cloak and halts
//! transitions until re-enabled in `None`; dying immediately restores
//! `Visibility::Normal` if cloaked. Cloaked units remain searchable and
//! lockable, but are out of range for normal skills other than underground
//! movement.

use super::*;

/// Cloak transition state for a single unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloakState {
    None,
    /// Counting up toward cloaking.
    Entering,
    Cloaked,
    /// Counting up toward returning to normal visibility.
    Leaving,
}

/// Per-unit cloak controller state.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Cloak {
    state: CloakState,
    /// Elapsed enter and exit transition steps.
    enter: u64,
    exit: u64,
    /// Configured enter and exit transition durations, in steps.
    enter_steps: u64,
    exit_steps: u64,
    /// Whether cloak transitions are currently enabled.
    enabled: bool,
}

impl Cloak {
    /// Breaks cloak: a cloaked unit begins leaving, and an entering unit
    /// resets its enter counter to zero.
    fn break_cloak(&mut self) {
        match self.state {
            CloakState::Cloaked => {
                self.exit = 0;
                self.state = CloakState::Leaving;
            }
            CloakState::Entering => self.enter = 0,
            CloakState::None | CloakState::Leaving => {}
        }
    }
}

impl Simulation {
    /// Initializes cloak state at battle start for all units with a cloak
    /// modifier, including inactive travellers. The enter timer starts pre-filled
    /// even while disabled; activation on arrival resets state to `None` while
    /// retaining that pre-filled timer.
    pub(in crate::fight) fn enter_cloak_fight(&mut self) {
        let held = self
            .actors
            .iter()
            .filter(|(_, actor)| actor.placement.effects.single.cloak.is_some())
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for unit in held {
            self.activate_cloak(unit);
            let actor = self
                .actors
                .get_mut(&unit)
                .expect("actor identity is stable");
            let cloak = actor.cloak.as_mut().expect("made above");
            cloak.enabled = !actor.travelling;
            cloak.enter = cloak.enter_steps;
            cloak.exit = 0;
            cloak.state = CloakState::Entering;
        }
    }

    /// Creates (if needed) and activates the cloak controller in `None`.
    pub(in crate::fight) fn activate_cloak(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let Some(source) = actor.placement.effects.single.cloak else {
            return;
        };
        let cloak = actor.cloak.get_or_insert_with(|| Cloak {
            state: CloakState::None,
            enter: 0,
            exit: 0,
            enter_steps: seconds_q32_to_steps(source.enter_q32),
            exit_steps: seconds_q32_to_steps(source.exit_q32),
            enabled: true,
        });
        cloak.state = CloakState::None;
        cloak.enabled = true;
    }

    /// Deactivates cloak on unit death, restoring normal visibility immediately
    /// if currently cloaked.
    pub(in crate::fight) fn deactivate_cloak(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let Some(cloak) = actor.cloak.as_mut() else {
            return;
        };
        match cloak.state {
            CloakState::Cloaked => {
                cloak.state = CloakState::None;
                actor.visibility = Visibility::Normal;
            }
            CloakState::Entering => cloak.enter = 0,
            CloakState::None | CloakState::Leaving => {}
        }
        cloak.enabled = false;
    }

    /// Enables or disables cloak transitions for `unit`.
    pub(in crate::fight) fn switch_cloak(&mut self, unit: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let Some(cloak) = actor.cloak.as_mut() else {
            return;
        };
        if on {
            cloak.state = CloakState::None;
            cloak.enabled = true;
        } else {
            cloak.break_cloak();
            cloak.enabled = false;
        }
    }

    /// Interrupts cloak after each successful attack effect of any of the
    /// unit's skills, including every projectile of a burst.
    pub(in crate::fight) fn cloak_on_attack(&mut self, unit: u64) {
        if let Some(cloak) = self
            .actors
            .get_mut(&unit)
            .and_then(|actor| actor.cloak.as_mut())
        {
            cloak.break_cloak();
        }
    }

    /// Steps all cloak controllers in `(team, z_q32, x_q32)` order.
    pub(in crate::fight) fn step_cloaks(&mut self) {
        let mut order = self
            .actors
            .iter()
            .filter(|(_, actor)| actor.cloak.is_some())
            .map(|(&id, actor)| ((actor.placement.team, actor.z_q32, actor.x_q32), id))
            .collect::<Vec<_>>();
        order.sort_unstable();
        for (_, unit) in order {
            let ready = self.cloak_ready(unit);
            let actor = self
                .actors
                .get_mut(&unit)
                .expect("actor identity is stable");
            let cloak = actor.cloak.as_mut().expect("filtered above");
            match cloak.state {
                CloakState::Leaving => {
                    cloak.exit += 1;
                    if cloak.exit >= cloak.exit_steps {
                        cloak.state = CloakState::None;
                        cloak.exit = 0;
                        actor.visibility = Visibility::Normal;
                    }
                }
                _ if !cloak.enabled => {}
                CloakState::None => {
                    if ready {
                        cloak.state = CloakState::Entering;
                    }
                }
                CloakState::Entering => {
                    if ready {
                        cloak.enter += 1;
                        if cloak.enter >= cloak.enter_steps {
                            cloak.state = CloakState::Cloaked;
                            cloak.enter = 0;
                            actor.visibility = Visibility::Disappear;
                        }
                    } else {
                        cloak.enter = 0;
                    }
                }
                CloakState::Cloaked => {
                    if !ready {
                        cloak.exit = 0;
                        cloak.state = CloakState::Leaving;
                    }
                }
            }
        }
    }

    /// Returns whether `unit` is eligible to cloak: its main searcher skill
    /// must not be idle, and its nearest detected actor (if any) must be
    /// strictly beyond its main attack range edge-to-edge. The idle flag starts
    /// false and becomes true when target search falls back to alive-only
    /// targets (including an empty search while enemies await reassembly).
    fn cloak_ready(&self, unit: u64) -> bool {
        let actor = &self.actors[&unit];
        let main = SkillRef::main(FightActorRef::Unit(unit));
        let skill = self.skill(main);
        if skill.idle {
            return false;
        }
        let Some(nearest) = skill.nearest_actor else {
            return true;
        };
        let Some(view) = self.fight_actor(nearest) else {
            return true;
        };
        let distance = target_edge_distance_q32(
            actor.x_q32,
            actor.z_q32,
            actor.rules.collision_radius(),
            view.x_q32,
            view.z_q32,
            view.radius,
        );
        distance > space_to_q32(self.main_attack_range(unit))
    }
}
