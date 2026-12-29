//! Control-beam conversion system and team-translation tracking.
//!
//! A control-beam skill selects either conversion (for convertible units) or
//! scaled direct damage (for buildings) upon entering the attack state or
//! switching attack targets. Active control beams register on their target's
//! translation entry; leaving attack or switching targets unregisters them,
//! and an entry with no remaining beams is dropped along with its progress.
//!
//! Before units update each tick, any living unit whose accumulated conversion
//! progress reaches or exceeds its remaining life switches to the team of its
//! first registered beam's owner, and all skills locked onto it stop attacking.

use super::damage::Stroke;
use super::skill::SkillState;
use super::*;

/// Damage multiplier applied when a control beam deals direct damage instead
/// of converting (0.3 in Q32.32).
const DAMAGE_EFFECT_RATE_Q32: i64 = 0x4ccc_cccc;

/// Direct damage dealt by a control beam against non-convertible targets:
/// `floor(damage * DAMAGE_EFFECT_RATE_Q32)` in Q32.32.
fn damage_effect(damage: i64) -> i64 {
    q32_mul(damage << 32, DAMAGE_EFFECT_RATE_Q32) >> 32
}

/// Active conversion progress entry for a single target unit.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Translation {
    pub(in crate::fight) target: u64,
    /// Accumulated conversion power applied by active beams.
    pub(in crate::fight) progress: i32,
    /// Active beam skills holding this target, in registration order.
    pub(in crate::fight) sources: Vec<BeamSource>,
}

/// Identifier for one control-beam skill slot (and group offset) holding a
/// translation entry; multiple beams from the same unit are listed separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct BeamSource {
    pub(in crate::fight) owner: u64,
    pub(in crate::fight) slot: SkillSlot,
    pub(in crate::fight) offset: usize,
}

/// Active beam binding held while a control-beam skill is attacking: its
/// attack target and whether it is applying conversion (`true`) or direct
/// damage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct Beam {
    pub(in crate::fight) target: FightActorRef,
    pub(in crate::fight) control: bool,
}

impl Simulation {
    /// Synchronizes active beam bindings for all control-beam skills on
    /// `actor_id` whenever attack state or target changes.
    pub(in crate::fight) fn sync_beam(&mut self, actor_id: u64) {
        for source in self.beam_skills(actor_id) {
            self.sync_skill_beam(source);
        }
    }

    fn beam_skills(&self, actor_id: u64) -> Vec<BeamSource> {
        let actor = &self.actors[&actor_id];
        let (before, after) = self.extra_skills_around_main(actor_id);
        before
            .into_iter()
            .map(|index| (SkillSlot::Extra(index), &actor.skills.extras[index]))
            .chain(std::iter::once((SkillSlot::Main, &actor.skills.main)))
            .chain(
                after
                    .into_iter()
                    .map(|index| (SkillSlot::Extra(index), &actor.skills.extras[index])),
            )
            .filter(|(_, skill)| skill.kind == SkillKind::ControlBeam)
            .flat_map(|(slot, skill)| {
                (0..skill.group_size().max(1)).map(move |offset| BeamSource {
                    owner: actor_id,
                    slot,
                    offset,
                })
            })
            .collect()
    }

    fn sync_skill_beam(&mut self, source: BeamSource) {
        let skill_ref = SkillRef {
            owner: FightActorRef::Unit(source.owner),
            slot: source.slot,
        };
        let alive = self.actors[&source.owner].alive();
        let owner_team = self.actors[&source.owner].placement.team;
        let skill = self.skill(skill_ref).group_skill(source.offset);
        // Select conversion for unshielded units; buildings and units protected
        // by an active enemy battlefield shield take scaled direct damage.
        let wanted = (alive && matches!(skill.state, SkillState::Attack(_)))
            .then(|| skill.attack_target())
            .flatten()
            .map(|target| {
                let blocked_by_shield = skill.active_shield_target().is_some()
                    || self
                        .fight_actor_3d_pos(target)
                        .and_then(|pos| self.blocking_shield_for_hit(source.owner, owner_team, pos))
                        .is_some();
                let immune =
                    matches!(target, FightActorRef::Unit(id) if self.unit_ignores_control_beam(id));
                let control =
                    matches!(target, FightActorRef::Unit(_)) && !blocked_by_shield && !immune;
                Beam { target, control }
            });
        if skill.beam == wanted {
            return;
        }
        self.stop_beam(source);
        let Some(Beam { target, control }) = wanted else {
            return;
        };
        if let (true, FightActorRef::Unit(id)) = (control, target) {
            match self
                .translations
                .iter_mut()
                .find(|entry| entry.target == id)
            {
                Some(entry) => entry.sources.push(source),
                None => self.translations.push(Translation {
                    target: id,
                    progress: 0,
                    sources: vec![source],
                }),
            }
        }
        self.skill_mut(skill_ref)
            .group_skill_mut(source.offset)
            .beam = Some(Beam { target, control });
    }

    /// Detaches a beam source from its target's translation entry, removing
    /// the entry if no sources remain.
    fn stop_beam(&mut self, source: BeamSource) {
        let skill_ref = SkillRef {
            owner: FightActorRef::Unit(source.owner),
            slot: source.slot,
        };
        let Some(beam) = self
            .skill_mut(skill_ref)
            .group_skill_mut(source.offset)
            .beam
            .take()
        else {
            return;
        };
        if let (true, FightActorRef::Unit(id)) = (beam.control, beam.target) {
            if let Some(entry) = self
                .translations
                .iter_mut()
                .find(|entry| entry.target == id)
            {
                entry.sources.retain(|&held| held != source);
            }
            self.translations.retain(|entry| !entry.sources.is_empty());
        }
    }

    /// Computes control-beam damage for `attack_count` (0-based), scaling by
    /// the warm-up multiplier ([`warm_up`]) while `attack_count <= warmup_attack_count`.
    fn beam_damage(&self, skill_ref: SkillRef, offset: usize, attack_count: i32) -> i64 {
        let attacker = self
            .skill_attacker(skill_ref)
            .expect("skill owner identity is stable");
        let target = self.skill(skill_ref).group_skill(offset).attack_target();
        let domain = self.attack_domain(target);
        let damage = match skill_ref.slot {
            SkillSlot::Main => self.actors[&skill_ref.owner.id()]
                .stats
                .attack_damage_against(domain),
            SkillSlot::Extra(_) => self
                .skill_damage_against_slot(skill_ref, offset, domain)
                .expect("the layout verified the beam damage corrections"),
        };
        let AttackPath::ControlBeam {
            warmup_attack_count,
            warmup_damage_multiplier,
            ..
        } = attacker.attack.path
        else {
            unreachable!("a control beam's damage needs a control beam's path")
        };
        if attack_count > i32::try_from(warmup_attack_count).unwrap_or(i32::MAX) {
            return damage;
        }
        warm_up(damage, warmup_damage_multiplier)
    }

    /// Snapshot attack damage reported for a control-beam skill: warm-up
    /// damage computed over the skill's normal attack damage.
    pub(in crate::fight) fn beam_snapshot_damage(&self, skill_ref: SkillRef) -> Option<i32> {
        if self.skill(skill_ref).kind != SkillKind::ControlBeam {
            return None;
        }
        let actor = &self.actors[&skill_ref.owner.id()];
        let AttackPath::ControlBeam {
            warmup_damage_multiplier,
            ..
        } = self
            .skill_attacker(skill_ref)
            .expect("skill owner identity is stable")
            .attack
            .path
        else {
            unreachable!("a control beam's damage needs a control beam's path")
        };
        let base_normal = match skill_ref.slot {
            SkillSlot::Main => actor.stats.normal_damage(&actor.rules),
            SkillSlot::Extra(index) => self
                .extra_skill_damage(actor, index, skill_ref, 0, None)
                .expect("the layout verified the beam damage corrections"),
        };
        let warm = warm_up(base_normal, warmup_damage_multiplier);
        Some(i32::try_from(warm).unwrap_or(i32::MAX))
    }

    /// Executes one control-beam attack effect at `offset`: adds conversion
    /// power to the locked unit's translation entry (plus attacker experience
    /// credit), or deals scaled direct damage when not converting.
    pub(in crate::fight) fn control_effect(
        &mut self,
        skill_ref: SkillRef,
        offset: usize,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a building control beam is not supported"))?;
        self.sync_beam(actor_id);
        let skill = self.skill(skill_ref).group_skill(offset);
        let (attack_count, lock, beam) = (skill.attack_count, skill.lock_target, skill.beam);
        let damage = self.beam_damage(skill_ref, offset, attack_count);
        if !beam.is_some_and(|beam| beam.control) {
            let Some(target) = skill.attack_target().or(lock) else {
                return Ok(());
            };
            let amount = damage_effect(damage);
            if amount < 1 {
                return Ok(());
            }
            return self.direct_effect_dealing((skill_ref, offset), target, amount, events);
        }
        let Some(FightActorRef::Unit(lock)) = lock else {
            return Ok(());
        };
        let power = i32::try_from(damage).unwrap_or(i32::MAX);
        if power < 1 {
            return Ok(());
        }
        if let Some(entry) = self
            .translations
            .iter_mut()
            .find(|entry| entry.target == lock)
        {
            entry.progress = entry.progress.saturating_add(power);
        }
        let owner = self.actors[&actor_id].object_ref();
        let team = self.actors[&actor_id].placement.team;
        self.count_experience(Some(owner), team, FightActorRef::Unit(lock), false)?;
        let target_pos = self
            .actors
            .get(&lock)
            .map_or((0, 0), |actor| (actor.x_q32, actor.z_q32));
        self.on_conversion_power(actor_id, i64::from(power), events)?;
        let can_disable_tech =
            self.unit_slot_can_disable_tech(actor_id, 0, super::HitKind::Primary);
        self.dispatch_on_be_hit_buff_triggers(lock, actor_id, can_disable_tech, events)?;
        self.dispatch_on_hit_buff_triggers(
            actor_id,
            team,
            &[FightActorRef::Unit(lock)],
            target_pos,
            true,
            events,
        )?;
        Ok(())
    }

    /// Steps active team-conversion entries before unit updates: converts any
    /// living unit whose progress reached its current life to its first beam
    /// owner's team.
    pub(in crate::fight) fn update_translations(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actors = &self.actors;
        self.translations
            .retain(|entry| actors.get(&entry.target).is_some_and(Actor::alive));
        let keys = self
            .translations
            .iter()
            .map(|entry| entry.target)
            .collect::<Vec<_>>();
        for target in keys {
            let Some(entry) = self
                .translations
                .iter()
                .find(|entry| entry.target == target)
            else {
                continue;
            };
            let due = self
                .actors
                .get(&target)
                .is_some_and(|actor| actor.alive() && actor.life <= i64::from(entry.progress));
            let turner = entry.sources.first().and_then(|source| {
                let owner = self.actors.get(&source.owner)?;
                let skill_ref = SkillRef {
                    owner: FightActorRef::Unit(source.owner),
                    slot: source.slot,
                };
                let kept = match &self.skill_attack_rules(skill_ref)?.path {
                    AttackPath::ControlBeam { keeps_buffs, .. } => keeps_buffs.clone(),
                    _ => Vec::new(),
                };
                Some((owner.placement.team, kept))
            });
            let recovery_q32 = entry
                .sources
                .iter()
                .map(|source| self.control_recovery_rate_q32(source.owner, source.slot))
                .find(|&rate| rate > 0)
                .unwrap_or_default();
            if let (true, Some((team, kept))) = (due, turner)
                && self.change_team(target, (team, &kept), step, events)?
                && recovery_q32 > 0
            {
                let lacking = {
                    let actor = &self.actors[&target];
                    let up_to = q32_mul(actor.stats.max_life() << 32, recovery_q32) >> 32;
                    up_to.saturating_sub(actor.life)
                };
                if lacking > 0 {
                    self.heal_unit_by_amount(target, lacking, Some(events))?;
                }
            }
        }
        Ok(())
    }

    /// Queues a killed converted unit for deferred team restoration during the
    /// dead-effect phase at the end of the tick.
    pub(in crate::fight) fn turned_unit_fell(&mut self, target: FightActorRef, stroke: &Stroke) {
        if let (FightActorRef::Unit(unit_id), true) = (target, stroke.killed)
            && self
                .actors
                .get(&unit_id)
                .is_some_and(|actor| actor.placement.team != actor.original_team)
        {
            self.turned_fallen.push(unit_id);
        }
    }

    /// Returns a dead converted unit to its original team and formation during
    /// end-of-tick death cleanup, stopping any skills still locked on it.
    pub(in crate::fight) fn turned_unit_died(&mut self, unit_id: u64) {
        if self.is_summoned(unit_id) {
            return;
        }
        let Some(actor) = self.actors.get(&unit_id) else {
            return;
        };
        if actor.placement.team == actor.original_team {
            return;
        }
        let (team, formation_id) = (actor.original_team, actor.original_formation);
        self.actor_change_team(unit_id, team);
        self.actors
            .get_mut(&unit_id)
            .expect("actor identity is stable")
            .placement
            .formation_id = formation_id;
        // Death return restores team membership for dead effects without
        // emitting a `UnitTeamChanged` capture event.
        self.returned_dead.insert(unit_id);
    }

    /// Moves `unit_id` from its current team's spatial trees and lists to
    /// `team`, notifying all skills locked onto it.
    pub(in crate::fight) fn actor_change_team(&mut self, unit_id: u64, team: u32) {
        let actor = &self.actors[&unit_id];
        let (old_team, x_q32, z_q32, radius) = (
            actor.placement.team,
            actor.x_q32,
            actor.z_q32,
            actor.rules.collision_radius(),
        );
        let unit = FightActorRef::Unit(unit_id);
        self.remove_opponent_actor(unit);
        for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
            if let Some(tree) = trees.get_mut(&old_team) {
                tree.remove(unit);
            }
            if let Some(tree) = trees.get_mut(&team) {
                tree.insert(unit, x_q32, z_q32, radius);
            }
        }
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("actor identity is stable");
        actor.placement.team = team;
        // Changing teams cancels any active path command and restores automatic movement.
        self.clear_waypoint_command(unit_id);
        self.team_change_epoch = self.team_change_epoch.wrapping_add(1);
        self.unit_recorder_changes_side(unit_id, old_team, team);
        self.add_opponent_actor(unit, team);
        self.joins_side_last(unit_id);
        let step = self.step_now;
        for (skill_ref, offset) in self.skills_locked_on(unit, Some(unit_id)) {
            let _ = self.lock_changed_team(skill_ref, offset, step);
        }
    }

    /// Handles a skill whose lock (or owner) changed teams: drops the lock,
    /// stops the performer, and transitions to cooling or idle.
    fn lock_changed_team(
        &mut self,
        skill_ref: SkillRef,
        offset: usize,
        cooling_from: u64,
    ) -> Result<()> {
        let cooling_steps =
            native_time_units_to_steps(self.skill_rules(skill_ref).cooling_time_units());
        // Inactive permanently-locked extra skills and a main skill currently
        // locked by an active permanent takeover stay in `Lock`.
        let permanent_holds = match (skill_ref.owner, skill_ref.slot) {
            (_, SkillSlot::Main) => self.skills(skill_ref.owner).has_permanent_preemption(),
            (FightActorRef::Unit(actor_id), SkillSlot::Extra(index)) => {
                self.skills(skill_ref.owner).permanent_preemptive_extra() != Some(index)
                    && self
                        .extra_skills
                        .get(&actor_id)
                        .and_then(|list| list.get(index))
                        .is_some_and(|extra| {
                            extra.initial_state
                                == mechcore_modpack::skills::SlotInitialState::Locked
                        })
            }
            (FightActorRef::Building(_), SkillSlot::Extra(_)) => false,
        };
        let extra_idle_index =
            (offset == 0)
                .then_some(skill_ref.slot)
                .and_then(|slot| match slot {
                    SkillSlot::Extra(index) => Some(index),
                    SkillSlot::Main => None,
                });
        let takes_main = extra_idle_index.is_some() && self.takes_main_place(skill_ref);
        let core = self.skill_mut(skill_ref);
        if offset > 0 && skill_ref.slot == SkillSlot::Main && core.joined(offset).is_none() {
            core.set_mech_lock(None);
        }
        let skill = core.group_skill_mut(offset);
        let fired_at = if skill.active_shield_target().is_some() {
            None
        } else {
            skill.attack_target()
        };
        skill.drop_lock();
        skill.performer.stop();
        if permanent_holds {
            if let FightActorRef::Unit(actor_id) = skill_ref.owner {
                self.sync_beam(actor_id);
            }
            return Ok(());
        }
        let was_idle = matches!(skill.state, SkillState::Idle { .. });
        match skill.state {
            SkillState::Idle { .. } => skill.attack_target_left = fired_at,
            SkillState::Cooling { .. } if cooling_steps > 0 => {}
            _ if cooling_steps > 0 => {
                skill.set_pending(None);
                skill.set_phase(FightSkillPhase::Idle);
                skill.set_backswing_finish_step(None);
                skill.set_cooling(Some((cooling_from, fired_at)));
            }
            _ => {
                skill.set_pending(None);
                skill.set_phase(FightSkillPhase::Idle);
                skill.set_backswing_finish_step(None);
                skill.attack_target_left = None;
                skill.search_target_time = 0;
            }
        }
        let entered_idle = !was_idle && matches!(skill.state, SkillState::Idle { .. });
        if let FightActorRef::Unit(actor_id) = skill_ref.owner {
            if let Some(index) = extra_idle_index
                && entered_idle
            {
                if takes_main {
                    self.preemptive_enters_idle(actor_id, index);
                } else {
                    self.on_behaviors_slot_enter_idle(actor_id, SkillSlot::Extra(index))?;
                }
            }
            self.sync_beam(actor_id);
        }
        Ok(())
    }

    /// Lists every unit and construction skill (including grouped siblings)
    /// currently locked onto `unit`, optionally excluding skills owned by
    /// `except`.
    fn skills_locked_on(&self, unit: FightActorRef, except: Option<u64>) -> Vec<(SkillRef, usize)> {
        self.actors
            .keys()
            .filter(|id| Some(**id) != except)
            .map(|&id| FightActorRef::Unit(id))
            .chain(
                self.constructions
                    .active
                    .keys()
                    .copied()
                    .map(FightActorRef::Building),
            )
            .flat_map(|owner| {
                let skills = self.skills(owner);
                let mut matches = Vec::new();
                for offset in 0..skills.main.group_size().max(1) {
                    if skills.main.group_skill(offset).lock_target == Some(unit) {
                        matches.push((SkillRef::main(owner), offset));
                    }
                }
                for (index, extra) in skills.extras.iter().enumerate() {
                    for offset in 0..extra.group_size().max(1) {
                        if extra.group_skill(offset).lock_target == Some(unit) {
                            matches.push((SkillRef::extra(owner, index), offset));
                        }
                    }
                }
                matches
            })
            .collect()
    }

    /// Converts `unit_id` to `team`, distributing conversion experience,
    /// stripping non-kept buffs, moving spatial memberships, stopping affected
    /// skills, and emitting `UnitTeamChanged`.
    pub(in crate::fight) fn change_team(
        &mut self,
        unit_id: u64,
        (team, kept): (u32, &[u32]),
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let (old_team, x_q32, z_q32, radius) = {
            let actor = &self.actors[&unit_id];
            if actor.placement.team == team {
                return Ok(false);
            }
            (
                actor.placement.team,
                actor.x_q32,
                actor.z_q32,
                actor.rules.collision_radius(),
            )
        };
        let _ = self.hand_out_turned(team, unit_id);
        self.remove_buffs_on_turn(unit_id, kept, events)?;
        let unit = FightActorRef::Unit(unit_id);
        self.remove_opponent_actor(unit);
        for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
            if let Some(tree) = trees.get_mut(&old_team) {
                tree.remove(unit);
            }
            if let Some(tree) = trees.get_mut(&team) {
                tree.insert(unit, x_q32, z_q32, radius);
            }
        }
        let formation_id = if team == self.actors[&unit_id].original_team {
            self.actors[&unit_id].original_formation
        } else {
            0
        };
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("actor identity is stable");
        actor.placement.team = team;
        actor.placement.formation_id = formation_id;
        // Cancel the previous team's waypoint command and restore auto movement.
        self.clear_waypoint_command(unit_id);
        self.team_change_epoch = self.team_change_epoch.wrapping_add(1);
        self.unit_recorder_changes_side(unit_id, old_team, team);
        self.add_opponent_actor(unit, team);
        self.joins_side_last(unit_id);
        self.on_squad_link_team_changed(unit_id, old_team, team)?;
        self.on_interceptor_team_changed(unit_id, team);
        self.on_shield_team_changed(unit_id, team);
        self.on_behaviors_team_changed(unit_id)?;
        let mut locked = Vec::new();
        {
            let skills = &self.actors[&unit_id].skills;
            for offset in 0..skills.main.group_size().max(1) {
                locked.push((SkillRef::main(unit), offset));
            }
            for (index, extra) in skills.extras.iter().enumerate() {
                for offset in 0..extra.group_size().max(1) {
                    locked.push((SkillRef::extra(unit, index), offset));
                }
            }
        }
        locked.extend(self.skills_locked_on(unit, None));
        // Runs before unit updates so skills entering cooling advance on this tick.
        for (skill_ref, offset) in locked {
            self.lock_changed_team(skill_ref, offset, step.saturating_sub(1))?;
        }
        events.push(event(
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            None,
            None,
            None,
            EventPayload::UnitTeamChanged {
                previous_team_id: old_team,
                new_team_id: team,
            },
        ));
        Ok(true)
    }
}

/// Warm-up hit damage: `floor(damage * multiplier_q32)` in Q32.32, clamped to at least 1.
fn warm_up(damage: i64, multiplier: f64) -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "quantizes multiplier decimal to rounded Q32.32"
    )]
    let multiplier_raw = (multiplier * 4_294_967_296.0).round() as i64;
    let warm = (i128::from(damage) * i128::from(multiplier_raw)) >> 32;
    i64::try_from(warm).unwrap_or(i64::MAX).max(1)
}
