//! Zero-pack unit tests for Phase 03 independent per-map compilation,
//! 4-slot fail-closed execution boundary, same-type towers, and red reversal.

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_modpack::pack_rules::{
    MapRegionSpec, MapRegionType, MapSlotSpec, MapSpec, MapStructureSpec, SlotFacing,
};
use mechcore_modpack::testing::default_standard_1v1_map;

use crate::CompiledCatalog;

fn region(kind: MapRegionType, x: i64, y: i64, width: i64, height: i64) -> MapRegionSpec {
    MapRegionSpec {
        kind,
        x,
        y,
        width,
        height,
    }
}

fn tower(slot: &str, x: i64, y: i64) -> MapStructureSpec {
    MapStructureSpec {
        structure_type: "energy_tower".to_owned(),
        slot: slot.to_owned(),
        x,
        y,
    }
}

fn compact_map() -> MapSpec {
    MapSpec {
        regions: BTreeMap::from([
            (
                "south_main".to_owned(),
                region(MapRegionType::Main, -200, -210, 400, 200),
            ),
            (
                "north_main".to_owned(),
                region(MapRegionType::Main, -200, 10, 400, 200),
            ),
            (
                "nw_flank".to_owned(),
                region(MapRegionType::Flank, -260, 10, 60, 200),
            ),
            (
                "ne_flank".to_owned(),
                region(MapRegionType::Flank, 200, 10, 60, 200),
            ),
            (
                "sw_flank".to_owned(),
                region(MapRegionType::Flank, -260, -210, 60, 200),
            ),
            (
                "se_flank".to_owned(),
                region(MapRegionType::Flank, 200, -210, 60, 200),
            ),
        ]),
        slots: BTreeMap::from([
            (
                "south".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::North,
                    regions: vec![
                        "south_main".to_owned(),
                        "nw_flank".to_owned(),
                        "ne_flank".to_owned(),
                    ],
                },
            ),
            (
                "north".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::South,
                    regions: vec![
                        "north_main".to_owned(),
                        "se_flank".to_owned(),
                        "sw_flank".to_owned(),
                    ],
                },
            ),
        ]),
        structures: BTreeMap::from([
            ("south_left".to_owned(), tower("south", -100, -120)),
            ("south_right".to_owned(), tower("south", 100, -120)),
            ("north_left".to_owned(), tower("north", -100, 120)),
            ("north_right".to_owned(), tower("north", 100, 120)),
        ]),
        structure_order: vec![
            "south_left".to_owned(),
            "south_right".to_owned(),
            "north_left".to_owned(),
            "north_right".to_owned(),
        ],
        crystals: Vec::new(),
    }
}

fn quad_shared_map() -> MapSpec {
    MapSpec {
        regions: BTreeMap::from([
            (
                "shared_center".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Flank,
                    x: -50,
                    y: -50,
                    width: 100,
                    height: 100,
                },
            ),
            (
                "s_main".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Main,
                    x: -200,
                    y: -300,
                    width: 400,
                    height: 200,
                },
            ),
            (
                "n_main".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Main,
                    x: -200,
                    y: 100,
                    width: 400,
                    height: 200,
                },
            ),
            (
                "e_main".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Main,
                    x: 100,
                    y: -200,
                    width: 200,
                    height: 400,
                },
            ),
            (
                "w_main".to_owned(),
                MapRegionSpec {
                    kind: MapRegionType::Main,
                    x: -300,
                    y: -200,
                    width: 200,
                    height: 400,
                },
            ),
        ]),
        slots: BTreeMap::from([
            (
                "south".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::North,
                    regions: vec!["s_main".to_owned(), "shared_center".to_owned()],
                },
            ),
            (
                "north".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::South,
                    regions: vec!["n_main".to_owned(), "shared_center".to_owned()],
                },
            ),
            (
                "east".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::West,
                    regions: vec!["e_main".to_owned(), "shared_center".to_owned()],
                },
            ),
            (
                "west".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::East,
                    regions: vec!["w_main".to_owned(), "shared_center".to_owned()],
                },
            ),
        ]),
        structures: BTreeMap::new(),
        structure_order: Vec::new(),
        crystals: Vec::new(),
    }
}

#[test]
fn two_different_maps_and_four_slot_map_coexist_without_mode_dependency() {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    // Mode-less pack: verify combat map compilation never depends on `primary_mode`.
    rules.modes.clear();
    rules.maps.clear();
    rules.maps.insert("compact_twin".to_owned(), compact_map());
    rules
        .maps
        .insert("large_std".to_owned(), default_standard_1v1_map());
    rules.maps.insert("quad_ffa".to_owned(), quad_shared_map());

    rules
        .tactics
        .get_mut("orbital_strike")
        .unwrap()
        .deployment
        .as_mut()
        .unwrap()
        .tower_exclusion_radius = Some(10);

    let catalog = Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap());
    let compact_id = catalog.ids.maps["compact_twin"];
    let large_id = catalog.ids.maps["large_std"];
    assert!(catalog.ids.maps.contains_key("quad_ffa"));

    // Independent geometry and tower protection ranges per physical map.
    let c_map = catalog.resolve_1v1_map(Some(compact_id)).unwrap();
    let l_map = catalog.resolve_1v1_map(Some(large_id)).unwrap();
    assert_eq!(c_map.side_territory(false).main.max_x, 200);
    assert_eq!(l_map.side_territory(false).main.max_x, 300);
    assert_eq!(c_map.enemy_tower_protection_range(false), 90);
    assert_eq!(l_map.enemy_tower_protection_range(false), 140);

    // A placement at x=220 is legal on large_std and rejected on compact_twin.
    let compile_at = |map_slug: &str, x: i32, y: i32| {
        let yaml = format!(
            "kind: layout\nmap: {map_slug}\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: {x}, y: {y}}}}}]\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n"
        );
        catalog
            .parse_layout_yaml(yaml.as_bytes())
            .and_then(|layout| catalog.compile_layout(layout))
    };
    assert!(compile_at("large_std", 220, -100).is_ok());
    assert!(compile_at("compact_twin", 220, -100).is_err());
    // Tower collision uses each map's own towers: (-100, -120) collides on compact_twin only.
    assert!(compile_at("compact_twin", -100, -120).is_err());
    assert!(compile_at("large_std", -100, -120).is_ok());

    // Four-slot shared-region map validates in rules and loads in catalog,
    // but fails closed when targeted by the 1v1 executor.
    let quad_yaml = br"kind: layout
map: quad_ffa
round: 1
sides:
  sw:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  ne:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
";
    let quad_err = catalog
        .parse_layout_yaml(quad_yaml)
        .and_then(|layout| catalog.compile_layout(layout))
        .unwrap_err();
    assert!(quad_err.contains("4 slots"), "{quad_err}");

    // Battle-skill landing bounds and tower-exclusion checks use each map's own
    // bound and tower coordinates (`orbital_strike` is a 30m circle with 10m
    // tower exclusion; on `compact_twin` enemy towers sit at (±100, +120) with
    // protection radius 90+10=100, whereas on `large_std` they sit at (±140, +170)
    // with protection radius 140+10=150).
    let compile_skill = |map_slug: &str, sx: i32, sy: i32| {
        let yaml = format!(
            "kind: layout\nmap: {map_slug}\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n    tactics: [{{name: orbital_strike, positions: [{{x: {sx}, y: {sy}}}]}}]\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n"
        );
        catalog
            .parse_layout_yaml(yaml.as_bytes())
            .and_then(|layout| catalog.compile_layout(layout))
    };
    // (0, -260) lies inside large_std's [-310, 310] bound but outside compact_twin's [-210, 210].
    assert!(compile_skill("large_std", 0, -260).is_ok());
    assert!(compile_skill("compact_twin", 0, -260).is_err());
    // (-50, 40): dist 94.3 < 100 on compact_twin (rejected), dist 158.1 > 150 on large_std (ok).
    assert!(compile_skill("compact_twin", -50, 40).is_err());
    assert!(compile_skill("large_std", -50, 40).is_ok());
    // (-250, 170): dist 110 < 150 on large_std (rejected), dist 158.1 > 100 on compact_twin (ok).
    assert!(compile_skill("large_std", -250, 170).is_err());
    assert!(compile_skill("compact_twin", -250, 170).is_ok());
}

#[test]
fn quad_only_pack_compiles_catalog_cleanly_and_fails_closed_on_1v1() {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    rules.modes.clear();
    rules.maps = BTreeMap::from([("quad_only".to_owned(), quad_shared_map())]);

    let catalog = Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap());
    assert!(catalog.map("quad_only").is_some());
    assert_eq!(catalog.default_physical_map(), "quad_only");

    let yaml = br"kind: layout
round: 1
sides:
  sw:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  ne:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
";
    let err = catalog
        .parse_layout_yaml(yaml)
        .and_then(|layout| catalog.compile_layout(layout))
        .unwrap_err();
    assert!(err.contains("4 slots"), "{err}");
}

#[test]
fn same_type_towers_preserve_red_reversal_and_ignore_json_key_ordering() {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    rules.modes.clear();
    let mut map = compact_map();
    // Rename keys so alphabetical key order conflicts with `structure_order` on red.
    map.structures = BTreeMap::from([
        (
            "zzz_s_left".to_owned(),
            MapStructureSpec {
                structure_type: "energy_tower".to_owned(),
                slot: "south".to_owned(),
                x: -100,
                y: -120,
            },
        ),
        (
            "aaa_s_right".to_owned(),
            MapStructureSpec {
                structure_type: "energy_tower".to_owned(),
                slot: "south".to_owned(),
                x: 100,
                y: -120,
            },
        ),
        (
            "zzz_n_world_left".to_owned(),
            MapStructureSpec {
                structure_type: "energy_tower".to_owned(),
                slot: "north".to_owned(),
                x: -100,
                y: 120,
            },
        ),
        (
            "aaa_n_world_right".to_owned(),
            MapStructureSpec {
                structure_type: "energy_tower".to_owned(),
                slot: "north".to_owned(),
                x: 100,
                y: 120,
            },
        ),
    ]);
    map.structure_order = vec![
        "zzz_s_left".to_owned(),
        "aaa_s_right".to_owned(),
        "zzz_n_world_left".to_owned(),
        "aaa_n_world_right".to_owned(),
    ];
    rules.maps = BTreeMap::from([("same_type".to_owned(), map)]);

    let catalog = Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap());
    let bound = catalog.resolve_1v1_map(None).unwrap();
    // Blue native == doc ([0, 1]); Red native is reversed relative to local doc ([1, 0]).
    assert_eq!(bound.native_tower_index(false, 0).unwrap(), 0);
    assert_eq!(bound.native_tower_index(false, 1).unwrap(), 1);
    assert_eq!(bound.native_tower_index(true, 0).unwrap(), 1);
    assert_eq!(bound.native_tower_index(true, 1).unwrap(), 0);
    assert_eq!(bound.native_tower_levels(true, &[1, 3]).unwrap(), [3, 1]);
    assert_eq!(bound.doc_tower_levels(true, &[3, 1]).unwrap(), [1, 3]);

    // Compiling a layout maps root structure_levels to exact structure instance IDs
    // and translates into per-side native tower order.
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
  zzz_s_left: 2
  aaa_n_world_right: 1
  zzz_n_world_left: 4
";
    let layout = catalog.parse_layout_yaml(yaml).unwrap();
    let plan = catalog.compile_layout(layout).unwrap();
    assert_eq!(plan.map, "same_type");
    assert_eq!(plan.structure_levels.get("zzz_s_left"), Some(&2));
    assert_eq!(plan.structure_levels.get("aaa_s_right"), None);
    // Red doc 0 is local left = world (+100, +120) = `aaa_n_world_right`.
    assert_eq!(plan.structure_levels.get("aaa_n_world_right"), Some(&1));
    // Red doc 1 is local right = world (-100, +120) = `zzz_n_world_left`.
    assert_eq!(plan.structure_levels.get("zzz_n_world_left"), Some(&4));
    assert_eq!(plan.blue.tower_strengthen_levels, vec![2, 0]);
    assert_eq!(plan.red.tower_strengthen_levels, vec![4, 1]);
}

fn lateral_asymmetric_map() -> MapSpec {
    let mut map = compact_map();
    map.regions.insert(
        "s_left".to_owned(),
        region(MapRegionType::Flank, -260, -210, 60, 200),
    );
    map.regions.insert(
        "s_right".to_owned(),
        region(MapRegionType::Flank, 200, -210, 60, 200),
    );
    map.slots.get_mut("south").unwrap().regions = vec![
        "south_main".to_owned(),
        "s_left".to_owned(),
        "s_right".to_owned(),
    ];
    map.structures
        .insert("north_left".to_owned(), tower("north", -60, 100));
    map.structures
        .insert("north_right".to_owned(), tower("north", 60, 100));
    map
}

#[test]
fn lateral_flanks_asymmetric_landing_and_three_tower_rejection_work_cleanly() {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    rules.modes.clear();
    let mut three_towers = compact_map();
    three_towers
        .structures
        .insert("south_mid".to_owned(), tower("south", 0, -150));
    three_towers.structure_order.push("south_mid".to_owned());

    rules.maps = BTreeMap::from([
        ("default_std".to_owned(), default_standard_1v1_map()),
        ("lateral_asym".to_owned(), lateral_asymmetric_map()),
        ("three_towers".to_owned(), three_towers),
    ]);
    let catalog = Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap());

    let lat_id = catalog.ids.maps["lateral_asym"];
    let lat_map = catalog.resolve_1v1_map(Some(lat_id)).unwrap();
    assert_eq!(
        lat_map.region_of(false, crate::Position { x: 0, y: -110 }),
        crate::Region::Main
    );
    assert_eq!(
        lat_map.region_of(false, crate::Position { x: -230, y: -110 }),
        crate::Region::LeftFlank
    );
    let lat_yaml = "kind: layout\nmap: lateral_asym\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -110}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -110}}]\n";
    let compiled = catalog
        .parse_layout_yaml(lat_yaml.as_bytes())
        .and_then(|l| catalog.compile_layout(l))
        .unwrap();
    assert!(!compiled.blue.units[0].travelling);

    let sniper_id = catalog.unit_id_from_type("sniper").unwrap();
    CompiledCatalog::scope(&catalog, || {
        let empty = crate::r#match::SideState::default();
        let red_geom = crate::BoardGeometry::for_map(&lat_map, true, &empty);
        assert!(!red_geom.unit_position_legal(
            1,
            sniper_id,
            crate::Position { x: -60, y: -100 },
            false,
            None,
        ));
        assert!(red_geom.unit_position_legal(
            1,
            sniper_id,
            crate::Position { x: -100, y: -120 },
            false,
            None,
        ));
    });

    let err = catalog
        .resolve_1v1_map(Some(catalog.ids.maps["three_towers"]))
        .unwrap_err();
    assert!(err.contains("2 towers per side"), "{err}");
}
