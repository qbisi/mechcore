use mechcore_frame::{EventPayload, ObjectKind, ShieldOrigin, ShieldSourceKind};
use mechcore_modpack::pack_rules::{
    BattleSkillDeploymentSpec, BattleSkillMapRuleSpec, BattleSkillShapeSpec, BuffSpec,
    DeploymentActionKind, Effect, ShieldEffect, TacticEffectSpec,
};

use super::*;
use crate::{
    SimulationCatalog,
    layout::prepare,
    test_support::{LayoutDraft, PackDraft, base_buff, emp_buff, unit_on},
};

fn deploy(positions: usize, shape: BattleSkillShapeSpec) -> BattleSkillDeploymentSpec {
    BattleSkillDeploymentSpec {
        positions,
        shape,
        map_rule: BattleSkillMapRuleSpec::Overlap,
        tower_exclusion_radius: None,
    }
}

fn circle(radius: i64) -> BattleSkillDeploymentSpec {
    deploy(1, BattleSkillShapeSpec::Circle { radius })
}

fn simple_damage(damage: i64, count: u32, start_time: f64, interval: f64) -> TacticEffectSpec {
    TacticEffectSpec::Damage {
        damage,
        count,
        start_time,
        move_speed: 0.0,
        move_time: 0.0,
        interval,
        crosses_shields: false,
        direct_hit: false,
        buff: None,
    }
}

fn damage_catalog() -> SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    draft
        .power(
            "falling_strike",
            Some(circle(40)),
            TacticEffectSpec::Damage {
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
        )
        .power(
            "piercing_line",
            Some(deploy(
                2,
                BattleSkillShapeSpec::Line {
                    width: 20,
                    length: 120,
                },
            )),
            TacticEffectSpec::Damage {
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
        )
        .power(
            "scatter_storm",
            Some(deploy(
                1,
                BattleSkillShapeSpec::RandomCircle {
                    outer_radius: 40,
                    radius: 20,
                },
            )),
            TacticEffectSpec::Damage {
                damage: 100,
                count: 2,
                start_time: 0.2,
                move_speed: 0.0,
                move_time: 0.0,
                interval: 0.2,
                crosses_shields: false,
                direct_hit: false,
                buff: Some(BuffSpec {
                    debuff: true,
                    move_speed_rate: -0.3,
                    ..base_buff("storm_slow", 2.0)
                }),
            },
        )
        .power(
            "zero_interval_salvo",
            Some(circle(25)),
            simple_damage(100, 3, 1.0, 0.0),
        )
        .tech(
            "guardian",
            "personal_barrier",
            vec![Effect::Shield(ShieldEffect::Personal {
                life_rate: 0.5,
                priority: 0,
            })],
        );
    draft.compile()
}

#[test]
fn falling_damage_power_is_intercepted_mid_fall_by_enemy_dome() {
    let catalog = damage_catalog();
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -250)
        .blue_power("{name: falling_strike, positions: [{x: 0, y: 80}]}")
        .red("guardian", 0, -80)
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .sim(&catalog);

    let red_id = unit_on(&sim, 1);
    let red_life_before = sim.actors[&red_id].life;
    let mut intercepted = None;
    for step in 0..30 {
        for ev in sim.step(step).unwrap().events {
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
    assert!(interrupted_by.is_some_and(|r| r.kind == ObjectKind::Shield));
    assert!(tick < 22 && pos.y > 0);
    assert_eq!(sim.actors[&red_id].life, red_life_before);
    assert_eq!(
        sim.manifest.skills[0].trigger_tick,
        Some(u32::try_from(tick).unwrap())
    );
}

#[test]
fn piercing_line_strike_bypasses_shields_hits_constructions_and_spares_towers() {
    let catalog = damage_catalog();
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -250)
        .blue_power("{name: piercing_line, positions: [{x: -60, y: 80}, {x: 60, y: 80}]}")
        .red_tech("guardian", &["personal_barrier"])
        .red("guardian", 0, -80)
        .red_construction("{name: defensive_wall, index: 0, position: {x: 60, y: -85}}")
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .sim(&catalog);

    let red_unit = unit_on(&sim, 1);
    let ps_before = sim.shields.personal_shield_state(red_unit).energy.current;
    assert!(ps_before > 0);
    let life_before = sim.actors[&red_unit].life;

    let mut resolved = Vec::new();
    for step in 0..35 {
        for ev in sim.step(step).unwrap().events {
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
    assert_eq!((resolved[1].0, resolved[1].1, resolved[1].3), (17, 1, None));
    assert!(resolved[1].2.abs() < 1024);
    assert_eq!((resolved[2].0, resolved[2].1, resolved[2].3), (22, 2, None));
    assert!((resolved[2].2 - (60_i64 << 32)).abs() < 1024);
    assert_eq!(
        sim.shields.personal_shield_state(red_unit).energy.current,
        ps_before
    );
    assert_eq!(sim.actors[&red_unit].life, life_before - 300);
    assert!(sim.buildings.iter().any(|b| {
        b.building_type_id == crate::rules::CONSTRUCTION_BUILDING_TYPE
            && b.life.current < b.life.maximum
    }));
    assert!(sim.buildings.iter().all(|b| {
        b.building_type_id == crate::rules::CONSTRUCTION_BUILDING_TYPE
            || b.life.current == b.life.maximum
    }));
}

#[test]
fn random_circle_scatter_consumes_team_rng_before_staggers_and_applies_buff() {
    let catalog = damage_catalog();
    let sim_without = LayoutDraft::new()
        .seed(99)
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);
    let mut sim_with = LayoutDraft::new()
        .seed(99)
        .blue("guardian", 0, -50)
        .blue_power("{name: scatter_storm, positions: [{x: 0, y: 50}]}")
        .red("guardian", 0, -50)
        .sim(&catalog);

    assert_ne!(
        sim_without.actors[&unit_on(&sim_without, 0)]
            .skills
            .main
            .current_attack_interval,
        sim_with.actors[&unit_on(&sim_with, 0)]
            .skills
            .main
            .current_attack_interval,
    );

    let mut storm_hits = 0;
    for step in 0..15 {
        for ev in sim_with.step(step).unwrap().events {
            if let EventPayload::BattleSkillResolved { position, .. } = ev.payload {
                let dist = native_q32_magnitude(position.x, position.z - (50_i64 << 32));
                assert!(dist <= (20_i64 << 32) + 1024);
                storm_hits += 1;
            }
        }
    }
    assert_eq!(storm_hits, 2);
    assert_ne!(sim_with.actors[&unit_on(&sim_with, 1)].buffs.len(), 0);
}

#[test]
fn zero_interval_salvo_activates_sub_effects_strictly_in_order() {
    let catalog = damage_catalog();
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -250)
        .blue_power("{name: zero_interval_salvo, positions: [{x: 0, y: 80}]}")
        .red("guardian", 0, -80)
        .sim(&catalog);

    let mut resolved = Vec::new();
    for step in 0..30 {
        for ev in sim.step(step).unwrap().events {
            if let EventPayload::BattleSkillResolved { sub_index, .. } = ev.payload {
                resolved.push((step + 1, sub_index));
            }
        }
    }
    assert_eq!(resolved, vec![(22, 0), (23, 1), (24, 2)]);
}

fn buff_and_shield_catalog() -> SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    draft
        .power(
            "emp_blast",
            Some(circle(40)),
            TacticEffectSpec::Buff {
                shield_damage: 1000,
                start_time: 1.0,
                move_speed: 200.0,
                move_time: 1.0,
                buff: emp_buff("emp_blast_debuff", 3.0, 0.0),
            },
        )
        .power(
            "ally_coat",
            Some(circle(80)),
            TacticEffectSpec::Buff {
                shield_damage: 0,
                start_time: 0.2,
                move_speed: 0.0,
                move_time: 0.0,
                buff: BuffSpec {
                    invincible: true,
                    ..base_buff("ally_coat_buff", 3.0)
                },
            },
        )
        .power(
            "test_deployment_action",
            Some(circle(20)),
            TacticEffectSpec::DeploymentAction {
                action: DeploymentActionKind::Redeploy,
            },
        );
    draft.compile()
}

#[test]
fn buff_and_shield_powers_respect_team_domes_standing_shields_and_fail_closed() {
    let catalog = buff_and_shield_catalog();

    let mut sim = LayoutDraft::new()
        .round(2)
        .blue("guardian", 0, -250)
        .blue_power("{name: shield_drop, standing: {position: {x: -100, y: -100}}}")
        .blue_power("{name: ally_coat, positions: [{x: 0, y: -250}]}")
        .blue_power("{name: emp_blast, positions: [{x: 0, y: 80}]}")
        .blue_power("{name: shield_drop, positions: [{x: 100, y: -100}]}")
        .red("guardian", 0, -80)
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .sim(&catalog);

    let initial_shields = sim.shields.snapshots();
    assert_eq!(initial_shields.len(), 2);
    assert!(
        initial_shields
            .iter()
            .any(|s| s.team_id == 0 && s.source_kind == ShieldSourceKind::CommanderSkill)
    );
    let red_shield = initial_shields.iter().find(|s| s.team_id == 1).unwrap();
    let (red_shield_id, red_energy_before) = (red_shield.shield_id, red_shield.energy.current);

    let (mut shield_created, mut shield_resolved_y) = (false, None);
    for step in 0..25 {
        for ev in sim.step(step).unwrap().events {
            if matches!(
                ev.payload,
                EventPayload::ShieldCreated {
                    source_kind: ShieldSourceKind::CommanderSkill,
                    ..
                }
            ) {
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

    assert!(shield_created && shield_resolved_y == Some(70_i64 << 32));
    assert!(
        sim.actors[&unit_on(&sim, 0)]
            .buffs
            .iter()
            .any(|b| !b.debuff)
    );
    assert_eq!(sim.actors[&unit_on(&sim, 1)].buffs.len(), 0);
    let red_after = sim
        .shields
        .snapshots()
        .into_iter()
        .find(|s| s.shield_id == red_shield_id)
        .unwrap();
    assert_eq!(red_after.energy.current, red_energy_before - 1000);

    let bad = LayoutDraft::new()
        .blue("guardian", 0, -50)
        .blue_power("{name: test_deployment_action, positions: [{x: 0, y: 0}]}")
        .red("guardian", 0, -50)
        .to_yaml();
    let parsed = mechcore_document::parse_layout_yaml_with(&catalog.rules, bad.as_bytes()).unwrap();
    assert!(
        prepare(parsed, &catalog)
            .unwrap_err()
            .to_string()
            .contains("test_deployment_action")
    );
}

#[test]
fn mixed_standing_and_same_tick_broken_shield_pass_mcfr_validation() {
    let mut draft = PackDraft::sandbox();
    draft
        .power(
            "fragile_shield",
            Some(circle(70)),
            TacticEffectSpec::Shield {
                energy: 100,
                start_time: 0.5,
                move_speed: 0.0,
                move_time: 0.0,
            },
        )
        .power(
            "same_tick_breaker",
            Some(circle(30)),
            simple_damage(500, 1, 0.5, 0.0),
        );
    let catalog = draft.compile();

    let recording = LayoutDraft::new()
        .round(2)
        .blue("guardian", 0, -200)
        .blue_power("{name: shield_drop, standing: {position: {x: -100, y: -150}}}")
        .blue_power("{name: fragile_shield, positions: [{x: 0, y: -80}]}")
        .red("guardian", 0, -200)
        .red_power("{name: same_tick_breaker, positions: [{x: -80, y: 80}]}")
        .record(&catalog);

    let blue_skill = recording
        .identities()
        .skills
        .iter()
        .find(|s| s.team_id == 0)
        .expect("blue released skill exists");
    assert_eq!(blue_skill.layout_ordinal, 1);

    let broken = recording
        .identities()
        .shields
        .iter()
        .find(|s| {
            matches!(
                s.source,
                ShieldOrigin::CommanderSkill {
                    skill_id: Some(_),
                    ..
                }
            )
        })
        .expect("commander skill shield identity exists");
    assert_eq!(broken.initial_max_energy, Some(100));
}

#[test]
fn waypoint_power_validates_positions_guides_unit_and_cancels_cleanly() {
    let mut draft = PackDraft::sandbox();
    draft
        .power(
            "waypoint_beacon",
            Some(deploy(
                3,
                BattleSkillShapeSpec::Path {
                    width: 35,
                    max_segment: 200,
                },
            )),
            TacticEffectSpec::Waypoint,
        )
        .behavior_tech(
            "guardian",
            "drop_waypoint",
            r#"{"initial":"armed","states":{"armed":{},"cleared":{}},"transitions":[{"from":"armed","on":"on_pre_step","actions":[{"kind":"clear_command"}],"to":"cleared"}]}"#,
        );
    let catalog = draft.compile();

    // 1. Invalid position counts (< 2 or > 3) fail closed.
    for bad in [
        "[{x: -80, y: -120}]",
        "[{x: -80, y: -120}, {x: 0, y: -120}, {x: 80, y: -120}, {x: 120, y: -120}]",
    ] {
        let yaml = LayoutDraft::new()
            .blue("guardian", -80, -120)
            .blue_power(&format!("{{name: waypoint_beacon, positions: {bad}}}"))
            .red("guardian", 0, -250)
            .to_yaml();
        let rejected = mechcore_document::parse_layout_yaml_with(&catalog.rules, yaml.as_bytes())
            .map_err(crate::Error::new)
            .and_then(|p| prepare(p, &catalog).map(|_| ()));
        assert!(rejected.is_err());
    }

    // 2. Captures unit in circle, sets facing along segment 0, marches to completion.
    let march = LayoutDraft::new()
        .blue("guardian", -100, -150)
        .blue("guardian", 150, -90)
        .blue_power("{name: waypoint_beacon, positions: [{x: -100, y: -150}, {x: -60, y: -150}, {x: -60, y: -110}]}")
        .red("guardian", 0, -280);
    let mut sim = march.sim(&catalog);
    let mut blue_units: Vec<(u64, i64)> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| (a.placement.unit_id, a.x_q32))
        .collect();
    blue_units.sort_by_key(|&(_, x)| x);
    let (captured, outside) = (blue_units[0].0, blue_units[1].0);

    assert!(sim.has_waypoint_command(captured) && !sim.has_waypoint_command(outside));
    assert_eq!(sim.actors[&captured].body_rotation, 90_000);
    assert_eq!(sim.manifest.skills[0].trigger_tick, None);
    assert_eq!(sim.manifest.skills[0].positions.len(), 3);

    let start_x = sim.actors[&captured].x_q32;
    assert!((0..240).any(|step| {
        let _ = sim.step(step).unwrap();
        !sim.has_waypoint_command(captured)
    }));
    assert!(sim.actors[&captured].x_q32 > start_x + (30_i64 << 32));

    // 3. ClearCommand action cancels waypoint immediately.
    let mut clear_sim = LayoutDraft::new()
        .blue_tech("guardian", &["drop_waypoint"])
        .blue("guardian", -100, -150)
        .blue_power("{name: waypoint_beacon, positions: [{x: -100, y: -150}, {x: 50, y: -150}]}")
        .red("guardian", 0, -280)
        .sim(&catalog);
    let uid = unit_on(&clear_sim, 0);
    assert!(
        clear_sim.has_waypoint_command(uid) && clear_sim.manifest.skills[0].positions.len() == 2
    );
    let _ = clear_sim.step(0).unwrap();
    assert!(!clear_sim.has_waypoint_command(uid));

    // 4. Team conversion cancels waypoint immediately.
    let mut conv_sim = march.sim(&catalog);
    let mut ids: Vec<(u64, i64)> = conv_sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| (a.placement.unit_id, a.x_q32))
        .collect();
    ids.sort_by_key(|&(_, x)| x);
    conv_sim.actor_change_team(ids[0].0, 1);
    assert!(!conv_sim.has_waypoint_command(ids[0].0));
}

#[test]
fn long_waypoint_corridor_avoids_squared_cross_overflow() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            rules
                .units
                .get_mut("guardian")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap()
                .range = 150.0;
        })
        .power(
            "long_beacon",
            Some(deploy(
                3,
                BattleSkillShapeSpec::Path {
                    width: 20,
                    max_segment: 450,
                },
            )),
            TacticEffectSpec::Waypoint,
        );
    let catalog = draft.compile();

    let clear_sim = LayoutDraft::new()
        .blue("guardian", -200, -30)
        .blue_power("{name: long_beacon, positions: [{x: -200, y: -30}, {x: 200, y: -30}]}")
        .red("guardian", 190, -90)
        .sim(&catalog);
    assert!(clear_sim.command_attack_moves(unit_on(&clear_sim, 0)));

    let blocked_sim = LayoutDraft::new()
        .blue("guardian", -200, -50)
        .blue_power("{name: long_beacon, positions: [{x: -200, y: -50}, {x: -200, y: 300}]}")
        .red("guardian", 200, -30)
        .sim(&catalog);
    assert!(!blocked_sim.command_attack_moves(unit_on(&blocked_sim, 0)));
}

#[test]
fn support_power_airdrop_records_initial_max_life_on_fatal_landing() {
    let mut draft = PackDraft::sandbox();
    draft.power(
        "trooper_drop",
        Some(circle(20)),
        TacticEffectSpec::Support {
            unit: "trooper".to_owned(),
            max_count: 1,
            per_time: 1,
            appear: "airdrop".to_owned(),
            start_time: 0.2,
            move_speed: 0.0,
            move_time: 0.0,
            create_interval: 0.0,
        },
    );
    let catalog = draft.compile();

    let rec = LayoutDraft::new()
        .blue("guardian", 0, -200)
        .blue_power("{name: trooper_drop, positions: [{x: 0, y: 200}]}")
        .red("guardian", 0, -200)
        .record(&catalog);
    let summon = rec
        .identities()
        .units
        .iter()
        .find(|u| matches!(u.origin, mechcore_frame::UnitOrigin::Summon { .. }))
        .expect("support power summon identity must exist");
    assert!(summon.initial_max_life.is_some_and(|hp| hp > 0));
}

struct ScheduleCase<'a> {
    name: &'a str,
    start: f64,
    move_time: f64,
    speed: f64,
    interval: f64,
    count: u32,
    expected: &'a [u64],
}

#[test]
fn multi_hit_power_schedule_matches_document_across_instant_falling_short_wait_and_fractional() {
    use mechcore_document::skill_effects::skill_schedule_landings;
    use mechcore_modpack::pack_rules::decimal_to_q32_trunc;

    let cases = [
        ScheduleCase {
            name: "instant_pos_interval",
            start: 0.2,
            move_time: 0.0,
            speed: 0.0,
            interval: 0.2,
            count: 3,
            expected: &[6, 10, 14],
        },
        ScheduleCase {
            name: "short_wait_instant",
            start: 0.0,
            move_time: 0.0,
            speed: 0.0,
            interval: 0.2,
            count: 2,
            expected: &[3, 7],
        },
        ScheduleCase {
            name: "fractional_falling",
            start: 1.01,
            move_time: 0.04,
            speed: 650.0,
            interval: 0.2,
            count: 2,
            expected: &[22, 26],
        },
        ScheduleCase {
            name: "falling_zero_interval",
            start: 0.5,
            move_time: 0.25,
            speed: 200.0,
            interval: 0.0,
            count: 3,
            expected: &[12, 13, 14],
        },
    ];

    let mut draft = PackDraft::sandbox();
    for case in &cases {
        draft.power(
            case.name,
            Some(circle(20)),
            TacticEffectSpec::Damage {
                damage: 10,
                count: case.count,
                start_time: case.start,
                move_speed: case.speed,
                move_time: case.move_time,
                interval: case.interval,
                crosses_shields: false,
                direct_hit: false,
                buff: None,
            },
        );
    }
    let catalog = draft.compile();

    for case in cases {
        let doc_ticks: Vec<u64> = skill_schedule_landings(
            decimal_to_q32_trunc(case.start).unwrap(),
            decimal_to_q32_trunc(case.move_time).unwrap(),
            decimal_to_q32_trunc(case.speed).unwrap(),
            decimal_to_q32_trunc(case.interval).unwrap(),
            case.count,
        )
        .unwrap()
        .into_iter()
        .map(|(tick, _)| tick)
        .collect();
        assert_eq!(doc_ticks, case.expected, "{}: document schedule", case.name);

        let mut sim = LayoutDraft::new()
            .blue("guardian", 0, -250)
            .blue_power(&format!(
                "{{name: {}, positions: [{{x: 0, y: 80}}]}}",
                case.name
            ))
            .red("guardian", 0, -250)
            .sim(&catalog);
        let mut sim_ticks = Vec::new();
        for step in 0..40 {
            for ev in sim.step(step).unwrap().events {
                if matches!(ev.payload, EventPayload::BattleSkillResolved { .. }) {
                    sim_ticks.push(step + 1);
                }
            }
        }
        assert_eq!(
            sim_ticks, doc_ticks,
            "{}: runtime matches document",
            case.name
        );
    }
}

fn targeting_invariants_catalog() -> SimulationCatalog {
    let slow = || BuffSpec {
        debuff: true,
        move_speed_rate: -0.5,
        ..base_buff("storm_slow", 5.0)
    };
    let mut draft = PackDraft::sandbox();
    draft
        .power(
            "instant_slow_strike",
            Some(circle(40)),
            TacticEffectSpec::Damage {
                damage: 200,
                count: 1,
                start_time: 0.1,
                move_speed: 0.0,
                move_time: 0.0,
                interval: 0.0,
                crosses_shields: false,
                direct_hit: false,
                buff: Some(slow()),
            },
        )
        .power(
            "instant_emp",
            Some(circle(40)),
            TacticEffectSpec::Buff {
                shield_damage: 100,
                start_time: 0.1,
                move_speed: 0.0,
                move_time: 0.0,
                buff: emp_buff("instant_emp_debuff", 5.0, 0.0),
            },
        )
        .power(
            "piercing_slow_strike",
            Some(circle(80)),
            TacticEffectSpec::Damage {
                damage: 200,
                count: 1,
                start_time: 0.2,
                move_speed: 200.0,
                move_time: 0.2,
                interval: 0.0,
                crosses_shields: true,
                direct_hit: false,
                buff: Some(slow()),
            },
        )
        .power(
            "double_breaker_slow",
            Some(circle(40)),
            TacticEffectSpec::Damage {
                damage: 500,
                count: 2,
                start_time: 0.2,
                move_speed: 200.0,
                move_time: 0.2,
                interval: 0.2,
                crosses_shields: false,
                direct_hit: false,
                buff: Some(slow()),
            },
        );
    draft.compile()
}

#[test]
fn power_targeting_invariants_center_inside_shield_piercing_buff_and_post_break_reselection() {
    let catalog = targeting_invariants_catalog();

    // 1. Bomb center strictly inside a shield: unit takes instant splash damage
    //    (center is inside the dome), yet is excluded from the debuff by `shield_around`.
    let mut inside_sim = LayoutDraft::new()
        .blue("guardian", 0, -250)
        .blue_power("{name: instant_slow_strike, positions: [{x: 0, y: 80}]}")
        .blue_power("{name: instant_emp, positions: [{x: 0, y: 80}]}")
        .red("guardian", 0, -80)
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .sim(&catalog);
    let red_inside = unit_on(&inside_sim, 1);
    let hp_before = inside_sim.actors[&red_inside].life;
    for step in 0..8 {
        let _ = inside_sim.step(step).unwrap();
    }
    assert_eq!(inside_sim.actors[&red_inside].life, hp_before - 200);
    assert_eq!(inside_sim.actors[&red_inside].buffs.len(), 0);

    // 2. Shield-piercing damage with attached buff: shielded unit takes damage
    //    without buff; exposed unit in the same blast takes damage AND buff.
    let mut pierce_sim = LayoutDraft::new()
        .blue("guardian", 0, -250)
        .blue_power("{name: piercing_slow_strike, positions: [{x: 0, y: 80}]}")
        .red("guardian", 0, -80)
        .red("guardian", 80, -80)
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .sim(&catalog);
    let mut reds: Vec<(u64, i64)> = pierce_sim
        .actors
        .values()
        .filter(|a| a.placement.team == 1)
        .map(|a| (a.placement.unit_id, a.x_q32))
        .collect();
    reds.sort_by_key(|&(_, x)| x);
    let (exposed_red, shielded_red) = (reds[0].0, reds[1].0);
    let hp_shielded = pierce_sim.actors[&shielded_red].life;
    let hp_exposed = pierce_sim.actors[&exposed_red].life;
    for step in 0..12 {
        let _ = pierce_sim.step(step).unwrap();
    }
    assert_eq!(pierce_sim.actors[&shielded_red].life, hp_shielded - 200);
    assert_eq!(pierce_sim.actors[&shielded_red].buffs.len(), 0);
    assert_eq!(pierce_sim.actors[&exposed_red].life, hp_exposed - 200);
    assert_eq!(pierce_sim.actors[&exposed_red].buffs.len(), 1);

    // 3. Multi-hit re-selection after shield break: Hit 1 breaks the fragile
    //    temporary dome (unit takes 0 damage and 0 buffs); Hit 2 re-selects the
    //    now-exposed unit and deals damage + applies the slow buff.
    let mut reselect_sim = LayoutDraft::new()
        .blue("guardian", 0, -250)
        .blue_power("{name: double_breaker_slow, positions: [{x: 0, y: 80}]}")
        .red("guardian", 0, -80)
        .sim(&catalog);
    let red_target = unit_on(&reselect_sim, 1);
    let dome = reselect_sim
        .spawn_temporary_shield(red_target, 30_i64 << 32, 400)
        .unwrap();
    let hp_start = reselect_sim.actors[&red_target].life;
    let mut hit_count = 0;
    for step in 0..20 {
        for ev in reselect_sim.step(step).unwrap().events {
            if matches!(ev.payload, EventPayload::BattleSkillResolved { .. }) {
                hit_count += 1;
                if hit_count == 1 {
                    assert!(!reselect_sim.shields.is_active(dome));
                    assert_eq!(reselect_sim.actors[&red_target].life, hp_start);
                    assert_eq!(reselect_sim.actors[&red_target].buffs.len(), 0);
                }
            }
        }
    }
    assert_eq!(hit_count, 2);
    assert_eq!(reselect_sim.actors[&red_target].life, hp_start - 500);
    assert_eq!(reselect_sim.actors[&red_target].buffs.len(), 1);
}
