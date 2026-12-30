//! Zero-pack unit tests for Phase 03 maps, slots, coordinate transforms, and
//! single-layer template expansion (`maps` and `structures`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::pack::ModPack;
use crate::pack_rules::{
    MapCrystalSpec, MapRegionSpec, MapRegionType, MapSlotSpec, MapSpec, PackRules, ResolvedIds,
    SlotFacing,
};
use crate::testing::{TestPackBuilder, default_standard_1v1_map};

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (rel, body) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, body).unwrap();
    }
}

fn minimal_dir_with_templates(root: &Path) -> PathBuf {
    let dir = root.join("base");
    TestPackBuilder::minimal().write_to_dir(&dir).unwrap();
    // Move arena_default's spatial layout into a map template and extract a
    // tower structure template so both template categories are exercised.
    let map = default_standard_1v1_map();
    let tpl_json = serde_json::to_string_pretty(&map).unwrap();
    write_files(
        &dir,
        &[
            ("rules/maps/templates/standard_1v1.json", &tpl_json),
            (
                "rules/maps/arena_default.json",
                r#"{"template":"standard_1v1","crystals":[{"x":10,"y":-20,"radius":5,"collider_priority":2,"life":50,"strength":1}]}"#,
            ),
            (
                "rules/maps/arena_shifted.json",
                r#"{"template":"standard_1v1","structures":{"south_energy":{"x":-150}},"crystals":[]}"#,
            ),
            (
                "rules/entities/structures/templates/standard_tower.json",
                r#"{"kind":"tower","footprint":{"width":20,"depth":20},"max_life":3000,"exp":100,"radius":10,"collision_enabled":true,"levels":[{"life_add":0,"loss_buff":"tower_loss_lv0","loss_duration":9}],"destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,"move_speed_rate":-0.8,"damage_rate":-0.9,"amplify_damage_rate":0.5}}"#,
            ),
            (
                "rules/entities/structures/energy_tower.json",
                r#"{"template":"standard_tower","max_life":3400}"#,
            ),
            (
                "rules/entities/structures/research_center.json",
                r#"{"template":"standard_tower"}"#,
            ),
        ],
    );
    dir
}

#[test]
fn slot_facing_coordinate_transforms_roundtrip_with_exact_integers() {
    let points = [
        (0, 0),
        (-140, -170),
        (140, -170),
        (-300, 310),
        (360, -10),
        (-1, 7),
    ];
    for facing in [
        SlotFacing::North,
        SlotFacing::South,
        SlotFacing::East,
        SlotFacing::West,
    ] {
        for (x, y) in points {
            let (wx, wy) = facing.local_to_world(x, y);
            assert_eq!(facing.world_to_local(wx, wy), (x, y), "{facing:?}");
            let (lx, ly) = facing.world_to_local(x, y);
            assert_eq!(facing.local_to_world(lx, ly), (x, y), "{facing:?}");
        }
    }
    assert_eq!(SlotFacing::North.local_to_world(-140, -170), (-140, -170));
    assert_eq!(SlotFacing::South.local_to_world(-140, -170), (140, 170));
    assert_eq!(SlotFacing::East.local_to_world(0, 100), (100, 0));
    assert_eq!(SlotFacing::East.local_to_world(10, 0), (0, -10));
    assert_eq!(SlotFacing::West.local_to_world(0, 100), (-100, 0));
    assert_eq!(SlotFacing::West.local_to_world(10, 0), (0, 10));
}

fn four_slot_shared_region_map() -> MapSpec {
    let rect = |kind, x, y, width, height| MapRegionSpec {
        kind,
        x,
        y,
        width,
        height,
    };
    MapSpec {
        regions: BTreeMap::from([
            (
                "center_flank".to_owned(),
                rect(MapRegionType::Flank, -60, -60, 120, 120),
            ),
            (
                "south_main".to_owned(),
                rect(MapRegionType::Main, -200, -300, 400, 200),
            ),
            (
                "north_main".to_owned(),
                rect(MapRegionType::Main, -200, 100, 400, 200),
            ),
            (
                "east_main".to_owned(),
                rect(MapRegionType::Main, 100, -200, 200, 400),
            ),
            (
                "west_main".to_owned(),
                rect(MapRegionType::Main, -300, -200, 200, 400),
            ),
        ]),
        slots: BTreeMap::from([
            (
                "south".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::North,
                    regions: vec!["south_main".to_owned(), "center_flank".to_owned()],
                },
            ),
            (
                "north".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::South,
                    regions: vec!["north_main".to_owned(), "center_flank".to_owned()],
                },
            ),
            (
                "east".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::West,
                    regions: vec!["east_main".to_owned(), "center_flank".to_owned()],
                },
            ),
            (
                "west".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::East,
                    regions: vec!["west_main".to_owned(), "center_flank".to_owned()],
                },
            ),
        ]),
        structures: BTreeMap::new(),
        structure_order: Vec::new(),
        crystals: Vec::new(),
    }
}

#[test]
fn map_validation_accepts_four_slots_sharing_regions() {
    let mut rules = TestPackBuilder::minimal().build().rules.as_ref().clone();
    rules
        .maps
        .insert("quad_shared".to_owned(), four_slot_shared_region_map());
    rules.validate().unwrap();
    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    assert!(ids.maps.contains_key("quad_shared"));
    assert!(ids.maps.contains_key("arena_default"));
}

#[test]
fn map_validation_rejects_bad_regions_and_slots() {
    let rules = TestPackBuilder::minimal().build().rules.as_ref().clone();
    let check_err = |mutate: fn(&mut PackRules), expected: &str| {
        let mut bad = rules.clone();
        mutate(&mut bad);
        let err = bad.validate().unwrap_err();
        assert!(err.contains(expected), "expected {expected:?}, got {err}");
    };

    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .regions
                .get_mut("south_main")
                .unwrap()
                .width = 0;
        },
        "width (0)",
    );
    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .regions
                .get_mut("south_main")
                .unwrap()
                .height = -10;
        },
        "height (-10)",
    );
    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .slots
                .get_mut("south")
                .unwrap()
                .regions
                .push("ghost".into());
        },
        "unknown region \"ghost\"",
    );
    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .slots
                .get_mut("south")
                .unwrap()
                .regions
                .push("south_main".into());
        },
        "duplicates region \"south_main\"",
    );
    check_err(
        |r| {
            r.modes
                .get_mut("standard_1v1")
                .unwrap()
                .opening
                .scenario_defaults
                .slots = Some(["south".into(), "missing".into()]);
        },
        "unknown slot \"missing\"",
    );
}

#[test]
fn map_validation_rejects_bad_structures_order_and_crystals() {
    let rules = TestPackBuilder::minimal().build().rules.as_ref().clone();
    let check_err = |mutate: fn(&mut PackRules), expected: &str| {
        let mut bad = rules.clone();
        mutate(&mut bad);
        let err = bad.validate().unwrap_err();
        assert!(err.contains(expected), "expected {expected:?}, got {err}");
    };

    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .structures
                .get_mut("south_energy")
                .unwrap()
                .slot = "missing".into();
        },
        "unknown slot \"missing\"",
    );
    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .structures
                .get_mut("south_energy")
                .unwrap()
                .structure_type = "defensive_wall".into();
        },
        "non-tower structure",
    );
    check_err(
        |r| {
            let m = r.maps.get_mut("arena_default").unwrap();
            let pos = m.structures["south_energy"].clone();
            m.structures.get_mut("south_research").unwrap().x = pos.x;
            m.structures.get_mut("south_research").unwrap().y = pos.y;
        },
        "multiple structures at",
    );
    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .structure_order
                .pop();
        },
        "exact permutation",
    );
    check_err(
        |r| {
            r.maps
                .get_mut("arena_default")
                .unwrap()
                .crystals
                .push(MapCrystalSpec {
                    x: 0,
                    y: 0,
                    radius: 5,
                    collider_priority: 0,
                    life: 1,
                    strength: 1,
                });
        },
        "collider_priority",
    );
}

#[test]
fn templates_expand_after_overlay_merge_exclude_ids_and_roundtrip_export() {
    let tmp = tempfile::tempdir().unwrap();
    let base_dir = minimal_dir_with_templates(tmp.path());
    let base = ModPack::load(&base_dir).unwrap();

    // Templates are stripped before deserialization and never receive entity IDs.
    assert!(!base.rules.maps.contains_key("standard_1v1"));
    assert!(!base.rules.structures.contains_key("standard_tower"));
    assert_eq!(
        base.rules.maps["arena_shifted"].structures["south_energy"].x,
        -150
    );
    assert_eq!(
        base.rules.maps["arena_shifted"].structures["south_energy"].y,
        -170
    );
    assert_eq!(base.rules.maps["arena_default"].crystals.len(), 1);
    let ids = ResolvedIds::resolve(&base.rules, None).unwrap();
    assert!(!ids.maps.contains_key("standard_1v1"));
    assert!(!ids.towers.contains_key("standard_tower"));

    // Exported merged JSON contains no `templates`/`template` keys and reloads identically.
    let exported = serde_json::to_string(base.rules.as_ref()).unwrap();
    assert!(!exported.contains("\"templates\""));
    assert!(!exported.contains("\"template\""));
    let reloaded = ModPack::from_json(None, &exported, None).unwrap();
    assert_eq!(reloaded.rules, base.rules);
    assert_eq!(reloaded.fingerprint, base.fingerprint);

    // An overlay patching the template propagates to all inheriting maps & updates fingerprint,
    // while array overrides replace wholesale.
    let ov_dir = tmp.path().join("ov_tpl");
    write_files(
        &ov_dir,
        &[
            (
                "pack.json",
                r#"{"schema_version":2,"kind":"overlay","id":"ov-tpl","version":"1.0.0","extends":"test_minimal"}"#,
            ),
            (
                "rules/maps/templates/standard_1v1.json",
                r#"{"structures":{"north_energy":{"y":180}},"crystals":[{"x":1,"y":2,"radius":3,"collider_priority":1,"life":1,"strength":1}]}"#,
            ),
            (
                "rules/entities/structures/templates/standard_tower.json",
                r#"{"exp":250}"#,
            ),
        ],
    );
    let overlaid = ModPack::load_with_overlays(&base_dir, &[&ov_dir]).unwrap();
    assert_ne!(overlaid.fingerprint, base.fingerprint);
    assert_eq!(
        overlaid.rules.maps["arena_default"].structures["north_energy"].y,
        180
    );
    assert_eq!(
        overlaid.rules.maps["arena_shifted"].structures["north_energy"].y,
        180
    );
    // `arena_default` overrides `crystals` wholesale (replaces template crystal array).
    assert_eq!(overlaid.rules.maps["arena_default"].crystals[0].x, 10);
    // `arena_shifted` explicitly set `"crystals": []`, replacing template array wholesale.
    assert_eq!(overlaid.rules.maps["arena_shifted"].crystals.len(), 0);
    let crate::pack_rules::StructureSpec::Tower { exp, max_life, .. } =
        overlaid.rules.structures["energy_tower"]
    else {
        panic!("expected tower");
    };
    assert_eq!(exp, 250);
    assert_eq!(max_life, 3400);
}

#[test]
fn templates_reject_missing_cross_category_cyclic_and_nested_inheritance() {
    let base_val = serde_json::to_value(TestPackBuilder::minimal().build().rules.as_ref()).unwrap();
    let run = |mutate: fn(&mut serde_json::Value), expected: &str| {
        let mut val = base_val.clone();
        mutate(&mut val);
        let text = serde_json::to_string(&val).unwrap();
        let err = PackRules::from_json(&text).unwrap_err();
        assert!(err.contains(expected), "expected {expected:?}, got {err}");
    };

    // Missing template
    run(
        |v| {
            v["maps"]["arena_default"] = serde_json::json!({"template": "does_not_exist"});
        },
        "unknown maps template",
    );

    // Cross-category template ref by slug
    run(
        |v| {
            v["templates"] = serde_json::json!({
                "structures": {"shared_tower": {"kind": "tower", "footprint": {"width": 20, "depth": 20}, "max_life": 3000, "exp": 100, "radius": 10, "collision_enabled": true}}
            });
            v["maps"]["arena_default"] = serde_json::json!({"template": "shared_tower"});
        },
        "cross-category template reference",
    );

    // Cross-category template ref by path
    run(
        |v| {
            v["maps"]["arena_default"] = serde_json::json!({"template": "structures/shared_tower"});
        },
        "cross-category or path template reference",
    );

    // Cyclic self-reference in template
    run(
        |v| {
            v["templates"] = serde_json::json!({
                "maps": {"loop_tpl": {"template": "loop_tpl"}}
            });
        },
        "cyclic template reference",
    );

    // Nested template-to-template inheritance
    run(
        |v| {
            v["templates"] = serde_json::json!({
                "maps": {
                    "root_tpl": {},
                    "child_tpl": {"template": "root_tpl"}
                }
            });
        },
        "nested template inheritance",
    );

    // Unsupported template category
    run(
        |v| {
            v["templates"] = serde_json::json!({"units": {"u_tpl": {}}});
        },
        "unsupported template category",
    );
}

#[cfg(feature = "archive")]
#[test]
fn template_packs_roundtrip_identically_through_mpack_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = minimal_dir_with_templates(tmp.path());
    let from_dir = ModPack::load(&dir).unwrap();
    let mpack = tmp.path().join("templated.mpack");
    crate::pack_archive::bundle_pack_dir(&dir, &mpack, true).unwrap();
    let from_mpack = ModPack::load(&mpack).unwrap();
    assert_eq!(from_dir.rules, from_mpack.rules);
    assert_eq!(from_dir.fingerprint, from_mpack.fingerprint);
}
