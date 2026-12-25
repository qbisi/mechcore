//! Deterministic callback timer queue preserving registration order across owners.

use super::*;

/// Callback variants scheduled through the shared timer queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::fight) enum Callback {
    Summon,
    Diffusion,
    Chain,
    Fly(u64),
    Melee(u64),
    Fsm(usize),
}

/// Active callbacks ordered strictly by monotonic registration sequence. Each
/// owner retains its own counters while the queue determines execution order.
#[derive(Default)]
pub(in crate::fight) struct Timers {
    next: u64,
    active: BTreeMap<u64, Callback>,
}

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
        let mut previous = 0;
        while let Some((&timer, &callback)) = self.timers.active.range((previous + 1)..).next() {
            self.timers.active.remove(&timer);
            let running = match callback {
                Callback::Summon => self.join_summon(timer, step, events)?,
                Callback::Diffusion => self.update_diffusion(timer, events)?,
                Callback::Chain => self.update_chain(timer, events)?,
                Callback::Fly(unit) => self.finish_fly_transition(unit, step),
                Callback::Melee(unit) => self.finish_melee_transition(unit, step)?,
                Callback::Fsm(inst) => self.fsm_timer_tick(inst, timer, step)?,
            };
            if running {
                self.timers.active.insert(timer, callback);
            }
            previous = timer;
        }
        Ok(())
    }
}
