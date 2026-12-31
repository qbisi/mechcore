//! Zero-pack unit tests for Phase 04 tower structures, templates, strengthen
//! curves, destruction buffs, and tower-hosted facility actions & upgrades.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::pack::ModPack;
use crate::pack_rules::{
    Effect, FacilityActionEconomySpec, FacilityActionSpec, FacilityUpgradeSpec, GrantPayload,
    GrantSpec, GrantTiming, PackRules, ScalarOrByLevel, StatModifiersEffect, StructureSpec,
    TowerLevelSpec,
};
use crate::testing::{TestPackBuilder, sandbox_builder};

fn write_file(dir: &Path, rel: &str, body: &str) {
    let full = dir.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, body).unwrap();
}

#[test]
fn tower_templates_expand_with_independent_overrides_and_reject_retired_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("base");
    sandbox_builder().write_to_dir(&dir).unwrap();

    // Move tower base fields into `standard_tower.yaml` and independently
    // override energy_tower & research_center.
    write_file(
        &dir,
        "rules/entities/structures/templates/standard_tower.yaml",
        r#"{
          "kind":"tower","footprint":{"width":20,"depth":20},"max_life":3400,"exp":100,
          "radius":10,"collision_enabled":true,
          "levels":[
            {"life_add":0,"loss_buff":"tower_loss_lv0","loss_duration":9},
            {"life_add":20000,"supply":100,"loss_buff":"tower_loss_lv1","loss_duration":7}
          ],
          "destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,"move_speed_rate":-0.8,"damage_rate":-0.9,"amplify_damage_rate":0.5}
        }"#,
    );
    write_file(
        &dir,
        "rules/entities/structures/energy_tower.yaml",
        r#"{
          "template":"standard_tower",
          "actions":{
            "mass_recruitment":{"supply":50,"economy":{"shop_buy_count":2}},
            "enhanced_range":{"supply":100,"effects":[{"type":"stat_modifiers","attack_range_add":15}]}
          }
        }"#,
    );
    write_file(
        &dir,
        "rules/entities/structures/research_center.yaml",
        r#"{
          "template":"standard_tower",
          "max_life":4200,
          "upgrades":{
            "atk_i":{"supply":100,"successor":"atk_ii","effects":[{"type":"stat_modifiers","damage_rate":0.12}]},
            "atk_ii":{"supply":300,"effects":[{"type":"stat_modifiers","damage_rate":0.36}]},
            "drop_strike":{"supply":150,"grants":[{"on":"acquire","tactic":"orbital_strike"}]}
          }
        }"#,
    );

    let pack = ModPack::load(&dir).unwrap();
    let StructureSpec::Tower {
        max_life: e_life,
        actions,
        ..
    } = &pack.rules.structures["energy_tower"]
    else {
        panic!("expected tower");
    };
    assert_eq!(*e_life, 3400);
    assert!(!actions["mass_recruitment"].is_fight_visible());
    assert_eq!(actions["mass_recruitment"].shop_buy_count(), 2);
    assert!(actions["enhanced_range"].is_fight_visible());

    let StructureSpec::Tower {
        max_life: r_life,
        upgrades,
        ..
    } = &pack.rules.structures["research_center"]
    else {
        panic!("expected tower");
    };
    assert_eq!(*r_life, 4200);
    assert!(upgrades["atk_i"].grants_chain_officer());
    assert!(!upgrades["drop_strike"].grants_chain_officer());
    assert_eq!(
        upgrades["drop_strike"]
            .granted_tactics()
            .collect::<Vec<_>>(),
        vec!["orbital_strike"]
    );

    // Retired `rules/tactics/facilities.json` fails closed.
    write_file(
        &dir,
        "rules/tactics/facilities.json",
        r#"{"actions":{},"upgrades":{}}"#,
    );
    let err = ModPack::load(&dir).unwrap_err();
    assert!(err.contains("obsolete tactics/facilities.json"), "{err}");
}

fn tower_mut(
    rules: &mut PackRules,
) -> (
    &mut Vec<TowerLevelSpec>,
    &mut BTreeMap<String, FacilityActionSpec>,
) {
    match rules.structures.get_mut("energy_tower").unwrap() {
        StructureSpec::Tower {
            levels, actions, ..
        } => (levels, actions),
        StructureSpec::Fortification { .. } => panic!("expected tower"),
    }
}

#[test]
fn tower_schema_rejects_retired_fields_bad_levels_and_bad_economy() {
    // World rejects retired tower_levels / tower_destroyed_buff.
    let mut world_val = serde_json::to_value(sandbox_builder().rules).unwrap();
    world_val["world"]["tower_levels"] = serde_json::json!([]);
    assert!(PackRules::from_json(&world_val.to_string()).is_err());

    // FacilityActionSpec rejects retired fight_visible / mass_recruit.
    for bad_action in [
        r#"{"supply":100,"fight_visible":true}"#,
        r#"{"supply":50,"mass_recruit":true}"#,
        r#"{"supply":100,"shop_unit_level":1}"#,
    ] {
        assert!(serde_json::from_str::<FacilityActionSpec>(bad_action).is_err());
    }
    // FacilityUpgradeSpec rejects retired grants_tactic.
    assert!(
        serde_json::from_str::<FacilityUpgradeSpec>(
            r#"{"supply":100,"grants_tactic":"orbital_strike"}"#
        )
        .is_err()
    );

    // Empty levels, priced level 0, unpriced level 1, negative life_add/duration.
    let base_rules = sandbox_builder().rules;

    let mut r = base_rules.clone();
    tower_mut(&mut r).0.clear();
    assert!(r.validate().unwrap_err().contains("at least one level"));

    let mut r = base_rules.clone();
    tower_mut(&mut r).0[0].supply = Some(50);
    assert!(r.validate().unwrap_err().contains("levels[0]"));

    let mut r = base_rules.clone();
    tower_mut(&mut r).0[1].supply = None;
    assert!(r.validate().unwrap_err().contains("levels[1]"));

    let mut r = base_rules.clone();
    tower_mut(&mut r).0[1].life_add = -10;
    assert!(r.validate().unwrap_err().contains("life_add"));

    // Tick-exact fractional loss_duration (1.5 s = 30 ticks) is accepted; sub-tick 1.03 s is rejected.
    let mut r = base_rules.clone();
    tower_mut(&mut r).0[1].loss_duration = 1.5;
    r.validate().unwrap();
    let mut r = base_rules.clone();
    tower_mut(&mut r).0[1].loss_duration = 1.03;
    assert!(r.validate().unwrap_err().contains("0.05 s"));

    let mut r = base_rules.clone();
    tower_mut(&mut r).1.insert(
        "empty_econ".to_owned(),
        FacilityActionSpec {
            supply: 50,
            economy: Some(FacilityActionEconomySpec::default()),
            filter: None,
            effects: Vec::new(),
        },
    );
    assert!(r.validate().unwrap_err().contains("non-zero"));

    let mut r = base_rules;
    tower_mut(&mut r).1.insert(
        "neg_buys".to_owned(),
        FacilityActionSpec {
            supply: 50,
            economy: Some(FacilityActionEconomySpec {
                shop_buy_count: -1,
                ..FacilityActionEconomySpec::default()
            }),
            filter: None,
            effects: Vec::new(),
        },
    );
    assert!(r.validate().unwrap_err().contains("must be >= 0"));
}

#[test]
fn tower_validation_rejects_duplicate_slugs_and_bad_successor_chains() {
    let base_rules = sandbox_builder().rules;

    // Duplicate action slug across two towers fails closed.
    let mut r = base_rules.clone();
    if let StructureSpec::Tower { actions, .. } = r.structures.get_mut("research_center").unwrap() {
        actions.insert(
            "high_mobility".to_owned(),
            FacilityActionSpec {
                supply: 50,
                economy: None,
                filter: None,
                effects: Vec::new(),
            },
        );
    }
    assert!(
        r.validate()
            .unwrap_err()
            .contains("duplicate facility action slug")
    );

    // Duplicate upgrade slug across two towers fails closed.
    let mut r = base_rules.clone();
    if let StructureSpec::Tower { upgrades, .. } = r.structures.get_mut("energy_tower").unwrap() {
        upgrades.insert(
            "attack_boost".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: None,
                grants: Vec::new(),
                effects: Vec::new(),
            },
        );
    }
    assert!(
        r.validate()
            .unwrap_err()
            .contains("duplicate facility upgrade slug")
    );

    // Cyclic successor chain (`a -> b -> a`) fails closed.
    let mut r = base_rules.clone();
    if let StructureSpec::Tower { upgrades, .. } = r.structures.get_mut("research_center").unwrap()
    {
        upgrades.insert(
            "cyc_a".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: Some("cyc_b".to_owned()),
                grants: Vec::new(),
                effects: Vec::new(),
            },
        );
        upgrades.insert(
            "cyc_b".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: Some("cyc_a".to_owned()),
                grants: Vec::new(),
                effects: Vec::new(),
            },
        );
    }
    assert!(r.validate().unwrap_err().contains("cycle"));

    // Multi-predecessor successor (`p1 -> shared`, `p2 -> shared`) fails closed.
    let mut r = base_rules;
    if let StructureSpec::Tower { upgrades, .. } = r.structures.get_mut("research_center").unwrap()
    {
        for slug in ["p1", "p2"] {
            upgrades.insert(
                slug.to_owned(),
                FacilityUpgradeSpec {
                    supply: 100,
                    successor: Some("attack_boost".to_owned()),
                    grants: Vec::new(),
                    effects: Vec::new(),
                },
            );
        }
    }
    assert!(r.validate().unwrap_err().contains("multiple predecessors"));
}

#[test]
fn tower_validation_restricts_facility_grants_and_accepts_custom_curves() {
    let base_rules = sandbox_builder().rules;
    // Non-OnAcquire or non-Tactic grant on a facility upgrade fails closed.
    for bad_grant in [
        GrantSpec {
            timing: GrantTiming::Round(2),
            payload: GrantPayload::Tactic {
                tactic: "orbital_strike".to_owned(),
            },
        },
        GrantSpec {
            timing: GrantTiming::OnAcquire,
            payload: GrantPayload::Unit {
                unit: "sniper".to_owned(),
                level: 1,
            },
        },
    ] {
        let mut r = base_rules.clone();
        if let StructureSpec::Tower { upgrades, .. } =
            r.structures.get_mut("research_center").unwrap()
        {
            upgrades.insert(
                "bad_grant".to_owned(),
                FacilityUpgradeSpec {
                    supply: 100,
                    successor: None,
                    grants: vec![bad_grant],
                    effects: Vec::new(),
                },
            );
        }
        assert!(r.validate().unwrap_err().contains("on: \"acquire\""));
    }

    // Minimal pack with custom tower levels & upgrade validates cleanly.
    let mut minimal = TestPackBuilder::minimal().rules;
    if let StructureSpec::Tower {
        levels, upgrades, ..
    } = minimal.structures.get_mut("research_center").unwrap()
    {
        *levels = vec![
            TowerLevelSpec {
                life_add: 0,
                loss_buff: "res_lv0".to_owned(),
                loss_duration: 6.0,
                supply: None,
            },
            TowerLevelSpec {
                life_add: 10_000,
                loss_buff: "res_lv1".to_owned(),
                loss_duration: 3.0,
                supply: Some(120),
            },
        ];
        *upgrades = BTreeMap::from([(
            "dmg_i".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: None,
                grants: Vec::new(),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.1)),
                    ..StatModifiersEffect::default()
                })],
            },
        )]);
    }
    assert!(minimal.validate().is_ok());
}

#[test]
fn side_modifiers_auto_derive_from_rules_and_reject_cross_table_collisions() {
    let mut rules = sandbox_builder().rules;
    rules.modes.clear();
    let table = rules.side_modifiers().unwrap();
    // Combat perks, combat facility upgrades, and combat facility actions are included;
    // unit variants live separately under `Side.variants`.
    assert_eq!(
        table["tactical_officer"].origin,
        crate::SideModifierOrigin::Perk
    );
    assert!(!table.contains_key("sniper.elite"));
    assert_eq!(
        table["attack_boost"].origin,
        crate::SideModifierOrigin::FacilityUpgrade
    );
    assert_eq!(
        table["enhanced_range"].origin,
        crate::SideModifierOrigin::FacilityAction
    );
    // Pure-economic entities are excluded and explicitly flagged as economy-only.
    assert!(!table.contains_key("supply_officer"));
    assert!(rules.is_economy_only_side_entity("supply_officer"));
    assert!(!table.contains_key("mass_recruit"));
    assert!(rules.is_economy_only_side_entity("mass_recruit"));
    assert!(!rules.is_economy_only_side_entity("nonexistent_modifier"));

    // Cross-table combat slug collision fails closed at validation time.
    let mut colliding = rules.clone();
    if let StructureSpec::Tower { actions, .. } =
        colliding.structures.get_mut("energy_tower").unwrap()
    {
        actions.insert(
            "tactical_officer".to_owned(),
            FacilityActionSpec {
                supply: 50,
                economy: None,
                filter: None,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.1)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
    }
    let err = colliding.validate().unwrap_err();
    assert!(err.contains("duplicate combat side modifier slug"), "{err}");

    // Same for specialist vs facility upgrade collision.
    let mut colliding_upg = rules;
    if let StructureSpec::Tower { upgrades, .. } =
        colliding_upg.structures.get_mut("research_center").unwrap()
    {
        upgrades.insert(
            "tactical_officer".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: None,
                grants: Vec::new(),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.1)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
    }
    let err = colliding_upg.validate().unwrap_err();
    assert!(err.contains("duplicate combat side modifier slug"), "{err}");
}
