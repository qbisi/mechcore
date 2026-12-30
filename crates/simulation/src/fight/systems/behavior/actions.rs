//! Action execution, healing, and team-collapse helpers for [`BehaviorSystem`].

use std::collections::BTreeMap;

use mechcore_frame::{Event, EventPayload, ObjectKind, ObjectRef, UnitDeathReason};
use mechcore_modpack::{
    BehaviorCollapseReason, BehaviorDamageBasis, BehaviorDomainRef, BehaviorPreemptKind,
    CompiledBehaviorAction, pack_rules::ScalarOrByLevel,
};

use crate::{
    Error, Result,
    data::Index,
    fight::{
        MotionState, SkillRef, SkillSlot,
        combat::skill::{PreemptionHolder, PreemptionKind},
        math::{
            native_q32_magnitude, q32_mul, q32_to_space_rounded, seconds_q32_to_steps, space_to_q32,
        },
        terrain, timers, unit_height,
    },
    rules::UnitDomain,
};

use super::{
    BehaviorHookContext, DamageHit, EffectTarget, FightActorRef, HitKind, NATIVE_LOGIC_DELTA_Q32,
    Provider, Reach, Simulation, Struck, event,
};

fn eval_int_curve(curve: &ScalarOrByLevel<i64>, level: i64) -> i64 {
    match curve {
        ScalarOrByLevel::Scalar(v) => *v,
        ScalarOrByLevel::ByLevel(rows) => {
            let idx = usize::try_from(level.saturating_sub(1)).unwrap_or(0);
            rows.get(idx).or_else(|| rows.last()).copied().unwrap_or(0)
        }
    }
}

impl Simulation {
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub(super) fn execute_behavior_actions(
        &mut self,
        unit_id: u64,
        idx: usize,
        actions: &[CompiledBehaviorAction],
        ctx: BehaviorHookContext,
        mut events: Option<&mut Vec<Event>>,
        mut struck: Option<&mut Struck>,
        target_search_order: Option<&BTreeMap<u32, Vec<FightActorRef>>>,
    ) -> Result<()> {
        for action in actions {
            match action {
                CompiledBehaviorAction::SetCounter { value } => {
                    self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].counter = *value;
                }
                CompiledBehaviorAction::SetCounterSteps { duration_q32 } => {
                    let steps =
                        i32::try_from(crate::fight::math::seconds_q32_to_steps(*duration_q32))
                            .unwrap_or(i32::MAX);
                    self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].counter = steps;
                }
                CompiledBehaviorAction::AddCounter { by } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    inst.counter = inst.counter.saturating_add(*by);
                }
                CompiledBehaviorAction::SetCounterLinear { base, step } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    inst.counter = base.saturating_add(inst.cycles.saturating_mul(*step));
                }
                CompiledBehaviorAction::AddCycles { by } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    inst.cycles = inst.cycles.saturating_add(*by);
                }
                CompiledBehaviorAction::SpawnTemporaryShield { radius_q32, energy } => {
                    let level = self.behaviors.instances[&unit_id][idx].level;
                    let resolved_energy = eval_int_curve(energy, level);
                    let _ = self.spawn_temporary_shield(unit_id, *radius_q32, resolved_energy)?;
                }
                CompiledBehaviorAction::SetTimer { slot, value_q32 } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    *inst.timer_mut(*slot) = *value_q32;
                }
                CompiledBehaviorAction::AdvanceTimer { slot } => {
                    let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
                    let timer = inst.timer_mut(*slot);
                    *timer = timer.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                }
                CompiledBehaviorAction::HealSelf {
                    life_rate_q32,
                    flat,
                    ignore_disable,
                } => {
                    if *ignore_disable {
                        self.restore_unit_by_rate_and_flat(unit_id, *life_rate_q32, *flat);
                    } else {
                        self.heal_unit_by_rate_and_flat(
                            unit_id,
                            *life_rate_q32,
                            *flat,
                            events.as_deref_mut(),
                        )?;
                    }
                }
                CompiledBehaviorAction::HealArea {
                    range_q32,
                    flat_heal,
                    max_life_rate_q32,
                    units_only,
                    include_air,
                    include_enemies,
                } => {
                    let level = self.behaviors.instances[&unit_id][idx].level;
                    let flat = eval_int_curve(flat_heal, level);
                    self.execute_heal_area(
                        unit_id,
                        *range_q32,
                        flat,
                        *max_life_rate_q32,
                        *units_only,
                        *include_air,
                        *include_enemies,
                        events.as_deref_mut(),
                    )?;
                }
                CompiledBehaviorAction::RecycleWreckageHeal => {
                    if let BehaviorHookContext::HitTargetDied {
                        dead_max_life,
                        recycle_share_count,
                        ..
                    } = ctx
                    {
                        let share = i64::try_from(recycle_share_count.max(1)).unwrap_or(1);
                        let heal_amount = (dead_max_life / share).max(1);
                        self.heal_unit_by_amount(unit_id, heal_amount, events.as_deref_mut())?;
                    }
                }
                CompiledBehaviorAction::DetonateTarget {
                    damage_base,
                    range_q32,
                    include_allies,
                    scale_with_tower,
                } => {
                    if let BehaviorHookContext::LethalHit {
                        killed_unit_id,
                        source_team,
                        ..
                    } = ctx
                        && let Some(out_events) = events.as_deref_mut()
                    {
                        let base =
                            eval_int_curve(damage_base, self.actors[&unit_id].placement.level);
                        let amount = if *scale_with_tower {
                            self.apply_tower_debuff_damage_rate(unit_id, base)?
                        } else {
                            base
                        };
                        let (killed_x, killed_z, killed_domain) = {
                            let killed = &self.actors[&killed_unit_id];
                            (killed.x_q32, killed.z_q32, killed.domain)
                        };
                        let attacker_team = self.actors[&unit_id].placement.team;
                        let det_hit = DamageHit {
                            cause: None,
                            source: Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                            source_team,
                            team: attacker_team,
                            effect: if *include_allies {
                                EffectTarget::Both
                            } else {
                                EffectTarget::Opponent
                            },
                            amount,
                            provider: Provider::Skill { melee: false },
                            projectile: None,
                            skill_slot: None,
                            aimed: None,
                            center_q32: (killed_x, killed_z),
                            center_y_q32: None,
                            strikes_buildings: true,
                            splash_radius: q32_to_space_rounded(*range_q32),
                            reach: Reach::Domain(killed_domain),
                            skill_damage: None,
                            kind: HitKind::SecondarySplash,
                            shield: None,
                            crosses_shields: false,
                            shield_damage: None,
                        };
                        let det_struck = self.perform_damage(det_hit, out_events)?;
                        if let Some(outer_struck) = struck.as_deref_mut() {
                            outer_struck.ends.extend(det_struck.ends);
                        }
                    }
                }
                CompiledBehaviorAction::DetonateSelf {
                    damage_basis,
                    multiplier_q32,
                    radius_q32,
                    include_allies,
                } => {
                    if let BehaviorHookContext::DeferredDeath { remaining_life } = ctx
                        && let Some(out_events) = events.as_deref_mut()
                    {
                        let base = match damage_basis {
                            BehaviorDamageBasis::Attack => self
                                .skill_attacker(SkillRef {
                                    owner: FightActorRef::Unit(unit_id),
                                    slot: SkillSlot::Main,
                                })
                                .map_or(0, |a| a.attack_damage),
                            BehaviorDamageBasis::MaxLife => self.actors[&unit_id].stats.max_life(),
                            BehaviorDamageBasis::CurrentLife => remaining_life.unwrap_or(0),
                        };
                        let amount = q32_mul(base << 32, *multiplier_q32) >> 32;
                        if amount > 0 {
                            let (owner_ref, team, x_q32, z_q32, y_q32, radius, targets) = {
                                let actor = &self.actors[&unit_id];
                                (
                                    actor.object_ref(),
                                    actor.original_team,
                                    actor.x_q32,
                                    actor.z_q32,
                                    space_to_q32(unit_height(actor.domain)),
                                    q32_to_space_rounded(*radius_q32)
                                        .saturating_add(actor.rules.collision_radius()),
                                    actor.rules.attack.targets,
                                )
                            };
                            let det_hit = DamageHit {
                                cause: None,
                                source: Some(owner_ref),
                                source_team: team,
                                team,
                                effect: if *include_allies {
                                    EffectTarget::Both
                                } else {
                                    EffectTarget::Opponent
                                },
                                amount,
                                provider: Provider::Other,
                                projectile: None,
                                skill_slot: None,
                                aimed: None,
                                center_q32: (x_q32, z_q32),
                                center_y_q32: Some(y_q32),
                                strikes_buildings: true,
                                splash_radius: radius,
                                reach: Reach::Targets(targets),
                                skill_damage: None,
                                kind: HitKind::SecondarySplash,
                                shield: None,
                                crosses_shields: false,
                                shield_damage: None,
                            };
                            let det_struck = self.perform_damage(det_hit, out_events)?;
                            if let Some(outer_struck) = struck.as_deref_mut() {
                                outer_struck.ends.extend(det_struck.ends);
                            }
                            if let Some(ann) = self.tick_annotations.as_mut() {
                                ann.death_detonations.push(
                                    mechcore_frame::annotations::DeathDetonationAnnotation {
                                        unit_id,
                                        radius_cm: crate::fight::q32_to_centimetres(space_to_q32(
                                            radius,
                                        )),
                                    },
                                );
                            }
                        }
                    }
                }
                CompiledBehaviorAction::CollapseTeamIfLastAnchor { reason } => {
                    self.execute_collapse_team_if_last_anchor(unit_id, idx, *reason);
                }
                CompiledBehaviorAction::SpawnTerrain {
                    kind,
                    radius_q32,
                    life_time_q32,
                    rounds,
                    remote_damage_reduction_q32,
                    buff,
                } => {
                    if *kind == mechcore_modpack::pack_rules::TerrainKind::Oil {
                        return Err(Error::new("behavior spawn_terrain does not support oil"));
                    }
                    let (owner_ref, team_id, x_q32, z_q32) = {
                        let actor = &self.actors[&unit_id];
                        (
                            actor.object_ref(),
                            actor.placement.team,
                            actor.x_q32,
                            actor.z_q32,
                        )
                    };
                    let compiled_buff = buff
                        .as_deref()
                        .map(|b| {
                            crate::modifier::CompiledBuff::from_behavior_buff(b, &self.document)
                                .map_err(Error::new)
                        })
                        .transpose()?;
                    self.spawn_terrain(terrain::TerrainSpawn {
                        source: owner_ref,
                        origin: mechcore_frame::TerrainOrigin::Unit { owner: owner_ref },
                        team_id,
                        terrain_type: terrain::map_terrain_type(*kind),
                        position_q32: (x_q32, 0, z_q32),
                        radius_q32: *radius_q32,
                        life_time_q32: *life_time_q32,
                        fire_life_time_q32: None,
                        remote_damage_reduction_q32: *remote_damage_reduction_q32,
                        buff: compiled_buff,
                        spec_rounds: rounds.unwrap_or(1),
                        elapsed_rounds: 0,
                        cut_by_shields: *kind
                            != mechcore_modpack::pack_rules::TerrainKind::Sandstorm,
                        converted: false,
                        provider: if *kind == mechcore_modpack::pack_rules::TerrainKind::Fire
                            && matches!(ctx, BehaviorHookContext::DeferredDeath { .. })
                        {
                            let inst = &self.behaviors.instances[&unit_id][idx];
                            let intrinsic_unit = (inst.source_kind
                                == crate::modifier::RuleSourceKind::Specialist
                                && inst.source_id == 0)
                                .then_some(self.actors[&unit_id].rules.unit_type_id);
                            terrain::TerrainProvider::DeathExplosion {
                                source_kind: inst.source_kind,
                                source_id: inst.source_id,
                                intrinsic_unit,
                            }
                        } else {
                            terrain::TerrainProvider::Unit {
                                team: team_id,
                                owner: owner_ref,
                            }
                        },
                        initial_grid: None,
                    })?;
                }
                CompiledBehaviorAction::ClearTerrain {
                    radius_q32,
                    add_collision_radius,
                    kinds,
                } => {
                    let (x_q32, z_q32, eff_radius_q32) = {
                        let actor = &self.actors[&unit_id];
                        let extra = if *add_collision_radius {
                            space_to_q32(actor.rules.collision_radius())
                        } else {
                            0
                        };
                        (actor.x_q32, actor.z_q32, radius_q32.saturating_add(extra))
                    };
                    self.clear_terrains_in_radius((x_q32, z_q32), eff_radius_q32, kinds);
                }
                CompiledBehaviorAction::AuthorizeSlotStart => {
                    self.behaviors.slot_start_authorized = true;
                }
                CompiledBehaviorAction::TryPreempt { slot, mode } => {
                    let Some(SkillSlot::Extra(index)) = self.resolve_behavior_slot(unit_id, slot)
                    else {
                        continue;
                    };
                    let mapped = match mode {
                        BehaviorPreemptKind::Transient => PreemptionKind::Transient,
                        BehaviorPreemptKind::Permanent => PreemptionKind::Permanent,
                    };
                    let acquired = self
                        .actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable")
                        .skills
                        .try_preempt(PreemptionHolder::Extra(index), mapped);
                    if acquired
                        && *mode == BehaviorPreemptKind::Permanent
                        && self.tick_annotations.is_some()
                    {
                        let flat_slot = u16::try_from(
                            self.actors[&unit_id]
                                .skills
                                .flat_slot_of(SkillSlot::Extra(index), 0),
                        )
                        .unwrap_or(0);
                        self.behaviors
                            .pending_permanent_preemptions
                            .push((unit_id, idx, flat_slot));
                    }
                    if acquired
                        && *mode == BehaviorPreemptKind::Transient
                        && let Some(order) = target_search_order
                    {
                        let skill_ref = SkillRef::extra(FightActorRef::Unit(unit_id), index);
                        self.search_skill_lock_target(skill_ref, order)?;
                    }
                }
                CompiledBehaviorAction::ReleasePreemption { slot } => {
                    let Some(SkillSlot::Extra(index)) = self.resolve_behavior_slot(unit_id, slot)
                    else {
                        continue;
                    };
                    if let Some(actor) = self.actors.get_mut(&unit_id) {
                        actor
                            .skills
                            .release_preemption(PreemptionHolder::Extra(index));
                    }
                }
                CompiledBehaviorAction::ResetSlot { slot } => {
                    let Some(resolved) = self.resolve_behavior_slot_members(unit_id, slot) else {
                        continue;
                    };
                    if let Some(actor) = self.actors.get_mut(&unit_id) {
                        match resolved {
                            super::ResolvedBehaviorSlot::Main => {
                                actor.skills.reset_slot(SkillSlot::Main);
                            }
                            super::ResolvedBehaviorSlot::MainJoined(members) => {
                                for member in members {
                                    actor.skills.reset_member(SkillSlot::Main, member);
                                }
                            }
                            super::ResolvedBehaviorSlot::Extra(indices) => {
                                for idx in indices {
                                    actor.skills.reset_slot(SkillSlot::Extra(idx));
                                }
                            }
                        }
                    }
                }
                CompiledBehaviorAction::SetMotionDriver { slot } => {
                    let Some(target) = self.resolve_behavior_slot(unit_id, slot) else {
                        continue;
                    };
                    if let Some(actor) = self.actors.get_mut(&unit_id) {
                        actor.skills.motion_attacker = target;
                    }
                }
                CompiledBehaviorAction::EnterMotionIdle => {
                    if self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
                        self.cancel_movement_ability_for_motion_override(unit_id);
                        if let Some(actor) = self.actors.get_mut(&unit_id) {
                            if actor.motion.state != MotionState::Idle {
                                actor.motion.next_target_x_q32 = actor.x_q32;
                                actor.motion.next_target_z_q32 = actor.z_q32;
                                actor.motion.next_speed_q32 = 0;
                                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
                            }
                            actor.motion.state = MotionState::Idle;
                        }
                    }
                }
                CompiledBehaviorAction::ApplySelfBuff { buff } => {
                    if !self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
                        continue;
                    }
                    let Some(out_events) = events.as_deref_mut() else {
                        return Err(Error::new(
                            "behavior apply_self_buff invoked without an event sink",
                        ));
                    };
                    let compiled =
                        crate::modifier::CompiledBuff::from_behavior_buff(buff, &self.document)
                            .map_err(Error::new)?;
                    let (owner_ref, team) = {
                        let actor = &self.actors[&unit_id];
                        (actor.object_ref(), actor.placement.team)
                    };
                    let _ = self.try_apply_compiled_buff(
                        unit_id,
                        Some(owner_ref),
                        team,
                        &compiled,
                        crate::fight::Q32_ONE,
                        out_events,
                    )?;
                }
                CompiledBehaviorAction::MachineAction { slot } => {
                    if let BehaviorHookContext::MovementEvent { event_id } = ctx
                        && let Some(bound) = self.behaviors.instances[&unit_id][idx]
                            .movement_bindings
                            .as_deref()
                            .and_then(|b| b.actions.get(usize::from(*slot)).copied())
                    {
                        match bound.op {
                            crate::rules::BoundMovementOp::ScaleActiveTimer { rate_q32 } => {
                                self.apply_movement_scale_action(
                                    unit_id,
                                    bound.action_id,
                                    event_id,
                                    rate_q32,
                                );
                            }
                        }
                    }
                }
                CompiledBehaviorAction::ScheduleTimer {
                    delay_q32,
                    allow_dead,
                } => {
                    if *allow_dead || self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
                        self.schedule_behavior_timer(unit_id, idx, *delay_q32, *allow_dead);
                    }
                }
                CompiledBehaviorAction::CancelTimers => {
                    self.cancel_behavior_timer(unit_id, idx);
                }
                CompiledBehaviorAction::LockSlot { slot } => {
                    if let Some(resolved) = self.resolve_behavior_slot_members(unit_id, slot)
                        && let Some(actor) = self.actors.get_mut(&unit_id)
                    {
                        match resolved {
                            super::ResolvedBehaviorSlot::Main => {
                                actor.skills.lock_slot(SkillSlot::Main);
                            }
                            super::ResolvedBehaviorSlot::MainJoined(members) => {
                                for member in members {
                                    actor.skills.lock_member(SkillSlot::Main, member);
                                }
                            }
                            super::ResolvedBehaviorSlot::Extra(indices) => {
                                for idx in indices {
                                    actor.skills.lock_slot(SkillSlot::Extra(idx));
                                }
                            }
                        }
                    }
                }
                CompiledBehaviorAction::UnlockSlot { slot } => {
                    if self.actors.get(&unit_id).is_some_and(super::Actor::alive)
                        && let Some(resolved) = self.resolve_behavior_slot_members(unit_id, slot)
                        && let Some(actor) = self.actors.get_mut(&unit_id)
                    {
                        match resolved {
                            super::ResolvedBehaviorSlot::Main => {
                                actor.skills.unlock_slot(SkillSlot::Main);
                            }
                            super::ResolvedBehaviorSlot::MainJoined(members) => {
                                for member in members {
                                    actor.skills.unlock_member(SkillSlot::Main, member);
                                }
                            }
                            super::ResolvedBehaviorSlot::Extra(indices) => {
                                for idx in indices {
                                    actor.skills.unlock_slot(SkillSlot::Extra(idx));
                                }
                            }
                        }
                    }
                }
                CompiledBehaviorAction::SetBodyEnabled { enabled } => {
                    if let Some(actor) = self.actors.get_mut(&unit_id) {
                        if *enabled {
                            actor.motion.body_disabled = false;
                        } else {
                            let body = actor.body_rotation_q32;
                            if actor.has_body()
                                && let Some(weapon) =
                                    actor.skills.main.weapon_rotations_q32.first_mut()
                            {
                                *weapon = body;
                            }
                            actor.motion.body_disabled = true;
                        }
                    }
                }
                CompiledBehaviorAction::BeginSlotReload { slot } => {
                    if let Some(resolved) = self.resolve_behavior_slot_members(unit_id, slot)
                        && let Some(actor) = self.actors.get_mut(&unit_id)
                    {
                        match resolved {
                            super::ResolvedBehaviorSlot::Main => {
                                actor
                                    .skills
                                    .main
                                    .enter(crate::fight::skill::SkillState::Reloading);
                            }
                            super::ResolvedBehaviorSlot::MainJoined(members) => {
                                for member in members {
                                    actor
                                        .skills
                                        .main
                                        .sibling_mut(member)
                                        .enter(crate::fight::skill::SkillState::Reloading);
                                }
                            }
                            super::ResolvedBehaviorSlot::Extra(indices) => {
                                for extra_idx in indices {
                                    actor.skills.extras[extra_idx]
                                        .enter(crate::fight::skill::SkillState::Reloading);
                                }
                            }
                        }
                        self.behaviors.slot_pre_update_consumed = true;
                    }
                }
                CompiledBehaviorAction::FinishSlotReload { slot } => {
                    if let Some(resolved) = self.resolve_behavior_slot_members(unit_id, slot)
                        && let Some(actor) = self.actors.get_mut(&unit_id)
                    {
                        let idle = crate::fight::skill::SkillState::Idle { ready_step: None };
                        let reset = crate::fight::SEARCH_TARGET_RESET_TICKS;
                        match resolved {
                            super::ResolvedBehaviorSlot::Main => {
                                actor.skills.main.enter(idle);
                                actor.skills.main.search_target_time = reset;
                            }
                            super::ResolvedBehaviorSlot::MainJoined(members) => {
                                for member in members {
                                    let sibling = actor.skills.main.sibling_mut(member);
                                    sibling.enter(idle);
                                    sibling.search_target_time = reset;
                                }
                            }
                            super::ResolvedBehaviorSlot::Extra(indices) => {
                                for extra_idx in indices {
                                    actor.skills.extras[extra_idx].enter(idle);
                                    actor.skills.extras[extra_idx].search_target_time = reset;
                                }
                            }
                        }
                        self.behaviors.slot_pre_update_consumed = true;
                    }
                }
                CompiledBehaviorAction::SetPhysicalDomain { domain } => {
                    if let Some(actor) = self.actors.get_mut(&unit_id) {
                        let resolved = resolve_behavior_domain(actor.rules.domain, *domain);
                        if actor.domain != resolved {
                            actor.domain = resolved;
                            actor.placed_domain = resolved;
                        }
                    }
                }
                CompiledBehaviorAction::SetModifierDomain { domain } => {
                    self.set_behavior_modifier_domain(unit_id, *domain)?;
                }
                CompiledBehaviorAction::ClearCommand => {
                    self.clear_waypoint_command(unit_id);
                }
            }
        }
        Ok(())
    }

    fn restore_unit_by_rate_and_flat(&mut self, target_id: u64, life_rate_q32: i64, flat: i64) {
        let Some(max_life) = self
            .actors
            .get(&target_id)
            .filter(|a| a.alive())
            .map(|a| a.stats.max_life())
        else {
            return;
        };
        let rate_part = (i128::from(max_life) * i128::from(life_rate_q32)) >> 32;
        let amount = i64::try_from(rate_part.saturating_add(i128::from(flat))).unwrap_or(i64::MAX);
        if amount <= 0 {
            return;
        }
        if let Some(actor) = self.actors.get_mut(&target_id) {
            actor.life = actor
                .life
                .saturating_add(amount)
                .min(actor.stats.max_life());
        }
    }

    fn heal_unit_by_rate_and_flat(
        &mut self,
        target_id: u64,
        life_rate_q32: i64,
        flat: i64,
        events: Option<&mut Vec<Event>>,
    ) -> Result<()> {
        let Some(max_life) = self
            .actors
            .get(&target_id)
            .filter(|a| a.alive())
            .map(|a| a.stats.max_life())
        else {
            return Ok(());
        };
        let rate_part = (i128::from(max_life) * i128::from(life_rate_q32)) >> 32;
        let heal_raw =
            i64::try_from(rate_part.saturating_add(i128::from(flat))).unwrap_or(i64::MAX);
        self.heal_unit_by_amount(target_id, heal_raw, events)
    }

    pub(in crate::fight) fn heal_unit_by_amount(
        &mut self,
        target_id: u64,
        amount: i64,
        events: Option<&mut Vec<Event>>,
    ) -> Result<()> {
        if amount <= 0 || self.is_recover_disabled(target_id) {
            return Ok(());
        }
        let Some(actor) = self.actors.get_mut(&target_id) else {
            return Ok(());
        };
        if !actor.alive() {
            return Ok(());
        }
        let missing = actor.stats.max_life().saturating_sub(actor.life).max(0);
        let actual = amount.min(missing);
        if actual <= 0 {
            return Ok(());
        }
        let Some(out_events) = events else {
            return Err(Error::new(
                "behavior healing action invoked in a hook context without an event sink",
            ));
        };
        actor.life = actor.life.saturating_add(actual);
        let target_ref = actor.object_ref();
        out_events.push(event(
            None,
            None,
            None,
            Some(target_ref),
            EventPayload::Healing {
                amount: i32::try_from(actual).map_err(|_| Error::new("heal amount exceeds i32"))?,
            },
        ));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_heal_area(
        &mut self,
        healer_id: u64,
        range_q32: i64,
        flat_heal: i64,
        max_life_rate_q32: i64,
        units_only: bool,
        include_air: bool,
        include_enemies: bool,
        mut events: Option<&mut Vec<Event>>,
    ) -> Result<()> {
        let Some((healer_team, healer_x_q32, healer_z_q32)) = self
            .actors
            .get(&healer_id)
            .filter(|a| a.alive())
            .map(|healer| (healer.placement.team, healer.x_q32, healer.z_q32))
        else {
            return Ok(());
        };
        if !units_only {
            return Err(Error::new(
                "heal_area with units_only: false (building healing) is not supported in this simulator stage",
            ));
        }
        let mut target_units = Vec::new();
        for (team, candidates) in self.target_search_order() {
            if !include_enemies && team != healer_team {
                continue;
            }
            for candidate in candidates {
                if let FightActorRef::Unit(target_id) = candidate {
                    let target = &self.actors[&target_id];
                    if !target.alive()
                        || self.is_travelling(target_id)
                        || (!include_air && target.domain == UnitDomain::Air)
                    {
                        continue;
                    }
                    let dist_q32 = native_q32_magnitude(
                        target.x_q32.saturating_sub(healer_x_q32),
                        target.z_q32.saturating_sub(healer_z_q32),
                    )
                    .saturating_sub(space_to_q32(target.rules.collision_radius()));
                    if dist_q32 <= range_q32 {
                        target_units.push(target_id);
                    }
                }
            }
        }
        for target_id in target_units {
            self.heal_unit_by_rate_and_flat(
                target_id,
                max_life_rate_q32,
                flat_heal,
                events.as_deref_mut(),
            )?;
        }
        Ok(())
    }

    fn execute_collapse_team_if_last_anchor(
        &mut self,
        unit_id: u64,
        idx: usize,
        reason: BehaviorCollapseReason,
    ) {
        let Some(anchor_team) = self.behaviors.anchor_teams.remove(&(unit_id, idx)) else {
            return;
        };
        if let Some(anchors) = self.behaviors.team_anchors.get_mut(&anchor_team) {
            anchors.remove(&(unit_id, idx));
            if !anchors.is_empty() {
                return;
            }
        }
        let victims: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|&uid| {
                uid != unit_id
                    && self
                        .actors
                        .get(&uid)
                        .is_some_and(|a| a.alive() && a.placement.team == anchor_team)
            })
            .collect();
        let death_reason = match reason {
            BehaviorCollapseReason::DominionCore => UnitDeathReason::DominionCore,
        };
        let source_ref = Some(ObjectRef::new(ObjectKind::Unit, unit_id));
        for victim_id in victims {
            let (position, was_turned) = {
                let actor = self
                    .actors
                    .get_mut(&victim_id)
                    .expect("collapse victim exists");
                if !actor.alive() {
                    continue;
                }
                actor.life = 0;
                (
                    actor.recorded_position(),
                    actor.placement.team != actor.original_team,
                )
            };
            if was_turned {
                self.turned_fallen.push(victim_id);
            }
            self.on_actor_dead(victim_id);
            self.fallen_buildings.push(event(
                Some(ObjectRef::new(ObjectKind::Unit, victim_id)),
                source_ref,
                Some(anchor_team),
                None,
                EventPayload::UnitDied {
                    position,
                    reason: death_reason,
                },
            ));
        }
    }

    pub(super) fn schedule_behavior_timer(
        &mut self,
        unit_id: u64,
        idx: usize,
        delay_q32: i64,
        allow_dead: bool,
    ) {
        let steps = seconds_q32_to_steps(delay_q32.max(0));
        let due = self
            .step_now
            .saturating_add(steps.saturating_sub(u64::from(self.timers.updating)).max(1));
        let callback = timers::Callback::Behavior {
            unit_id,
            instance_index: idx,
        };
        if self.behaviors.instances[&unit_id][idx]
            .active_timer
            .is_some()
        {
            self.timers.stop(callback);
        }
        let timer_id = self.timers.start(callback);
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].active_timer =
            Some((timer_id, due, allow_dead));
    }

    pub(super) fn cancel_behavior_timer(&mut self, unit_id: u64, idx: usize) {
        if let Some(insts) = self.behaviors.instances.get_mut(&unit_id)
            && let Some(inst) = insts.get_mut(idx)
            && inst.active_timer.take().is_some()
        {
            self.timers.stop(timers::Callback::Behavior {
                unit_id,
                instance_index: idx,
            });
        }
    }

    pub(super) fn set_behavior_modifier_domain(
        &mut self,
        unit_id: u64,
        target: BehaviorDomainRef,
    ) -> Result<()> {
        let base = self.actors[&unit_id].rules.domain;
        let domain = resolve_behavior_domain(base, target);
        let Some((before, corrections)) = self.behaviors.domain_state.get_mut(&unit_id).map(|st| {
            let prev = st.0;
            st.0 = domain;
            (prev, st.1.clone())
        }) else {
            return Ok(());
        };
        if before == domain || corrections.is_empty() {
            return Ok(());
        }
        for (held_in, channel, entry) in corrections {
            {
                let actor = self.actors.get_mut(&unit_id).expect("domain owner exists");
                let overlay = actor.stats.overlays.channel(channel);
                if held_in == before {
                    overlay.remove(entry);
                } else if held_in == domain {
                    overlay.write(entry);
                }
            }
            if entry.index == Index::MaxLife {
                self.refresh_unit_life_data(unit_id)?;
            }
        }
        self.refresh_unit_life_data(unit_id)?;
        if self.has_stepped {
            self.refresh_skill_attack_intervals_for_emp(unit_id, true)?;
        }
        Ok(())
    }
}

pub(super) const fn resolve_behavior_domain(
    base: UnitDomain,
    target: BehaviorDomainRef,
) -> UnitDomain {
    match (target, base) {
        (BehaviorDomainRef::Base, base) => base,
        (BehaviorDomainRef::Opposite, UnitDomain::Ground) => UnitDomain::Air,
        (BehaviorDomainRef::Opposite, UnitDomain::Air) => UnitDomain::Ground,
    }
}
