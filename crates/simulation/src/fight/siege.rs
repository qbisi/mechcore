//! Siege-mode trench state for units with an entrenchment technology.
//!
//! Units dig in at fight start (or immediately upon mid-fight arrival), writing
//! their skill/unit stat overlays and locking movement in `Stopped` state. Each
//! tick checks whether any non-construction enemy stands within main-skill
//! range; after `duration_q32` seconds without enemies (or upon technology
//! disable, death, or fight end), the unit withdraws its siege overlays and
//! returns to idle movement after the configured animation delay.

use super::*;
use crate::data::{Channel, Entry};
use crate::modifier::SiegeMode;

/// Overlay source tag for siege-mode stat modifiers.
const SOURCE: &str = "SiegeModeEffectSystem";

/// Active siege-mode state across units in the fight.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct SiegeModeSystem {
    /// Per-unit siege spec and elapsed idle time without enemies (Q32.32 seconds).
    pub(in crate::fight) owners: BTreeMap<u64, (SiegeMode, i64)>,
    /// Units currently entrenched, in activation order.
    pub(in crate::fight) active: Vec<u64>,
    /// Pending post-trench idle transitions `(unit_id, due_step, timer_id)`.
    idling: Vec<(u64, u64, u64)>,
}

impl Simulation {
    /// Entrenches all non-travelling siege units at fight start. Travelling
    /// units enter siege mode upon arrival via [`Self::add_siege_unit`].
    pub(in crate::fight) fn enter_siege_fight(&mut self) -> Result<()> {
        let held = self
            .actors
            .iter()
            .filter(|(_, actor)| !actor.travelling)
            .filter_map(|(&id, actor)| {
                actor
                    .placement
                    .effects
                    .single
                    .siege_mode
                    .clone()
                    .map(|source| (id, source))
            })
            .collect::<Vec<_>>();
        for (id, source) in held {
            self.siege.owners.entry(id).or_insert((source, 0));
        }
        self.siege.active = self.siege.owners.keys().copied().collect();
        for unit in self.siege.active.clone() {
            if let Some((_, time)) = self.siege.owners.get_mut(&unit) {
                *time = 0;
            }
            self.dig_in(unit)?;
        }
        Ok(())
    }

    /// Entrenches a newly arrived unit mid-fight if not already registered.
    pub(in crate::fight) fn add_siege_unit(&mut self, unit: u64) -> Result<()> {
        let Some(source) = self.actors[&unit]
            .placement
            .effects
            .single
            .siege_mode
            .clone()
        else {
            return Ok(());
        };
        if self.siege.owners.contains_key(&unit) {
            return Ok(());
        }
        self.siege.owners.insert(unit, (source, 0));
        self.siege.active.push(unit);
        self.dig_in(unit)
    }

    /// Applies siege overlays, refreshes life scaling, and stops unit motion.
    fn dig_in(&mut self, unit: u64) -> Result<()> {
        let source = self.siege.owners[&unit].0.clone();
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        for &(channel, index, correction) in &source.written {
            actor.stats.overlays.channel(channel).write(Entry {
                index,
                source: SOURCE,
                correction,
            });
        }
        actor.refresh_life_data()?;
        actor.motion.state = MotionState::Stopped;
        Ok(())
    }

    /// Withdraws siege overlays, refreshes life, and schedules or immediately
    /// enters idle motion for a living unit.
    fn leave_trench(&mut self, unit: u64, fighting: bool) -> Result<()> {
        let delay_q32 = self.siege.owners[&unit].0.animation_delay_q32;
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        for channel in [Channel::Unit, Channel::Skill] {
            actor.stats.overlays.channel(channel).withdraw(SOURCE);
        }
        actor.refresh_life_data()?;
        if !actor.alive() {
            return Ok(());
        }
        if fighting && delay_q32 > 0 {
            let due = self.step_now
                + math::seconds_q32_to_steps(delay_q32)
                    .saturating_sub(u64::from(self.updating_timers));
            let timer = self.timers.start(timers::Callback::Trench);
            self.siege.idling.push((unit, due, timer));
        } else {
            self.enter_motion_idle(unit);
        }
        Ok(())
    }

    /// Timer callback transitioning a unit to idle motion after its post-siege
    /// animation delay completes.
    pub(in crate::fight) fn idle_after_trench(&mut self, timer: u64, step: u64) -> bool {
        let Some(index) = self.siege.idling.iter().position(|&(_, _, id)| id == timer) else {
            return false;
        };
        let (unit, due, _) = self.siege.idling[index];
        if due > step {
            return true;
        }
        self.siege.idling.remove(index);
        if self.actors.get(&unit).is_some_and(Actor::alive) {
            self.enter_motion_idle(unit);
        }
        false
    }

    /// Steps active siege units in reverse order, exiting siege when the idle
    /// timer reaches `duration_q32` or resetting it when non-construction
    /// enemies are within main-skill range.
    pub(in crate::fight) fn step_siege(&mut self) -> Result<()> {
        for index in (0..self.siege.active.len()).rev() {
            let unit = self.siege.active[index];
            let Some((source, time)) = self.siege.owners.get(&unit) else {
                self.siege.active.remove(index);
                continue;
            };
            if fpoint_greater_or_equal(*time, source.duration_q32) {
                self.leave_trench(unit, true)?;
                self.siege.active.remove(index);
                continue;
            }
            let attacker = self
                .skill_attacker(SkillRef::main(FightActorRef::Unit(unit)))
                .expect("actor identity is stable");
            let enemies = self.range_targets(
                attacker.team,
                (attacker.x_q32, attacker.z_q32),
                space_to_q32(attacker.radius),
                space_to_q32(attacker.attack_range),
                attacker.targets,
            );
            // Exclude construction blocks from keeping siege mode active;
            // interceptors and towers still count.
            let has_enemy = enemies.into_iter().any(|candidate| match candidate {
                FightActorRef::Building(id) => !self.construction_blocks.contains(&id),
                FightActorRef::Unit(_) => true,
            });
            let (_, time) = self
                .siege
                .owners
                .get_mut(&unit)
                .expect("the unit was held above");
            *time = if has_enemy {
                0
            } else {
                time.saturating_add(NATIVE_LOGIC_DELTA_Q32)
            };
        }
        Ok(())
    }

    /// Resets a unit's siege idle timer upon performing a main-skill attack.
    pub(in crate::fight) fn reset_siege_time(&mut self, unit: u64) {
        if let Some((_, time)) = self.siege.owners.get_mut(&unit) {
            *time = 0;
        }
    }

    /// Forces a unit to exit siege mode on the next update when its
    /// technologies are disabled.
    pub(in crate::fight) fn end_siege_mode(&mut self, unit: u64) {
        if let Some((source, time)) = self.siege.owners.get_mut(&unit) {
            *time = source.duration_q32;
        }
    }

    /// Exits siege mode and unregisters a unit on death.
    pub(in crate::fight) fn remove_siege_unit(&mut self, unit: u64) -> Result<()> {
        if !self.siege.owners.contains_key(&unit) {
            return Ok(());
        }
        if let Some(index) = self.siege.active.iter().position(|&held| held == unit) {
            self.leave_trench(unit, true)?;
            self.siege.active.remove(index);
        }
        self.siege.owners.remove(&unit);
        Ok(())
    }

    /// Exits siege mode for all remaining entrenched units at fight end.
    pub(in crate::fight) fn end_siege_as_the_fight_ends(&mut self) -> Result<()> {
        for unit in std::mem::take(&mut self.siege.active) {
            self.leave_trench(unit, false)?;
        }
        self.siege.idling.clear();
        Ok(())
    }
}
