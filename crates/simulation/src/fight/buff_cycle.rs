//! Triggered and periodic unit buff controllers (from technologies and equipment).
//!
//! Event-driven buff sources (`Hit`, `BeHit`, `Damaged`) fire directly on
//! their triggering events and do not cycle. Battle-start buff sources cycle
//! on each tick—first in the tick, before commander skills—while their unit is
//! available (alive and technologies enabled):
//! - `All`: counts elapsed ticks to its initial delay, fires once, and (if an
//!   interval is configured) fires repeatedly at each interval thereafter,
//!   applying the buff to self or all units within reach.
//! - `Around`: exits its initial delay on the first tick, then from frame
//!   `SELECT_RANGE_INTERVAL` onward refreshes the set of units in reach every
//!   tick and reapplies the buff to each member.

use super::{
    tower::{BuffRow, StackRule},
    *,
};
use crate::modifier::{AllCycle, BuffReach, BuffSource, BuffTrigger};

/// What tags the entries a technology's or an equipment's buff writes.
const SOURCE: &str = "BuffEffectProvider";

/// Warm-up ticks before an `Around` range-unit cycle begins selecting targets
/// (never reset once started).
const SELECT_RANGE_INTERVAL: u32 = 8;

/// Q32.32 equality tolerance in raw units: intervals within this bound of zero
/// are treated as non-repeating.
const FPOINT_EQUALITY_RAW: i64 = 43;

/// Runtime state of a single buff cycle controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) enum BuffCycle {
    /// Battle-start trigger awaiting activation (unit started travelling and
    /// has not yet arrived).
    Waiting,
    /// `Around` cycle in its initial delay phase before its first tick;
    /// preserves `frame` and `members` across reactivation.
    Starting { frame: u32, members: Vec<u64> },
    /// `All` cycle counting ticks (`time_sum`) toward delay or interval (`cycling`).
    Counting { cycling: bool, time_sum: u32 },
    /// One-shot `All` cycle completed, or non-cycling event-driven trigger.
    Done,
    /// Active `Around` cycle past its initial delay, tracking `frame` and
    /// currently held member units in insertion order.
    Running { frame: u32, members: Vec<u64> },
}

impl BuffCycle {
    /// Initializes cycle controllers for a unit's buff sources: non-travelling
    /// battle-start sources start immediately; travelling units wait until arrival.
    pub(in crate::fight) fn of(sources: &[BuffSource], travelling: bool) -> Vec<Self> {
        sources
            .iter()
            .map(|source| match source.trigger {
                BuffTrigger::Hit | BuffTrigger::BeHit | BuffTrigger::Damaged => Self::Done,
                BuffTrigger::All(_) | BuffTrigger::Around(_) if travelling => Self::Waiting,
                BuffTrigger::All(_) => Self::Counting {
                    cycling: false,
                    time_sum: 0,
                },
                BuffTrigger::Around(_) => Self::Starting {
                    frame: 0,
                    members: Vec::new(),
                },
            })
            .collect()
    }
}

impl Simulation {
    /// Activates secondary-damage amplification and appends a secondary-damage
    /// buff hit provider if none is currently tracked (distinct from the
    /// initial buff-provider registration created during preparation).
    pub(in crate::fight) fn activate_secondary_damage(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        actor.skills.main.secondary_damage_enabled =
            actor.placement.effects.secondary_damage.is_some();
        if actor.secondary_buff_controller.is_some()
            || !actor
                .placement
                .effects
                .buff_sources
                .iter()
                .any(|source| source.on_second_damage)
        {
            return;
        }
        actor.secondary_buff_controller = Some(false);
        for order in actor.skills.hit_provider_orders_mut() {
            order.retain(|provider| {
                *provider != crate::modifier::EffectProvider::SecondaryDamageIntensify
            });
            order.push(crate::modifier::EffectProvider::SecondaryDamageIntensify);
        }
    }

    /// Disables secondary-damage amplification and removes only the specific
    /// secondary-damage buff controller tracked on the actor, leaving any
    /// origin controller restored by the buff provider untouched.
    pub(in crate::fight) fn deactivate_secondary_damage(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        actor.skills.main.secondary_damage_enabled = false;
        if let Some(origin) = actor.secondary_buff_controller.take() {
            if origin {
                actor.secondary_buff_origin_registered = false;
            } else {
                for order in actor.skills.hit_provider_orders_mut() {
                    order.retain(|provider| {
                        *provider != crate::modifier::EffectProvider::SecondaryDamageIntensify
                    });
                }
            }
        }
    }

    /// Enables or disables every disableable buff cycle on `unit`. Re-enabling
    /// resets `time_sum` to zero on `Counting` cycles while leaving `Around`
    /// cycle progress intact.
    pub(in crate::fight) fn switch_buff_cycles(&mut self, unit: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        for (index, source) in actor.placement.effects.buff_sources.iter().enumerate() {
            if !source.can_disable || actor.buff_cycles_available[index] == on {
                continue;
            }
            actor.buff_cycles_available[index] = on;
            if on && let BuffCycle::Counting { time_sum, .. } = &mut actor.buff_cycles[index] {
                *time_sum = 0;
            }
        }
    }

    /// Activates buff cycles when `unit` arrives, spawns, or revives: marks
    /// cycles available, resets `time_sum` for previously unavailable `All`
    /// cycles, and re-enters the delay phase for battle-start triggers while
    /// preserving `Around` cycle frame and members.
    pub(in crate::fight) fn activate_buff_cycles(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let sources = &actor.placement.effects.buff_sources;
        for (index, (source, cycle)) in sources.iter().zip(actor.buff_cycles.iter_mut()).enumerate()
        {
            // Skip unit-owned sources when a converted unit no longer belongs
            // to its original team.
            if source.mech_unit_owned && actor.placement.team != actor.original_team {
                continue;
            }
            let reset = !actor.buff_cycles_available[index];
            actor.buff_cycles_available[index] = true;
            let restarted = match (source.trigger, std::mem::replace(cycle, BuffCycle::Done)) {
                (BuffTrigger::All(_), BuffCycle::Waiting | BuffCycle::Done) => {
                    BuffCycle::Counting {
                        cycling: false,
                        time_sum: 0,
                    }
                }
                (BuffTrigger::All(_), BuffCycle::Counting { time_sum, .. }) => {
                    BuffCycle::Counting {
                        cycling: false,
                        time_sum: if reset { 0 } else { time_sum },
                    }
                }
                (BuffTrigger::Around(_), BuffCycle::Waiting) => BuffCycle::Starting {
                    frame: 0,
                    members: Vec::new(),
                },
                (
                    BuffTrigger::Around(_),
                    BuffCycle::Running { frame, members } | BuffCycle::Starting { frame, members },
                ) => BuffCycle::Starting { frame, members },
                (_, kept) => kept,
            };
            *cycle = restarted;
        }
    }

    /// Marks all buff cycles on a dead unit unavailable.
    pub(in crate::fight) fn deactivate_buff_cycles(&mut self, unit: u64) {
        self.actors
            .get_mut(&unit)
            .expect("actor identity is stable")
            .buff_cycles_available
            .fill(false);
    }

    /// Steps every available buff cycle controller in `(original_team, unit_id)`
    /// order, visiting each unit's sources in configuration order. Team
    /// conversion keeps the origin-team update slot while writing buffs under
    /// the unit's current team.
    pub(in crate::fight) fn step_buff_cycles(
        &mut self,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let mut owners = self
            .actors
            .iter()
            // A timer earlier in the tick can kill the source; its controller
            // stays available until death deactivation runs at end of tick.
            .filter(|(_, actor)| {
                actor
                    .buff_cycles_available
                    .iter()
                    .any(|available| *available)
            })
            .map(|(&id, actor)| (actor.original_team, id))
            .collect::<Vec<_>>();
        owners.sort_unstable();
        for (_, id) in owners {
            let team = self.actors[&id].placement.team;
            for index in 0..self.actors[&id].buff_cycles.len() {
                if !self.actors[&id].buff_cycles_available[index] {
                    continue;
                }
                self.update_buff_cycle(id, team, index, target_search_order, events)?;
            }
        }
        Ok(())
    }

    /// Advances the `index`th buff cycle controller on unit `id`.
    fn update_buff_cycle(
        &mut self,
        id: u64,
        team: u32,
        index: usize,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = &self.actors[&id];
        let source = actor.placement.effects.buff_sources[index].clone();
        let owner = actor.object_ref();
        let cycle = actor.buff_cycles[index].clone();
        let (next, reached) = match (source.trigger, cycle) {
            (_, BuffCycle::Done | BuffCycle::Waiting) => return Ok(()),
            (BuffTrigger::All(all), BuffCycle::Counting { cycling, time_sum }) => {
                match count_all(&all, cycling, time_sum) {
                    (next, false) => (next, Vec::new()),
                    (next, true) => {
                        let reached = match all.reach {
                            None => vec![id],
                            Some(reach) => self.units_reached(id, &reach, target_search_order),
                        };
                        (next, reached)
                    }
                }
            }
            // Initial delay of an `Around` cycle completes on its first tick
            // without selecting targets yet.
            (BuffTrigger::Around(_), BuffCycle::Starting { frame, members }) => {
                (BuffCycle::Running { frame, members }, Vec::new())
            }
            (BuffTrigger::Around(reach), BuffCycle::Running { frame, members }) => {
                let frame = frame.saturating_add(1);
                if frame < SELECT_RANGE_INTERVAL {
                    (BuffCycle::Running { frame, members }, Vec::new())
                } else {
                    let members = self.select_in_reach(id, &reach, members, target_search_order);
                    (
                        BuffCycle::Running {
                            frame,
                            members: members.clone(),
                        },
                        members,
                    )
                }
            }
            (
                _,
                BuffCycle::Running { .. } | BuffCycle::Starting { .. } | BuffCycle::Counting { .. },
            ) => {
                unreachable!("a cycle runs as its source's update model does")
            }
        };
        self.actors
            .get_mut(&id)
            .expect("actor identity is stable")
            .buff_cycles[index] = next;
        let row = buff_row(&source)?;
        for target in reached {
            if self.buff_reaches(target, &row)? {
                self.write_buff(target, Some(owner), team, &row, events)?;
            }
        }
        Ok(())
    }

    /// Refreshes the member list of an `Around` cycle: drops units no longer
    /// in reach, preserves order of continuing members, and appends newly
    /// reached units. Every retained member triggers on each tick from frame
    /// `SELECT_RANGE_INTERVAL` onward.
    fn select_in_reach(
        &self,
        id: u64,
        reach: &BuffReach,
        mut members: Vec<u64>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Vec<u64> {
        let found = self.units_reached(id, reach, target_search_order);
        members.retain(|member| found.contains(member));
        for target in found {
            if !members.contains(&target) {
                members.push(target);
            }
        }
        members
    }

    /// Finds eligible units within `reach` of unit `id` in target-search order.
    fn units_reached(
        &self,
        id: u64,
        reach: &BuffReach,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Vec<u64> {
        let owner = &self.actors[&id];
        let team = owner.placement.team;
        self.units_in_range(
            (owner.x_q32, owner.z_q32),
            reach.range_q32,
            (reach.domains, reach.target_radius),
            target_search_order,
        )
        .into_iter()
        .filter(|&target| {
            let same_side = self.actors[&target].placement.team == team;
            let targets = reach.targets;
            // Filter by melee/ranged requirement (when set) and target relationship
            // (self, other allies, or enemies).
            reach
                .melee
                .is_none_or(|melee| self.actors[&target].rules.attack.melee == melee)
                && ((targets.itself && target == id)
                    || (targets.own_others && same_side && target != id)
                    || (targets.opponents && !same_side))
        })
        .collect()
    }
}

/// Advances an `All` buff cycle counter by one tick, returning the next state
/// and whether it triggered on this tick. Waits until `delay_q32` (in whole
/// ticks), retains any remainder, and either repeats every `interval_q32` (if
/// exceeding `FPOINT_EQUALITY_RAW`) or finishes in `Done`.
fn count_all(all: &AllCycle, cycling: bool, time_sum: u32) -> (BuffCycle, bool) {
    let ticks = |seconds_q32| u32::try_from(seconds_q32_to_steps(seconds_q32)).unwrap_or(u32::MAX);
    let time_sum = time_sum.saturating_add(1);
    let limit = ticks(if cycling {
        all.interval_q32
    } else {
        all.delay_q32
    });
    if time_sum < limit {
        return (BuffCycle::Counting { cycling, time_sum }, false);
    }
    let time_sum = time_sum - limit;
    let next = if cycling || all.interval_q32.abs() > FPOINT_EQUALITY_RAW {
        BuffCycle::Counting {
            cycling: true,
            time_sum,
        }
    } else {
        BuffCycle::Done
    };
    (next, true)
}

impl Simulation {
    /// Applies on-hit buff sources for `owner_id`'s skill in `slot` to every
    /// struck unit in hit order (skipping constructions; dead units are only
    /// affected by summoning or technology-disabling buffs). On secondary
    /// damage hits (`secondary`), only secondary-damage buff sources apply.
    pub(in crate::fight) fn add_hit_buffs(
        &mut self,
        owner_id: u64,
        slot: u16,
        (targets, center): (&[FightActorRef], (i64, i64, i64)),
        secondary: bool,
        secondary_sources_only: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(owner) = self.actors.get(&owner_id) else {
            return Ok(());
        };
        let sources = owner
            .placement
            .effects
            .buff_sources
            .iter()
            .filter(|source| source.trigger == BuffTrigger::Hit)
            .filter(|source| !secondary || source.on_second_damage)
            .filter(|source| !secondary_sources_only || source.on_second_damage)
            .filter(|source| {
                secondary_sources_only
                    || !source.on_second_damage
                    || owner.secondary_buff_origin_registered
            })
            .filter(|source| !(source.can_disable && owner.technology_disabled()))
            .cloned()
            .collect::<Vec<_>>();
        if sources.is_empty() || !owner.corrected_skill_slots().contains(&usize::from(slot)) {
            return Ok(());
        }
        let (source, team) = (owner.object_ref(), owner.placement.team);
        for buff in sources {
            let row = buff_row(&buff)?;
            for target in targets {
                let FightActorRef::Unit(id) = *target else {
                    continue;
                };
                // Buffs that summon or disable technologies still apply to units
                // killed by the triggering hit.
                let reaches_the_dead = row.summons.is_some() || row.spec.disables_technology;
                if (self.actors[&id].alive() || reaches_the_dead) && self.buff_reaches(id, &row)? {
                    self.write_buff(id, Some(source), team, &row, events)?;
                }
            }
            // Spawn any terrain attached to the hit buff under the owner's
            // team when the aimed/locked target is on the ground.
            if let Some(terrain) = buff.range_item {
                let skill = self
                    .skill(self.skill_at_slot(FightActorRef::Unit(owner_id), usize::from(slot)));
                let aimed = skill.attack_target().or(skill.lock_target);
                if aimed.is_some_and(|aimed| self.domain_of(aimed) == UnitDomain::Ground) {
                    self.add_terrain(
                        (team, &format!("unit {owner_id}")),
                        team,
                        terrain,
                        center,
                        mechcore_mcfr::TerrainOrigin::Unit {
                            owner: ObjectRef::new(ObjectKind::Unit, owner_id),
                        },
                    )?;
                }
            }
        }
        Ok(())
    }
}

impl Simulation {
    /// Returns whether `skill` currently has an active hit buff that disables
    /// target technologies.
    pub(in crate::fight) fn can_disable_target_tech(
        &self,
        skill: SkillRef,
        secondary: bool,
    ) -> bool {
        let Some(owner) = skill.owner.unit_id().and_then(|id| self.actors.get(&id)) else {
            return false;
        };
        owner
            .corrected_skill_slots()
            .contains(&self.skill_slot(skill))
            && owner
                .placement
                .effects
                .buff_sources
                .iter()
                .enumerate()
                .any(|(index, source)| {
                    owner.buff_cycles_available[index]
                        && source.trigger == BuffTrigger::Hit
                        && source.spec.disables_technology
                        && (!secondary || source.on_second_damage)
                })
    }

    /// Fires `BeHit` reactive buff sources on unit `id` after being hit by
    /// `attacker`. Technology-disabling counter-buffs are queued on `attacker`
    /// to apply at the end of `attacker`'s next buff update; other counter-buffs
    /// apply immediately if `attacker` is a living unit.
    pub(in crate::fight) fn on_mech_be_hit(
        &mut self,
        id: u64,
        attacker: ObjectRef,
        can_disable_tech: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(owner) = self.actors.get(&id) else {
            return Ok(());
        };
        // Non-invincible targets struck by a technology-disabling hit are
        // pre-marked before hit dispatch, suppressing reactive `BeHit` triggers.
        if can_disable_tech && !owner.invincible() {
            return Ok(());
        }
        // Units still travelling do not trigger reactive `BeHit` buffs.
        if owner.travelling {
            return Ok(());
        }
        let sources = owner
            .placement
            .effects
            .buff_sources
            .iter()
            .enumerate()
            .filter(|(index, source)| {
                source.trigger == BuffTrigger::BeHit && owner.buff_cycles_available[*index]
            })
            .map(|(_, source)| source.clone())
            .collect::<Vec<_>>();
        if sources.is_empty()
            || attacker.kind != ObjectKind::Unit
            || !self.actors.get(&attacker.id).is_some_and(Actor::alive)
        {
            return Ok(());
        }
        let (source, team) = (owner.object_ref(), owner.placement.team);
        for buff in sources {
            if buff.spec.disables_technology {
                self.actors
                    .get_mut(&attacker.id)
                    .expect("actor identity is stable")
                    .delayed_buffs
                    .push((id, buff));
                continue;
            }
            let row = buff_row(&buff)?;
            if self.buff_reaches(attacker.id, &row)? {
                self.write_buff(attacker.id, Some(source), team, &row, events)?;
            }
        }
        Ok(())
    }

    /// Flushes and applies reactive buffs queued on unit `id` in FIFO order
    /// at the end of its buff update (applying to dead units only for buffs
    /// that summon or disable technologies).
    pub(in crate::fight) fn invoke_delayed_buffs(
        &mut self,
        id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let delayed = std::mem::take(
            &mut self
                .actors
                .get_mut(&id)
                .expect("actor identity is stable")
                .delayed_buffs,
        );
        for (writer, buff) in delayed {
            let row = buff_row(&buff)?;
            let reaches_the_dead = row.summons.is_some() || row.spec.disables_technology;
            if !(self.actors[&id].alive() || reaches_the_dead) {
                continue;
            }
            let writer = &self.actors[&writer];
            let (source, team) = (writer.object_ref(), writer.placement.team);
            if self.buff_reaches(id, &row)? {
                self.write_buff(id, Some(source), team, &row, events)?;
            }
        }
        Ok(())
    }

    /// Fires `Damaged` self-buff sources on unit `id` after life is deducted
    /// (skipped while travelling or when technologies are disabled).
    pub(in crate::fight) fn add_damaged_buffs(
        &mut self,
        id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let owner = &self.actors[&id];
        // Units still travelling do not trigger on-damaged buffs.
        if owner.travelling {
            return Ok(());
        }
        let sources = owner
            .placement
            .effects
            .buff_sources
            .iter()
            .enumerate()
            .filter(|(index, source)| {
                source.trigger == BuffTrigger::Damaged && owner.buff_cycles_available[*index]
            })
            .map(|(_, source)| source.clone())
            .collect::<Vec<_>>();
        let (source, team) = (owner.object_ref(), owner.placement.team);
        for buff in sources {
            let row = buff_row(&buff)?;
            // Summoning and technology-disabling buffs still apply on lethal hits.
            let reaches_the_dead = row.summons.is_some() || row.spec.disables_technology;
            if (self.actors[&id].alive() || reaches_the_dead) && self.buff_reaches(id, &row)? {
                self.write_buff(id, Some(source), team, &row, events)?;
            }
        }
        Ok(())
    }
}

/// Converts a [`BuffSource`] into a runtime [`BuffRow`].
fn buff_row(buff: &BuffSource) -> Result<BuffRow> {
    let step_ticks = u32::try_from(seconds_q32_to_steps(buff.spec.step_q32))
        .map_err(|_| Error::new("a buff's step outlasts a fight"))?;
    let ticks = u32::try_from(seconds_q32_to_steps(buff.spec.duration_q32))
        .map_err(|_| Error::new("a source's buff outlasts a fight"))?;
    let mut row = BuffRow::from_spec(
        buff.spec,
        ticks,
        step_ticks,
        SOURCE,
        BuffRow::spec_entries(&buff.spec, SOURCE),
    );
    row.probability = buff.probability;
    row.summons = buff.summons;
    row.exclude_mechs.clone_from(&buff.exclude_mechs);
    row.stacking = buff.stacking.map(|stacking| StackRule {
        max: stacking.max,
        condition: stacking.condition,
        resets_on_projectile_hit: stacking.resets_on_projectile_hit,
    });
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::{AllCycle, BuffCycle, count_all};

    /// The updates on which a controller under `All` triggers, of the first
    /// `updates`.
    fn triggers(all: &AllCycle, updates: u32) -> Vec<u32> {
        let mut state = BuffCycle::Counting {
            cycling: false,
            time_sum: 0,
        };
        let mut fired = Vec::new();
        for update in 1..=updates {
            let BuffCycle::Counting { cycling, time_sum } = state else {
                break;
            };
            let (next, triggered) = count_all(all, cycling, time_sum);
            if triggered {
                fired.push(update);
            }
            state = next;
        }
        fired
    }

    #[test]
    fn a_delay_triggers_once_and_an_interval_again_and_again() {
        let second = 1_i64 << 32;
        // Photon Emission: 0.6 s, 12 ticks, and no interval.
        let emission = AllCycle {
            delay_q32: 2_576_980_377,
            interval_q32: 0,
            reach: None,
        };
        assert_eq!(triggers(&emission, 100), [12]);
        // Photon Loop: no delay, so the first update, and every 30 s after,
        // the count keeping the tick the delay left over.
        let looped = AllCycle {
            delay_q32: 0,
            interval_q32: 30 * second,
            reach: None,
        };
        assert_eq!(triggers(&looped, 1300), [1, 600, 1200]);
    }
}
