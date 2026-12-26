//! State-local skill hit subscriptions and death-triggered shared healing.
use super::*;

#[derive(Debug, Clone)]
struct History {
    window: u64,
    main: bool,
    extra: bool,
    remaining: BTreeMap<u64, u64>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct HitSubscriptions {
    active: BTreeMap<usize, History>,
    order: Vec<usize>,
    /// One response per synchronous target death notification.
    requested: Option<(u16, u32)>,
    healing: BTreeMap<u64, Vec<Event>>,
}

impl HitSubscriptions {
    pub(super) fn subscribe(
        &mut self,
        idx: usize,
        duration: i64,
        main: bool,
        extra: bool,
    ) -> Result<()> {
        let window = seconds_q32_to_steps(duration);
        if window == 0 || !(main || extra) {
            return Err(Error::new(
                "hit history requires a positive tick window and skill scope",
            ));
        }
        self.active.insert(
            idx,
            History {
                window,
                main,
                extra,
                remaining: BTreeMap::new(),
            },
        );
        self.order.push(idx);
        Ok(())
    }

    pub(super) fn unsubscribe(&mut self, idx: usize) {
        self.active.remove(&idx);
        self.order.retain(|&active| active != idx);
    }

    pub(super) fn request_share(&mut self, slot: u16, minimum: u32) -> Result<()> {
        if self.requested.replace((slot, minimum)).is_some() {
            return Err(Error::new("duplicate healing share for one target death"));
        }
        Ok(())
    }
}

impl Simulation {
    pub(in crate::fight) fn record_fsm_hits(
        &mut self,
        owner: u64,
        slot: u16,
        targets: &[FightActorRef],
    ) {
        if self.fsm.hits.active.is_empty() {
            return;
        }
        let Some(indices) = self.fsm.by_unit.get(&owner) else {
            return;
        };
        let actor = &self.actors[&owner];
        let slot = usize::from(slot);
        let (skill, _) = actor.skills.at_slot(slot);
        for &idx in indices.iter() {
            let Some(history) = self.fsm.hits.active.get_mut(&idx) else {
                continue;
            };
            if (history.extra
                && matches!(
                    skill,
                    SkillSlot::Extra(i)
                        if actor.skills.extras[i].rules.policy.modifiers.equipment
                            == mechcore_document::skills::EquipmentModifierScope::None
                ))
                || !actor.skill_modifier_scope_applies(slot, history.main, history.extra)
            {
                continue;
            }
            for target in targets {
                if let FightActorRef::Unit(id) = target {
                    history.remaining.insert(*id, history.window);
                }
            }
        }
    }

    pub(in crate::fight) fn expire_fsm_hits(&mut self) {
        for history in self.fsm.hits.active.values_mut() {
            history.remaining.retain(|_, remaining| {
                *remaining -= 1;
                *remaining != 0
            });
        }
    }

    /// Snapshot listeners first. A transition can unregister its own history.
    pub(in crate::fight) fn fsm_on_target_death(&mut self, dead: u64) -> Result<()> {
        let hits = &self.fsm.hits;
        let listeners = hits
            .order
            .iter()
            .copied()
            .filter(|idx| hits.active[idx].remaining.contains_key(&dead))
            .collect::<Vec<_>>();
        let mut groups = BTreeMap::<usize, Vec<(u64, u32)>>::new();
        for idx in listeners {
            self.dispatch_fsm_event(idx, FsmEvent::RecentTargetDeath)?;
            let Some((slot, minimum)) = self.fsm.hits.requested.take() else {
                continue;
            };
            // A claim consumes the hit even if the target died beyond reach.
            if let Some(history) = self.fsm.hits.active.get_mut(&idx) {
                history.remaining.remove(&dead);
            }
            let inst = &self.fsm.instances[idx];
            let machine = &self.fsm.behaviors.machines[inst.machine_idx];
            let tech = inst
                .binding
                .tech_id()
                .expect("level table requires a technology");
            let levels = &machine.tech_levels[&tech][usize::from(slot)];
            let radius = math::level_value(levels, self.actors[&dead].placement.level) << 32;
            if math::fpoint_less_or_equal(self.distance_2d(inst.unit, dead), radius) {
                groups
                    .entry(inst.machine_idx)
                    .or_default()
                    .push((inst.unit, minimum));
            }
        }
        for recipients in groups.into_values() {
            let count = i64::try_from(recipients.len()).expect("bounded by actor count");
            let share = self.actors[&dead].stats.max_life() / count;
            let mut events = Vec::new();
            for (unit, minimum) in recipients {
                self.add_life(unit, share.max(i64::from(minimum)), &mut events)?;
            }
            self.fsm
                .hits
                .healing
                .entry(dead)
                .or_default()
                .extend(events);
        }
        Ok(())
    }

    pub(in crate::fight) fn take_death_healing(&mut self, dead: u64) -> Vec<Event> {
        self.fsm.hits.healing.remove(&dead).unwrap_or_default()
    }
}
