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

use mechcore_mcfr::{Event, EventPayload, ObjectKind, ObjectRef, QVec3, SkillIdentity, Visibility};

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
    team: u32,
    sub_radius_q32: i64,
    sub_radius_space: i64,
    target_y_q32: i64,
    move_speed_q32: i64,
    fall_step_q32: i64,
    effect: CompiledPowerEffect,
    subs: Vec<SubEffect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerShieldInterception {
    None,
    EnemyOnly,
    AnyShield,
}

impl ActivePower {
    /// Shield interception policy for falling sub-effects.
    const fn shield_interception(&self) -> PowerShieldInterception {
        if self.move_speed_q32 <= 0 {
            return PowerShieldInterception::None;
        }
        match &self.effect {
            CompiledPowerEffect::Damage {
                crosses_shields, ..
            } => {
                if *crosses_shields {
                    PowerShieldInterception::None
                } else {
                    PowerShieldInterception::EnemyOnly
                }
            }
            CompiledPowerEffect::Buff {
                shield_damage,
                buff,
                ..
            } => {
                if *shield_damage > 0 || buff.debuff {
                    PowerShieldInterception::EnemyOnly
                } else {
                    PowerShieldInterception::None
                }
            }
            CompiledPowerEffect::Shield { .. } => PowerShieldInterception::None,
            CompiledPowerEffect::Terrain { .. } => PowerShieldInterception::AnyShield,
        }
    }
}

/// Side-table managing all released battlefield powers in a fight.
#[derive(Debug, Default)]
pub(in crate::fight) struct PowerSystem {
    powers: Vec<ActivePower>,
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
            let interception = power.shield_interception();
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

                let intercepted_shield = match interception {
                    PowerShieldInterception::None => None,
                    PowerShieldInterception::EnemyOnly => self
                        .shields
                        .first_enemy_shield_containing(power.team, x_q32, cur_y_q32, z_q32, &[]),
                    PowerShieldInterception::AnyShield => {
                        self.shields.first_any_shield_containing_nearest(
                            (x_q32, cur_y_q32, z_q32),
                            (x_q32, prev_y_q32, z_q32),
                        )
                    }
                };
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
        let (skill_id, manifest_index, team, sub_radius_q32, sub_radius_space, effect) = {
            let power = &self.powers.powers[power_idx];
            (
                power.skill_id,
                power.manifest_index,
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
                    let mut extra_blocked = Vec::new();
                    targets.retain(|&unit_id| {
                        let Some(upos) = self.fight_actor_3d_pos(FightActorRef::Unit(unit_id))
                        else {
                            return false;
                        };
                        if let Some(sid) = primary_shield
                            && self
                                .shields
                                .get(sid)
                                .is_some_and(|s| s.contains_3d(upos.0, upos.1, upos.2))
                        {
                            return false;
                        }
                        if let Some(sid) = self
                            .shields
                            .first_blocking_enemy_shield(team, center_pos, upos)
                        {
                            if !extra_blocked.contains(&sid) {
                                extra_blocked.push(sid);
                            }
                            false
                        } else {
                            true
                        }
                    });
                    if shield_damage > 0 {
                        let shields_to_hit = self.shields.enemy_shields_for_splash(
                            team,
                            center_pos,
                            sub_radius_q32,
                            primary_shield,
                            &extra_blocked,
                        );
                        for shield_id in shields_to_hit {
                            self.damage_battle_shield(
                                shield_id,
                                None,
                                Some(skill_ref),
                                team,
                                None,
                                shield_damage,
                                events,
                            )?;
                        }
                    }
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
                        origin: mechcore_mcfr::TerrainOrigin::BattleSkill {
                            skill_id,
                            sub_index,
                        },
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
mod tests {
    use std::path::Path;
    use std::sync::{Arc, OnceLock};

    use mechcore_mcfr::{EventPayload, ObjectKind, Recording, ShieldSourceKind};
    use mechcore_modpack::{
        ModPack,
        pack_rules::{
            BattleSkillDeploymentSpec, BattleSkillMapRuleSpec, BattleSkillShapeSpec, BuffSpec,
            Effect, PowerCooldownSpec, PowerEffectSpec, PowerSpec, ShieldEffect, TechSpec,
        },
    };

    use crate::{SimulationCatalog, layout::prepare};

    use super::*;

    fn reference_pack() -> &'static ModPack {
        static PACK: OnceLock<ModPack> = OnceLock::new();
        PACK.get_or_init(|| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            ModPack::load(dir).expect("load reference pack")
        })
    }

    fn build_sim(catalog: &SimulationCatalog, yaml: &[u8]) -> Simulation {
        let parsed = catalog
            .document
            .parse_layout_yaml(yaml)
            .expect("parse layout");
        let (seed, compiled, _) = prepare(parsed, catalog).expect("compile layout");
        let mut sim =
            Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
                .expect("init sim");
        sim.prepare_and_enter_fight().expect("enter fight");
        sim
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn damage_power_shapes_mid_fall_interception_direct_hit_and_tower_sparing() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        // 1. Falling damage power (intercepted by enemy dome; hits units & constructions, spares towers).
        rules.powers.insert(
            "falling_strike".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 40 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Damage {
                    damage: 500,
                    count: 1,
                    start_time: 1.0,
                    move_speed: 200.0,
                    move_time: 1.0,
                    interval: 0.0,
                    crosses_shields: false,
                    direct_hit: false,
                    buff: None,
                },
            },
        );
        // 2. Piercing direct-hit line strike (crosses domes, bypasses personal shield, 3 points).
        rules.powers.insert(
            "piercing_line".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 2,
                    shape: BattleSkillShapeSpec::Line {
                        width: 20,
                        length: 120,
                    },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Damage {
                    damage: 300,
                    count: 3,
                    start_time: 0.5,
                    move_speed: 0.0,
                    move_time: 0.0,
                    interval: 0.25,
                    crosses_shields: true,
                    direct_hit: true,
                    buff: None,
                },
            },
        );
        // 3. Random-circle scatter strike with survival buff.
        let storm_buff: BuffSpec = serde_json::from_str(
            r#"{"slug":"storm_slow","duration":2.0,"debuff":true,"move_speed_rate":-0.3}"#,
        )
        .expect("parse storm buff");
        rules.powers.insert(
            "scatter_storm".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::RandomCircle {
                        outer_radius: 40,
                        radius: 20,
                    },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Damage {
                    damage: 100,
                    count: 2,
                    start_time: 0.2,
                    move_speed: 0.0,
                    move_time: 0.0,
                    interval: 0.2,
                    crosses_shields: false,
                    direct_hit: false,
                    buff: Some(storm_buff),
                },
            },
        );
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "personal_barrier".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::Shield(ShieldEffect::Personal {
                        life_rate: 0.5,
                        priority: 0,
                    })],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");

        // Mid-fall dome interception: blue casts `falling_strike` at red's shield contraption.
        let intercept_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -250}}]
  battle_skills:
    - {name: falling_strike, positions: [{x: 0, y: 80}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
  contraptions:
    - {name: shield, index: 0, position: {x: 0, y: -80}}
";
        let mut sim = build_sim(&catalog, intercept_yaml);
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let red_life_before = sim.actors[&red_id].life;
        let mut intercepted = None;
        for step in 0..30 {
            let evs = sim.step(step).unwrap().events;
            for ev in evs {
                if let EventPayload::BattleSkillResolved {
                    interrupted_by,
                    position,
                    ..
                } = ev.payload
                {
                    intercepted = Some((step + 1, interrupted_by, position));
                }
            }
        }
        let (tick, interrupted_by, pos) = intercepted.expect("falling_strike must resolve");
        assert!(
            interrupted_by.is_some_and(|r| r.kind == ObjectKind::Shield),
            "falling_strike must be intercepted mid-fall by red's dome shield"
        );
        assert!(tick < 22, "interception must happen before ground impact");
        assert!(pos.y > 0, "surface interception occurs above ground");
        assert_eq!(
            sim.actors[&red_id].life, red_life_before,
            "unit inside intercepting dome must take no damage"
        );
        assert_eq!(
            sim.manifest.skills[0].trigger_tick,
            Some(u32::try_from(tick).expect("tick fits u32"))
        );

        // Piercing direct-hit line strike: crosses enemy dome, bypasses personal shield,
        // hits deployed defensive_wall construction, spares base tower, resolves 3 evenly-spaced points.
        let line_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -250}}]
  battle_skills:
    - {name: piercing_line, positions: [{x: -60, y: 80}, {x: 60, y: 80}]}
red:
  techs: {guardian: [personal_barrier]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
  constructions:
    - {name: defensive_wall, index: 0, position: {x: 60, y: -85}}
  contraptions:
    - {name: shield, index: 0, position: {x: 0, y: -80}}
";
        let mut line_sim = build_sim(&catalog, line_yaml);
        let red_unit = line_sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let ps_before = line_sim
            .shields
            .personal_shield_state(red_unit)
            .energy
            .current;
        assert!(ps_before > 0);
        let life_before = line_sim.actors[&red_unit].life;
        let mut resolved = Vec::new();
        for step in 0..35 {
            for ev in line_sim.step(step).unwrap().events {
                if let EventPayload::BattleSkillResolved {
                    sub_index,
                    position,
                    interrupted_by,
                    ..
                } = ev.payload
                {
                    resolved.push((step + 1, sub_index, position.x, interrupted_by));
                }
            }
        }
        assert_eq!(resolved.len(), 3);
        assert_eq!((resolved[0].0, resolved[0].1, resolved[0].3), (12, 0, None));
        assert_eq!(resolved[0].2, -60_i64 << 32);
        assert_eq!((resolved[1].0, resolved[1].1, resolved[1].3), (16, 1, None));
        assert!(resolved[1].2.abs() < 1024);
        assert_eq!((resolved[2].0, resolved[2].1, resolved[2].3), (21, 2, None));
        assert!((resolved[2].2 - (60_i64 << 32)).abs() < 1024);
        assert_eq!(
            line_sim
                .shields
                .personal_shield_state(red_unit)
                .energy
                .current,
            ps_before,
            "direct_hit damage power must bypass personal shields"
        );
        assert_eq!(
            line_sim.actors[&red_unit].life,
            life_before - 300,
            "crosses_shields line strike must strike unit inside enemy dome directly"
        );
        assert!(
            line_sim.buildings.iter().any(|b| {
                b.building_type_id == crate::rules::CONSTRUCTION_BUILDING_TYPE
                    && b.life.current < b.life.maximum
            }),
            "damage power must damage deployed construction"
        );
        assert!(
            line_sim.buildings.iter().all(|b| {
                b.building_type_id == crate::rules::CONSTRUCTION_BUILDING_TYPE
                    || b.life.current == b.life.maximum
            }),
            "damage power must spare base map towers"
        );

        // RandomCircle scatter consumes team RNG stream BEFORE opening attack-interval staggers
        // and applies its compiled buff to surviving targets.
        let base_yaml = br"kind: layout
round: 1
seed: 99
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let scatter_yaml = br"kind: layout
round: 1
seed: 99
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
  battle_skills:
    - {name: scatter_storm, positions: [{x: 0, y: 50}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let sim_without = build_sim(&catalog, base_yaml);
        let mut sim_with = build_sim(&catalog, scatter_yaml);
        let blue_id_without = sim_without
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let blue_id_with = sim_with
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        assert_ne!(
            sim_without.actors[&blue_id_without]
                .skills
                .main
                .current_attack_interval,
            sim_with.actors[&blue_id_with]
                .skills
                .main
                .current_attack_interval,
            "RandomCircle scatter draws from casting team's RNG stream before unit opening stagger"
        );
        let red_id = sim_with
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let mut storm_hits = 0;
        for step in 0..15 {
            for ev in sim_with.step(step).unwrap().events {
                if let EventPayload::BattleSkillResolved { position, .. } = ev.payload {
                    let dx = position.x;
                    let dz = position.z - (50_i64 << 32);
                    let dist = native_q32_magnitude(dx, dz);
                    assert!(
                        dist <= (20_i64 << 32) + 1024,
                        "scatter point must stay within outer_radius - sub_radius"
                    );
                    storm_hits += 1;
                }
            }
        }
        assert_eq!(storm_hits, 2);
        assert!(
            !sim_with.actors[&red_id].buffs.is_empty(),
            "surviving target must receive damage power's compiled buff"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn buff_and_shield_powers_and_standing_shields_and_fail_closed_categories() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        let emp_buff: BuffSpec = serde_json::from_str(
            r#"{"slug":"emp_blast_debuff","duration":3.0,"debuff":true,"disable_technology":true}"#,
        )
        .expect("parse emp buff");
        rules.powers.insert(
            "emp_blast".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 40 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Buff {
                    shield_damage: 1000,
                    start_time: 1.0,
                    move_speed: 200.0,
                    move_time: 1.0,
                    buff: emp_buff,
                },
            },
        );
        let ally_buff: BuffSpec = serde_json::from_str(
            r#"{"slug":"ally_coat_buff","duration":3.0,"debuff":false,"invincible":true}"#,
        )
        .expect("parse ally buff");
        rules.powers.insert(
            "ally_coat".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 80 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Buff {
                    shield_damage: 0,
                    start_time: 0.2,
                    move_speed: 0.0,
                    move_time: 0.0,
                    buff: ally_buff,
                },
            },
        );
        rules.powers.insert(
            "test_waypoint".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 1,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 20 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Waypoint,
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");

        // Beneficial buff hits caster's allies only; harmful buff drains enemy dome & protects units inside it;
        // shield_drop spawns a CommanderSkill shield at y = radius; standing_shields start active at S(0).
        let yaml = br"kind: layout
round: 2
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -250}}]
  battle_skills:
    - {name: shield_drop, standing: {position: {x: -100, y: -100}}}
    - {name: ally_coat, positions: [{x: 0, y: -250}]}
    - {name: emp_blast, positions: [{x: 0, y: 80}]}
    - {name: shield_drop, positions: [{x: 100, y: -100}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
  contraptions:
    - {name: shield, index: 0, position: {x: 0, y: -80}}
";
        let mut sim = build_sim(&catalog, yaml);
        // S(0): standing shield + red contraption shield are both active.
        let initial_shields = sim.shields.snapshots();
        assert_eq!(initial_shields.len(), 2);
        assert!(
            initial_shields
                .iter()
                .any(|s| s.team_id == 0 && s.source_kind == ShieldSourceKind::CommanderSkill)
        );
        let red_shield = initial_shields
            .iter()
            .find(|s| s.team_id == 1)
            .expect("red contraption shield exists");
        let red_shield_id = red_shield.shield_id;
        let red_shield_energy_before = red_shield.energy.current;
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;

        let mut shield_created = false;
        let mut shield_resolved_y = None;
        for step in 0..25 {
            for ev in sim.step(step).unwrap().events {
                if let EventPayload::ShieldCreated { source_kind, .. } = ev.payload
                    && source_kind == ShieldSourceKind::CommanderSkill
                {
                    shield_created = true;
                }
                if let EventPayload::BattleSkillResolved {
                    position, radius, ..
                } = ev.payload
                    && radius == (70_i64 << 32)
                {
                    shield_resolved_y = Some(position.y);
                }
            }
        }
        assert!(shield_created, "shield_drop must emit ShieldCreated");
        assert_eq!(
            shield_resolved_y,
            Some(70_i64 << 32),
            "shield power must resolve at target_y = radius"
        );
        assert!(
            sim.actors[&blue_id].buffs.iter().any(|b| !b.debuff),
            "beneficial buff must apply to caster's ally"
        );
        assert!(
            sim.actors[&red_id].buffs.is_empty(),
            "enemy unit must neither receive blue's beneficial buff nor EMP through its dome"
        );
        let red_shield_after = sim
            .shields
            .snapshots()
            .into_iter()
            .find(|s| s.shield_id == red_shield_id)
            .expect("red contraption shield still active");
        assert_eq!(
            red_shield_after.energy.current,
            red_shield_energy_before - 1000,
            "harmful buff power must drain enemy dome shield_damage"
        );

        let parsed = catalog
            .document
            .parse_layout_yaml(
                br"kind: layout
round: 1
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
  battle_skills: [{name: test_waypoint, positions: [{x: 0, y: 0}]}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
",
            )
            .unwrap();
        let err = prepare(parsed, &catalog).expect_err("unsupported waypoint must fail closed");
        assert!(err.to_string().contains("test_waypoint"));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn review_regressions_zero_interval_order_mixed_ordinals_and_same_tick_shield_break() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        // 1. Positive wait with `count: 3, interval: 0` must activate sub-effects strictly in order.
        rules.powers.insert(
            "zero_interval_salvo".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 25 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Damage {
                    damage: 100,
                    count: 3,
                    start_time: 1.0,
                    move_speed: 0.0,
                    move_time: 0.0,
                    interval: 0.0,
                    crosses_shields: false,
                    direct_hit: false,
                    buff: None,
                },
            },
        );
        // 2. Fragile CommanderSkill shield + same-tick enemy damage power to destroy it before first snapshot.
        rules.powers.insert(
            "fragile_shield".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 70 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Shield {
                    energy: 100,
                    start_time: 0.5,
                    move_speed: 0.0,
                    move_time: 0.0,
                },
            },
        );
        rules.powers.insert(
            "same_tick_breaker".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 2,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 1,
                    shape: BattleSkillShapeSpec::Circle { radius: 30 },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Damage {
                    damage: 500,
                    count: 1,
                    start_time: 0.5,
                    move_speed: 0.0,
                    move_time: 0.0,
                    interval: 0.0,
                    crosses_shields: false,
                    direct_hit: false,
                    buff: None,
                },
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");

        // Case A: positive wait + count 3 + interval 0 activates sub-effects 0, 1, 2 in order.
        let salvo_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -250}}]
  battle_skills:
    - {name: zero_interval_salvo, positions: [{x: 0, y: 80}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
";
        let mut salvo_sim = build_sim(&catalog, salvo_yaml);
        let mut resolved = Vec::new();
        for step in 0..30 {
            for ev in salvo_sim.step(step).unwrap().events {
                if let EventPayload::BattleSkillResolved { sub_index, .. } = ev.payload {
                    resolved.push((step + 1, sub_index));
                }
            }
        }
        assert_eq!(resolved, vec![(22, 0), (23, 1), (24, 2)]);

        // Case B: mixed standing shield + released battle skills on the same side AND a
        // dynamically spawned CommanderSkill shield destroyed on its spawn tick must both
        // satisfy full MCFR recording validation (`Identities::check_skills` and
        // `Observed::check_initial_gauges`).
        let mixed_yaml = br"kind: layout
round: 2
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
  battle_skills:
    - {name: shield_drop, standing: {position: {x: -100, y: -150}}}
    - {name: fragile_shield, positions: [{x: 0, y: -80}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
  battle_skills:
    - {name: same_tick_breaker, positions: [{x: -80, y: 80}]}
";
        let parsed = catalog
            .document
            .parse_layout_yaml(mixed_yaml)
            .expect("parse mixed layout");
        let output = crate::simulate(
            &catalog,
            &parsed,
            crate::Record::Memory,
            &crate::SimulationOptions::default().with_seed(Some(42)),
        )
        .expect("mixed standing+release and same-tick broken commander shield must pass MCFR validation");
        let recording = output.recording.expect("memory recording present");
        // Blue's released `fragile_shield` follows 1 standing shield -> layout_ordinal = 1.
        let blue_skill = recording
            .identities()
            .skills
            .iter()
            .find(|s| s.team_id == 0)
            .expect("blue released skill exists");
        assert_eq!(blue_skill.layout_ordinal, 1);
        // Blue's dynamically spawned `fragile_shield` broke on its spawn tick -> initial_max_energy = Some(100).
        let broken_shield = recording
            .identities()
            .shields
            .iter()
            .find(|s| {
                matches!(
                    s.source,
                    mechcore_mcfr::ShieldOrigin::CommanderSkill {
                        skill_id: Some(_),
                        ..
                    }
                )
            })
            .expect("commander skill shield identity exists");
        assert_eq!(broken_shield.initial_max_energy, Some(100));
    }
}
