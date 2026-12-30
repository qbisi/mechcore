//! L1 battlefield power (`battle_skills`) side-table (`PowerSystem`).
//!
//! Executes ModPack-declared battlefield powers (`Damage`, `Buff`, `Shield`, `Terrain`)
//! cleanly in a side-table without adding fields to [`Actor`] or [`Placement`]:
//! - Allocates dense `BattleSkill` identities (`1..=N`, blue then red in layout
//!   order) and pre-generates sub-effect target coordinates (`Circle`, `Line`,
//!   `RandomCircle`) from the casting team's RNG stream before units draw their
//!   initial attack-interval staggers.
//! - Steps waiting/falling sub-effects each tick in the pre-core phase (after
//!   periodic buff sources, before sentry missiles), testing mid-fall
//!   shield interception, emitting `BattleSkillResolved`, and routing effects
//!   through the damage, buff, shield, and terrain pipelines.

pub(in crate::fight) mod waypoint;

use mechcore_frame::{
    Event, EventPayload, ObjectKind, ObjectRef, QVec3, SkillIdentity, Visibility,
};

use crate::{
    Error, Result,
    layout::{CompiledBattleSkill, CompiledLayout, CompiledPowerEffect, CompiledPowerShape},
    rules::AttackTargets,
};

use super::{
    C0_1_RAW, DamageHit, EffectTarget, FightActorRef, HitKind, NATIVE_LOGIC_DELTA_Q32, Provider,
    Q32_ONE, Reach, Simulation, event,
    math::{
        fpoint_less_or_equal, native_q32_magnitude, q32_mul, q32_sqrt, seconds_q32_to_steps,
        space_to_q32,
    },
};

#[derive(Debug, Clone)]
struct SubEffect {
    sub_index: u32,
    spawn_step: u64,
    x_q32: i64,
    y_q32: i64,
    z_q32: i64,
    active: bool,
    resolved: bool,
}

#[derive(Debug, Clone)]
struct ActivePower {
    skill_id: u64,
    manifest_index: usize,
    name: String,
    team: u32,
    sub_radius_q32: i64,
    sub_radius_space: i64,
    target_y_q32: i64,
    move_speed_q32: i64,
    fall_step_q32: i64,
    effect: CompiledPowerEffect,
    subs: Vec<SubEffect>,
}

impl ActivePower {
    /// Whether falling sub-effects of this power can be intercepted mid-air by
    /// any standing battlefield shield.
    const fn intercepts_shields(&self) -> bool {
        if self.move_speed_q32 <= 0 {
            return false;
        }
        match &self.effect {
            CompiledPowerEffect::Damage {
                crosses_shields, ..
            } => !*crosses_shields,
            CompiledPowerEffect::Buff {
                shield_damage,
                buff,
                ..
            } => *shield_damage > 0 || buff.debuff,
            CompiledPowerEffect::Shield { .. }
            | CompiledPowerEffect::Support { .. }
            | CompiledPowerEffect::Waypoint => false,
            CompiledPowerEffect::Terrain { .. } => true,
        }
    }
}

/// Side-table managing all released battlefield powers in a fight.
#[derive(Debug, Default)]
pub(in crate::fight) struct PowerSystem {
    powers: Vec<ActivePower>,
    pub(in crate::fight) waypoints: waypoint::WaypointSystem,
}

impl PowerSystem {
    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.powers.is_empty()
    }
}

impl Simulation {
    /// Initializes released battlefield powers after `start_side_streams` and
    /// BEFORE `deploy_attack_intervals`, so `RandomCircle` powers consume their
    /// team RNG stream before any unit draws its opening attack-interval stagger.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn start_powers(&mut self, layout: &CompiledLayout) -> Result<()> {
        if layout.battle_skills.is_empty() {
            return Ok(());
        }
        for compiled in &layout.battle_skills {
            let skill_id = self
                .ids
                .objects
                .allocate_object(ObjectKind::BattleSkill)?
                .id;
            let manifest_index = self.manifest.skills.len();
            self.manifest.skills.push(SkillIdentity {
                layout_ordinal: compiled.layout_ordinal,
                name: compiled.name.clone(),
                positions: compiled.positions.clone(),
                skill_id,
                skill_type_id: compiled.skill_type_id,
                team_id: compiled.team,
                trigger_tick: None,
            });
            if matches!(compiled.effect, CompiledPowerEffect::Waypoint) {
                self.assign_waypoint_path(
                    compiled.team,
                    &compiled.positions,
                    compiled.shape.sub_radius_q32(),
                );
                continue;
            }

            let (count, start_time_q32, move_speed_q32, move_time_q32, interval_q32, target_y_q32) =
                match &compiled.effect {
                    CompiledPowerEffect::Buff {
                        start_time_q32,
                        move_speed_q32,
                        move_time_q32,
                        ..
                    } => (1, *start_time_q32, *move_speed_q32, *move_time_q32, 0, 0),
                    CompiledPowerEffect::Shield {
                        start_time_q32,
                        move_speed_q32,
                        move_time_q32,
                        ..
                    } => (
                        1,
                        *start_time_q32,
                        *move_speed_q32,
                        *move_time_q32,
                        0,
                        compiled.shape.sub_radius_q32(),
                    ),
                    CompiledPowerEffect::Support { start_time_q32, .. } => {
                        (1, *start_time_q32, 0, 0, 0, 0)
                    }
                    CompiledPowerEffect::Waypoint => unreachable!("waypoints handled above"),
                    CompiledPowerEffect::Damage {
                        count,
                        start_time_q32,
                        move_speed_q32,
                        move_time_q32,
                        interval_q32,
                        ..
                    }
                    | CompiledPowerEffect::Terrain {
                        count,
                        start_time_q32,
                        move_speed_q32,
                        move_time_q32,
                        interval_q32,
                        ..
                    } => (
                        *count,
                        *start_time_q32,
                        *move_speed_q32,
                        *move_time_q32,
                        *interval_q32,
                        0,
                    ),
                };

            let points = self.sample_power_points(compiled, count)?;
            let wait_ticks =
                seconds_q32_to_steps(start_time_q32.saturating_sub(move_time_q32).max(0));
            let interval_ticks = seconds_q32_to_steps(interval_q32);
            let eff_move_time_q32 = start_time_q32.min(move_time_q32);
            let start_y_q32 = if move_speed_q32 > 0 && eff_move_time_q32 > 0 {
                target_y_q32.saturating_add(q32_mul(move_speed_q32, eff_move_time_q32))
            } else {
                target_y_q32
            };
            let fall_step_q32 = if move_speed_q32 > 0 {
                q32_mul(move_speed_q32, NATIVE_LOGIC_DELTA_Q32)
            } else {
                0
            };

            let mut subs = Vec::with_capacity(points.len());
            let mut prev_spawn: Option<u64> = None;
            for (index, (x_q32, z_q32)) in points.into_iter().enumerate() {
                let idx_u64 = u64::try_from(index)
                    .map_err(|_| Error::new("battle skill sub-effect index overflow"))?;
                let sub_index = u32::try_from(index)
                    .map_err(|_| Error::new("battle skill sub-effect index exceeds u32"))?;
                let target_spawn = if wait_ticks == 0 {
                    2_u64.saturating_add(idx_u64.saturating_mul(interval_ticks))
                } else if index == 0 {
                    wait_ticks.saturating_add(1)
                } else {
                    wait_ticks.saturating_add(idx_u64.saturating_mul(interval_ticks))
                };
                // Sub-effects activate strictly in order (at most one per tick
                // when `interval == 0`), matching `skill_schedule_landings`.
                let spawn_step = match prev_spawn {
                    Some(prev) => target_spawn.max(prev.saturating_add(1)),
                    None => target_spawn,
                };
                prev_spawn = Some(spawn_step);
                subs.push(SubEffect {
                    sub_index,
                    spawn_step,
                    x_q32,
                    y_q32: start_y_q32,
                    z_q32,
                    active: false,
                    resolved: false,
                });
            }

            self.powers.powers.push(ActivePower {
                skill_id,
                manifest_index,
                name: compiled.name.clone(),
                team: compiled.team,
                sub_radius_q32: compiled.shape.sub_radius_q32(),
                sub_radius_space: compiled.shape.sub_radius_space(),
                target_y_q32,
                move_speed_q32,
                fall_step_q32,
                effect: compiled.effect.clone(),
                subs,
            });
        }
        Ok(())
    }

    fn sample_power_points(
        &mut self,
        compiled: &CompiledBattleSkill,
        count: u32,
    ) -> Result<Vec<(i64, i64)>> {
        let count_usize =
            usize::try_from(count).map_err(|_| Error::new("battle skill count exceeds usize"))?;
        match compiled.shape {
            CompiledPowerShape::Circle { .. } => {
                let center = compiled.positions[0];
                Ok(vec![(center.x, center.z); count_usize])
            }
            CompiledPowerShape::Line { .. } => {
                let p0 = compiled.positions[0];
                let p1 = compiled.positions[1];
                if count <= 1 {
                    return Ok(vec![(p0.x, p0.z)]);
                }
                let mut pts = Vec::with_capacity(count_usize);
                for i in 0..count {
                    pts.push(mechcore_document::skill_effects::line_point(
                        (p0.x, p0.z),
                        (p1.x, p1.z),
                        i64::from(count),
                        i64::from(i),
                    ));
                }
                Ok(pts)
            }
            CompiledPowerShape::Path { .. } => Ok(Vec::new()),
            CompiledPowerShape::RandomCircle {
                outer_radius_q32,
                sub_radius_q32,
                ..
            } => {
                let center = compiled.positions[0];
                let range = outer_radius_q32.saturating_sub(sub_radius_q32).max(0);
                let range_sq = q32_mul(range, range);
                let rng = self
                    .team_random
                    .get_mut(&compiled.team)
                    .ok_or_else(|| Error::new("battle skill team random stream is absent"))?;
                let mut pts = Vec::with_capacity(count_usize);
                for _ in 0..count_usize {
                    let dx = rng.next_fix_in_range(range, 10, C0_1_RAW).unwrap_or(0);
                    let z_lim = q32_sqrt(range_sq.saturating_sub(q32_mul(dx, dx)).max(0));
                    let dz = rng.next_fix_in_range(z_lim, 10, C0_1_RAW).unwrap_or(0);
                    pts.push((center.x.saturating_add(dx), center.z.saturating_add(dz)));
                }
                Ok(pts)
            }
        }
    }

    /// Steps all active battlefield powers in ascending `skill_id` order.
    pub(in crate::fight) fn step_powers(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.powers.is_empty() {
            return Ok(());
        }
        let tick = step.saturating_add(1);
        let power_count = self.powers.powers.len();
        for power_idx in 0..power_count {
            let power = &mut self.powers.powers[power_idx];
            let intercepts_shields = power.intercepts_shields();
            let mut due = Vec::new();
            for sub in &mut power.subs {
                if sub.resolved {
                    continue;
                }
                if !sub.active {
                    if tick == sub.spawn_step {
                        sub.active = true;
                    }
                    continue;
                }
                if power.move_speed_q32 <= 0 {
                    sub.resolved = true;
                    due.push((
                        sub.sub_index,
                        QVec3 {
                            x: sub.x_q32,
                            y: power.target_y_q32,
                            z: sub.z_q32,
                        },
                        None,
                    ));
                    continue;
                }
                let prev_y_q32 = sub.y_q32;
                sub.y_q32 = sub.y_q32.saturating_sub(power.fall_step_q32);
                let (x_q32, cur_y_q32, z_q32, sub_index) =
                    (sub.x_q32, sub.y_q32, sub.z_q32, sub.sub_index);

                let intercepted_shield = intercepts_shields
                    .then(|| {
                        self.shields.first_any_shield_containing_nearest(
                            (x_q32, cur_y_q32, z_q32),
                            (x_q32, prev_y_q32, z_q32),
                        )
                    })
                    .flatten();
                if let Some(shield_id) = intercepted_shield {
                    let surface = self
                        .shields
                        .get(shield_id)
                        .expect("intercepting active shield exists")
                        .surface_point((x_q32, cur_y_q32, z_q32), (x_q32, prev_y_q32, z_q32));
                    sub.resolved = true;
                    due.push((
                        sub_index,
                        QVec3 {
                            x: surface.0,
                            y: surface.1,
                            z: surface.2,
                        },
                        Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
                    ));
                    continue;
                }

                if cur_y_q32 <= power.target_y_q32 {
                    sub.resolved = true;
                    due.push((
                        sub_index,
                        QVec3 {
                            x: x_q32,
                            y: power.target_y_q32,
                            z: z_q32,
                        },
                        None,
                    ));
                }
            }

            for (sub_index, position, interrupted_by) in due {
                self.resolve_power_sub_effect(
                    power_idx,
                    tick,
                    sub_index,
                    position,
                    interrupted_by,
                    events,
                )?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn resolve_power_sub_effect(
        &mut self,
        power_idx: usize,
        tick: u64,
        sub_index: u32,
        position: QVec3,
        interrupted_by: Option<ObjectRef>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let (skill_id, manifest_index, name, team, sub_radius_q32, sub_radius_space, effect) = {
            let power = &self.powers.powers[power_idx];
            (
                power.skill_id,
                power.manifest_index,
                power.name.clone(),
                power.team,
                power.sub_radius_q32,
                power.sub_radius_space,
                power.effect.clone(),
            )
        };
        let tick_u32 = u32::try_from(tick).map_err(|_| Error::new("tick exceeds u32"))?;
        self.manifest.skills[manifest_index]
            .trigger_tick
            .get_or_insert(tick_u32);

        let skill_ref = ObjectRef::new(ObjectKind::BattleSkill, skill_id);
        events.push(event(
            Some(skill_ref),
            None,
            Some(team),
            None,
            EventPayload::BattleSkillResolved {
                interrupted_by,
                position,
                radius: sub_radius_q32,
                sub_index,
            },
        ));

        match effect {
            CompiledPowerEffect::Damage {
                damage,
                crosses_shields,
                direct_hit,
                buff,
                ..
            } => {
                let hit = DamageHit {
                    cause: Some(skill_ref),
                    source: Some(skill_ref),
                    source_team: team,
                    team,
                    effect: EffectTarget::Both,
                    amount: damage,
                    provider: Provider::BattleSkill {
                        direct_hit,
                        crosses_shields,
                    },
                    projectile: None,
                    skill_slot: None,
                    aimed: None,
                    center_q32: (position.x, position.z),
                    center_y_q32: Some(position.y),
                    strikes_buildings: true,
                    splash_radius: sub_radius_space,
                    reach: Reach::Targets(AttackTargets {
                        ground: true,
                        air: true,
                    }),
                    skill_damage: None,
                    kind: HitKind::Primary,
                    shield: interrupted_by.map(|r| r.id),
                    crosses_shields,
                    shield_damage: None,
                };
                let struck = self.perform_damage(hit, events)?;
                self.record_ends(struck.ends, events);
                if let Some(compiled_buff) = &buff {
                    for target in struck.targets {
                        if let FightActorRef::Unit(unit_id) = target
                            && self.actors.get(&unit_id).is_some_and(super::Actor::alive)
                        {
                            self.try_apply_compiled_buff(
                                unit_id,
                                Some(skill_ref),
                                team,
                                compiled_buff,
                                Q32_ONE,
                                events,
                            )?;
                        }
                    }
                }
            }
            CompiledPowerEffect::Buff {
                shield_damage,
                buff,
                ..
            } => {
                let affects_both_sides = buff.debuff;
                let center_pos = (position.x, position.y, position.z);
                let mut targets: Vec<u64> = self
                    .target_search_order()
                    .into_iter()
                    .filter(|(candidate_team, _)| affects_both_sides || *candidate_team == team)
                    .flat_map(|(_, candidates)| candidates)
                    .filter_map(|candidate| match candidate {
                        FightActorRef::Unit(unit_id) => {
                            let unit = &self.actors[&unit_id];
                            if !unit.alive() || unit.visibility == Visibility::Hide {
                                return None;
                            }
                            let dist = native_q32_magnitude(
                                unit.x_q32.saturating_sub(position.x),
                                unit.z_q32.saturating_sub(position.z),
                            )
                            .saturating_sub(space_to_q32(unit.rules.collision_radius()));
                            fpoint_less_or_equal(dist, sub_radius_q32).then_some(unit_id)
                        }
                        FightActorRef::Building(_) => None,
                    })
                    .collect();

                if (affects_both_sides || shield_damage > 0) && self.shields.has_battle_shields() {
                    let primary_shield = interrupted_by
                        .map(|r| r.id)
                        .filter(|&sid| self.shields.is_active(sid));
                    targets.retain(|&unit_id| {
                        let unit_team = self.actors[&unit_id].placement.team;
                        let Some(upos) = self.fight_actor_3d_pos(FightActorRef::Unit(unit_id))
                        else {
                            return false;
                        };
                        if let Some(sid) = primary_shield
                            && self.shields.get(sid).is_some_and(|s| {
                                s.group == unit_team && s.contains_3d(upos.0, upos.1, upos.2)
                            })
                        {
                            return false;
                        }
                        self.shields
                            .first_blocking_shield_for_target(
                                team,
                                affects_both_sides,
                                unit_team,
                                center_pos,
                                upos,
                            )
                            .is_none()
                    });
                }

                if shield_damage > 0 {
                    let hit = DamageHit {
                        cause: Some(skill_ref),
                        source: Some(skill_ref),
                        source_team: team,
                        team,
                        effect: EffectTarget::Both,
                        amount: 0,
                        provider: Provider::BattleSkill {
                            direct_hit: false,
                            crosses_shields: false,
                        },
                        projectile: None,
                        skill_slot: None,
                        aimed: None,
                        center_q32: (position.x, position.z),
                        center_y_q32: Some(position.y),
                        strikes_buildings: true,
                        splash_radius: sub_radius_space,
                        reach: Reach::Targets(AttackTargets {
                            ground: true,
                            air: true,
                        }),
                        skill_damage: None,
                        kind: HitKind::Primary,
                        shield: interrupted_by.map(|r| r.id),
                        crosses_shields: false,
                        shield_damage: Some(shield_damage),
                    };
                    let struck = self.perform_damage(hit, events)?;
                    self.record_ends(struck.ends, events);
                }

                for unit_id in targets {
                    self.try_apply_compiled_buff(
                        unit_id,
                        Some(skill_ref),
                        team,
                        &buff,
                        Q32_ONE,
                        events,
                    )?;
                }
            }
            CompiledPowerEffect::Shield { energy, .. } => {
                self.spawn_commander_skill_shield(
                    team,
                    skill_id,
                    position.x,
                    position.z,
                    sub_radius_q32,
                    energy,
                )?;
            }
            CompiledPowerEffect::Support {
                unit_type_id,
                max_count,
                per_time,
                create_interval_q32,
                finish_time_q32,
                drop_damage,
                ..
            } => {
                let child = self
                    .spawner
                    .support_power_loadouts
                    .get(&(team, unit_type_id))
                    .cloned()
                    .ok_or_else(|| {
                        Error::new(format!(
                            "support power unit_type_id {unit_type_id} has no compiled loadout for team {team}"
                        ))
                    })?;
                self.spawner
                    .creators
                    .push(super::spawner::Creator::battle_skill(
                        team,
                        skill_id,
                        position.x,
                        position.z,
                        sub_radius_q32,
                        max_count,
                        per_time,
                        create_interval_q32,
                        drop_damage,
                        finish_time_q32,
                        child,
                    ));
            }
            CompiledPowerEffect::Waypoint => {}
            CompiledPowerEffect::Terrain {
                kind,
                rounds,
                life_time_q32,
                fire_life_time_q32,
                buff,
                ..
            } => {
                if interrupted_by.is_some() {
                    if let Some(compiled_buff) = buff {
                        let targets: Vec<u64> = self
                            .target_search_order()
                            .into_values()
                            .flatten()
                            .filter_map(|candidate| match candidate {
                                FightActorRef::Unit(unit_id) => {
                                    let unit = &self.actors[&unit_id];
                                    if !unit.alive() || unit.visibility == Visibility::Hide {
                                        return None;
                                    }
                                    let dist = native_q32_magnitude(
                                        unit.x_q32.saturating_sub(position.x),
                                        unit.z_q32.saturating_sub(position.z),
                                    )
                                    .saturating_sub(space_to_q32(unit.rules.collision_radius()));
                                    if !fpoint_less_or_equal(dist, sub_radius_q32) {
                                        return None;
                                    }
                                    if self.shields.has_battle_shields()
                                        && let Some(upos) =
                                            self.fight_actor_3d_pos(FightActorRef::Unit(unit_id))
                                        && self.shields.has_friendly_shield_containing(
                                            unit.placement.team,
                                            upos,
                                        )
                                    {
                                        return None;
                                    }
                                    Some(unit_id)
                                }
                                FightActorRef::Building(_) => None,
                            })
                            .collect();
                        for unit_id in targets {
                            self.try_apply_compiled_buff(
                                unit_id,
                                Some(skill_ref),
                                team,
                                &compiled_buff,
                                Q32_ONE,
                                events,
                            )?;
                        }
                    }
                } else {
                    self.spawn_terrain(super::terrain::TerrainSpawn {
                        source: skill_ref,
                        origin: mechcore_frame::TerrainOrigin::BattleSkill {
                            skill_id,
                            sub_index,
                        },
                        provider: super::terrain::TerrainProvider::BattleSkill { team, name },
                        team_id: team,
                        terrain_type: super::terrain::map_terrain_type(kind),
                        position_q32: (position.x, position.y, position.z),
                        radius_q32: sub_radius_q32,
                        life_time_q32,
                        fire_life_time_q32,
                        remote_damage_reduction_q32: 0,
                        buff,
                        spec_rounds: rounds,
                        elapsed_rounds: 0,
                        cut_by_shields: true,
                        converted: false,
                        initial_grid: None,
                    })?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
