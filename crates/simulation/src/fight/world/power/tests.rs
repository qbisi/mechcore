use std::path::Path;
use std::sync::{Arc, OnceLock};

use mechcore_mcfr::{EventPayload, ObjectKind, Recording, ShieldSourceKind};
use mechcore_modpack::{
    ModPack,
    pack_rules::{
        BattleSkillDeploymentSpec, BattleSkillMapRuleSpec, BattleSkillShapeSpec, BuffSpec,
        DeploymentActionKind, Effect, PowerCooldownSpec, PowerEffectSpec, PowerSpec, ShieldEffect,
        TechSpec,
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
    let mut sim = Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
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
        "test_deployment_action".to_owned(),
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
            effect: PowerEffectSpec::DeploymentAction {
                action: DeploymentActionKind::Redeploy,
            },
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
  battle_skills: [{name: test_deployment_action, positions: [{x: 0, y: 0}]}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
",
        )
        .unwrap();
    let err = prepare(parsed, &catalog).expect_err("non-combat deployment_action must fail closed");
    assert!(err.to_string().contains("test_deployment_action"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn waypoint_power_guides_units_faces_segment_cancels_on_conversion_and_clear_command() {
    let mut pack = reference_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    rules.powers.insert(
        "waypoint_beacon".to_owned(),
        PowerSpec {
            cooldown: PowerCooldownSpec {
                initial: 0,
                spent: 1,
            },
            card: None,
            deployment: Some(BattleSkillDeploymentSpec {
                positions: 3,
                shape: BattleSkillShapeSpec::Path {
                    width: 35,
                    max_segment: 200,
                },
                map_rule: BattleSkillMapRuleSpec::Overlap,
                tower_exclusion_radius: None,
            }),
            effect: PowerEffectSpec::Waypoint,
        },
    );
    // Attach a simple behavior that clears the unit's waypoint command on the first pre-step.
    let clear_behavior: Effect = serde_json::from_str(
        r#"{
            "type": "behavior",
            "initial": "armed",
            "states": {"armed": {}, "cleared": {}},
            "transitions": [{
                "from": "armed",
                "on": "on_pre_step",
                "actions": [{"kind": "clear_command"}],
                "to": "cleared"
            }]
        }"#,
    )
    .expect("parse clear_command behavior");
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "drop_waypoint".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: true,
                deferred: false,
                init_order: None,
                effects: vec![clear_behavior],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");

    // 1. Fail-closed position-count validation: < 2 or > max_positions.
    for bad_positions in [
        "[{x: -80, y: -120}]",
        "[{x: -80, y: -120}, {x: 0, y: -120}, {x: 80, y: -120}, {x: 120, y: -120}]",
    ] {
        let yaml = format!(
            "kind: layout\nround: 1\nblue:\n  units: [{{name: guardian, index: 0, position: {{x: -80, y: -120}}}}]\n  battle_skills: [{{name: waypoint_beacon, positions: {bad_positions}}}]\nred:\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -250}}}}]\n"
        );
        let rejected = catalog
            .document
            .parse_layout_yaml(yaml.as_bytes())
            .map_err(crate::Error::new)
            .and_then(|parsed| prepare(parsed, &catalog).map(|_| ()));
        assert!(
            rejected.is_err(),
            "waypoint path with invalid positions {bad_positions} must fail closed"
        );
    }

    // 2. Waypoint captures units in starting circle, skips units outside, sets initial
    //    facing along segment 0 (preserving it across presearch), marches east, completes
    //    the path, and records `SkillIdentity` with `trigger_tick: None`.
    let march_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units:
    - {name: guardian, index: 0, position: {x: -100, y: -150}}
    - {name: guardian, index: 1, position: {x: 150, y: -90}}
  battle_skills:
    - {name: waypoint_beacon, positions: [{x: -100, y: -150}, {x: -60, y: -150}, {x: -60, y: -110}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -280}}]
";
    let mut sim = build_sim(&catalog, march_yaml);
    let mut blue_units: Vec<(u64, i64)> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| (a.placement.unit_id, a.x_q32))
        .collect();
    blue_units.sort_by_key(|&(_, x)| x);
    let captured_id = blue_units[0].0;
    let outside_id = blue_units[1].0;
    assert!(sim.has_waypoint_command(captured_id));
    assert!(!sim.has_waypoint_command(outside_id));
    // Segment 0 runs due east (+X) -> facing ~90° (90_000 millidegrees).
    assert_eq!(sim.actors[&captured_id].body_rotation, 90_000);
    assert_eq!(sim.manifest.skills.len(), 1);
    assert_eq!(sim.manifest.skills[0].trigger_tick, None);
    assert_eq!(sim.manifest.skills[0].positions.len(), 3);

    let start_x = sim.actors[&captured_id].x_q32;
    let mut completed = false;
    for step in 0..240 {
        let _ = sim.step(step).unwrap();
        if !sim.has_waypoint_command(captured_id) {
            completed = true;
            break;
        }
    }
    assert!(
        completed,
        "guided unit must reach final waypoint and finish command"
    );
    assert!(
        sim.actors[&captured_id].x_q32 > start_x + (30_i64 << 32),
        "guided unit must march east along segment 0 before turning north"
    );

    // 3. Two-point path (fewer than `positions: 3` max) passes document
    //    validation, compiles, and executes `ClearCommand` cleanly.
    let clear_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [drop_waypoint]}
  units: [{name: guardian, index: 0, position: {x: -100, y: -150}}]
  battle_skills:
    - {name: waypoint_beacon, positions: [{x: -100, y: -150}, {x: 50, y: -150}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -280}}]
";
    let mut clear_sim = build_sim(&catalog, clear_yaml);
    let unit_id = clear_sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    assert!(clear_sim.has_waypoint_command(unit_id));
    assert_eq!(clear_sim.manifest.skills[0].positions.len(), 2);
    let _ = clear_sim.step(0).unwrap();
    assert!(
        !clear_sim.has_waypoint_command(unit_id),
        "ClearCommand behavior action must cancel the active waypoint command"
    );

    // 4. Team conversion cancels the active waypoint command immediately.
    let mut conv_sim = build_sim(&catalog, march_yaml);
    let mut blue_ids: Vec<(u64, i64)> = conv_sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| (a.placement.unit_id, a.x_q32))
        .collect();
    blue_ids.sort_by_key(|&(_, x)| x);
    let conv_id = blue_ids[0].0;
    assert!(conv_sim.has_waypoint_command(conv_id));
    conv_sim.actor_change_team(conv_id, 1);
    assert!(
        !conv_sim.has_waypoint_command(conv_id),
        "team conversion must cancel the unit's waypoint command"
    );

    // 5. Long custom-pack path (400 m segment) does not overflow squared cross
    //    products when an enemy sits 10 m ahead and 120 m laterally away
    //    (within 140 m attack-move reach but far outside a 20 m corridor).
    let mut long_pack = reference_pack().clone();
    {
        let long_rules = Arc::make_mut(&mut long_pack.rules);
        long_rules
            .units
            .get_mut("guardian")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .targeting
            .range = 150.0;
        long_rules.powers.insert(
            "long_beacon".to_owned(),
            PowerSpec {
                cooldown: PowerCooldownSpec {
                    initial: 0,
                    spent: 1,
                },
                card: None,
                deployment: Some(BattleSkillDeploymentSpec {
                    positions: 3,
                    shape: BattleSkillShapeSpec::Path {
                        width: 20,
                        max_segment: 450,
                    },
                    map_rule: BattleSkillMapRuleSpec::Overlap,
                    tower_exclusion_radius: None,
                }),
                effect: PowerEffectSpec::Waypoint,
            },
        );
    }
    let long_catalog = SimulationCatalog::from_pack(&long_pack).expect("compile long pack");
    // Blue at (-200, -30) marching due east to (+200, -30) (400 m segment);
    // red enemy at local (190, -90) -> world (-190, +90), so 10 m ahead
    // and 120 m north of the segment (edge distance ~112 m < 140 m reach).
    let long_clear_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: -200, y: -30}}]
  battle_skills:
    - {name: long_beacon, positions: [{x: -200, y: -30}, {x: 200, y: -30}]}
red:
  units: [{name: guardian, index: 0, position: {x: 190, y: -90}}]
";
    let long_clear_sim = build_sim(&long_catalog, long_clear_yaml);
    let blue_long_id = long_clear_sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    assert!(
        long_clear_sim.command_attack_moves(blue_long_id),
        "lateral enemy 120 m off a 400 m corridor must not wrap negative and block attack-move"
    );

    // Enemy directly inside the corridor: blue at (-200, -50) marching due
    // north to (-200, +300) (350 m segment), red at local (200, -30) -> world
    // (-200, +30), 80 m directly ahead on the corridor (< 140 m reach).
    let long_blocked_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: -200, y: -50}}]
  battle_skills:
    - {name: long_beacon, positions: [{x: -200, y: -50}, {x: -200, y: 300}]}
red:
  units: [{name: guardian, index: 0, position: {x: 200, y: -30}}]
";
    let long_blocked_sim = build_sim(&long_catalog, long_blocked_yaml);
    let blue_blocked_id = long_blocked_sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    assert!(
        !long_blocked_sim.command_attack_moves(blue_blocked_id),
        "enemy directly inside the long corridor within reach must block attack-move"
    );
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
    .expect(
        "mixed standing+release and same-tick broken commander shield must pass MCFR validation",
    );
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

#[test]
fn support_power_airdrop_deals_landing_damage_and_records_initial_max_life_on_fatal_drop() {
    let mut pack = reference_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    rules.powers.insert(
        "trooper_drop".to_owned(),
        PowerSpec {
            cooldown: PowerCooldownSpec {
                initial: 0,
                spent: 2,
            },
            card: None,
            deployment: Some(BattleSkillDeploymentSpec {
                positions: 1,
                shape: BattleSkillShapeSpec::Circle { radius: 20 },
                map_rule: BattleSkillMapRuleSpec::Overlap,
                tower_exclusion_radius: None,
            }),
            effect: PowerEffectSpec::Support {
                unit: "trooper".to_owned(),
                max_count: 1,
                per_time: 1,
                appear: "airdrop".to_owned(),
                start_time: 0.2,
                move_speed: 0.0,
                move_time: 0.0,
                create_interval: 0.0,
            },
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    // Drop a level-1 trooper directly on top of a healthy high-HP guardian so
    // the trooper's air-drop landing deals its own life in impact damage and
    // dies on the same landing tick, recording `initial_max_life`.
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
  battle_skills:
    - {name: trooper_drop, positions: [{x: 0, y: 200}]}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
    let parsed = catalog.document.parse_layout_yaml(yaml).unwrap();
    let rec = crate::simulate(
        &catalog,
        &parsed,
        crate::Record::Memory,
        &crate::SimulationOptions::default().with_seed(Some(42)),
    )
    .unwrap()
    .recording
    .unwrap();
    let summon = rec
        .identities()
        .units
        .iter()
        .find(|u| matches!(u.origin, mechcore_mcfr::UnitOrigin::Summon { .. }))
        .expect("support power summon identity must exist");
    assert!(
        summon.initial_max_life.is_some_and(|hp| hp > 0),
        "airdrop unit killed by its own landing must record initial_max_life"
    );
}
