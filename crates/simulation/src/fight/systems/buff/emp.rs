//! Buff immunity queries, ref-counted EMP suppression, slow-overlay gating,
//! and skill attack-interval refresh for [`BuffState`].

use mechcore_mcfr::{BuffRemovedReason, Event, ObjectKind, ObjectRef};

use crate::{
    Result,
    data::Channel,
    fight::{FightActorRef, Skill, SkillKind, math::seconds_q32_to_steps},
    modifier::TECH_MODIFIER_SOURCE,
};

use super::{Simulation, buff_removed};

impl Simulation {
    /// Returns whether `unit_id` currently has an active immunity blocking
    /// control-beam conversion.
    pub(in crate::fight) fn unit_ignores_control_beam(&self, unit_id: u64) -> bool {
        let Some(list) = self.buffs.immunities.get(&unit_id) else {
            return false;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        list.iter()
            .any(|imm| imm.ignore_control_beam && (!imm.affected_by_emp() || !tech_disabled))
    }

    /// Returns whether `unit_id` currently has an active immunity blocking
    /// buff-applied move-speed impairments.
    pub(in crate::fight) fn unit_ignores_buff_slow(&self, unit_id: u64) -> bool {
        let Some(list) = self.buffs.immunities.get(&unit_id) else {
            return false;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        list.iter()
            .any(|imm| imm.ignore_buff_slow && (!imm.affected_by_emp() || !tech_disabled))
    }

    /// Returns whether `unit_id` currently has an active `invincible` buff
    /// (such as photon coating / photon emission).
    pub(in crate::fight) fn unit_is_invincible(&self, unit_id: u64) -> bool {
        self.actors
            .get(&unit_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.invincible))
    }

    /// Checks whether an active `BuffImmunity` explicitly blocks `buff_id`
    /// (prior to any RNG probability draw).
    pub(super) fn unit_explicitly_ignores_buff(
        &self,
        unit_id: u64,
        buff_id: u32,
        debuff: bool,
        disable_technology: bool,
        is_tower_loss: bool,
    ) -> bool {
        let Some(list) = self.buffs.immunities.get(&unit_id) else {
            return false;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        list.iter().any(|imm| {
            if imm.affected_by_emp() && tech_disabled {
                return false;
            }
            (imm.ignore_tower_loss_buffs && is_tower_loss)
                || (imm.ignore_emp_buffs && disable_technology)
                || (imm.ignore_debuffs && debuff)
                || imm.ignore_buff_ids.contains(&buff_id)
        })
    }

    /// Synchronizes ref-counted `disable_recover` status for `actor_id` from
    /// its active buffs.
    pub(super) fn sync_unit_recover_disabled(&mut self, actor_id: u64) {
        let disabled = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.disable_recover));
        self.damage_rules.set_recover_disabled(actor_id, disabled);
    }

    /// Synchronizes global EMP (`disable_technology`) status for `actor_id`
    /// across every simulation subsystem whenever an EMP buff enters or leaves.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn sync_unit_emp_state(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let was_disabled = self.is_tech_disabled(actor_id);
        let now_disabled = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.disable_technology));
        if now_disabled == was_disabled {
            return Ok(());
        }
        let is_projectile_attacker = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.skills.main.kind == SkillKind::Projectile);
        let prev_projectile_count = is_projectile_attacker
            .then(|| {
                self.attacker(FightActorRef::Unit(actor_id))
                    .map(|attacker| attacker.projectile_count())
            })
            .flatten();
        self.damage_rules.set_tech_disabled(actor_id, now_disabled);

        // 1. Clear self-applied buffs flagged `clear_on_emp` when disabling.
        if now_disabled {
            let self_ref = ObjectRef::new(ObjectKind::Unit, actor_id);
            let mut cleared = Vec::new();
            {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                for index in (0..actor.buffs.len()).rev() {
                    let b = &actor.buffs[index];
                    if b.clear_on_emp && !b.disable_technology && b.source_actor == Some(self_ref) {
                        let removed = actor.buffs.remove(index);
                        actor.withdraw_buff(&removed);
                        cleared.push(removed.buff_id);
                    }
                }
            }
            for buff_id in cleared {
                events.push(buff_removed(
                    self_ref,
                    buff_id,
                    BuffRemovedReason::TechnologyDisabled,
                ));
            }
            self.sync_unit_recover_disabled(actor_id);
        }

        // 2. Suspend or restore non-emp_immune unit technology stat overlays.
        if now_disabled {
            let (unit_taken, skill_taken) = {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                (
                    actor
                        .stats
                        .overlays
                        .channel(Channel::Unit)
                        .take_source(TECH_MODIFIER_SOURCE),
                    actor
                        .stats
                        .overlays
                        .channel(Channel::Skill)
                        .take_source(TECH_MODIFIER_SOURCE),
                )
            };
            if !unit_taken.is_empty() || !skill_taken.is_empty() {
                self.buffs
                    .suspended_tech_overlays
                    .insert(actor_id, (unit_taken, skill_taken));
            }
        } else {
            self.restore_tech_overlays(actor_id);
        }

        // 3. Reconcile buff-slow overlays if a tech slow-immunity flipped, then
        //    recompute derived stats and proportional life immediately so
        //    downstream subsystems (such as squad-link stat refreshes) never
        //    observe an unscaled life > max_life after tech overlays drop.
        self.sync_buff_slow_overlays(actor_id);
        {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.refresh_life_data()?;
        }

        // 4. Notify L3 behaviors and shields (BehaviorSystem::set_tech_disabled
        //    also calls set_shield_tech_disabled).
        self.set_tech_disabled(actor_id, now_disabled)?;

        // 5. Notify proximity squad links, interceptors, periodic buff sources, and siege.
        if now_disabled {
            self.on_squad_link_tech_disabled(actor_id)?;
            self.on_interceptor_tech_disabled(actor_id);
            self.on_siege_tech_disabled(actor_id);
        } else {
            self.on_squad_link_tech_enabled(actor_id)?;
        }
        self.on_periodic_buff_sources_tech_disabled(actor_id, now_disabled);
        self.prune_move_tracker_if_unused(actor_id);

        // 6. Recompute derived stats (and proportional life) for any secondary
        //    overlay changes and refresh skill attack intervals to plain
        //    un-staggered durations without resetting elapsed attack clocks.
        {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.refresh_life_data()?;
        }
        if self.buffs.emp_tech_units.contains(&actor_id) {
            self.refresh_skill_attack_intervals_for_emp(actor_id);
        }
        let next_projectile_count = is_projectile_attacker
            .then(|| {
                self.attacker(FightActorRef::Unit(actor_id))
                    .map(|attacker| attacker.projectile_count())
            })
            .flatten();
        if prev_projectile_count != next_projectile_count {
            let main = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("EMP target exists")
                .skills
                .main;
            for slot in 0..main.group_size().max(1) {
                main.group_skill_mut(slot).performer.restart_burst();
            }
        }
        Ok(())
    }

    pub(super) fn restore_tech_overlays(&mut self, actor_id: u64) {
        if let Some((unit_saved, skill_saved)) =
            self.buffs.suspended_tech_overlays.remove(&actor_id)
        {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor
                .stats
                .overlays
                .channel(Channel::Unit)
                .restore_entries(unit_saved);
            actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .restore_entries(skill_saved);
        }
    }

    /// Reconciles `slow_entries` of every running buff on `actor_id` with its
    /// current `unit_ignores_buff_slow` state.
    pub(super) fn sync_buff_slow_overlays(&mut self, actor_id: u64) {
        let ignores_slow = self.unit_ignores_buff_slow(actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        for buff in &mut actor.buffs {
            if buff.slow_entries.is_empty() {
                continue;
            }
            if ignores_slow && buff.slow_applied {
                let channel = actor.stats.overlays.channel(Channel::Buff);
                for entry in &buff.slow_entries {
                    channel.remove(*entry);
                }
                buff.slow_applied = false;
            } else if !ignores_slow && !buff.slow_applied {
                let channel = actor.stats.overlays.channel(Channel::Buff);
                for entry in &buff.slow_entries {
                    channel.write(*entry);
                }
                buff.slow_applied = true;
            }
        }
    }

    /// Refreshes `current_attack_interval` on `actor_id`'s main skill (and
    /// grouped siblings) to the current plain un-staggered interval while
    /// preserving `attack_time_anchor` and already-fitted backswing steps.
    /// Refreshes skill attack intervals on `actor_id` to plain un-staggered
    /// durations without resetting elapsed attack clocks.
    pub(in crate::fight) fn refresh_skill_attack_intervals_for_emp(&mut self, actor_id: u64) {
        let new_interval = {
            let actor = &self.actors[&actor_id];
            seconds_q32_to_steps(actor.stats.attack_interval_q32())
        };
        let update_slot = |skill: &mut Skill| {
            skill.current_attack_interval = new_interval;
            if skill.attack_time_anchor >= 0 {
                let next = skill
                    .attack_time_anchor
                    .saturating_add(i64::try_from(new_interval).unwrap_or(i64::MAX));
                skill.next_attack_step = u64::try_from(next.max(0)).unwrap_or(0);
            }
        };
        let main = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main;
        update_slot(main);
        for sibling in main.siblings_mut() {
            update_slot(sibling);
        }
    }
}
