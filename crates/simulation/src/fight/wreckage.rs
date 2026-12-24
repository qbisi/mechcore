//! Wreckage-recovery healing triggered when recently damaged enemies die nearby.
//!
//! Registered holders record enemy units struck by in-scope skills and age
//! those records each tick until expiry. When a recorded unit dies, living
//! holders below max life within level-scaled distance split the fallen unit's
//! max life equally (minimum 1 each). Disabling the technology clears the
//! holder and its hit history until re-enabled.

use super::*;
use crate::modifier::WreckageRecovery;

/// Per-holder hit history for wreckage recovery.
#[derive(Debug, Clone)]
struct Holder {
    source: WreckageRecovery,
    /// Expiry window in whole logic ticks.
    recover_updates: i64,
    /// Struck target unit IDs and elapsed ticks since last hit, in first-hit order.
    struck: Vec<(u64, i64)>,
}

/// Active wreckage-recovery holders and buffered death-triggered healing events.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct WreckageSystem {
    holders: BTreeMap<u64, Holder>,
    /// Evaluation order: initial units sorted by `(z, x)`, followed by later arrivals.
    order: Vec<u64>,
    /// Healing events emitted after each fallen unit's death event.
    healing: BTreeMap<u64, Vec<Event>>,
}

impl Simulation {
    /// Registers non-travelling wreckage-recovery holders sorted by `(z, x)` at
    /// fight start. Travelling units register on arrival via [`Self::add_wreckage_unit`].
    pub(in crate::fight) fn enter_wreckage_fight(&mut self) {
        let mut held = self
            .actors
            .iter()
            .filter(|(_, actor)| !actor.travelling)
            .filter_map(|(&id, actor)| {
                let source = actor.placement.effects.single.wreckage.clone()?;
                Some(((actor.z_q32, actor.x_q32), id, source))
            })
            .collect::<Vec<_>>();
        held.sort_by_key(|(place, _, _)| *place);
        for (_, id, source) in held {
            self.hold_wreckage(id, source);
        }
    }

    /// Registers a unit with an empty wreckage-recovery record list mid-fight.
    pub(in crate::fight) fn add_wreckage_unit(&mut self, unit: u64) {
        if let Some(source) = self.actors[&unit].placement.effects.single.wreckage.clone() {
            self.hold_wreckage(unit, source);
        }
    }

    fn hold_wreckage(&mut self, unit: u64, source: WreckageRecovery) {
        if self.wreckage.holders.contains_key(&unit) {
            return;
        }
        let recover_updates = math::q32_div(source.time_q32, NATIVE_LOGIC_DELTA_Q32) >> 32;
        self.wreckage.holders.insert(
            unit,
            Holder {
                source,
                recover_updates,
                struck: Vec::new(),
            },
        );
        self.wreckage.order.push(unit);
    }

    /// Records unit targets struck by an in-scope skill on `owner`, refreshing
    /// existing entries' timers back to zero.
    pub(in crate::fight) fn record_wreckage_hit(
        &mut self,
        owner: u64,
        slot: u16,
        targets: &[FightActorRef],
    ) {
        let Some(holder) = self.wreckage.holders.get(&owner) else {
            return;
        };
        let actor = &self.actors[&owner];
        let slot = usize::from(slot);
        let (held_by, _) = actor.skills.at_slot(slot);
        // Extra skills that ignore equipment also ignore extra-skill-scoped wreckage tracking.
        let ignored = holder.source.extra_skill_effect
            && matches!(held_by, SkillSlot::Extra(index)
                if actor.skills.extras[index].rules.ignore_equipment);
        if (holder.source.can_disable && actor.technology_disabled())
            || ignored
            || !actor.skill_modifier_scope_applies(
                slot,
                holder.source.main_skill_effect,
                holder.source.extra_skill_effect,
            )
        {
            return;
        }
        let struck = targets
            .iter()
            .filter_map(|target| match target {
                FightActorRef::Unit(id) => Some(*id),
                FightActorRef::Building(_) => None,
            })
            .collect::<Vec<_>>();
        let holder = self
            .wreckage
            .holders
            .get_mut(&owner)
            .expect("the holder was found above");
        for unit in struck {
            match holder.struck.iter_mut().find(|(held, _)| *held == unit) {
                Some((_, updates)) => *updates = 0,
                None => holder.struck.push((unit, 0)),
            }
        }
    }

    /// Ages all recorded hit entries in reverse order and drops expired records.
    pub(in crate::fight) fn step_wreckage(&mut self) {
        for unit in self.wreckage.order.clone() {
            let Some(holder) = self.wreckage.holders.get_mut(&unit) else {
                continue;
            };
            let recover_updates = holder.recover_updates;
            for index in (0..holder.struck.len()).rev() {
                holder.struck[index].1 += 1;
                if recover_updates <= holder.struck[index].1 {
                    holder.struck.remove(index);
                }
            }
        }
    }

    /// Distributes wreckage-recovery healing among eligible living holders
    /// within distance when `dead` dies.
    pub(in crate::fight) fn wreckage_on_dead(&mut self, dead: u64) -> Result<()> {
        let level = self.actors[&dead].placement.level;
        let mut healed = Vec::new();
        for unit in self.wreckage.order.clone() {
            let actor = &self.actors[&unit];
            if !actor.alive() || actor.life >= actor.stats.max_life() {
                continue;
            }
            let holder = self
                .wreckage
                .holders
                .get_mut(&unit)
                .expect("an ordered unit is held");
            let Some(index) = holder.struck.iter().rposition(|(held, _)| *held == dead) else {
                continue;
            };
            holder.struck.remove(index);
            let distance = &holder.source.distance;
            let at_level = usize::try_from(level - 1)
                .unwrap_or_default()
                .min(distance.len().saturating_sub(1));
            let reach_q32 = distance.get(at_level).copied().unwrap_or_default() << 32;
            if math::fpoint_less_or_equal(self.distance_2d(unit, dead), reach_q32) {
                healed.push(unit);
            }
        }
        if healed.is_empty() {
            return Ok(());
        }
        let count = i64::try_from(healed.len()).expect("the units are few");
        let share = (self.actors[&dead].stats.max_life() / count).max(1);
        let mut events = Vec::new();
        for unit in healed {
            self.add_life(unit, share, &mut events)?;
        }
        self.wreckage.healing.insert(dead, events);
        Ok(())
    }

    /// The healing a unit's death gave, which follows its death.
    pub(in crate::fight) fn healing_from_wreckage(&mut self, dead: u64) -> Vec<Event> {
        self.wreckage.healing.remove(&dead).unwrap_or_default()
    }

    /// Unregisters a holder and clears its hit history on death or tech disable.
    pub(in crate::fight) fn remove_wreckage_unit(&mut self, unit: u64) {
        if self.wreckage.holders.remove(&unit).is_some() {
            self.wreckage.order.retain(|&held| held != unit);
        }
    }

    /// Clears all recorded hits at fight end.
    pub(in crate::fight) fn end_wreckage_as_the_fight_ends(&mut self) {
        for holder in self.wreckage.holders.values_mut() {
            holder.struck.clear();
        }
    }
}
