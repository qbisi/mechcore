//! Zero-pack unit tests for Phase 05 named side modifiers, physical-map
//! `Layout`/`Fight` schema (`map`, `sides`, `modifiers`, `tactics`,
//! `structure_levels`), Mode-vs-Layout validation boundary, and fail-closed
//! external layout-replay loss reporting.

use std::sync::Arc;

use mechcore_modpack::pack_rules::{
    Effect, FacilityUpgradeSpec, GrantPayload, GrantSpec, GrantTiming, ScalarOrByLevel,
    SpecialistEconomySpec, SpecialistSpec, StatModifiersEffect, StructureSpec, UnitDomain,
    UnitFilter,
};

use crate::r#match::{SideState, StateUnit};
use crate::{CompiledCatalog, Position, Team, UnitSource};

fn chain_upgrade(supply: i32, successor: Option<&str>, rate: f64) -> FacilityUpgradeSpec {
    FacilityUpgradeSpec {
        supply,
        successor: successor.map(str::to_owned),
        grants: Vec::new(),
        effects: vec![Effect::StatModifiers(StatModifiersEffect {
            damage_rate: Some(ScalarOrByLevel::Scalar(rate)),
            ..StatModifiersEffect::default()
        })],
    }
}

fn layout_v2_catalog(with_modes: bool) -> Arc<CompiledCatalog> {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    if let StructureSpec::Tower { upgrades, .. } =
        rules.structures.get_mut("research_center").unwrap()
    {
        upgrades.insert(
            "atk_tier_i".to_owned(),
            chain_upgrade(100, Some("atk_tier_ii"), 0.1),
        );
        upgrades.insert("atk_tier_ii".to_owned(), chain_upgrade(200, None, 0.25));
        upgrades.insert(
            "tactic_grant_bp".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: None,
                grants: vec![GrantSpec {
                    timing: GrantTiming::OnAcquire,
                    payload: GrantPayload::Tactic {
                        tactic: "orbital_strike".to_owned(),
                    },
                }],
                effects: Vec::new(),
            },
        );
    }
    rules.specialists.insert(
        "slot_expander".to_owned(),
        SpecialistSpec {
            opening_core_hp: Some(0),
            card: None,
            economy: Some(SpecialistEconomySpec {
                equipment_slots: 1,
                ..SpecialistEconomySpec::default()
            }),
            grants: Vec::new(),
            filter: None,
            effects: Vec::new(),
            deferred: false,
        },
    );
    rules.specialists.insert(
        "deliver_sniper".to_owned(),
        SpecialistSpec {
            opening_core_hp: Some(0),
            card: None,
            economy: None,
            grants: vec![GrantSpec {
                timing: GrantTiming::Round(2),
                payload: GrantPayload::Unit {
                    unit: "sniper".to_owned(),
                    level: 2,
                },
            }],
            filter: None,
            effects: Vec::new(),
            deferred: false,
        },
    );
    rules.units.get_mut("trooper").unwrap().wears_equipment = false;
    rules.equipments.get_mut("range_optic").unwrap().filter = Some(UnitFilter {
        domain: Some(UnitDomain::Ground),
        ..UnitFilter::default()
    });
    if with_modes {
        let mode = rules.modes.values_mut().next().unwrap();
        let first_scenario = mode.opening.scenarios.values().next().unwrap().clone();
        mode.opening
            .scenarios
            .insert("variant_b".to_owned(), first_scenario);
    } else {
        rules.modes.clear();
    }
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    pack.rules = Arc::new(rules);
    Arc::new(CompiledCatalog::from_pack(&pack).unwrap())
}

#[test]
fn modeless_layout_and_fight_compile_on_physical_map_and_canonical_json_fills_map() {
    let catalog = layout_v2_catalog(false);
    let default_map = catalog.default_physical_map().to_owned();
    let yaml = "\
kind: layout
round: 1
seed: 99
sides:
  south:
    team: blue
    modifiers: [high_mobility, tactical_officer, tactical_officer, atk_tier_ii]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -120}}
structure_levels:
  south_energy: 2
  north_research: 1
";
    let layout = catalog.parse_layout_yaml(yaml.as_bytes()).unwrap();
    assert_eq!(layout.map, None);
    let plan = catalog.compile_layout(layout.clone()).unwrap();
    assert_eq!(plan.map, default_map);
    assert_eq!(plan.slots, ["south".to_owned(), "north".to_owned()]);
    assert_eq!(plan.structure_levels.get("south_energy"), Some(&2));
    assert_eq!(plan.structure_levels.get("north_research"), Some(&1));

    let tactical_id = catalog.ids.specialists["tactical_officer"];
    let atk_ii_officer = catalog.ids.facility_upgrade_officers["atk_tier_ii"];
    let mobility_id = catalog.ids.facility_actions["high_mobility"];
    let mut expected_officers = vec![tactical_id, tactical_id, atk_ii_officer];
    expected_officers.sort_unstable();
    assert_eq!(plan.blue.techs.officers, expected_officers);
    assert_eq!(plan.blue.energy_tower_skills, vec![mobility_id]);

    // `canonical_json` writes explicit resolved `map` + `game_build` for self-contained MCFR.
    let json = CompiledCatalog::scope(&catalog, || crate::layout::canonical_json(&layout)).unwrap();
    let parsed_self = crate::layout::parse_json_self_contained(json.as_bytes()).unwrap();
    assert_eq!(parsed_self.map.as_deref(), Some(default_map.as_str()));
    assert_eq!(parsed_self.game_build, catalog.build);

    // Fight document also compiles cleanly without any mode configured.
    let fight_yaml = format!(
        "\
kind: fight
source: simulator
map: {default_map}
seed: 99
round: 1
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    units:
    - {{name: sniper, index: 0, position: {{x: 0, y: -120}}}}
  north:
    team: red
    units:
    - {{name: trooper, index: 0, position: {{x: 5, y: -120}}}}
outcome:
  blue: {{core_damage: 0}}
  red: {{core_damage: 100}}
"
    );
    let fight =
        CompiledCatalog::scope(&catalog, || crate::fight::parse_yaml(fight_yaml.as_bytes()))
            .unwrap();
    assert_eq!(fight.map.as_deref(), Some(default_map.as_str()));
}

#[test]
fn rejects_invalid_slots_teams_map_and_structure_levels() {
    let catalog = layout_v2_catalog(false);
    let compile_yaml = |yaml: &str| {
        catalog
            .parse_layout_yaml(yaml.as_bytes())
            .and_then(|layout| catalog.compile_layout(layout))
            .unwrap_err()
    };

    // Unknown slot name on physical map.
    let err = compile_yaml(
        "kind: layout\nround: 1\nsides:\n  west:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n",
    );
    assert!(err.contains("west"), "{err}");

    // Duplicate team (`blue` + `blue`).
    let err = compile_yaml(
        "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n",
    );
    assert!(err.contains("multiple sides"), "{err}");

    // Single side only.
    let err = compile_yaml(
        "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n",
    );
    assert!(err.contains('2') || err.contains("one red"), "{err}");

    // Empty and unknown physical map slug.
    assert!(
        compile_yaml(
            "kind: layout\nmap: \"\"\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n",
        )
        .contains("must not be empty")
    );
    assert!(
        compile_yaml(
            "kind: layout\nmap: missing_map\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n",
        )
        .contains("missing_map")
    );

    // Unknown and negative structure_levels.
    assert!(
        compile_yaml(
            "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\nstructure_levels:\n  bogus_tower: 1\n",
        )
        .contains("bogus_tower")
    );
    assert!(
        compile_yaml(
            "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\nstructure_levels:\n  south_energy: -1\n",
        )
        .contains("south_energy")
    );
}

#[test]
fn modifier_validation_rejects_economy_only_duplicates_and_superseded_chains() {
    let catalog = layout_v2_catalog(false);
    let with_mods = |mods: &str| {
        let yaml = format!(
            "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    modifiers: [{mods}]\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -120}}}}]\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -120}}}}]\n"
        );
        catalog
            .parse_layout_yaml(yaml.as_bytes())
            .and_then(|l| catalog.compile_layout(l))
    };

    assert!(
        with_mods("supply_officer")
            .unwrap_err()
            .contains("economy-only")
    );
    assert!(
        with_mods("mass_recruit")
            .unwrap_err()
            .contains("economy-only")
    );
    assert!(
        with_mods("tactic_grant_bp")
            .unwrap_err()
            .contains("economy-only")
    );
    assert!(with_mods("ghost_mod").unwrap_err().contains("is unknown"));
    assert!(
        with_mods("enhanced_range, enhanced_range")
            .unwrap_err()
            .contains("duplicate facility action")
    );
    assert!(
        with_mods("atk_tier_i, atk_tier_i")
            .unwrap_err()
            .contains("duplicate facility upgrade")
    );
    assert!(
        with_mods("atk_tier_i, atk_tier_ii")
            .unwrap_err()
            .contains("superseded")
    );
    // Repeated combat specialists stack cleanly.
    let stacked = with_mods("tactical_officer, tactical_officer").unwrap();
    let id = catalog.ids.specialists["tactical_officer"];
    assert_eq!(stacked.blue.techs.officers, vec![id, id]);
}

#[test]
fn mode_vs_layout_boundary_splits_flank_and_equipment_rules_cleanly() {
    let catalog = layout_v2_catalog(true);
    let map = catalog.resolve_1v1_physical_map(None, None).unwrap();

    // Standalone Layout: accepts round-1 flank (travelling true & false) and multi-equipment,
    // while still enforcing entity `wears_equipment` and `equipment.filter`.
    for travelling in [false, true] {
        let yaml = format!(
            "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units:\n    - {{name: sniper, index: 0, position: {{x: -330, y: 100}}, travelling: {travelling}, equipments: [range_optic, vital_core]}}\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -120}}}}]\n"
        );
        let plan = catalog
            .parse_layout_yaml(yaml.as_bytes())
            .and_then(|l| catalog.compile_layout(l))
            .unwrap();
        assert_eq!(plan.blue.units[0].travelling, travelling);
        assert_eq!(plan.blue.units[0].equipment.len(), 2);
    }

    // Entity `wears_equipment: false` still rejected on standalone Layout.
    let unwearable = "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: trooper, index: 0, position: {x: 5, y: -120}, equipments: [vital_core]}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n";
    assert!(
        catalog
            .parse_layout_yaml(unwearable.as_bytes())
            .and_then(|l| catalog.compile_layout(l))
            .is_err()
    );

    // Equipment filter (`domain: ground` on `range_optic`) still rejected for air unit `drone`.
    let bad_filter = "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: drone, index: 0, position: {x: 5, y: -120}, equipments: [range_optic]}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n";
    assert!(
        catalog
            .parse_layout_yaml(bad_filter.as_bytes())
            .and_then(|l| catalog.compile_layout(l))
            .is_err()
    );

    // Mode (`SideState`): still enforces equipment slot quota & round-1/2 flank rules,
    // and projection strips pure-economic officers while keeping combat modifiers.
    CompiledCatalog::scope(&catalog, || {
        let range_id = catalog.names.equipment.id("range_optic").unwrap();
        let vital_id = catalog.names.equipment.id("vital_core").unwrap();
        let expander_id = catalog.ids.specialists["slot_expander"];
        let supply_id = catalog.ids.specialists["supply_officer"];
        let tactical_id = catalog.ids.specialists["tactical_officer"];
        let mut state = SideState {
            officers: vec![supply_id, tactical_id],
            units: vec![StateUnit {
                type_name: "sniper".into(),
                index: 0,
                value: None,
                level: None,
                exp: None,
                position: Some(Position { x: -330, y: 100 }),
                rotated: None,
                record_position: None,
                record_rotated: None,
                equipments: vec![range_id, vital_id],
                travelling: Some(true),
                source: UnitSource::Joined,
                recovered: false,
            }],
            ..Default::default()
        };
        assert!(state.check_board(false).unwrap_err().contains("exceeding"));
        state.officers.push(expander_id);
        assert!(state.check_board(false).is_ok());
        assert!(state.check_flank_round(1, &map, false).is_err());
        assert!(state.check_flank_round(2, &map, false).is_ok());

        let projected = crate::project::project_side(&state, Team::Blue, "blue").unwrap();
        assert_eq!(projected.modifiers, vec!["tactical_officer".to_owned()]);
    });
}

#[cfg(feature = "convert")]
#[test]
fn native_replay_reports_explicit_loss_without_context_and_roundtrips_with_context() {
    let catalog = layout_v2_catalog(true);
    let default_map = catalog.default_physical_map().to_owned();
    let scenario_ids = catalog.scenario_ids_for_physical_map(&default_map);
    assert_eq!(
        scenario_ids.len(),
        2,
        "test catalog must have 2 scenarios on {default_map}"
    );

    let yaml = format!(
        "\
kind: layout
map: {default_map}
seed: 77
round: 2
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    units:
    - {{name: sniper, index: 0, position: {{x: 0, y: -120}}, source: legacy, equipments: [range_optic, vital_core]}}
    - {{name: sniper, index: 1, level: 2, position: {{x: 40, y: -120}}, source: delivered}}
  north:
    team: red
    units:
    - {{name: sniper, index: 0, position: {{x: 0, y: -120}}, source: legacy}}
"
    );
    let layout = catalog.parse_layout_yaml(yaml.as_bytes()).unwrap();
    let plan = catalog.compile_layout(layout.clone()).unwrap();

    CompiledCatalog::scope(&catalog, || {
        // 1. Ambiguous physical map refuses without explicit `map_id`.
        let err_map = crate::layout_replay::layout_replay(&plan, &catalog.build).unwrap_err();
        assert!(
            err_map.contains("multiple native scenario MapIDs"),
            "{err_map}"
        );

        // 2. With `map_id` but without pure-economic officers, both slot overflow and
        // delivered unit provenance fail closed with explicit loss messages.
        let map_only = crate::layout_replay::LayoutReplayContext {
            map_id: Some(scenario_ids[1]),
            ..Default::default()
        };
        let err_loss =
            crate::layout_replay::layout_replay_with_context(&plan, &catalog.build, &map_only)
                .unwrap_err();
        assert!(err_loss.contains("above native slot limit"), "{err_loss}");
        assert!(
            err_loss.contains("pure-economic delivering specialists"),
            "{err_loss}"
        );

        // 3. With full non-combat context (`map_id` + `extra_officers`), roundtrip is lossless.
        let mut extra = vec![
            catalog.ids.specialists["slot_expander"],
            catalog.ids.specialists["deliver_sniper"],
        ];
        extra.sort_unstable();
        let full_ctx = crate::layout_replay::LayoutReplayContext {
            map_id: Some(scenario_ids[1]),
            blue: crate::layout_replay::LayoutReplaySideContext {
                extra_officers: extra.clone(),
                recovered: Vec::new(),
            },
            red: crate::layout_replay::LayoutReplaySideContext::default(),
        };
        let replay_bytes =
            crate::layout_replay::layout_replay_with_context(&plan, &catalog.build, &full_ctx)
                .unwrap();
        let (restored, restored_ctx) =
            crate::layout_replay::read_with_context(&replay_bytes, 2).unwrap();
        assert_eq!(restored.normalized(), layout.normalized());
        assert_eq!(restored_ctx.map_id, Some(scenario_ids[1]));
        assert_eq!(restored_ctx.blue.extra_officers, extra);
    });
}
