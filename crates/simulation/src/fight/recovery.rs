//! Per-unit automatic life recovery and shared healing application.
//!
//! Each tick after super-deployment, registered units that are alive and below
//! max life advance their start clock (initialized to -1 s and never reset
//! while registered) and then their recovery interval clock. When the interval
//! threshold is reached (using tolerant Q32.32 comparison), the unit heals by
//! the truncated product of its max life and recovery rate. Underground-state
//! recovery runs only while the unit is burrowed.

use super::*;
use crate::modifier::{AutoRecovery, RecoveryState};

/// Per-unit automatic recovery clocks, in Q32.32 seconds.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct RecoveryClock {
    /// Manager team and registration sequence order (preserved across team conversion).
    order: Option<(u32, u64)>,
    start_q32: i64,
    recovery_q32: i64,
    /// Whether the unit currently satisfies the source's required state.
    pub(in crate::fight) condition: bool,
    /// Cleared while a disableable recovery technology is disabled.
    enabled: bool,
}

impl RecoveryClock {
    /// Initializes recovery clocks at -1 s start delay, 0 s interval, enabled,
    /// and conditioned on normal state.
    pub(in crate::fight) fn reset(source: &AutoRecovery) -> Self {
        Self {
            order: None,
            start_q32: -Q32_ONE,
            recovery_q32: 0,
            condition: source.state == RecoveryState::Normal,
            enabled: true,
        }
    }
}

impl Simulation {
    /// Registers a unit's automatic recovery clock when its effects activate.
    pub(in crate::fight) fn add_auto_recovery(&mut self, unit: u64) {
        let Some(actor) = self.actors.get_mut(&unit) else {
            return;
        };
        if actor.recovery.is_none()
            && let Some(source) = &actor.placement.effects.auto_recovery
        {
            actor.recovery = Some(RecoveryClock::reset(source));
        }
        if let Some(clock) = actor.recovery.as_mut()
            && clock.order.is_none()
        {
            clock.order = Some((actor.placement.team, self.next_recovery_order));
            self.next_recovery_order += 1;
        }
    }

    /// Removes a unit's automatic recovery registration so later activation
    /// appends a fresh clock.
    pub(in crate::fight) fn remove_auto_recovery(&mut self, unit: u64) {
        if let Some(actor) = self.actors.get_mut(&unit) {
            actor.recovery = None;
        }
    }

    /// Steps automatic recovery across both teams in registration order.
    pub(in crate::fight) fn step_auto_recovery(&mut self, events: &mut Vec<Event>) -> Result<()> {
        let mut repaired = self
            .actors
            .iter()
            .filter_map(|(&id, actor)| actor.recovery?.order.map(|(team, order)| (team, order, id)))
            .collect::<Vec<_>>();
        repaired.sort_unstable();
        for (_, _, id) in repaired {
            let actor = self.actors.get_mut(&id).expect("actor identity is stable");
            let Some(source) = actor.placement.effects.auto_recovery else {
                continue;
            };
            let max_life = actor.stats.max_life();
            if !actor.alive() || actor.life >= max_life {
                continue;
            }
            let Some(clock) = actor
                .recovery
                .as_mut()
                .filter(|clock| clock.enabled && clock.condition)
            else {
                continue;
            };
            clock.start_q32 = clock.start_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            if !fpoint_less_or_equal(source.start_time_q32, clock.start_q32) {
                continue;
            }
            clock.recovery_q32 = clock.recovery_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            if !fpoint_less_or_equal(source.duration_q32, clock.recovery_q32) {
                continue;
            }
            clock.recovery_q32 = 0;
            let repair = q32_mul(max_life << 32, source.life_rate_q32) >> 32;
            self.add_life(id, repair, events)?;
        }
        Ok(())
    }

    /// Enables or disables a unit's automatic recovery clock.
    pub(in crate::fight) fn switch_auto_recovery(&mut self, unit: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        if let Some(clock) = actor.recovery.as_mut() {
            clock.enabled = on;
        }
    }

    /// Unconditionally adds life capped at maximum without emitting a healing
    /// event or checking recovery-disable buffs.
    pub(in crate::fight) fn force_add_life(&mut self, id: u64, value: i64) {
        let actor = self.actors.get_mut(&id).expect("actor identity is stable");
        actor.life = (actor.life + value).min(actor.stats.max_life());
    }

    /// Adds life capped at maximum and emits a `healing` event for the net
    /// gain, unless a buff currently disables recovery on the unit.
    pub(in crate::fight) fn add_life(
        &mut self,
        id: u64,
        value: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = self.actors.get_mut(&id).expect("actor identity is stable");
        if actor.recover_disabled() {
            return Ok(());
        }
        let before = actor.life;
        actor.life = (actor.life + value).min(actor.stats.max_life());
        if actor.life > before {
            events.push(event(
                None,
                None,
                None,
                Some(actor.object_ref()),
                EventPayload::Healing {
                    amount: i32::try_from(actor.life - before)
                        .map_err(|_| Error::new("healing exceeds i32"))?,
                },
            ));
        }
        Ok(())
    }
}
