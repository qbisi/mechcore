//! Deterministic callback timer queue preserving registration order across owners.
//!
//! Retained in Phase 1 as the core tick-start callback scheduler hook for
//! staged subsystems (summons, diffusions, chains, and declarative behaviors).

use super::*;

/// Callback variants scheduled through the shared timer queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::fight) enum Callback {}

/// Active callbacks ordered strictly by monotonic registration sequence.
#[derive(Default)]
pub(in crate::fight) struct Timers {
    next: u64,
    #[allow(
        clippy::zero_sized_map_values,
        reason = "Callback gains staged variants in later phases"
    )]
    active: BTreeMap<u64, Callback>,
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
    pub(in crate::fight) fn update_timers(&mut self, _step: u64, _events: &mut Vec<Event>) {
        if let Some((&timer, &callback)) = self.timers.active.range(1..).next() {
            self.timers.active.remove(&timer);
            match callback {}
        }
    }
}
