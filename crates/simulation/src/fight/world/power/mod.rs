//! L1 battlefield power (`battle_skills`) side-table (`PowerSystem`).
//!
//! Executes ModPack-declared battlefield tactics (`Damage`, `Buff`, `Shield`, `Terrain`)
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
    DamageHit, EffectTarget, FightActorRef, HitKind, Provider, Q32_ONE, Reach, Simulation, event,
    math::{fpoint_less_or_equal, native_q32_magnitude, space_to_q32},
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
    falling: bool,
    fall_step_q32: i64,
    effect: CompiledPowerEffect,
    subs: Vec<SubEffect>,
}

impl ActivePower {
    /// Whether falling sub-effects of this power can be intercepted mid-air by
    /// any standing battlefield shield.
    const fn intercepts_shields(&self) -> bool {
        if !self.falling {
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

/// Side-table managing all released battlefield tactics in a fight.
#[derive(Debug, Default)]
pub(in crate::fight) struct PowerSystem {
    tactics: Vec<ActivePower>,
    pub(in crate::fight) waypoints: waypoint::WaypointSystem,
}

impl PowerSystem {
    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.tactics.is_empty()
    }
}

impl Simulation {
    /// Initializes released battlefield tactics after `start_side_streams` and
    /// BEFORE `deploy_attack_intervals`, so `RandomCircle` tactics consume their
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
            let schedule = mechcore_document::skill_effects::skill_schedule_power(
                start_time_q32,
                move_time_q32,
                move_speed_q32,
                interval_q32,
                count,
            )
            .map_err(Error::new)?;
            let start_y_q32 = target_y_q32
                .checked_add(schedule.start_height_q32)
                .ok_or_else(|| Error::new("battle skill start height exceeds i64"))?;
            let falling = matches!(
                schedule.delivery,
                mechcore_document::skill_effects::SkillDelivery::Falling { .. }
            );
            let fall_step_q32 = schedule.fall_step_q32;

            let mut subs = Vec::with_capacity(points.len());
            for (index, ((x_q32, z_q32), timing)) in
                points.into_iter().zip(schedule.sub_effects).enumerate()
            {
                let sub_index = u32::try_from(index)
                    .map_err(|_| Error::new("battle skill sub-effect index exceeds u32"))?;
                subs.push(SubEffect {
                    sub_index,
                    spawn_step: timing.activate_on,
                    x_q32,
                    y_q32: start_y_q32,
                    z_q32,
                    active: false,
                    resolved: false,
                });
            }

            self.tactics.tactics.push(ActivePower {
                skill_id,
                manifest_index,
                name: compiled.name.clone(),
                team: compiled.team,
                sub_radius_q32: compiled.shape.sub_radius_q32(),
                sub_radius_space: compiled.shape.sub_radius_space(),
                target_y_q32,
                falling,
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
        use mechcore_document::skill_effects::{ScatterKind, place_sub_effect_position};
        if matches!(compiled.shape, CompiledPowerShape::Path { .. }) {
            return Ok(Vec::new());
        }
        let count_usize =
            usize::try_from(count).map_err(|_| Error::new("battle skill count exceeds usize"))?;
        let origin_world = (compiled.positions[0].x, compiled.positions[0].z);
        let scatter = match compiled.shape {
            CompiledPowerShape::Circle { .. } => ScatterKind::Point,
            CompiledPowerShape::Line { .. } => {
                let to = compiled.positions[1];
                ScatterKind::Line {
                    to_world: (to.x, to.z),
                }
            }
            CompiledPowerShape::RandomCircle {
                outer_radius_q32,
                sub_radius_q32,
                ..
            } => ScatterKind::RandomCircle {
                radius_q32: outer_radius_q32.saturating_sub(sub_radius_q32).max(0),
            },
            CompiledPowerShape::Path { .. } => unreachable!("paths return early above"),
        };
        let count_i64 = i64::from(count);
        let mut pts = Vec::with_capacity(count_usize);
        for step in 0..count_i64 {
            let team = compiled.team;
            let pt = place_sub_effect_position(origin_world, scatter, count_i64, step, || {
                self.team_random
                    .get_mut(&team)
                    .ok_or_else(|| "battle skill team random stream is absent".to_owned())
            })
            .map_err(Error::new)?;
            pts.push(pt);
        }
        Ok(pts)
    }

    /// Steps all active battlefield tactics in ascending `skill_id` order.
    pub(in crate::fight) fn step_powers(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.tactics.is_empty() {
            return Ok(());
        }
        let tick = step.saturating_add(1);
        let power_count = self.tactics.tactics.len();
        for power_idx in 0..power_count {
            let power = &mut self.tactics.tactics[power_idx];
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
                if !power.falling {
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
            let power = &self.tactics.tactics[power_idx];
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
                // Collect area-buff recipients BEFORE damage resolution (and
                // independent of `crosses_shields` / bomb center inside a dome):
                // units protected by their own battlefield shield (`shield_around`)
                // are excluded on this sub-effect even if this hit breaks the dome.
                let buff_targets = buff.as_ref().map(|_| {
                    self.power_area_buff_targets(
                        (position.x, position.z),
                        sub_radius_q32,
                        team,
                        true,
                        true,
                    )
                });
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
                if let (Some(compiled_buff), Some(targets)) = (&buff, buff_targets) {
                    for unit_id in targets {
                        if self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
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
                let exclude_shielded = affects_both_sides || shield_damage > 0;
                let targets = self.power_area_buff_targets(
                    (position.x, position.z),
                    sub_radius_q32,
                    team,
                    affects_both_sides,
                    exclude_shielded,
                );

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
                    if self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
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
                        let targets = self.power_area_buff_targets(
                            (position.x, position.z),
                            sub_radius_q32,
                            team,
                            true,
                            true,
                        );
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

    /// Collects living, non-hidden units in `target_search_order` whose body
    /// edge lies within `radius_q32` of `center_xz`, optionally restricting to
    /// `team` and/or excluding units covered by a friendly battlefield shield
    /// (`shield_around`).
    fn power_area_buff_targets(
        &self,
        center_xz: (i64, i64),
        radius_q32: i64,
        team: u32,
        both_sides: bool,
        exclude_shielded: bool,
    ) -> Vec<u64> {
        let check_shields = exclude_shielded && self.shields.has_battle_shields();
        self.target_search_order()
            .into_iter()
            .filter(|(candidate_team, _)| both_sides || *candidate_team == team)
            .flat_map(|(_, candidates)| candidates)
            .filter_map(|candidate| match candidate {
                FightActorRef::Unit(unit_id) => {
                    let unit = &self.actors[&unit_id];
                    if !unit.alive() || unit.visibility == Visibility::Hide {
                        return None;
                    }
                    let dist = native_q32_magnitude(
                        unit.x_q32.saturating_sub(center_xz.0),
                        unit.z_q32.saturating_sub(center_xz.1),
                    )
                    .saturating_sub(space_to_q32(unit.rules.collision_radius()));
                    if !fpoint_less_or_equal(dist, radius_q32) {
                        return None;
                    }
                    if check_shields && self.shield_around(FightActorRef::Unit(unit_id)).is_some() {
                        return None;
                    }
                    Some(unit_id)
                }
                FightActorRef::Building(_) => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
