//! Buff immunity queries, ref-counted EMP suppression, slow-overlay gating,
//! and skill attack-interval refresh for [`BuffState`].

use mechcore_frame::{BuffRemovedReason, Event, ObjectKind, ObjectRef};

use crate::{
    Result,
    data::{Channel, Index},
    fight::{FightActorRef, Skill, SkillKind, math::seconds_q32_to_steps},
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
    /// buff-applied move-speed impairments (inactive while still travelling).
    pub(in crate::fight) fn unit_ignores_buff_slow(&self, unit_id: u64) -> bool {
        if self.is_travelling(unit_id) {
            return false;
        }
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
        // While travelling only permanent effects are active; non-permanent
        // technology toggles defer until arrival (`finish_travel`).
        if self.is_travelling(actor_id) {
            return Ok(());
        }
        let was_disabled = self.is_tech_disabled(actor_id);
        let now_disabled = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.disable_technology));
        if now_disabled == was_disabled {
            return Ok(());
        }
        // Fail closed if EMP tries to disable a non-emp_immune technology
        // while its permanent preemptive takeover is active.
        if now_disabled
            && let Some(actor) = self.actors.get(&actor_id)
            && let Some(index) = actor.skills.permanent_preemptive_extra()
            && self
                .extra_skills
                .get(&actor_id)
                .and_then(|list| list.get(index))
                .is_some_and(|extra| !extra.emp_immune)
        {
            return Err(crate::Error::new(format!(
                "unit {actor_id}'s technologies are disabled while its permanent preemptive \
                 skill is active, and giving it up is not measured"
            )));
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
                        if b.stacking.is_some() {
                            // Stacking self-buffs zero their `Channel::Buff`
                            // rates under EMP while keeping the buff row and
                            // `stacks` intact (`Channel::Unit` max-life rate is
                            // reconciled on the buff's next periodic step).
                            let old_entries = std::mem::take(&mut actor.buffs[index].entries);
                            let old_slow = std::mem::take(&mut actor.buffs[index].slow_entries);
                            let was_slow =
                                std::mem::replace(&mut actor.buffs[index].slow_applied, false);
                            let channel = actor.stats.overlays.channel(Channel::Buff);
                            for entry in &old_entries {
                                channel.remove(*entry);
                            }
                            if was_slow {
                                for entry in &old_slow {
                                    channel.remove(*entry);
                                }
                            }
                            actor.buffs[index].written_stacks = 0;
                        } else {
                            let removed = actor.buffs.remove(index);
                            actor.withdraw_buff(&removed);
                            cleared.push(removed.buff_id);
                        }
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

        // 2. Notify L3 behaviors, shields, squad links, interceptors, periodic
        //    buff sources, and EMP-affected extra / joined skill slots.
        //    Already-written buff slow overlays persist until their buff expires.
        self.set_tech_disabled(actor_id, now_disabled)?;
        if now_disabled {
            self.on_squad_link_tech_disabled(actor_id)?;
            self.on_interceptor_tech_disabled(actor_id);
        } else {
            self.on_squad_link_tech_enabled(actor_id)?;
        }
        self.on_periodic_buff_sources_tech_disabled(actor_id, now_disabled);
        self.switch_unit_productions(actor_id, now_disabled);
        self.switch_movement_event_productions(actor_id, now_disabled);
        self.sync_extra_and_joined_skills_for_emp(actor_id, now_disabled);
        self.prune_move_tracker_if_unused(actor_id);

        // 3. Toggle each non-emp_immune unit technology overlay source
        //    individually (domain-changing technologies first on re-enable and
        //    last on disable so specialist domain corrections update around
        //    ordinary life rates), refreshing max-life on each `MaxLife` entry
        //    and refreshing skill attack clocks per source.
        if let Some(mut sources) = self.buffs.emp_tech_sources.get(&actor_id).cloned() {
            let enabling = !now_disabled;
            sources.sort_by_key(|source| source.changes_domain != enabling);
            for source in sources {
                if enabling {
                    self.on_behaviors_tech_overlay_boundary(
                        actor_id,
                        source.source_kind,
                        source.source_id,
                        true,
                    )?;
                }
                for (channel, entry) in source.corrections {
                    {
                        let actor = self
                            .actors
                            .get_mut(&actor_id)
                            .expect("actor identity is stable");
                        let ch = actor.stats.overlays.channel(channel);
                        if now_disabled {
                            ch.remove(entry);
                        } else {
                            ch.write(entry);
                        }
                    }
                    if entry.index == Index::MaxLife {
                        self.refresh_unit_life_data(actor_id)?;
                    }
                    if entry.index == Index::AttackValueFor(crate::rules::UnitDomain::Air)
                        && source.inverse_air_extra_skills
                        && let Some(extras) = self.extra_skills.get_mut(&actor_id)
                    {
                        for extra in extras.iter_mut().filter(|extra| {
                            extra.policy.modifiers.group
                                != mechcore_modpack::skills::ModifierGroup::Main
                                && extra.policy.modifiers.invert_air
                        }) {
                            if now_disabled {
                                if let Some(pos) =
                                    extra.skill_corrections.iter().position(|e| *e == entry)
                                {
                                    extra.skill_corrections.remove(pos);
                                }
                            } else {
                                extra.skill_corrections.push(entry);
                            }
                        }
                    }
                }
                if now_disabled {
                    self.on_behaviors_tech_overlay_boundary(
                        actor_id,
                        source.source_kind,
                        source.source_id,
                        false,
                    )?;
                }
                self.refresh_unit_life_data(actor_id)?;
                self.refresh_skill_attack_intervals_for_emp(
                    actor_id,
                    source.inverse_air_extra_skills,
                )?;
            }
        } else {
            self.refresh_unit_life_data(actor_id)?;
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

    /// Restores EMP-suspended technology overlays when a unit dies while
    /// EMP-disabled so in-flight projectiles read restored attacker stats.
    pub(super) fn restore_tech_overlays(&mut self, actor_id: u64) {
        let Some(sources) = self.buffs.emp_tech_sources.get(&actor_id).cloned() else {
            return;
        };
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        for source in sources {
            for (channel, entry) in source.corrections {
                actor.stats.overlays.channel(channel).write(entry);
            }
        }
    }

    /// Toggles `disabled` on non-`emp_immune` extra skills (including grouped
    /// siblings) and joined main-group slots.
    pub(in crate::fight) fn sync_extra_and_joined_skills_for_emp(
        &mut self,
        actor_id: u64,
        now_disabled: bool,
    ) {
        if let Some(extras) = self.extra_skills.get(&actor_id) {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            for (idx, extra) in extras.iter().enumerate() {
                if !extra.emp_immune {
                    let skill = &mut actor.skills.extras[idx];
                    skill.disabled = now_disabled;
                    for sibling in skill.siblings_mut() {
                        sibling.disabled = now_disabled;
                    }
                }
            }
        }
        if let Some(actor) = self.actors.get_mut(&actor_id) {
            let main = &mut actor.skills.main;
            for slot in 1..main.group_size() {
                if main.joined(slot).is_some_and(|joined| !joined.emp_immune) {
                    main.sibling_mut(slot).disabled = now_disabled;
                }
            }
        }
    }

    /// Refreshes skill attack intervals on `actor_id` to plain un-staggered
    /// durations without resetting elapsed attack clocks (main skill and
    /// siblings, plus extra skills sharing the main attribute overlay or whose
    /// independent air-attack flag toggled).
    pub(in crate::fight) fn refresh_skill_attack_intervals_for_emp(
        &mut self,
        actor_id: u64,
        extra_effect: bool,
    ) -> Result<()> {
        use mechcore_modpack::skills::ModifierGroup;
        let new_main_interval = {
            let actor = &self.actors[&actor_id];
            seconds_q32_to_steps(actor.stats.attack_interval_q32()).max(1)
        };
        let extra_intervals: Vec<Option<u64>> = self
            .extra_skills
            .get(&actor_id)
            .map(|extras| {
                let actor = &self.actors[&actor_id];
                extras
                    .iter()
                    .map(|extra| {
                        let own_attrs = extra.policy.modifiers.group != ModifierGroup::Main;
                        if !extra_effect && own_attrs {
                            return Ok(None);
                        }
                        let own = own_attrs.then_some(extra.skill_corrections.as_slice());
                        let interval_q32 = actor
                            .stats
                            .interval_of(extra.attack.interval_time_units(), own)?;
                        Ok(Some(seconds_q32_to_steps(interval_q32).max(1)))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let step = self.step_now;
        let refresh = |skill: &mut Skill, new_interval: u64| {
            skill.refresh_datas(new_interval, step);
            for sibling in skill.siblings_mut() {
                sibling.refresh_datas(new_interval, step);
            }
        };
        let skills = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills;
        refresh(&mut skills.main, new_main_interval);
        for (idx, maybe_interval) in extra_intervals.into_iter().enumerate() {
            if let Some(interval) = maybe_interval {
                refresh(&mut skills.extras[idx], interval);
            }
        }
        Ok(())
    }
}
