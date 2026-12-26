//! Slot-control bindings, guards, value resolvers, and actions for `behaviors_v1`.

use super::*;
use crate::data::{Correction, Entry, Index};
use mechcore_document::{FsmPreemptKind, FsmSlotTarget};

/// Overlay source tag for life-threshold permanent preemptive self-buffs.
const PREEMPTIVE_SOURCE: &str = "preemptive";

impl Simulation {
    /// Resolves the [`SkillSlot`] owned by FSM instance `inst_idx`, if any.
    pub(super) fn resolve_bound_slot(&self, inst_idx: usize) -> Option<SkillSlot> {
        let inst = &self.fsm.instances[inst_idx];
        match inst.binding {
            FsmMatch::Skill(slot) => Some(slot),
            FsmMatch::Tech(tech_id) => self
                .actors
                .get(&inst.unit)?
                .skills
                .extras
                .iter()
                .position(|extra| extra.rules.technology == tech_id)
                .map(SkillSlot::Extra),
            FsmMatch::Buff(_) | FsmMatch::Unit | FsmMatch::Equipment(_) => None,
        }
    }

    /// Resolves a slot-control target (`Bound` or `Main`) for `inst_idx`.
    fn resolve_slot_target(&self, inst_idx: usize, target: FsmSlotTarget) -> Option<SkillSlot> {
        match target {
            FsmSlotTarget::Bound => self.resolve_bound_slot(inst_idx),
            FsmSlotTarget::Main => Some(SkillSlot::Main),
            FsmSlotTarget::Incompatible => None,
        }
    }

    /// Resolves skill-slot numeric expressions (`skill:trigger_count`,
    /// `skill:life_condition(var:...)`, `skill:life_below_q32`, `skill:transition_q32`).
    pub(super) fn slot_skill_value(&self, inst_idx: usize, val: CompiledValue) -> i64 {
        let inst = &self.fsm.instances[inst_idx];
        let Some(SkillSlot::Extra(extra_idx)) = self.resolve_bound_slot(inst_idx) else {
            return 0;
        };
        let extra = &self.actors[&inst.unit].skills.extras[extra_idx];
        match val {
            CompiledValue::SkillTriggerCount => extra
                .rules
                .rocket_punch
                .as_ref()
                .map_or(0, |punch| i64::from(punch.trigger_count)),
            CompiledValue::SkillLifeCondition(var_slot) => {
                let raw_idx = inst.vars[usize::from(var_slot)];
                extra
                    .rules
                    .rocket_punch
                    .as_ref()
                    .and_then(|punch| {
                        usize::try_from(raw_idx)
                            .ok()
                            .and_then(|i| punch.life_conditions.get(i))
                    })
                    .map_or(0, |&condition| crate::rules::readable_q32(condition))
            }
            CompiledValue::SkillLifeBelowQ32 => extra
                .rules
                .preemptive
                .as_ref()
                .and_then(|pre| pre.life_below)
                .map_or(0, crate::rules::metres_q32),
            CompiledValue::SkillTransitionQ32 => extra
                .rules
                .preemptive
                .as_ref()
                .and_then(|pre| pre.ammo_empty.as_ref())
                .map_or(0, |ammo| crate::rules::metres_q32(ammo.transition)),
            _ => unreachable!("slot skill value"),
        }
    }

    /// Evaluates slot/preemption/ammo/flag guards delegated from `eval_fsm_guard`.
    pub(super) fn slot_guard(&self, inst_idx: usize, guard: &CompiledGuard) -> bool {
        let unit = self.fsm.instances[inst_idx].unit;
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
            CompiledGuard::AmmoCmp { cmp, rhs } => self.actors.get(&unit).is_some_and(|actor| {
                actor.ammo.is_some_and(|rounds| {
                    compare(
                        *cmp,
                        i64::from(rounds),
                        self.resolve_fsm_value(inst_idx, *rhs),
                    )
                })
            }),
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
                self.dispatch_fsm_event(idx, FsmEvent::SlotEnterIdle)?;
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
                self.dispatch_fsm_event(idx, FsmEvent::SlotBlowCommitted)?;
            }
        }
        Ok(())
    }

    /// Dispatches `slot_cycle_completed` to all FSM instances on `unit`.
    pub(in crate::fight) fn fsm_slot_cycle_completed(
        &mut self,
        unit: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.dispatch_unit_events(unit, FsmEvent::SlotCycleCompleted, events)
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
    pub(super) fn exec_lock_slot(&mut self, inst_idx: usize, target: FsmSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        if target == FsmSlotTarget::Incompatible {
            let Some(SkillSlot::Extra(bound_idx)) = self.resolve_bound_slot(inst_idx) else {
                return;
            };
            let actor = self
                .actors
                .get_mut(&unit)
                .expect("actor identity is stable");
            let Some(incompatible) = actor.skills.extras[bound_idx]
                .rules
                .preemptive
                .as_ref()
                .and_then(|pre| pre.ammo_empty.as_ref())
                .map(|ammo| ammo.incompatible.clone())
            else {
                return;
            };
            for idx in 0..actor.skills.extras.len() {
                if incompatible.contains(&actor.skills.extras[idx].rules.skill) {
                    actor.skills.lock_slot(SkillSlot::Extra(idx));
                }
            }
            return;
        }
        let Some(slot) = self.resolve_slot_target(inst_idx, target) else {
            return;
        };
        if let Some(actor) = self.actors.get_mut(&unit) {
            actor.skills.lock_slot(slot);
        }
    }

    /// Unlocks the target slot addressed by `UnlockSlot`.
    pub(super) fn exec_unlock_slot(&mut self, inst_idx: usize, target: FsmSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(slot) = self.resolve_slot_target(inst_idx, target) else {
            return;
        };
        if let Some(actor) = self.actors.get_mut(&unit) {
            actor.skills.unlock_slot(slot);
        }
    }

    /// Resets a slot through lock -> unlock, clearing targets and search timer.
    pub(super) fn exec_reset_slot(&mut self, inst_idx: usize, target: FsmSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(slot) = self.resolve_slot_target(inst_idx, target) else {
            return;
        };
        if let Some(actor) = self.actors.get_mut(&unit) {
            actor.skills.reset_slot(slot);
        }
    }

    /// Transfers unit motion ownership to the addressed slot.
    pub(super) fn exec_set_motion_driver(&mut self, inst_idx: usize, target: FsmSlotTarget) {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(slot) = self.resolve_slot_target(inst_idx, target) else {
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

    /// Applies the bound `life_preemptive` extra skill's configured self-buff.
    pub(super) fn exec_apply_preemptive_buff(
        &mut self,
        inst_idx: usize,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let unit = self.fsm.instances[inst_idx].unit;
        let Some(SkillSlot::Extra(index)) = self.resolve_bound_slot(inst_idx) else {
            return Ok(());
        };
        let actor = &self.actors[&unit];
        let Some(mut spec) = actor.skills.extras[index]
            .rules
            .preemptive
            .as_ref()
            .and_then(|pre| pre.buff)
        else {
            return Err(Error::new(format!(
                "unit {unit}'s life-preemptive skill carries no self-buff"
            )));
        };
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
