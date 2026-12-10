//! The Hacker's control beam: `ControllEffect` and `TeamTranslationSystem`.
//!
//! A control beam's skill attacks through `NormalAttackPerformer` as a blow
//! does, and the performer takes its effect from
//! `FightControllBeamSkill.GetAttackEffect` when the attack state is entered
//! (`Enter`) and again when the attack target changes: `ControllEffect` for a
//! mech the beam may turn, `DamageEffect` for anything else. The control
//! effect's `Start` adds the skill to its target's entry of
//! `TeamTranslationSystem.translatingDatas`, its `Stop`, on `Exit` or a change
//! of target, takes it away, and an entry with no skill left goes, its
//! progress with it.
//!
//! Each hit of a control effect adds the skill's damage to the entry of the
//! skill's lock (`TeamTranslationSystem.Translate`), and the damage of its
//! first hits is all but nothing (`ControlBeamDamageCalculator`). Before the
//! units update, `TeamTranslationSystem.Update` turns every unit whose entry
//! has reached its life to the side of its first skill's owner
//! (`ChangeTeam`), and every skill locked on it stops its attack
//! (`FightSkill.OnChangeTeam`). `docs/rules/control.md` says what the
//! recordings showed.

use super::damage::Stroke;
use super::skill::SkillState;
use super::*;

/// `FightControllBeamSkill.DAMAGE_MODIFIER`: what a beam's damage effect
/// deals of its damage, 0.3 in `FPoint`.
const DAMAGE_EFFECT_RATE_Q32: i64 = 0x4ccc_cccc;

/// `FightControllBeamSkill.GetDamage` for what the beam does not turn: its
/// damage times [`DAMAGE_EFFECT_RATE_Q32`], rounded down. A full hit of 600
/// deals 179, and a warmup hit of 1 deals nothing.
fn damage_effect(damage: i64) -> i64 {
    q32_mul(damage << 32, DAMAGE_EFFECT_RATE_Q32) >> 32
}

/// One entry of `TeamTranslationSystem.translatingDatas`.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Translation {
    pub(in crate::fight) target: u64,
    /// `TranslationData.progress`: the power its beams have added.
    pub(in crate::fight) progress: i32,
    /// The skills whose beams hold it, in the order they started.
    pub(in crate::fight) sources: Vec<BeamSource>,
}

/// One skill of `TranslationData`'s list: a unit's skill, and the place in
/// its group of the one whose beam holds the entry. A unit whose several
/// beams hold one unit is listed once for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct BeamSource {
    pub(in crate::fight) owner: u64,
    pub(in crate::fight) slot: SkillSlot,
    pub(in crate::fight) offset: usize,
}

/// What a control beam's `NormalAttackPerformer` holds while its skill
/// attacks: the attack target its effect was taken for, and whether that
/// effect is `ControllEffect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct Beam {
    pub(in crate::fight) target: FightActorRef,
    pub(in crate::fight) control: bool,
}

impl Simulation {
    /// `TeamTranslationSystem.IsIgnoredMech`: a unit the beam may not turn,
    /// which wears an item whose `IgnoreControllerBeam` is true.
    fn ignores_control(&self, unit_id: u64) -> bool {
        self.actors
            .get(&unit_id)
            .is_some_and(|actor| actor.placement.effects.ignores_control_beam)
    }

    /// `NormalAttackPerformer.Enter`, `Exit` and the change of attack target
    /// between them, for every skill of a unit that fires a control beam, in
    /// the order its skills update: the effect each holds follows its attack
    /// state and its target.
    pub(in crate::fight) fn sync_beam(&mut self, actor_id: u64) {
        for source in self.beam_skills(actor_id) {
            self.sync_skill_beam(source);
        }
    }

    /// A unit's skills that fire a control beam, each skill of a group its
    /// own, in the order `SkillManager.Update` runs them: by skill ID, the
    /// skills of a group after their core.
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
        // `FightControllBeamSkill.GetAttackEffect`: the control effect for a
        // unit that may be turned, the skill's damage effect for anything
        // else, a shield the skill fires at in place of its lock among it.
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
            // `ControllEffect.Start` and `TeamTranslationSystem.Add`.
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

    /// `ControllEffect.Stop` and `TeamTranslationSystem.Remove`.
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

    /// `ControlBeamDamageCalculator.GetAttackDamage`: the skill's damage,
    /// and for the hits up to `warmup_attack_count`, counted from zero, that
    /// damage times the warm-up multiplier ([`warm_up`]). The damage is the
    /// skill's own, which a technology's `DamageReduceRateBase` has lowered
    /// already: Multi Control's beams turn by 102 a hit of a Hacker's 600,
    /// and by 1 a warm-up hit.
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

    /// What a recording reads as a beam's damage: its damage calculator
    /// with the default attack count, zero, which is the first warmup hit
    /// whatever the beam is on, over the unit's damage as `GetNormalDamage`
    /// reads it, without the skill's `DamageReduceRateBase`. A level 5
    /// Hacker of 2997 reads 2, and one of 3588 reads 3 on its main beam and
    /// on each of Multi Control's, whose -0.83 lowers only what they deal.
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
            actor.stats.normal_damage(&actor.rules),
            warmup_damage_multiplier,
        );
        Some(i32::try_from(warm).unwrap_or(i32::MAX))
    }

    /// `NormalAttackPerformer.TryPerformEffect` for a control beam, the
    /// skill at `offset` of its group: `ControllEffect.Perform` adds the
    /// hit's power to the entry of that skill's lock, and
    /// `DamageEffect.Perform` strikes with the damage the beam's damage
    /// effect deals.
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
            // `DamageEffect.Perform` reads the skill's current attack target,
            // falling back to its lock, after the wind-up's target checks.
            let Some(target) = skill.attack_target().or(lock) else {
                return Ok(());
            };
            // A hit that deals nothing strikes nothing: the warmup hits on a
            // unit wearing the Anti-Interference Module write no damage.
            let amount = damage_effect(damage);
            if amount < 1 {
                return Ok(());
            }
            // `FightControllBeamSkill.GetAttackEffect` answers its
            // `DamageEffect` for any skill of the class, an extra row's
            // among them, which strikes as its own `SkillDamageProvider`.
            return self.direct_effect_dealing((skill_ref, offset), target, amount, events);
        }
        // `ControllEffect.Perform` turns the skill's lock.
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
        // `Translate` lists the beam's owner among the unit's attackers
        // (`ExpSystem.AddAttackData`), as a hit does.
        let owner = self.actors[&actor_id].object_ref();
        let team = self.actors[&actor_id].placement.team;
        self.count_experience(Some(owner), team, FightActorRef::Unit(lock), false)?;
        // Then the unit it turns raises `OnMechBeHit` with the beam's owner
        // as the attacker, as a hit's `FightMech.OnHitted` does: a Void Eye
        // with Electromagnetic Armor switches the Hacker's technologies off.
        self.on_mech_be_hit(
            lock,
            owner,
            self.can_disable_target_tech(skill_ref, false),
            events,
        )?;
        // And the hit's effects are performed on it, as any hit's
        // (`BuffCycleController.PerformHitEffect`): a Hacker with
        // Electromagnetic Interference writes its buff on the unit each of
        // its beams turns.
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

    /// `TeamTranslationSystem.Update`: every unit whose progress has reached
    /// its life changes to the side of its first beam's owner. The keys are
    /// taken first and each is asked again as it comes: turning one unit
    /// stops the beams locked on it and its own, which may take another's
    /// entry away or change the side its owner stands on. Two Hackers that
    /// turn each other on one tick leave both on the side of the first one
    /// turned.
    pub(in crate::fight) fn update_translations(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        // `TeamTranslationSystem.OnMechDead`: a dead unit's entry goes.
        let actors = &self.actors;
        self.translations
            .retain(|entry| actors.get(&entry.target).is_some_and(Actor::alive));
        let keys = self
            .translations
            .iter()
            .map(|entry| entry.target)
            .collect::<Vec<_>>();
        let mut turned = Vec::new();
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
            // The first source whose skill carries a rate of life to bring
            // the unit up to (`CBLifeRecoveryRate` above `FPoint.Epsilon`).
            let recovery_q32 = entry
                .sources
                .iter()
                .map(|source| self.control_recovery_q32(source))
                .find(|&rate| rate > 0)
                .unwrap_or_default();
            if let (true, Some((team, kept))) = (due, turner)
                && self.change_team(target, (team, &kept), step, events)?
            {
                if recovery_q32 > 0 {
                    self.recover_turned(target, recovery_q32, events)?;
                }
                if !self.actors[&target].summoned
                    && self.actors[&target].placement.team != self.actors[&target].original_team
                    && !self.ids.turned_formations.contains_key(&target)
                {
                    turned.push(target);
                }
            }
        }
        self.turned_unnamed.append(&mut turned);
        Ok(())
    }

    /// The formation a turned unit is recorded under: `FightMech.GetMechTeam`
    /// answers none away from its original side, so the recorder numbers
    /// one for the unit itself
    /// as it first records it, walking the units by side, then by where they
    /// stand, `z` before `x`. The units turned on one tick take their
    /// formations in that order as the tick ends, wherever they stood as they
    /// turned: six Crawlers Multi Control turned at once number by how far
    /// up the field each stands. Only a unit's first turn needs numbering;
    /// `capture.formation_ids` keeps its unit-pointer key across later turns.
    /// Newly created units share this snapshot pass; creations not yet in
    /// the snapshot take the following numbers in creation-event order.
    /// A capture that dies before the snapshot consumes no formation number.
    pub(in crate::fight) fn name_new_formations(&mut self, first: u64, events: &mut [Event]) {
        if first == self.ids.next_formation {
            return;
        }
        // capture_frame numbers newly captured and newly created units in
        // one live-unit pass. Unobserved creations follow in trace order.
        let mut formations = (first..self.ids.next_formation)
            .filter(|formation| {
                self.actors
                    .values()
                    .any(|actor| actor.alive() && actor.placement.formation_id == *formation)
                    || events.iter().any(|event| {
                        matches!(event.payload, EventPayload::UnitCreated { formation_id, .. }
                        if formation_id == *formation)
                    })
            })
            .collect::<Vec<_>>();
        formations.sort_by_key(|formation| {
            self.actors
                .values()
                .find(|actor| actor.alive() && actor.placement.formation_id == *formation)
                .map_or((true, 0, 0, 0, *formation), |actor| {
                    (
                        false,
                        actor.placement.team,
                        actor.z_q32,
                        actor.x_q32,
                        *formation,
                    )
                })
        });
        self.ids.next_formation = first + u64::try_from(formations.len()).unwrap_or(u64::MAX);
        let renamed = formations
            .into_iter()
            .zip(first..self.ids.next_formation)
            .collect::<BTreeMap<_, _>>();
        let rename = |formation: &mut u64| {
            if let Some(&recorded) = renamed.get(formation) {
                *formation = recorded;
            }
        };
        for actor in self.actors.values_mut() {
            rename(&mut actor.placement.formation_id);
        }
        for appearing in &mut self.support.appearing {
            rename(&mut appearing.actor.placement.formation_id);
        }
        for formation in self.ids.turned_formations.values_mut() {
            rename(formation);
        }
        for event in events {
            if let EventPayload::UnitCreated { formation_id, .. } = &mut event.payload {
                rename(formation_id);
            }
        }
        for id in std::mem::take(&mut self.turned_unnamed) {
            let actor = &self.actors[&id];
            if actor.alive() && actor.placement.team != actor.original_team {
                self.ids
                    .turned_formations
                    .insert(id, actor.placement.formation_id);
            }
        }
    }

    /// A stroke that killed a turned unit: `DeadEffectSystem` queues it, and
    /// its `OnDead` waits until every unit and projectile has updated.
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

    /// `TeamTranslationSystem.OnMechDead` for a unit a beam turned, from
    /// `DeadEffectSystem` after the tick's updates: it goes back to the side
    /// it was deployed on, and every skill still locked on it stops its
    /// attack (`FightSkill.OnChangeTeam`). A Crawler that updated after the
    /// blow has met the death in its own update already.
    pub(in crate::fight) fn turned_unit_died(
        &mut self,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(actor) = self.actors.get(&unit_id) else {
            return Ok(());
        };
        // `TeamTranslationSystem.IsMechInFightGroup`: a summon stands in no
        // side's `FightTeam`, and dies on the side that turned it.
        if actor.placement.team == actor.original_team || actor.summoned {
            return Ok(());
        }
        let old_team = actor.placement.team;
        let (team, formation_id) = (actor.original_team, actor.original_formation);
        self.actor_change_team(unit_id, team);
        self.actors
            .get_mut(&unit_id)
            .expect("actor identity is stable")
            .placement
            .formation_id = formation_id;
        self.returned_dead.insert(unit_id);
        self.important_unit_change_team(unit_id, old_team, events)?;
        Ok(())
    }

    /// `FightActor.ChangeTeam`: the unit leaves its side's lists and trees
    /// for the other's (`FightTeamController.RemoveActor`, `AddActor`),
    /// after every unit of it, and every skill still locked on it stops its
    /// attack (`OnChangeTeam`, `FightSkill.OnChangeTeam`).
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
        // CSRC_WayPoint.OnMechChangeTeam cancels the path and immediately
        // calls ChangeToAutoMove, including when a dead unit returns.
        actor.command = None;
        self.team_change_epoch = self.team_change_epoch.wrapping_add(1);
        self.unit_recorder_changes_side(unit_id, old_team, team);
        self.shields_change_side(unit_id);
        self.add_opponent_actor(unit, team);
        self.joins_side_last(unit_id);
        let step = self.step_now;
        for (skill_ref, offset) in self.skills_locked_on(unit, Some(unit_id)) {
            self.lock_changed_team(skill_ref, offset, step);
        }
    }

    /// `FightSkill.OnChangeTeam`, for a skill whose lock changed side:
    /// `StopAttack`, which drops the lock and keeps the attack target, and
    /// then, unless the skill is idle already or cooling, its cooling, or
    /// `SkillIdleState` with its targets cleared when it has none. So the
    /// weapons of a skill that was idle go on naming what they named until
    /// it takes another, and a cooling's until the idle state it ends in
    /// clears them, as the Hacker's do; a Crawler that was striking a turned
    /// Crawler names nothing from the tick it falls. The motion is left to
    /// its own update.
    ///
    /// Each skill of a group hears it as its own `FightSkill`, `offset` its
    /// place in the group; one of the main skill's group that searches for
    /// the unit (`FightSkillBase.IsMainSearcher`) hands the unit the dropped
    /// lock too, as `StopAttack` does.
    fn lock_changed_team(&mut self, skill_ref: SkillRef, offset: usize, cooling_from: u64) {
        let cooling_steps =
            native_time_units_to_steps(self.skill_rules(skill_ref).cooling_time_units());
        // `OnChangeTeam` returns after `StopAttack` for a permanent
        // preemptive skill not yet active, and for the main skill while one
        // is active: the main skill that one has locked stays locked. A main
        // skill a running preemptive skill has locked leaves its lock state.
        let manager = self.skills(skill_ref.owner);
        let permanent_holds = match skill_ref.slot {
            SkillSlot::Main => manager.preemptive_active,
            SkillSlot::Extra(index) => {
                !manager.preemptive_active && manager.extras[index].rules.preemptive.is_some()
            }
        };
        let notifies_preemptive_idle = offset == 0
            && matches!(skill_ref.slot, SkillSlot::Extra(_))
            && self.takes_main_place(skill_ref);
        let core = self.skill_mut(skill_ref);
        if offset > 0 && skill_ref.slot == SkillSlot::Main && core.joined(offset).is_none() {
            core.set_mech_lock(None);
        }
        let skill = core.group_skill_mut(offset);
        // A skill firing at a shield has no attack target to go on naming,
        // as at the end of an attack (`SkillAttackState.Finish`).
        let fired_at = skill
            .attack_target()
            .filter(|_| skill.shield_target().is_none());
        skill.drop_lock();
        skill.performer.stop();
        if permanent_holds {
            if let FightActorRef::Unit(actor_id) = skill_ref.owner {
                self.sync_beam(actor_id);
            }
            return;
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
            // SkillIdleState.Enter executes its behaviour even when an
            // external OnChangeTeam callback, rather than Update, enters it.
            if notifies_preemptive_idle && entered_idle {
                self.preemptive_enters_idle(actor_id);
            }
            self.sync_beam(actor_id);
        }
    }

    /// Every owner's skill locked on a unit, the main skill's and each extra
    /// skill's, each skill of a group its own, each a `FightSkill` that
    /// hears its lock change side (`FightSkill.OnChangeTeam`), including a
    /// construction's skills: a Tarantula's
    /// Spider Mine skill drops a turned Crawler that dies and goes back to
    /// its side. `except` leaves one unit's out.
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

    /// `SkillDataChangeFloat.CBLifeRecoveryRate` of a beam's skill: what a
    /// `ControllBeamLifeRecoveryTech` of its owner writes on the skills it
    /// reaches, by the owner's level, none while the owner's technologies are
    /// disabled and the technology `CanDisable`.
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
        super::burrow::level_value(&recovery.rate, owner.placement.level)
    }

    /// The end of `TeamTranslationSystem.ChangeTeam` with a rate above
    /// `FPoint.Epsilon`: the unit turned is brought up to that rate of its
    /// maximum life, the `FPoint` product's whole part, by
    /// `FightMech.RecoveryLife` of what it lacks.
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

    /// `TeamTranslationSystem.ChangeTeam` and `FightActor.ChangeTeam`: the
    /// unit leaves its side's lists for the other's, and every skill locked
    /// on it stops its attack (`FightSkill.OnChangeTeam`).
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
        // `TeamTranslationSystem.ChangeTeam` first takes its buffs off.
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
        // It leaves its `MechTeam` for one of its own on the new side
        // (`FightMech.GetMechTeam` answers none for a turned unit), and its
        // skill lets go of what it was after and searches again. A summon
        // has no `MechTeam` to leave, and keeps the formation it is recorded
        // under.
        let formation_id = if self.actors[&unit_id].summoned {
            self.actors[&unit_id].placement.formation_id
        } else if team == self.actors[&unit_id].original_team {
            self.actors[&unit_id].original_formation
        } else if let Some(&formation_id) = self.ids.turned_formations.get(&unit_id) {
            // capture.formation_ids retains the unit-pointer key even while
            // GetMechTeam temporarily answers its original formation again.
            formation_id
        } else {
            let formation_id = self.ids.next_formation;
            self.ids.next_formation += 1;
            formation_id
        };
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("actor identity is stable");
        actor.placement.team = team;
        actor.placement.formation_id = formation_id;
        // CSRC_WayPoint.OnMechChangeTeam cancels the old side's command
        // and restores automatic movement before MotionController updates.
        actor.command = None;
        self.team_change_epoch = self.team_change_epoch.wrapping_add(1);
        // `OnChangeTeam` reaches `MechGrounpSystem.ChangeMechGroup`.
        self.change_group_side(unit_id, old_team);
        self.unit_recorder_changes_side(unit_id, old_team, team);
        self.interceptors_change_side(unit_id);
        self.shields_change_side(unit_id);
        self.add_opponent_actor(unit, team);
        self.joins_side_last(unit_id);
        // `FightSkill.EnterFight` subscribes each skill to its owner's
        // OnChangeTeam, including every grouped main and extra skill.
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
            self.lock_changed_team(skill_ref, offset, step.saturating_sub(1));
        }
        self.important_unit_change_team(unit_id, old_team, events)?;
        Ok(true)
    }
}

/// A warm-up hit's damage: `damage` times the multiplier in `FPoint`, whose
/// raw falls short of a thousandth, rounded down and at least one. A Hacker
/// of 3000 warms up at 2, not 3.
fn warm_up(damage: i64, multiplier: f64) -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the multiplier is the build's FPoint, its raw a whole number"
    )]
    let multiplier_raw = (multiplier * 4_294_967_296.0).round() as i64;
    let warm = (i128::from(damage) * i128::from(multiplier_raw)) >> 32;
    i64::try_from(warm).unwrap_or(i64::MAX).max(1)
}
