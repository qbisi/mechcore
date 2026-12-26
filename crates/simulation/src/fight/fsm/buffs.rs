//! One isolated machine per modifier source. Source indices follow the
//! prepared technology/equipment order, even for identical buff IDs.
use super::*;
use crate::modifier::{BuffReach, BuffSource, BuffTrigger};
use mechcore_document::behaviors::{BuffTarget, BuffTriggerKind};
use tower::{BuffRow, StackRule};

#[derive(Debug, Clone)]
pub(in crate::fight) struct BuffSlot {
    idx: usize,
    enabled: bool,
    members: Vec<u64>,
}

type SearchOrder = BTreeMap<u32, Vec<FightActorRef>>;

#[derive(Clone, Copy)]
enum Input<'a> {
    Tick(&'a SearchOrder),
    Hit {
        slot: u16,
        targets: &'a [FightActorRef],
        center: (i64, i64, i64),
    },
    Counter(u64),
    Damaged,
}

pub(super) struct BuffContext<'a> {
    input: Input<'a>,
    events: &'a mut Vec<Event>,
}

impl FsmInstance {
    fn source_index(&self) -> usize {
        let FsmMatch::Buff(index) = self.binding else {
            unreachable!("validated buff binding")
        };
        index
    }
}

impl Simulation {
    pub(in crate::fight) fn enter_buff_sources(&mut self) -> Result<()> {
        let units = self
            .actors
            .iter()
            .filter_map(|(&id, a)| (!a.placement.effects.buff_sources.is_empty()).then_some(id))
            .collect::<Vec<_>>();
        for unit in units {
            self.bind_buff_sources(unit)?;
            self.notify_buff_sources(unit, FsmEvent::FightStart)?;
        }
        Ok(())
    }

    pub(in crate::fight) fn join_buff_sources(&mut self, unit: u64) -> Result<()> {
        self.bind_buff_sources(unit)?;
        self.notify_buff_sources(unit, FsmEvent::MidJoin)
    }

    fn bind_buff_sources(&mut self, unit: u64) -> Result<()> {
        let actor = &self.actors[&unit];
        let count = actor.placement.effects.buff_sources.len();
        if count == 0 || !actor.buff_slots.is_empty() {
            return Ok(());
        }
        let machine = self
            .fsm
            .behaviors
            .machines
            .iter()
            .position(|m| matches!(m.bind, BehaviorBind::BuffSource))
            .ok_or_else(|| Error::new("buff sources require a buff_source behavior"))?;
        let team = actor.original_team;
        let mut slots = Vec::with_capacity(count);
        for i in 0..count {
            let idx = self.push_instance(unit, machine, FsmMatch::Buff(i));
            slots.push(BuffSlot {
                idx,
                enabled: true,
                members: Vec::new(),
            });
            if matches!(
                self.actors[&unit].placement.effects.buff_sources[i].trigger,
                BuffTrigger::All(_) | BuffTrigger::Around(_)
            ) {
                let key = (team, unit, idx);
                let pos = self.fsm.buff_order.partition_point(|k| *k < key);
                self.fsm.buff_order.insert(pos, key);
            }
        }
        self.actors.get_mut(&unit).expect("stable unit").buff_slots = slots;
        Ok(())
    }

    pub(in crate::fight) fn notify_buff_sources(
        &mut self,
        unit: u64,
        event: FsmEvent,
    ) -> Result<()> {
        for i in 0..self.actors[&unit].buff_slots.len() {
            let idx = self.actors[&unit].buff_slots[i].idx;
            self.dispatch_fsm_event(idx, event)?;
        }
        Ok(())
    }

    pub(super) fn set_buff_enabled(&mut self, idx: usize, enabled: bool) {
        let inst = &self.fsm.instances[idx];
        let actor = self.actors.get_mut(&inst.unit).expect("stable unit");
        actor.buff_slots[inst.source_index()].enabled = enabled;
    }

    pub(super) fn buff_guard(&self, idx: usize, guard: &CompiledGuard) -> bool {
        let inst = &self.fsm.instances[idx];
        let actor = &self.actors[&inst.unit];
        let index = inst.source_index();
        let source = &actor.placement.effects.buff_sources[index];
        match guard {
            CompiledGuard::BuffDisablesTechnology => source.spec.disables_technology,
            CompiledGuard::BuffEnabled => actor.buff_slots[index].enabled,
            CompiledGuard::BuffSwitchable => source.can_disable,
            CompiledGuard::BuffUnitOwned => source.mech_unit_owned,
            CompiledGuard::BuffRepeats => {
                matches!(source.trigger, BuffTrigger::All(all) if !math::fpoint_equal(all.interval_q32, 0))
            }
            CompiledGuard::BuffTriggerIs { trigger } => matches!(
                (source.trigger, trigger),
                (BuffTrigger::All(_), BuffTriggerKind::All)
                    | (BuffTrigger::Around(_), BuffTriggerKind::Around)
                    | (BuffTrigger::Hit, BuffTriggerKind::Hit)
                    | (BuffTrigger::BeHit, BuffTriggerKind::BeHit)
                    | (BuffTrigger::Damaged, BuffTriggerKind::Damaged)
            ),
            _ => unreachable!("source guard"),
        }
    }

    pub(super) fn buff_steps(&self, idx: usize, value: CompiledValue) -> i64 {
        let inst = &self.fsm.instances[idx];
        let source = &self.actors[&inst.unit].placement.effects.buff_sources[inst.source_index()];
        let BuffTrigger::All(all) = source.trigger else {
            return 0;
        };
        let time = if value == CompiledValue::BuffDelaySteps {
            all.delay_q32
        } else {
            all.interval_q32
        };
        i64::from(u32::try_from(seconds_q32_to_steps(time)).unwrap_or(u32::MAX))
    }

    fn dispatch_buff(
        &mut self,
        idx: usize,
        input: Input<'_>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let event = match input {
            Input::Tick(_) => FsmEvent::BuffTick,
            Input::Hit { .. } => FsmEvent::BuffHit,
            Input::Counter(_) => FsmEvent::BuffCounter,
            Input::Damaged => FsmEvent::BuffDamaged,
        };
        let mut context = self.event_context(
            self.fsm.instances[idx].unit,
            event,
            Some(ActionContext::Buff(BuffContext { input, events })),
        );
        self.dispatch_with_context(idx, &mut context)
    }

    /// Keep original team and source order. A timer kill earlier this tick
    /// only deactivates its provider during deferred death cleanup.
    pub(in crate::fight) fn step_buff_sources(
        &mut self,
        order: &SearchOrder,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        for pos in 0..self.fsm.buff_order.len() {
            let idx = self.fsm.buff_order[pos].2;
            self.dispatch_buff(idx, Input::Tick(order), events)?;
        }
        Ok(())
    }

    pub(super) fn apply_source_buff(
        &mut self,
        idx: usize,
        target: BuffTarget,
        ctx: &mut BuffContext<'_>,
    ) -> Result<()> {
        let inst = &self.fsm.instances[idx];
        let id = inst.unit;
        let index = inst.source_index();
        let actor = &self.actors[&id];
        let team = actor.placement.team;
        let owner = actor.object_ref();
        let buff = actor.placement.effects.buff_sources[index].clone();
        let mut hit = None;
        let targets = match (target, ctx.input) {
            (BuffTarget::Configured, Input::Tick(order)) => match buff.trigger {
                BuffTrigger::All(all) => all
                    .reach
                    .map_or_else(|| vec![id], |reach| self.units_reached(id, &reach, order)),
                _ => return Err(Error::new("configured targets require a timed buff")),
            },
            (BuffTarget::Members, Input::Tick(order)) => {
                let BuffTrigger::Around(reach) = buff.trigger else {
                    return Err(Error::new("member tracking requires a range buff"));
                };
                let members = std::mem::take(
                    &mut self.actors.get_mut(&id).expect("stable unit").buff_slots[index].members,
                );
                let members = self.select_in_reach(id, &reach, members, order);
                self.actors.get_mut(&id).expect("stable unit").buff_slots[index]
                    .members
                    .clone_from(&members);
                members
            }
            (BuffTarget::Attacker, Input::Counter(attacker)) => vec![attacker],
            (BuffTarget::DeferredAttacker, Input::Counter(attacker)) => {
                self.actors
                    .get_mut(&attacker)
                    .expect("stable attacker")
                    .delayed_buffs
                    .push((id, buff));
                return Ok(());
            }
            (BuffTarget::Owner, Input::Damaged) => vec![id],
            (
                BuffTarget::HitUnits,
                Input::Hit {
                    slot,
                    targets,
                    center,
                },
            ) => {
                hit = Some((slot, center));
                targets
                    .iter()
                    .filter_map(|target| target.unit_id())
                    .collect()
            }
            _ => unreachable!("validated buff target"),
        };
        let row = buff_row(&buff)?;
        let allow_dead = matches!(ctx.input, Input::Tick(_) | Input::Counter(_))
            || row.summons.is_some()
            || row.spec.disables_technology;
        for target in targets {
            if (allow_dead || self.actors[&target].alive()) && self.buff_reaches(target, &row)? {
                self.write_buff(target, Some(owner), team, &row, ctx.events)?;
            }
        }
        if let Some((slot, center)) = hit
            && let Some(terrain) = buff.range_item
        {
            let skill = self.skill(self.skill_at_slot(FightActorRef::Unit(id), usize::from(slot)));
            let aimed = skill.attack_target().or(skill.lock_target);
            if aimed.is_some_and(|aimed| self.domain_of(aimed) == UnitDomain::Ground) {
                self.add_terrain(
                    (team, &format!("unit {id}")),
                    team,
                    terrain,
                    center,
                    mechcore_mcfr::TerrainOrigin::Unit { owner },
                )?;
            }
        }
        Ok(())
    }

    /// Refreshes the member list of an `Around` cycle: drops units no longer
    /// in reach, preserves order of continuing members, and appends newly
    /// reached units. Every retained member triggers on each tick after warm-up.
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

        if !owner.corrected_skill_slots().contains(&usize::from(slot)) {
            return Ok(());
        }
        // Snapshot the eligible registrations before the first write can disable a provider.
        let indices = owner
            .placement
            .effects
            .buff_sources
            .iter()
            .zip(&owner.buff_slots)
            .filter(|(source, _)| {
                source.trigger == BuffTrigger::Hit
                    && (!(secondary || secondary_sources_only) || source.on_second_damage)
                    && (secondary_sources_only
                        || !source.on_second_damage
                        || owner.secondary_buff_origin_registered)
            })
            .map(|(_, binding)| binding.idx)
            .collect::<Vec<_>>();
        for idx in indices {
            self.dispatch_buff(
                idx,
                Input::Hit {
                    slot,
                    targets,
                    center,
                },
                events,
            )?;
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
                    owner.buff_slots.get(index).is_some_and(|slot| slot.enabled)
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

        if attacker.kind != ObjectKind::Unit
            || !self.actors.get(&attacker.id).is_some_and(Actor::alive)
        {
            return Ok(());
        }
        self.dispatch_reactive_sources(id, BuffTrigger::BeHit, Input::Counter(attacker.id), events)
    }

    fn dispatch_reactive_sources(
        &mut self,
        id: u64,
        trigger: BuffTrigger,
        input: Input<'_>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = &self.actors[&id];
        for index in 0..actor.buff_slots.len() {
            let actor = &self.actors[&id];
            if actor.placement.effects.buff_sources[index].trigger == trigger {
                self.dispatch_buff(actor.buff_slots[index].idx, input, events)?;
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
        self.dispatch_reactive_sources(id, BuffTrigger::Damaged, Input::Damaged, events)
    }
}

const SOURCE: &str = "BuffEffectProvider";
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
