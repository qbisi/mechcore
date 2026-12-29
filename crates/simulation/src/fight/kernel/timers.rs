//! Deterministic callback timer queue preserving registration order across owners.
//!
//! Drives tick-start delayed callbacks (such as reactive damage-rule chain
//! bounces and future staged timers) strictly in registration sequence order.

use super::*;

/// Callback variants scheduled through the shared timer queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::fight) enum Callback {
    /// Delayed reactive damage-rule timer (e.g. chain bounce hop).
    DamageRuleTimer {
        unit_id: u64,
        rule_index: usize,
        skill_slot: u16,
    },
    /// Repeating expanding-wave impact timer.
    Diffusion,
    /// Delayed summon waiting out its appear delay.
    Summon,
    /// Scheduled L3 behavior callback timer (`ScheduleTimer`).
    Behavior { unit_id: u64, instance_index: usize },
}

/// Active callbacks ordered strictly by monotonic registration sequence.
#[derive(Default)]
pub(in crate::fight) struct Timers {
    next: u64,
    active: BTreeMap<u64, Callback>,
    pub(in crate::fight) updating: bool,
}

#[allow(dead_code)]
impl Timers {
    /// Registers a new callback at the end of the active timer queue.
    pub(in crate::fight) fn start(&mut self, callback: Callback) -> u64 {
        self.next += 1;
        self.active.insert(self.next, callback);
        self.next
    }

    /// Removes all active timer entries matching `callback`.
    pub(in crate::fight) fn stop(&mut self, callback: Callback) {
        self.active.retain(|_, running| *running != callback);
    }
}

impl Simulation {
    /// Steps active timers in registration order. A timer registered during a
    /// callback also executes on the same tick; a stopped timer is skipped.
    pub(in crate::fight) fn update_timers(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.timers.updating = true;
        let result = (|| -> Result<()> {
            let mut cursor = 0_u64;
            while let Some((&timer, &callback)) = self.timers.active.range((cursor + 1)..).next() {
                cursor = timer;
                let done = match callback {
                    Callback::DamageRuleTimer {
                        unit_id,
                        rule_index,
                        skill_slot,
                    } => self.step_damage_rule_timer(unit_id, rule_index, skill_slot, events)?,
                    Callback::Diffusion => self.step_diffusion_timer(timer, events)?,
                    Callback::Summon => self.join_summon(timer, step, events)?,
                    Callback::Behavior {
                        unit_id,
                        instance_index,
                    } => !self.step_behavior_timer(unit_id, instance_index, timer, step)?,
                };
                if done {
                    self.timers.active.remove(&timer);
                }
            }
            Ok(())
        })();
        self.timers.updating = false;
        result
    }
}
