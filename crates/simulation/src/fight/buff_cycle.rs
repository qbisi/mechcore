//! `BuffSystem`: the buffs a unit's technologies and equipment add on a
//! trigger.
//!
//! A `BuffTech` or a `BuffEquipment` hands its unit's `BuffEffectProvider` a
//! source, and
//! `BuffEffectProvider.RegisterEffectEvent` a `BuffCycleController` in its
//! side's `TeamBuffCycleManager`. A controller whose listener is a hit or the
//! unit's losing life never cycles; one whose listener is the fight's start
//! does: `BuffCycleController.OnEnterFight` starts the controller of a unit not
//! travelling, and `BuffSystem` updates it on every tick, first in the tick
//! and before `CommanderSkillSystem`, while its unit lives and its
//! technologies are not disabled (`isAvailable`). Under
//! `BuffTargetUpdateModel.All` its `UpdateModel1` counts the updates: once
//! they reach its delay it triggers, and when it cycles, again every interval
//! after; each trigger adds the buff through `BuffSystem.AddBuffByCheck` to
//! the unit itself, or to the units in reach. Under `Each` its
//! `RangeUnitCycle` leaves its delay on its first update and, from its eighth
//! update on, takes every update the units in reach and adds the buff to each
//! of them again. `docs/rules/equipment_effects.md` and
//! `docs/rules/technology_effects.md` state the rule.

use super::{
    tower::{BuffRow, StackRule},
    *,
};
use crate::{
    data::{Entry, Index},
    modifier::{AllCycle, BuffReach, BuffSource, BuffTrigger},
};

/// What tags the entries a technology's or an equipment's buff writes.
const SOURCE: &str = "BuffEffectProvider";

/// `RangeUnitCycle.selectRangeInterval`: the updates its `currentFrame`
/// counts before it first selects, which it never sets back.
const SELECT_RANGE_INTERVAL: u32 = 8;

/// `FPoint`'s equality tolerance, in raw units: `get_IsCycle` takes an
/// interval within it of zero for none.
const FPOINT_EQUALITY_RAW: i64 = 43;

/// A `BuffCycleController` as it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) enum BuffCycle {
    /// Its listener the fight's start, not started: its unit was travelling
    /// as the fight began (`OnEnterFight` passes over it), until its effects
    /// are activated (`BuffCycleController.Active`).
    Waiting,
    /// Under `Each`, started by `TriggerCycleStart` or `Active`
    /// (`BuffCycleState.Delaying`), before its next update: its
    /// `RangeUnitCycle`'s `currentFrame` and `fightMeches`, which starting
    /// again does not set back.
    Starting { frame: u32, members: Vec<u64> },
    /// Under `All`, counting: `timeSum`, and whether it is past its delay
    /// (`BuffCycleState.Cycleing`).
    Counting { cycling: bool, time_sum: u32 },
    /// Under `All`, triggered and not cycling; or never started, its
    /// listener not being the fight's start.
    Done,
    /// Under `Each`, its `RangeUnitCycle` past its delay: `currentFrame`, and
    /// `fightMeches`, the units it holds in the order it took them.
    Running { frame: u32, members: Vec<u64> },
}

impl BuffCycle {
    /// A unit's controllers as it is placed: `OnEnterFight` starts each
    /// whose listener is the fight's start on a unit not travelling, and no
    /// other; a unit made or summoned later starts them as it joins.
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
    /// `SecondaryDamageIntensifyEffectProvider.DoActive`: enable secondary
    /// damage, then append a buff controller if its dictionary holds none.
    /// The buff manager still holds the origin controller from preparation, a different
    /// object after this restoration.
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

    /// `SecondaryDamageIntensifyEffectProvider.DoDeactive`: disable secondary
    /// damage and remove exactly the controller the dictionary names, then
    /// forget its entry. An origin
    /// controller restored separately by `BuffEffectProvider` is not that one.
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

    /// `BuffEffectProvider.DoDisableCycle` and `DoEnableCycle`, which its
    /// `DisableEffect` and `EnableEffect` run for every source it holds:
    /// each controller of a source that can be disabled stops, its listener taken off
    /// (`RemoveListener`), and starts again with its listener and its
    /// `timeSum` at zero; a `RangeUnitCycle` keeps where it stood.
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

    /// `BuffEffectProvider.Active` of a unit landing, joining or rising
    /// again: each controller's `BuffCycleController.Active`. One not
    /// available is made so, its listener back and its `timeSum` at zero;
    /// then, the fight under way, each whose listener is the fight's start
    /// runs again from its delay (`running`, `BuffCycleState.Delaying`), a
    /// range cycle's `RangeUnitCycle` back in its delay where it stood.
    pub(in crate::fight) fn activate_buff_cycles(&mut self, unit: u64) {
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        let sources = &actor.placement.effects.buff_sources;
        for (index, (source, cycle)) in sources.iter().zip(actor.buff_cycles.iter_mut()).enumerate()
        {
            // TryGetFightEffectMananger cannot use a translated unit's
            // MechTeam, so ActiveCycle sees only its type manager's sources.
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

    /// `BuffEffectProvider.Deactive` of a unit that died: each controller
    /// not available, its listener taken off (`BuffCycleController.Deactive`).
    pub(in crate::fight) fn deactivate_buff_cycles(&mut self, unit: u64) {
        self.actors
            .get_mut(&unit)
            .expect("actor identity is stable")
            .buff_cycles_available
            .fill(false);
    }

    /// `TeamBuffCycleManager.Update`: every available controller of a
    /// unit, blue's origin manager first, each unit's in the order its sources
    /// came. Control does not move its registered controllers; the buffs it
    /// writes still use the unit's current side.
    pub(in crate::fight) fn step_buff_cycles(
        &mut self,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let mut owners = self
            .actors
            .iter()
            // A timer can kill the source before this module runs. Its
            // controller remains available until `DeadEffectSystem` calls
            // `BuffEffectProvider.Deactive` at the end of the tick.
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

    /// `BuffCycleController.Update` of the `index`th source of unit `id`.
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
            // `RangeUnitCycle.Update` in `Delay`: a delay never set is over
            // on the first update, which selects nothing.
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

    /// `RangeUnitCycle.UpdateSelector`: the units `CalculateRangeActors`
    /// finds within the source's reach of its unit that `AvailableCheck`
    /// passes. A unit it held that is no longer among them is let go, the
    /// rest keep their places, and a new one comes after them. Its
    /// `intervalTimeConfig` is never set, so every unit it holds triggers
    /// (`OnActorTrigger`) on every update: a Vortex with Mobile Power Station
    /// adds its buff to itself and a Marksman beside it on every tick from
    /// the fight's ninth.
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

    /// `RangeTargetCalculator.CalculateRangeActors` around unit `id` within
    /// the source's reach, in the order it finds them, of those
    /// `BuffCycleController.AvailableCheck` passes.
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
            // `AvailableCheck`: a source of a distance type passes only a
            // unit whose main skill's `IsMeleeAttack` answers for it, and
            // then `MechUnit` the unit itself, `OtherSelfUnits` its team's
            // others, and `OpponentUnits` the other side's.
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

/// `BuffCycleController.UpdateModel1`'s count: `timeSum` a tick on, and the
/// controller's next state with whether it triggers. Before its delay is
/// over (`delayTimeConfig`, the delay in whole ticks) it waits; then it
/// triggers, keeps what the delay left over, and cycles if it has an
/// interval (`IsCycle`, `FPoint`'s tolerant inequality to zero) or is done.
/// Cycling, it triggers each time `timeSum` reaches `intervalTimeConfig`
/// and keeps the rest.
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
    /// `BuffCycleController.PerformHitEffect` of each source of the skill's
    /// owner whose listener is `Hit`, after a hit of its skill in `slot`:
    /// `RegisterMechEvent` made it a hit effect of each skill
    /// `SkillDataModifier.AvaliableCheck` passes, and a source that
    /// `CanDisable` does nothing while the owner's technologies are disabled.
    /// `BuffSystem.AddBuff` then adds the buff, under the owner's side and
    /// as written by it, to every unit the hit struck, in the order it
    /// struck them, a dead one only when the buff summons; a construction
    /// takes none, the buff not reaching one. A
    /// Void Eye with Suppression Shots cuts a struck Fortress's range from
    /// 100 to 70, and a struck Rhino's melee reach not at all. On a second
    /// damage's hit (`secondary`) only a second damage's own source writes.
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
                // `BuffSystem.IsAvaliableWhenActorDead`: a buff that summons
                // or disables technology reaches a unit the hit killed.
                let reaches_the_dead = row.summons.is_some() || row.disables_technology;
                if (self.actors[&id].alive() || reaches_the_dead) && self.buff_reaches(id, &row)? {
                    self.write_buff(id, Some(source), team, &row, events)?;
                }
            }
            // `GetBuffRangeItem`: what the hit leaves where it lands, under
            // the owner's side, when what the skill fires at
            // (`attackTarget`, or its lock) stands on the ground.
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
    /// `FightSkill.CanDisableTargetTech` of the skill's registered hit providers.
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
                        && source.disables_technology
                        && (!secondary || source.on_second_damage)
                })
    }

    /// `BuffCycleController.OnBeHit` of each source of unit `id` whose
    /// listener is `BeHit`, as `FightMech.OnHitted` raises `OnMechBeHit`
    /// after a hit of `attacker`'s took what it took: a source that
    /// `CanDisable` does nothing while the unit's technologies are disabled,
    /// and one aimed at `OpponentUnits` reaches the attacker when it is a
    /// live unit. A buff that disables technology waits on the attacker's
    /// `BuffManager.AddBeHitDelayBuffInfo` until its next update; any other
    /// `BuffSystem.AddBuffByCheck` adds at once, as written by the unit hit.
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
        // `AddDisableTechnologyMark` called `DisableTechnologyBegin` on the
        // targets before the hit: an invincible unit is left unmarked.
        // `OnBeHit` returns for that mark when the incoming provider can
        // disable technology. The mark ends after this hit's dispatch.
        if can_disable_tech && !owner.invincible() {
            return Ok(());
        }
        // `OnBeHit` returns while `SuperDeploymentSystem.IsTravelling`
        // still holds, before selecting targets or queuing a reaction.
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
            if buff.disables_technology {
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

    /// `BuffManager.InvokeDelayAddBuff` as unit `id`'s `BuffManager.Update`
    /// ends: each buff queued on it, in the order it was queued, through
    /// `BuffSystem.DoAddBuff`, as written by the unit that queued it and
    /// under that unit's side, while it lives or when the buff reaches the
    /// dead; then the queue is emptied.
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
            let reaches_the_dead = row.summons.is_some() || row.disables_technology;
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

    /// `BuffCycleController.OnGetDamage` of each source of unit `id` whose
    /// listener is `GetDamage`, after `FightActor.ReduceLife` took life from
    /// it and invoked its `OnLifeChange`: a source that `CanDisable` does
    /// nothing while the unit's technologies are disabled, and
    /// `BuffSystem.AddBuffByCheck` adds the buff to the unit itself, as
    /// written by it, while it lives or when the buff reaches the dead. A
    /// Fire Badger with Counter-Fire hit while not travelling reaches 70 m further
    /// for the next 20 seconds.
    pub(in crate::fight) fn add_damaged_buffs(
        &mut self,
        id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let owner = &self.actors[&id];
        // `OnGetDamage` returns before selecting targets while its owner
        // is still in `SuperDeploymentSystem.IsTravelling`.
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
            // `BuffSystem.IsAvaliableWhenActorDead`.
            let reaches_the_dead = row.summons.is_some() || row.disables_technology;
            if (self.actors[&id].alive() || reaches_the_dead) && self.buff_reaches(id, &row)? {
                self.write_buff(id, Some(source), team, &row, events)?;
            }
        }
        Ok(())
    }
}

/// The `buffDatas` row a source adds, as `BuffManager.AddBuff` adds it.
fn buff_row(buff: &BuffSource) -> Result<BuffRow> {
    let step_ticks = u32::try_from(seconds_q32_to_steps(buff.step_q32))
        .map_err(|_| Error::new("a buff's step outlasts a fight"))?;
    Ok(BuffRow {
        buff_id: buff.buff_id,
        technology: false,
        clears_when_technologies_disabled: buff.clears_when_technologies_disabled,
        max_life_rate: buff.max_life_rate,
        summons: buff.summons,
        exclude_mechs: buff.exclude_mechs.clone(),
        stacking: buff.stacking.map(|stacking| StackRule {
            max: stacking.max,
            condition: stacking.condition,
            resets_on_projectile_hit: stacking.resets_on_projectile_hit,
        }),
        divide: buff.divide,
        additive: buff.additive,
        ticks: u32::try_from(seconds_q32_to_steps(buff.duration_q32))
            .map_err(|_| Error::new("a source's buff outlasts a fight"))?,
        step_ticks,
        source: SOURCE,
        entries: [
            (Index::MoveSpeed, buff.speed_rate),
            (Index::AttackDamage, buff.damage_rate),
            (Index::AmplifyDamage, buff.amplify_damage_rate),
        ]
        .into_iter()
        .filter(|&(_, rate)| rate != 0)
        .map(|(index, rate)| Entry {
            index,
            source: SOURCE,
            correction: super::tower::rate(rate),
        })
        // `attackRangeChangeRate`: a rate on the main skill's range.
        .chain((buff.attack_range_rate != 0).then(|| Entry {
            index: Index::AttackRange,
            source: SOURCE,
            correction: super::tower::rate(buff.attack_range_rate),
        }))
        // `extraAttackRangeChangeRate`: a rate on extra skills' range.
        .chain((buff.extra_attack_range_rate != 0).then(|| Entry {
            index: Index::ExtraAttackRange,
            source: SOURCE,
            correction: super::tower::rate(buff.extra_attack_range_rate),
        }))
        // `attackRangeChangeValue`: whole metres on the main skill's range.
        .chain((buff.attack_range_value != 0).then(|| Entry {
            index: Index::AttackRange,
            source: SOURCE,
            correction: crate::data::Correction::Value(
                buff.attack_range_value * crate::rules::SPACE_UNITS_PER_METER_SCALE,
            ),
        }))
        .collect(),
        disables_technology: buff.disables_technology,
        debuff: buff.debuff,
        probability: buff.probability,
        invincible: buff.invincible,
        disables_recover: buff.disables_recover,
        life_change_rate: buff.life_change_rate,
        current_life_rate: 0,
    })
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
