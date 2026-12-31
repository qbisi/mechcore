//! Zero-pack simulation tests for Phase 04 per-tower strengthen curves,
//! per-tower destruction debuffs, dual-tower stacking, immunity, and invincibility.

use std::sync::Arc;

use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{StructureSpec, TowerDestroyedBuffSpec, TowerLevelSpec};
use mechcore_modpack::testing::sandbox_builder;

use crate::SimulationCatalog;
use crate::fight::Simulation;
use crate::layout::prepare;

fn heterogeneous_sim_catalog(distinct_divides: bool) -> SimulationCatalog {
    let mut rules = sandbox_builder().build().rules.as_ref().clone();
    rules.modes.clear();
    if let StructureSpec::Tower {
        max_life,
        levels,
        destroyed_buff,
        ..
    } = rules.structures.get_mut("energy_tower").unwrap()
    {
        *max_life = 3_000;
        *levels = vec![
            TowerLevelSpec {
                life_add: 0,
                loss_buff: "energy_loss_lv0".to_owned(),
                loss_duration: 6.0,
                supply: None,
            },
            TowerLevelSpec {
                life_add: 5_000,
                loss_buff: "energy_loss_lv1".to_owned(),
                loss_duration: 1.5,
                supply: Some(100),
            },
        ];
        *destroyed_buff = TowerDestroyedBuffSpec {
            divide: 1,
            additive: true,
            affects_structures: true,
            move_speed_rate: -0.5,
            damage_rate: -0.5,
            amplify_damage_rate: 0.2,
        };
    }
    if let StructureSpec::Tower {
        max_life,
        levels,
        destroyed_buff,
        ..
    } = rules.structures.get_mut("research_center").unwrap()
    {
        *max_life = 4_000;
        *levels = vec![
            TowerLevelSpec {
                life_add: 0,
                loss_buff: "res_loss_lv0".to_owned(),
                loss_duration: 8.0,
                supply: None,
            },
            TowerLevelSpec {
                life_add: 10_000,
                loss_buff: "res_loss_lv1".to_owned(),
                loss_duration: 5.0,
                supply: Some(80),
            },
            TowerLevelSpec {
                life_add: 20_000,
                loss_buff: "res_loss_lv2".to_owned(),
                loss_duration: 2.0,
                supply: Some(120),
            },
        ];
        *destroyed_buff = TowerDestroyedBuffSpec {
            divide: if distinct_divides { 2 } else { 1 },
            additive: true,
            affects_structures: false,
            move_speed_rate: -0.8,
            damage_rate: -0.9,
            amplify_damage_rate: 0.5,
        };
    }
    let doc = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
    SimulationCatalog::from_compiled_rules(doc).unwrap()
}

#[test]
fn heterogeneous_towers_apply_per_tower_life_and_stack_shared_divide_losses() {
    let sim_cat = heterogeneous_sim_catalog(false);
    let yaml = br"kind: layout
round: 1
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
structure_levels:
  south_energy: 1
  south_research: 2
  north_research: 1
";
    let parsed = mechcore_document::parse_layout_yaml_with(&sim_cat.rules, yaml).unwrap();
    let (_, compiled, _) = prepare(parsed, &sim_cat).unwrap();
    let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &sim_cat, 11).unwrap();
    sim.prepare_and_enter_fight().unwrap();

    // Check per-tower cumulative life on blue (energy Lv1 = 3000+5000=8000,
    // research Lv2 = 4000+10000+20000=34000) and red (energy Lv0 = 3000, research Lv1 = 14000).
    let snap = sim.snapshot();
    let lives: Vec<(u32, i64, i32)> = snap
        .buildings
        .iter()
        .map(|b| (b.team_id, b.position.x >> 32, b.life.maximum))
        .collect();
    assert_eq!(
        lives,
        vec![
            (0, -140, 8_000),
            (0, 140, 34_000),
            (1, -140, 14_000),
            (1, 140, 3_000),
        ]
    );

    // Trigger both blue towers falling: energy Lv1 (1.5s = 30 ticks) + research Lv2 (2s = 40 ticks)
    // share `divide: 1, additive: true`, so duration stacks additively to 70 ticks with
    // `energy_loss_lv1` identity preserved.
    let blue_energy_id = snap.buildings[0].building_id;
    let blue_research_id = snap.buildings[1].building_id;
    sim.lose_tower(blue_energy_id).unwrap();
    sim.lose_tower(blue_research_id).unwrap();

    let blue_unit = sim.actors.values().find(|a| a.placement.team == 0).unwrap();
    let expected_buff = sim_cat.rules.buff_id("energy_loss_lv1").unwrap();
    assert_eq!(blue_unit.buffs.len(), 1);
    assert_eq!(blue_unit.buffs[0].buff_id, expected_buff);
    assert_eq!(blue_unit.buffs[0].duration, 70);
    assert!(blue_unit.buffs[0].is_tower_loss);
}

#[test]
fn distinct_divide_towers_stack_independently_and_classify_in_damage_rules() {
    let sim_cat = heterogeneous_sim_catalog(true);
    let yaml = br"kind: layout
round: 1
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
structure_levels:
  south_energy: 1
  south_research: 2
";
    let parsed = mechcore_document::parse_layout_yaml_with(&sim_cat.rules, yaml).unwrap();
    let (_, compiled, _) = prepare(parsed, &sim_cat).unwrap();
    let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &sim_cat, 13).unwrap();
    sim.prepare_and_enter_fight().unwrap();

    let snap = sim.snapshot();
    sim.lose_tower(snap.buildings[0].building_id).unwrap();
    sim.lose_tower(snap.buildings[1].building_id).unwrap();

    let (&blue_unit_id, blue_unit) = sim
        .actors
        .iter()
        .find(|(_, a)| a.placement.team == 0)
        .unwrap();
    assert_eq!(blue_unit.buffs.len(), 2);
    assert!(blue_unit.buffs.iter().all(|b| b.is_tower_loss));
    // Both distinct-divide tower debuffs (-50% and -90%) are recognized by
    // `apply_tower_debuff_damage_rate` and clamp damage reduction.
    let reduced = sim
        .apply_tower_debuff_damage_rate(blue_unit_id, 1_000)
        .unwrap();
    assert!(
        reduced < 500,
        "expected combined tower debuffs, got {reduced}"
    );
}
