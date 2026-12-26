//! Control-beam conversion system and team-translation tracking.
//!
//! A control-beam skill selects either a control effect (for convertible units
//! without a covering shield target) or a scaled damage effect (for immune
//! units, buildings, or shields) upon entering the attack state or switching
//! attack targets. Active control beams register on their target's translation
//! entry; leaving attack or switching targets unregisters them, and an entry
//! with no remaining beams is dropped along with its accumulated progress.
//!
//! Each control-beam hit adds its current beam damage (reduced during warmup
//! hits) to the locked unit's translation progress. Before units update each
//! tick, any living unit whose progress reaches or exceeds its remaining life
//! switches to the team of its first registered beam's owner, and all skills
//! locked onto it stop attacking.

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
/// attack target and whether it is applying conversion (`true`) or direct damage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct Beam {
    pub(in crate::fight) target: FightActorRef,
    pub(in crate::fight) control: bool,
}

impl Simulation {
    /// Returns whether `unit_id` is immune to control-beam conversion.
    fn ignores_control(&self, unit_id: u64) -> bool {
        self.actors
            .get(&unit_id)
            .is_some_and(|actor| actor.placement.effects.ignores_control_beam)
    }

    /// Synchronizes active beam bindings for all control-beam skills on
    /// `actor_id` in skill update order whenever attack state or target changes.
    pub(in crate::fight) fn sync_beam(&mut self, actor_id: u64) {
        for source in self.beam_skills(actor_id) {
            self.sync_skill_beam(source);
        }
    }

    /// Lists all control-beam skill instances (including group siblings) on
    /// `actor_id` in ascending skill update order.
    fn beam_skills(&self, actor_id: u64) -> Vec<BeamSource> {
        let actor = &self.actors[&actor_id];
        let (before, after) = self.extra_skills_around_main(actor_id);
        before
            .into_iter()
            .map(|index| (SkillSlot::Extra(index), &actor.skills.extras[index].skill))
            .chain(std::iter::once((SkillSlot::Main, &actor.skills.main)))
            .chain(
                after
                    .into_iter()
                    .map(|index| (SkillSlot::Extra(index), &actor.skills.extras[index].skill)),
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
        let skill = self.skill(skill_ref).group_skill(source.offset);
        // Select conversion for convertible units without an intercepting
        // shield target; otherwise use the beam's direct damage effect.
        let wanted = (alive && matches!(skill.state, SkillState::Attack(_)))
            .then(|| skill.attack_target())
            .flatten()
            .map(|target| {
                let control = match target {
                    FightActorRef::Unit(id) => {
                        !self.ignores_control(id) && skill.shield_target().is_none()
                    }
                    FightActorRef::Building(_) => false,
                };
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
            // Register this beam on the target's active translation entry.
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
        let damage = match skill_ref.slot {
            SkillSlot::Main => self
                .skill_damage_stats(skill_ref, offset)
                .expect("compiled skill damage data resolves")
                .attack_damage_against(
                    self.attack_domain(self.skill(skill_ref).group_skill(offset).attack_target()),
                ),
            SkillSlot::Extra(_) => attacker.attack_damage,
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
    /// damage computed over the skill's normal attack damage (including base
    /// damage reduction rates).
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
        let warm = warm_up(
            self.skill_damage_stats(skill_ref, 0)
                .expect("compiled skill damage data resolves")
                .normal_damage(&actor.rules),
            warmup_damage_multiplier,
        );
        Some(i32::try_from(warm).unwrap_or(i32::MAX))
    }

    /// Executes one control-beam attack effect at `offset`: adds conversion
    /// power to the locked unit's translation entry (plus attacker credit,
    /// reactive `BeHit`, and hit-effect dispatch), or deals direct scaled
    /// damage when not converting.
    pub(in crate::fight) fn control_effect(
        &mut self,
        skill_ref: SkillRef,
        offset: usize,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction's control beam is not supported"))?;
        self.sync_beam(actor_id);
        let skill = self.skill(skill_ref).group_skill(offset);
        let (attack_count, lock, beam) = (skill.attack_count, skill.lock_target, skill.beam);
        let damage = self.beam_damage(skill_ref, offset, attack_count);
        if !beam.is_some_and(|beam| beam.control) {
            // Read the skill's current attack target, falling back to its lock.
            let Some(target) = skill.attack_target().or(lock) else {
                return Ok(());
            };
            // Skip zero-damage hits (e.g., warmup hits against immune targets).
            let amount = damage_effect(damage);
            if amount < 1 {
                return Ok(());
            }
            // Deal scaled direct damage through the skill's direct-effect path.
            return self.direct_effect_dealing((skill_ref, offset), target, amount, events);
        }
        // Conversion effect targets the skill's locked unit.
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
        // Record the beam owner on the target's experience attacker list.
        let owner = self.actors[&actor_id].object_ref();
        let team = self.actors[&actor_id].placement.team;
        self.count_experience(Some(owner), team, FightActorRef::Unit(lock), false)?;
        // Trigger reactive on-be-hit effects on the target with the beam owner as attacker.
        self.on_mech_be_hit(
            lock,
            owner,
            self.can_disable_target_tech(skill_ref, false),
            events,
        )?;
        // Dispatch on-hit effects (such as hit buffs) onto the target.
        let lock = FightActorRef::Unit(lock);
        let center = self
            .position_3d(lock)
            .ok_or_else(|| Error::new("a control beam's lock is absent"))?;
        let slot = u16::try_from(self.skill_slot(skill_ref) + offset)
            .map_err(|_| Error::new("a skill slot fits u16"))?;
        let attacker = &self.actors[&actor_id];
        let hit = DamageHit {
            center_q32: (center.0, center.2),
            center_y_q32: center.1,
            ..DamageHit::of_skill(attacker, slot, (lock, self.domain_of(lock)), damage)
        };
        let struck = self.dispatch_hit_damage(&hit, (&[lock], damage, false), events)?;
        self.record_ends(struck.ends, events);
        Ok(())
    }

    /// Steps active team-conversion entries before unit updates: converts any
    /// living unit whose progress reached its current life to its first beam
    /// owner's team. Targets are snapshotted up front and re-checked each
    /// iteration because earlier conversions stop beams and may remove or
    /// re-team subsequent entries.
    pub(in crate::fight) fn update_translations(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        // Drop translation entries for dead targets.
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
            let turner = entry
                .sources
                .first()
                .and_then(|source| self.actors.get(&source.owner))
                .map(|owner| {
                    let kept = match &owner.rules.attack.path {
                        AttackPath::ControlBeam { keeps_buffs, .. } => keeps_buffs.clone(),
                        _ => Vec::new(),
                    };
                    (owner.placement.team, kept)
                });
            // First source whose skill grants post-conversion life recovery.
            let recovery_q32 = entry
                .sources
                .iter()
                .map(|source| self.control_recovery_q32(source))
                .find(|&rate| rate > 0)
                .unwrap_or_default();
            if let (true, Some((team, kept))) = (due, turner)
                && self.change_team(target, (team, &kept), step, events)?
                && recovery_q32 > 0
            {
                self.recover_turned(target, recovery_q32, events)?;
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

    /// Returns a dead converted non-summon unit to its original team and
    /// formation during end-of-tick death cleanup, stopping any skills still
    /// locked on it.
    pub(in crate::fight) fn turned_unit_died(
        &mut self,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(actor) = self.actors.get(&unit_id) else {
            return Ok(());
        };
        // Summoned units remain on the team that converted them on death.
        if actor.placement.team == actor.original_team || actor.summoned {
            return Ok(());
        }
        let old_team = actor.placement.team;
        let (team, formation_id) = (actor.original_team, actor.original_formation);
        self.actor_change_team(unit_id, team)?;
        self.actors
            .get_mut(&unit_id)
            .expect("actor identity is stable")
            .placement
            .formation_id = formation_id;
        // Death return restores team membership for dead effects without
        // emitting a `UnitTeamChanged` capture event.
        self.returned_dead.insert(unit_id);
        self.important_unit_change_team(unit_id, old_team, events)?;
        Ok(())
    }

    /// Moves `unit_id` from its current team's spatial trees and lists to
    /// `team`, cancels any active waypoint command, and notifies all skills
    /// locked onto it.
    pub(in crate::fight) fn actor_change_team(&mut self, unit_id: u64, team: u32) -> Result<()> {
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
        // Changing teams cancels any active path command and restores
        // automatic movement (including when a dead unit returns).
        actor.command = None;
        self.team_change_epoch = self.team_change_epoch.wrapping_add(1);
        self.unit_recorder_changes_side(unit_id, old_team, team);
        self.shields_change_side(unit_id);
        self.add_opponent_actor(unit, team);
        self.joins_side_last(unit_id);
        let step = self.step_now;
        for (skill_ref, offset) in self.skills_locked_on(unit, Some(unit_id)) {
            self.lock_changed_team(skill_ref, offset, step)?;
        }
        Ok(())
    }

    /// Handles a skill whose lock (or owner) changed teams: drops the lock,
    /// stops the performer, and transitions to cooling (if `cooling_steps > 0`
    /// and not already idle/cooling) or idle with cleared targets. Grouped
    /// main-searcher siblings also clear the unit-level lock.
    fn lock_changed_team(
        &mut self,
        skill_ref: SkillRef,
        offset: usize,
        cooling_from: u64,
    ) -> Result<()> {
        let cooling_steps =
            native_time_units_to_steps(self.skill_rules(skill_ref).cooling_time_units());
        // Inactive permanent preemptive skills and a main skill currently
        // locked by an active permanent preemptive skill stay in `Locked`.
        let manager = self.skills(skill_ref.owner);
        let permanent_holds = match skill_ref.slot {
            SkillSlot::Main => manager.has_permanent_preemption(),
            SkillSlot::Extra(index) => {
                manager.permanent_preemptive_extra() != Some(index)
                    && manager.extras[index].rules.initial_state
                        == mechcore_document::skills::SlotInitialState::Locked
            }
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
        // A skill firing at a shield retains no named attack target.
        let fired_at = skill
            .attack_target()
            .filter(|_| skill.shield_target().is_none());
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
            // Entering idle from a team-change callback still triggers
            // preemptive idle cleanup immediately.
            if let Some(index) = extra_idle_index
                && entered_idle
            {
                if takes_main {
                    self.preemptive_enters_idle(actor_id, index);
                } else {
                    self.fsm_slot_enter_idle(actor_id, SkillSlot::Extra(index))?;
                }
            }
            self.sync_beam(actor_id);
        }
        Ok(())
    }

    /// Lists every unit and construction skill (including grouped siblings)
    /// currently locked onto `unit`, optionally excluding skills owned by `except`.
    fn skills_locked_on(&self, unit: FightActorRef, except: Option<u64>) -> Vec<(SkillRef, usize)> {
        self.actors
            .keys()
            .filter(|id| Some(**id) != except)
            .map(|&id| FightActorRef::Unit(id))
            .chain(
                self.constructions
                    .keys()
                    .copied()
                    .map(FightActorRef::Building),
            )
            .flat_map(|owner| {
                let manager = self.skills(owner);
                std::iter::once((SkillSlot::Main, &manager.main))
                    .chain(
                        manager
                            .extras
                            .iter()
                            .enumerate()
                            .map(|(index, extra)| (SkillSlot::Extra(index), &extra.skill)),
                    )
                    .flat_map(|(slot, skill)| {
                        (0..skill.group_size().max(1))
                            .filter(|&offset| skill.group_skill(offset).lock_target == Some(unit))
                            .map(move |offset| (SkillRef { owner, slot }, offset))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Returns the level-indexed post-conversion life recovery rate (Q32.32)
    /// for `source`, or 0 if not applicable or disabled.
    fn control_recovery_q32(&self, source: &BeamSource) -> i64 {
        let Some(owner) = self.actors.get(&source.owner) else {
            return 0;
        };
        let Some(recovery) = &owner.placement.effects.single.control_recovery else {
            return 0;
        };
        let reaches = match source.slot {
            SkillSlot::Main => true,
            SkillSlot::Extra(_) => recovery.extra_skills,
        };
        if !reaches || (recovery.can_disable && owner.technology_disabled()) {
            return 0;
        }
        super::math::level_value(&recovery.rate, owner.placement.level)
    }

    /// Heals a newly converted unit up to `floor(max_life * rate_q32)` if its
    /// current life is below that threshold.
    fn recover_turned(
        &mut self,
        unit_id: u64,
        rate_q32: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = &self.actors[&unit_id];
        let up_to = q32_mul(actor.stats.max_life() << 32, rate_q32) >> 32;
        let lacking = up_to - actor.life;
        if lacking > 0 {
            self.add_life(unit_id, lacking, events)?;
        }
        Ok(())
    }

    /// Converts `unit_id` to `team`, distributing conversion experience,
    /// stripping non-kept buffs, moving spatial/subsystem memberships, stopping
    /// affected skills, and emitting `UnitTeamChanged`.
    fn change_team(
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
        // The unit is handed out while it still stands on its old side, as a
        // kill with no killer: the beam's owner shares it as an attacker.
        let _ = self.hand_out_turned(team, unit_id);
        // Strip non-exempt buffs before changing teams.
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
        // A unit belongs to its original formation only while on its deployment side.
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
        actor.command = None;
        self.team_change_epoch = self.team_change_epoch.wrapping_add(1);
        // Move unit grouping, recorder, interceptor, shield, and actor lists.
        self.change_group_side(unit_id, old_team);
        self.unit_recorder_changes_side(unit_id, old_team, team);
        self.interceptors_change_side(unit_id);
        self.shields_change_side(unit_id);
        self.add_opponent_actor(unit, team);
        self.joins_side_last(unit_id);
        // Every skill owned by the converted unit (main, extra, and grouped
        // siblings) reacts to its owner's team change, along with all skills
        // locked onto it.
        let manager = &self.actors[&unit_id].skills;
        let mut locked: Vec<_> = std::iter::once((SkillSlot::Main, &manager.main))
            .chain(
                manager
                    .extras
                    .iter()
                    .enumerate()
                    .map(|(index, extra)| (SkillSlot::Extra(index), &extra.skill)),
            )
            .flat_map(|(slot, skill)| {
                (0..skill.group_size().max(1))
                    .map(move |offset| (SkillRef { owner: unit, slot }, offset))
            })
            .collect();
        locked.extend(self.skills_locked_on(unit, None));
        // The change runs before any unit updates, so a skill it sends into
        // its cooling is updated in it on this tick, as if it had entered it
        // on the last.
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
        self.important_unit_change_team(unit_id, old_team, events)?;
        Ok(true)
    }
}

/// Warm-up hit damage: `floor(damage * multiplier_q32)` in Q32.32, clamped to at least 1.
fn warm_up(damage: i64, multiplier: f64) -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the multiplier is the build's FPoint, its raw a whole number"
    )]
    let multiplier_raw = (multiplier * 4_294_967_296.0).round() as i64;
    let warm = (i128::from(damage) * i128::from(multiplier_raw)) >> 32;
    i64::try_from(warm).unwrap_or(i64::MAX).max(1)
}
