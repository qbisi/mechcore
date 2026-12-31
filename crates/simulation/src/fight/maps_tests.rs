//! Zero-pack simulation tests for Phase 03 independent per-map towers,
//! per-instance structure levels, same-type towers, and key-order invariance.

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{
    MapCrystalSpec, MapRegionSpec, MapRegionType, MapSlotSpec, MapSpec, MapStructureSpec,
    SlotFacing,
};
use mechcore_modpack::testing::{default_standard_1v1_map, sandbox_builder};

use crate::SimulationCatalog;
use crate::fight::Simulation;
use crate::layout::prepare;

fn small_same_type_map(rename_keys: bool) -> MapSpec {
    let (s0, s1, n0, n1) = if rename_keys {
        ("z_south_a", "a_south_b", "z_north_a", "a_north_b")
    } else {
        ("south_left", "south_right", "north_left", "north_right")
    };
    MapSpec {
        regions: BTreeMap::from([
            (
                "south_main".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Main,
                    x: -200,
                    y: -210,
                    width: 400,
                    height: 200,
                },
            ),
            (
                "north_main".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Main,
                    x: -200,
                    y: 10,
                    width: 400,
                    height: 200,
                },
            ),
        ]),
        slots: BTreeMap::from([
            (
                "south".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::North,
                    regions: vec!["south_main".to_owned()],
                },
            ),
            (
                "north".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::South,
                    regions: vec!["north_main".to_owned()],
                },
            ),
        ]),
        structures: BTreeMap::from([
            (
                s0.to_owned(),
                MapStructureSpec {
                    structure_type: "energy_tower".to_owned(),
                    slot: "south".to_owned(),
                    x: -100,
                    y: -120,
                },
            ),
            (
                s1.to_owned(),
                MapStructureSpec {
                    structure_type: "energy_tower".to_owned(),
                    slot: "south".to_owned(),
                    x: 100,
                    y: -120,
                },
            ),
            (
                n0.to_owned(),
                MapStructureSpec {
                    structure_type: "energy_tower".to_owned(),
                    slot: "north".to_owned(),
                    x: -100,
                    y: 120,
                },
            ),
            (
                n1.to_owned(),
                MapStructureSpec {
                    structure_type: "energy_tower".to_owned(),
                    slot: "north".to_owned(),
                    x: 100,
                    y: 120,
                },
            ),
        ]),
        structure_order: vec![s0.to_owned(), s1.to_owned(), n0.to_owned(), n1.to_owned()],
        crystals: vec![MapCrystalSpec {
            x: 0,
            y: 0,
            radius: 5,
            collider_priority: 2,
            life: 10,
            strength: 1,
        }],
    }
}

#[test]
fn two_maps_spawn_independent_towers_crystals_and_instance_levels() {
    let mut rules = sandbox_builder().build().rules.as_ref().clone();
    rules.modes.clear();
    rules.maps.clear();
    rules
        .maps
        .insert("large_std".to_owned(), default_standard_1v1_map());
    rules
        .maps
        .insert("small_twin".to_owned(), small_same_type_map(false));

    let doc = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
    let sim_cat = SimulationCatalog::from_compiled_rules(doc).unwrap();
    let run_snap = |map_slug: &str, blue_t0: &str, red_t1: &str| {
        let yaml = format!(
            "kind: layout\nmap: {map_slug}\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\nstructure_levels:\n  {blue_t0}: 1\n  {red_t1}: 2\n"
        );
        let parsed =
            mechcore_document::parse_layout_yaml_with(&sim_cat.rules, yaml.as_bytes()).unwrap();
        let (_, compiled, _) = prepare(parsed, &sim_cat).unwrap();
        let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &sim_cat, 7).unwrap();
        sim.prepare_and_enter_fight().unwrap();
        (sim.snapshot(), sim.rvo.map_crystals.len())
    };

    let (large_snap, large_crystals) = run_snap("large_std", "south_energy", "north_research");
    let (small_snap, small_crystals) = run_snap("small_twin", "south_left", "north_left");

    assert_eq!(large_crystals, 0);
    assert_eq!(small_crystals, 1);

    let large_pos: Vec<(u32, i64, i64, i32)> = large_snap
        .buildings
        .iter()
        .map(|b| {
            (
                b.team_id,
                b.position.x >> 32,
                b.position.z >> 32,
                b.life.maximum,
            )
        })
        .collect();
    assert_eq!(
        large_pos,
        vec![
            (0, -140, -170, 23_000),
            (0, 140, -170, 3_000),
            (1, -140, 170, 59_000),
            (1, 140, 170, 3_000),
        ]
    );

    let small_pos: Vec<(u32, i64, i64, i32)> = small_snap
        .buildings
        .iter()
        .map(|b| {
            (
                b.team_id,
                b.position.x >> 32,
                b.position.z >> 32,
                b.life.maximum,
            )
        })
        .collect();
    assert_eq!(
        small_pos,
        vec![
            (0, -100, -120, 23_000),
            (0, 100, -120, 3_000),
            (1, -100, 120, 59_000),
            (1, 100, 120, 3_000),
        ]
    );
}

#[test]
fn renaming_structure_keys_does_not_change_combat_building_ids_or_order() {
    let run = |rename_keys: bool| {
        let mut rules = sandbox_builder().build().rules.as_ref().clone();
        rules.modes.clear();
        rules.maps = BTreeMap::from([("arena".to_owned(), small_same_type_map(rename_keys))]);
        let doc = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
        let sim_cat = SimulationCatalog::from_compiled_rules(doc).unwrap();
        let (s0, s1, n0, n1) = if rename_keys {
            ("z_south_a", "a_south_b", "z_north_a", "a_north_b")
        } else {
            ("south_left", "south_right", "north_left", "north_right")
        };
        let yaml = format!(
            "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\nstructure_levels:\n  {s0}: 2\n  {s1}: 1\n  {n1}: 1\n  {n0}: 3\n"
        );
        let parsed =
            mechcore_document::parse_layout_yaml_with(&sim_cat.rules, yaml.as_bytes()).unwrap();
        let (_, compiled, _) = prepare(parsed, &sim_cat).unwrap();
        let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &sim_cat, 19).unwrap();
        sim.prepare_and_enter_fight().unwrap();
        sim.snapshot()
            .buildings
            .into_iter()
            .map(|b| {
                (
                    b.building_id,
                    b.team_id,
                    b.building_type_id,
                    b.position.x >> 32,
                    b.position.z >> 32,
                    b.life.maximum,
                )
            })
            .collect::<Vec<_>>()
    };

    let original = run(false);
    let renamed = run(true);
    assert_eq!(original, renamed);
    assert_eq!(
        original,
        vec![
            (1, 0, 1, -100, -120, 59_000),
            (2, 0, 1, 100, -120, 23_000),
            (3, 1, 1, -100, 120, 131_000),
            (4, 1, 1, 100, 120, 23_000),
        ]
    );
}
