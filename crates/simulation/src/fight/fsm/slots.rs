//! Slot-control bindings, guards, value resolvers, and actions for `behaviors_v1`.

use super::*;
use crate::data::{Correction, Entry, Index};
use mechcore_document::{CompiledSlotTarget, FsmPreemptKind};

/// Overlay source tag for inline FSM self-buffs.
const PREEMPTIVE_SOURCE: &str = "preemptive";

impl Simulation {
    /// Resolves the primary [`SkillSlot`] owned by FSM instance `inst_idx`, if any.
    pub(super) fn resolve_bound_slot(&self, inst_idx: usize) -> Option<SkillSlot> {
        let inst = &self.fsm.instances[inst_idx];
        match inst.binding {
            FsmMatch::Skill(slot) => Some(slot),
            FsmMatch::Slot => {
                let BehaviorBind::Slot { slot, .. } =
                    &self.fsm.behaviors.machines[inst.machine_idx].bind
                else {
                    return None;
                };
                let actor = self.actors.get(&inst.unit)?;
                if actor.rules.main_slot_id == *slot {
                    Some(SkillSlot::Main)
                } else {
                    actor
                        .skills
                        .extras
                        .iter()
                        .position(|extra| extra.rules.slot_id == *slot)
                        .map(SkillSlot::Extra)
                }
            }
            FsmMatch::Tech(tech_id) => self
                .actors
                .get(&inst.unit)?
                .skills
                .extras
                .iter()
                .position(|extra| extra.rules.technology == Some(tech_id))
                .map(SkillSlot::Extra),
            FsmMatch::Buff(_) | FsmMatch::Unit | FsmMatch::Equipment(_) => None,
        }
    }

    /// Resolves a slot-control target (`Bound`, `Main`, or `Named(idx)`) into
    /// all matching runtime [`SkillSlot`]s (supporting multi-subslot standalone
    /// slots cleanly).
    fn resolve_slot_targets(&self, inst_idx: usize, target: CompiledSlotTarget) -> Vec<SkillSlot> {
        match target {
            CompiledSlotTarget::Bound => self.resolve_bound_slot(inst_idx).into_iter().collect(),
            CompiledSlotTarget::Main => vec![SkillSlot::Main],
            CompiledSlotTarget::Named(name_idx) => {
                let inst = &self.fsm.instances[inst_idx];
                let Some(name) = self.fsm.behaviors.machines[inst.machine_idx]
                    .slot_names
                    .get(usize::from(name_idx))
                else {
                    return Vec::new();
                };
                let Some(actor) = self.actors.get(&inst.unit) else {
                    return Vec::new();
                };
                if actor.rules.main_slot_id == *name {
                    vec![SkillSlot::Main]
                } else {
                    actor
                        .skills
                        .extras
                        .iter()
                        .enumerate()
                        .filter(|(_, extra)| extra.rules.slot_id == *name)
                        .map(|(index, _)| SkillSlot::Extra(index))
                        .collect()
                }
            }
        }
    }

    /// Evaluates slot/preemption/flag guards delegated from `eval_fsm_guard`.
    pub(super) fn slot_guard(
        &self,
        inst_idx: usize,
        guard: &CompiledGuard,
        source_slot: Option<EventSlot>,
    ) -> bool {
        let inst = &self.fsm.instances[inst_idx];
        let unit = inst.unit;
        match guard {
            CompiledGuard::TruncLifeRatioLe(ratio) => {
                let Some(actor) = self.actors.get(&unit) else {
                    return false;
                };
                let max_life = actor.stats.max_life();
                if !actor.alive() || max_life <= 0 {
                    return false;
                }
                let Ok(share_q32) =
                    i64::try_from((i128::from(actor.life) << 32) / i128::from(max_life))
                else {
                    return false;
                };
                fpoint_less_or_equal(share_q32, self.resolve_fsm_value(inst_idx, *ratio))
            }
            CompiledGuard::CanPreempt => self
                .actors
                .get(&unit)
                .is_some_and(|actor| actor.skills.can_preempt()),
            CompiledGuard::HasPermanentPreemption => self
                .actors
                .get(&unit)
                .is_some_and(|actor| actor.skills.has_permanent_preemption()),
            CompiledGuard::MainAtRest => self.main_skill_at_rest(unit),
            CompiledGuard::SlotTargetInRange => self.fsm_slot_target_in_range(inst_idx),
            CompiledGuard::HasSlot(target) => {
                let Some(actor) = self.actors.get(&unit) else {
                    return false;
                };
                match target {
                    CompiledSlotTarget::Bound => {
                        self.resolve_bound_slot(inst_idx).is_some()
                            || matches!(inst.binding, FsmMatch::Tech(tid) if actor
                                .placement
                                .effects
                                .extra_weapons
                                .iter()
                                .any(|weapon| weapon.rules.technology == Some(tid)))
                    }
                    CompiledSlotTarget::Main => true,
                    CompiledSlotTarget::Named(name_idx) => self.fsm.behaviors.machines
                        [inst.machine_idx]
                        .slot_names
                        .get(usize::from(*name_idx))
                        .is_some_and(|name| {
                            actor.rules.main_slot_id == *name
                                || actor
                                    .placement
                                    .effects
                                    .extra_weapons
                                    .iter()
                                    .any(|weapon| weapon.rules.slot_id == *name)
                        }),
                }
            }
            CompiledGuard::EventSlotIs(target) => {
                let Some(source) = source_slot else {
                    return false;
                };
                let Some(actor) = self.actors.get(&unit) else {
                    return false;
                };
                match target {
                    CompiledSlotTarget::Bound => self
                        .resolve_bound_slot(inst_idx)
                        .is_some_and(|bound| source == EventSlot::Skill(bound)),
                    CompiledSlotTarget::Main => source == EventSlot::Skill(SkillSlot::Main),
                    CompiledSlotTarget::Named(name_idx) => {
                        let Some(name) = self.fsm.behaviors.machines[inst.machine_idx]
                            .slot_names
                            .get(usize::from(*name_idx))
                        else {
                            return false;
                        };
                        let source_name = match source {
                            EventSlot::Skill(SkillSlot::Main) => {
                                Some(actor.rules.main_slot_id.as_str())
                            }
                            EventSlot::Skill(SkillSlot::Extra(index)) => actor
                                .skills
                                .extras
                                .get(index)
                                .map(|extra| extra.rules.slot_id.as_str()),
                            EventSlot::JoinedExtra(index) => actor
                                .placement
                                .effects
                                .extra_weapons
                                .get(index)
                                .map(|weapon| weapon.rules.slot_id.as_str()),
                        };
                        source_name == Some(name.as_str())
                    }
                }
            }
            CompiledGuard::FlagIsTrue(flag) => self.resolve_fsm_value(inst_idx, *flag) != 0,
            _ => unreachable!("slot guard"),
        }
    }

    /// Evaluates `slot_target_in_range` for `inst_idx`.
    pub(super) fn fsm_slot_target_in_range(&self, inst_idx: usize) -> bool {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(slot) = self.resolve_bound_slot(inst_idx) else {
            return false;
        };
        let skill_ref = SkillRef {
            owner: FightActorRef::Unit(unit),
            slot,
        };
        self.skill(skill_ref)
            .attack_target()
            .is_some_and(|target| self.target_in_attack_range(skill_ref, target))
    }

    /// Returns whether `skill_ref` has an attached FSM handling `slot_start_check`.
    pub(in crate::fight) fn fsm_slot_has_start_check(&self, skill_ref: SkillRef) -> bool {
        let FightActorRef::Unit(unit) = skill_ref.owner else {
            return false;
        };
        let Some(indices) = self.fsm.by_unit.get(&unit) else {
            return false;
        };
        indices.iter().any(|&idx| {
            self.resolve_bound_slot(idx) == Some(skill_ref.slot)
                && self.fsm.behaviors.machines[self.fsm.instances[idx].machine_idx]
                    .transitions
                    .iter()
                    .any(|tr| tr.on == FsmEvent::SlotStartCheck)
        })
    }

    /// Runs a synchronous `slot_start_check` for `skill_ref`; defaults to `false`
    /// unless a matching transition executes `authorize_slot_start`.
    pub(in crate::fight) fn fsm_slot_start_check(&mut self, skill_ref: SkillRef) -> bool {
        let FightActorRef::Unit(unit) = skill_ref.owner else {
            return false;
        };
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return false;
        };
        let mut authorized = false;
        for &idx in indices.iter() {
            if self.resolve_bound_slot(idx) != Some(skill_ref.slot) {
                continue;
            }
            let mut context = self.event_context(
                unit,
                FsmEvent::SlotStartCheck,
                Some(ActionContext::SlotStartCheck(&mut authorized)),
            );
            context.source_slot = Some(EventSlot::Skill(skill_ref.slot));
            if self.dispatch_with_context(idx, &mut context).is_err() {
                return false;
            }
        }
        authorized
    }

    /// Dispatches `slot_leave_idle` to FSM instances bound to `skill_ref.slot`.
    pub(in crate::fight) fn fsm_slot_leave_idle(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let FightActorRef::Unit(unit) = skill_ref.owner else {
            return Ok(());
        };
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        for &idx in indices.iter() {
            if self.resolve_bound_slot(idx) != Some(skill_ref.slot) {
                continue;
            }
            let mut context = self.event_context(
                unit,
                FsmEvent::SlotLeaveIdle,
                Some(ActionContext::SlotLeaveIdle(target_search_order)),
            );
            context.source_slot = Some(EventSlot::Skill(skill_ref.slot));
            self.dispatch_with_context(idx, &mut context)?;
        }
        Ok(())
    }

    /// Dispatches `slot_enter_idle` to FSM instances bound to `slot`.
    pub(in crate::fight) fn fsm_slot_enter_idle(
        &mut self,
        unit: u64,
        slot: SkillSlot,
    ) -> Result<()> {
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        for &idx in indices.iter() {
            if self.resolve_bound_slot(idx) == Some(slot) {
                let mut context = self.event_context(unit, FsmEvent::SlotEnterIdle, None);
                context.source_slot = Some(EventSlot::Skill(slot));
                self.dispatch_with_context(idx, &mut context)?;
            }
        }
        Ok(())
    }

    /// Dispatches `slot_blow_committed` to FSM instances bound to `slot`.
    pub(in crate::fight) fn fsm_slot_blow_committed(
        &mut self,
        unit: u64,
        slot: SkillSlot,
    ) -> Result<()> {
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        for &idx in indices.iter() {
            if self.resolve_bound_slot(idx) == Some(slot) {
                let mut context = self.event_context(unit, FsmEvent::SlotBlowCommitted, None);
                context.source_slot = Some(EventSlot::Skill(slot));
                self.dispatch_with_context(idx, &mut context)?;
            }
        }
        Ok(())
    }

    /// Dispatches `slot_cycle_completed` to listening FSM instances on `unit`.
    pub(in crate::fight) fn fsm_slot_cycle_completed(
        &mut self,
        unit: u64,
        slot: SkillSlot,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(indices) = self.fsm.slot_cycle_listeners.get(&unit).cloned() else {
            return Ok(());
        };
        for &idx in indices.iter() {
            let mut context = self.event_context(
                unit,
                FsmEvent::SlotCycleCompleted,
                Some(ActionContext::Events(events)),
            );
            context.source_slot = Some(EventSlot::Skill(slot));
            self.dispatch_with_context(idx, &mut context)?;
        }
        Ok(())
    }

    /// Dispatches `preemptive_check` at the end of skill updates before motion.
    pub(in crate::fight) fn fsm_preemptive_check(
        &mut self,
        unit: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.dispatch_unit_events(unit, FsmEvent::PreemptiveCheck, events)
    }

    fn dispatch_unit_events(
        &mut self,
        unit: u64,
        event: FsmEvent,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        for &idx in indices.iter() {
            let mut context = self.event_context(unit, event, Some(ActionContext::Events(events)));
            self.dispatch_with_context(idx, &mut context)?;
        }
        Ok(())
    }

    /// Executes `try_preempt` for the bound extra slot, refreshing its target
    /// lock on transient activation from `slot_leave_idle`.
    pub(super) fn exec_try_preempt(
        &mut self,
        inst_idx: usize,
        kind: FsmPreemptKind,
        context: &mut EventContext<'_>,
    ) -> Result<()> {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(SkillSlot::Extra(index)) = self.resolve_bound_slot(inst_idx) else {
            return Ok(());
        };
        let mapped = match kind {
            FsmPreemptKind::Transient => super::skill::PreemptionKind::Transient,
            FsmPreemptKind::Permanent => super::skill::PreemptionKind::Permanent,
        };
        let acquired = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable")
            .skills
            .try_preempt(super::skill::PreemptionHolder::Extra(index), mapped);
        if acquired
            && kind == FsmPreemptKind::Transient
            && let Some(ActionContext::SlotLeaveIdle(order)) = context.action
        {
            let skill_ref = SkillRef {
                owner: FightActorRef::Unit(unit),
                slot: SkillSlot::Extra(index),
            };
            self.search_skill_lock_target(skill_ref, order)?;
        }
        Ok(())
    }

    /// Releases a transient preemption lease owned by `inst_idx`'s bound slot.
    pub(super) fn exec_release_preemption(&mut self, inst_idx: usize) {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(SkillSlot::Extra(index)) = self.resolve_bound_slot(inst_idx) else {
            return;
        };
        if let Some(actor) = self.actors.get_mut(&unit) {
            actor
                .skills
                .release_preemption(super::skill::PreemptionHolder::Extra(index));
        }
    }

    /// Locks the target slot(s) addressed by `LockSlot`.
    pub(super) fn exec_lock_slot(&mut self, inst_idx: usize, target: CompiledSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let slots = self.resolve_slot_targets(inst_idx, target);
        if let Some(actor) = self.actors.get_mut(&unit) {
            for slot in slots {
                actor.skills.lock_slot(slot);
            }
        }
    }

    /// Unlocks the target slot(s) addressed by `UnlockSlot`.
    pub(super) fn exec_unlock_slot(&mut self, inst_idx: usize, target: CompiledSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let slots = self.resolve_slot_targets(inst_idx, target);
        if let Some(actor) = self.actors.get_mut(&unit) {
            for slot in slots {
                actor.skills.unlock_slot(slot);
            }
        }
    }

    /// Resets the target slot(s) through lock -> unlock, clearing targets and search timer.
    pub(super) fn exec_reset_slot(&mut self, inst_idx: usize, target: CompiledSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let slots = self.resolve_slot_targets(inst_idx, target);
        if let Some(actor) = self.actors.get_mut(&unit) {
            for slot in slots {
                actor.skills.reset_slot(slot);
            }
        }
    }

    /// Transfers unit motion ownership to the addressed slot.
    pub(super) fn exec_set_motion_driver(&mut self, inst_idx: usize, target: CompiledSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(&slot) = self.resolve_slot_targets(inst_idx, target).first() else {
            return;
        };
        if let Some(actor) = self.actors.get_mut(&unit) {
            actor.motion.attacker = slot;
        }
    }

    /// Enables or disables independent turret body rotation on `unit`.
    pub(super) fn exec_set_body_enabled(&mut self, unit: u64, enabled: bool) {
        let Some(actor) = self.actors.get_mut(&unit) else {
            return;
        };
        if enabled {
            actor.body_disabled = false;
        } else {
            let body = actor.body_rotation_q32;
            if actor.has_body()
                && let Some(weapon) = actor.skills.main.weapon_rotations_q32.first_mut()
            {
                *weapon = body;
            }
            actor.body_disabled = true;
        }
    }

    /// Restores `max_life * max_life_rate_q32` life on `unit`.
    pub(super) fn exec_restore_life(
        &mut self,
        unit: u64,
        max_life_rate_q32: i64,
        ignore_disable: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let max_life = self.actors[&unit].stats.max_life();
        let amount = if max_life_rate_q32 == Q32_ONE {
            max_life
        } else {
            q32_mul(max_life << 32, max_life_rate_q32) >> 32
        };
        if ignore_disable {
            self.force_add_life(unit, amount);
            Ok(())
        } else {
            self.add_life(unit, amount, events)
        }
    }

    /// Applies an inline `behaviors_v1` self-buff stored in `machine.self_buffs[buff_idx]`.
    pub(super) fn exec_apply_self_buff(
        &mut self,
        inst_idx: usize,
        buff_idx: u16,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let inst = &self.fsm.instances[inst_idx];
        let unit = inst.unit;
        let raw_buff = self.fsm.behaviors.machines[inst.machine_idx]
            .self_buffs
            .get(usize::from(buff_idx))
            .copied()
            .ok_or_else(|| Error::new(format!("missing inline self-buff slot {buff_idx}")))?;
        let mut spec = crate::rules::BuffSpec::from_fsm_buff(&raw_buff);
        let actor = &self.actors[&unit];
        let team = actor.placement.team;
        let object = actor.object_ref();
        spec.disables_technology = false;
        spec.life_change_rate = 0;
        let row = super::tower::BuffRow::from_spec(
            spec,
            u32::try_from(seconds_q32_to_steps(spec.duration_q32)).unwrap_or(u32::MAX),
            u32::try_from(seconds_q32_to_steps(spec.step_q32)).unwrap_or(u32::MAX),
            PREEMPTIVE_SOURCE,
            [
                Correction::Value(
                    spec.move_speed_value * crate::rules::SPACE_UNITS_PER_METER_SCALE,
                ),
                super::tower::rate(spec.move_speed_rate),
            ]
            .into_iter()
            .filter(|correction| !correction.neutral())
            .map(|correction| Entry {
                index: Index::MoveSpeed,
                source: PREEMPTIVE_SOURCE.into(),
                correction,
            })
            .collect(),
        );
        self.write_buff(unit, Some(object), team, &row, events)
    }
}
