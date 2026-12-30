//! Zero-pack unit tests for Phase 04 per-tower strengthen curves, tower-hosted
//! facility actions (`shop_buy_count`, elite level, debt, round reset), and
//! facility upgrade chains (transitive exclusion, duplicate refusal, tactic grants).

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_modpack::pack_rules::{
    Effect, FacilityActionEconomySpec, FacilityActionSpec, FacilityUpgradeSpec, GrantPayload,
    GrantSpec, GrantTiming, ScalarOrByLevel, StatModifiersEffect, StructureSpec, TowerLevelSpec,
};

use crate::CompiledCatalog;
use crate::r#match::{Action, SideState};
use crate::rules::{SideDeployer, unit_shop_price};
use crate::transition::{self, Unsettled};

fn lvl(life_add: i64, loss_buff: &str, loss_duration: f64, supply: Option<i32>) -> TowerLevelSpec {
    TowerLevelSpec {
        life_add,
        loss_buff: loss_buff.to_owned(),
        loss_duration,
        supply,
    }
}

fn econ_action(supply: i32, economy: FacilityActionEconomySpec) -> FacilityActionSpec {
    FacilityActionSpec {
        supply,
        economy: Some(economy),
        filter: None,
        effects: Vec::new(),
    }
}

fn dmg_upgrade(supply: i32, successor: Option<&str>, rate: f64) -> FacilityUpgradeSpec {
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

fn heterogeneous_catalog() -> Arc<CompiledCatalog> {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    if let StructureSpec::Tower {
        levels, actions, ..
    } = rules.structures.get_mut("energy_tower").unwrap()
    {
        *levels = vec![
            lvl(0, "energy_loss_lv0", 9.0, None),
            lvl(15_000, "energy_loss_lv1", 6.0, Some(110)),
            lvl(25_000, "energy_loss_lv2", 3.0, Some(170)),
        ];
        actions.insert(
            "double_recruit".to_owned(),
            econ_action(
                50,
                FacilityActionEconomySpec {
                    shop_buy_count: 2,
                    ..FacilityActionEconomySpec::default()
                },
            ),
        );
        actions.insert(
            "elite_shop".to_owned(),
            econ_action(
                100,
                FacilityActionEconomySpec {
                    shop_unit_level: 1,
                    ..FacilityActionEconomySpec::default()
                },
            ),
        );
        actions.insert(
            "loan_supply".to_owned(),
            econ_action(
                0,
                FacilityActionEconomySpec {
                    granted: 200,
                    owed: 300,
                    ..FacilityActionEconomySpec::default()
                },
            ),
        );
    }
    if let StructureSpec::Tower {
        levels, upgrades, ..
    } = rules.structures.get_mut("research_center").unwrap()
    {
        *levels = vec![
            lvl(0, "res_loss_lv0", 8.0, None),
            lvl(10_000, "res_loss_lv1", 6.0, Some(80)),
            lvl(20_000, "res_loss_lv2", 4.0, Some(120)),
            lvl(30_000, "res_loss_lv3", 2.0, Some(200)),
            lvl(40_000, "res_loss_lv4", 1.0, Some(260)),
        ];
        *upgrades = BTreeMap::from([
            ("atk_i".to_owned(), dmg_upgrade(100, Some("atk_ii"), 0.1)),
            ("atk_ii".to_owned(), dmg_upgrade(200, Some("atk_iii"), 0.25)),
            ("atk_iii".to_owned(), dmg_upgrade(300, None, 0.45)),
            (
                "grant_strike".to_owned(),
                FacilityUpgradeSpec {
                    supply: 150,
                    successor: None,
                    grants: vec![GrantSpec {
                        timing: GrantTiming::OnAcquire,
                        payload: GrantPayload::Tactic {
                            tactic: "orbital_strike".to_owned(),
                        },
                    }],
                    effects: Vec::new(),
                },
            ),
        ]);
    }
    Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap())
}

fn fresh_side(supply: i32) -> SideState {
    let mut state = SideState {
        supply,
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    };
    state.shop.buys_remaining = 2;
    state.shop.unlocks_remaining = 1;
    state.shop.contraptions_remaining = 1;
    state
}

#[test]
fn heterogeneous_towers_enforce_per_tower_costs_and_max_levels_on_both_sides() {
    let catalog = heterogeneous_catalog();
    CompiledCatalog::scope(&catalog, || {
        // On both blue and red, doc tower 0 is `energy_tower` (max 2, costs 110/170)
        // and doc tower 1 is `research_center` (max 4, costs 80/120/200/260).
        for red in [false, true] {
            let mut dep = SideDeployer::new(&catalog.economy, 1, red, fresh_side(2_000));
            dep.step(&Action::StrengthenTower { tower: 0 }).unwrap();
            assert_eq!(dep.state().supply, 2_000 - 110);
            dep.step(&Action::StrengthenTower { tower: 0 }).unwrap();
            assert_eq!(dep.state().supply, 2_000 - 110 - 170);
            assert!(dep.step(&Action::StrengthenTower { tower: 0 }).is_err());

            for expected_cost in [80, 120, 200, 260] {
                let before = dep.state().supply;
                dep.step(&Action::StrengthenTower { tower: 1 }).unwrap();
                assert_eq!(before - dep.state().supply, expected_cost);
            }
            assert!(dep.step(&Action::StrengthenTower { tower: 1 }).is_err());
            assert_eq!(dep.state().tower_strengthen_levels, vec![2, 4]);
        }

        // Layout compiler accepts [2, 4] via root structure_levels and rejects level 3 on energy_tower (max is 2).
        let ok_yaml = br"kind: layout
round: 1
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
structure_levels:
  south_energy: 2
  south_research: 4
  north_energy: 2
  north_research: 4
";
        let plan = catalog
            .parse_layout_yaml(ok_yaml)
            .and_then(|l| catalog.compile_layout(l))
            .unwrap();
        assert_eq!(plan.blue.tower_strengthen_levels, vec![2, 4]);
        assert_eq!(plan.red.tower_strengthen_levels, vec![4, 2]);

        let bad_yaml = br"kind: layout
round: 1
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
structure_levels:
  south_energy: 3
";
        let err = catalog
            .parse_layout_yaml(bad_yaml)
            .and_then(|l| catalog.compile_layout(l))
            .unwrap_err();
        assert!(err.contains("0..=2"), "{err}");
    });
}

#[test]
fn facility_actions_apply_buy_count_elite_debt_round_reset_and_visibility() {
    let catalog = heterogeneous_catalog();
    let econ = &catalog.economy;
    let double_id = catalog.ids.facility_actions["double_recruit"];
    let elite_id = catalog.ids.facility_actions["elite_shop"];
    let loan_id = catalog.ids.facility_actions["loan_supply"];
    let sniper_id = catalog.unit_id_from_type("sniper").unwrap();

    CompiledCatalog::scope(&catalog, || {
        let state = fresh_side(200);
        // `shop_buy_count: 2` adds +2 buys (not hardcoded EXTRA_BUYS = 1).
        let s1 = transition::step(
            econ,
            &state,
            &Action::ActiveEnergyTowerSkill { skill: double_id },
            None,
        )
        .unwrap();
        assert_eq!(s1.supply, 150);
        assert_eq!(s1.shop.buys_remaining, 4);
        // Duplicate activation in the same round is refused.
        assert!(matches!(
            transition::step(
                econ,
                &s1,
                &Action::ActiveEnergyTowerSkill { skill: double_id },
                None,
            ),
            Err(Unsettled::Refused(_))
        ));
        // Elite recruitment raises shop unit level by +1; loan grants +200 now and owes 300 next round.
        let s2 = transition::step(
            econ,
            &s1,
            &Action::ActiveEnergyTowerSkill { skill: elite_id },
            None,
        )
        .unwrap();
        assert_eq!(unit_shop_price(econ, &s2, sniper_id).unwrap().level, 2);
        let s3 = transition::step(
            econ,
            &s2,
            &Action::ActiveEnergyTowerSkill { skill: loan_id },
            None,
        )
        .unwrap();
        assert_eq!(s3.supply, 250);

        // Next round clears temporary energy_tower_skills and deducts the 300 debt from round-2 income (400).
        let mut place = crate::landing::placement(false);
        let opened = transition::open_round(econ, &s3, 2, &mut place, None).unwrap();
        assert_eq!(opened.energy_tower_skills, Vec::<i32>::new());
        assert_eq!(opened.supply, 250 + 400 - 300);

        // Economy-only action (`effects: []`) is not fight-visible in layouts.
        let bad_layout = br"kind: layout
round: 1
sides:
  south:
    team: blue
    modifiers: [double_recruit]
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
";
        assert!(
            catalog
                .parse_layout_yaml(bad_layout)
                .and_then(|l| catalog.compile_layout(l))
                .is_err()
        );
    });
}

#[test]
fn facility_upgrade_chains_enforce_transitive_exclusion_and_grant_tactics() {
    let catalog = heterogeneous_catalog();
    let econ = &catalog.economy;
    let atk_i = catalog.ids.facility_upgrades["atk_i"];
    let atk_ii = catalog.ids.facility_upgrades["atk_ii"];
    let atk_iii = catalog.ids.facility_upgrades["atk_iii"];
    let grant_strike = catalog.ids.facility_upgrades["grant_strike"];
    let strike_id = catalog.ids.tactics["orbital_strike"];

    CompiledCatalog::scope(&catalog, || {
        let base = SideState {
            supply: 1_000,
            tower_strengthen_levels: vec![0, 0],
            ..SideState::default()
        };
        // Cannot activate tier 2 before tier 1.
        assert!(matches!(
            transition::step(econ, &base, &Action::ActiveBlueprint { id: atk_ii }, None),
            Err(Unsettled::Refused(_))
        ));
        let s1 =
            transition::step(econ, &base, &Action::ActiveBlueprint { id: atk_i }, None).unwrap();
        // Duplicate activation refused.
        assert!(matches!(
            transition::step(econ, &s1, &Action::ActiveBlueprint { id: atk_i }, None),
            Err(Unsettled::Refused(_))
        ));
        // Tier 2 replaces tier 1; tier 3 replaces tier 2.
        let s2 =
            transition::step(econ, &s1, &Action::ActiveBlueprint { id: atk_ii }, None).unwrap();
        assert_eq!(s2.blueprints, vec![atk_ii]);
        let s3 =
            transition::step(econ, &s2, &Action::ActiveBlueprint { id: atk_iii }, None).unwrap();
        assert_eq!(s3.blueprints, vec![atk_iii]);
        // Transitive exclusion: cannot re-activate tier 1 after tier 3 replaced tier 2.
        assert!(matches!(
            transition::step(econ, &s3, &Action::ActiveBlueprint { id: atk_i }, None),
            Err(Unsettled::Refused(_))
        ));
        // Imported SideState holding superseded tier 1 alongside tier 3 fails check_board.
        let mut corrupt = s3.clone();
        corrupt.blueprints.push(atk_i);
        assert!(corrupt.check_board(false).is_err());

        // Tactic grant fires on acquire and puts `orbital_strike` onto the skill panel.
        let s4 = transition::step(
            econ,
            &s3,
            &Action::ActiveBlueprint { id: grant_strike },
            None,
        )
        .unwrap();
        assert!(s4.battle_skills.iter().any(|slot| slot.id == strike_id));
    });
}

fn asymmetric_normalize_catalog() -> Arc<CompiledCatalog> {
    let mut rules = (*CompiledCatalog::test_reference().rules).clone();
    let map = rules.maps.values_mut().next().unwrap();
    for placed in map.structures.values_mut() {
        if placed.slot == "north" {
            placed.structure_type = if placed.structure_type == "energy_tower" {
                "research_center".to_owned()
            } else {
                "energy_tower".to_owned()
            };
        }
    }
    if let StructureSpec::Tower {
        levels, actions, ..
    } = rules.structures.get_mut("energy_tower").unwrap()
    {
        *levels = vec![
            lvl(0, "energy_loss_lv0", 9.0, None),
            lvl(15_000, "energy_loss_lv1", 6.0, Some(110)),
        ];
        actions.clear();
        actions.insert(
            "z_loan".to_owned(),
            econ_action(
                0,
                FacilityActionEconomySpec {
                    granted: 200,
                    owed: 300,
                    ..FacilityActionEconomySpec::default()
                },
            ),
        );
        actions.insert(
            "z_extra_buys".to_owned(),
            econ_action(
                50,
                FacilityActionEconomySpec {
                    shop_buy_count: 2,
                    ..FacilityActionEconomySpec::default()
                },
            ),
        );
        actions.insert(
            "z_elite".to_owned(),
            econ_action(
                100,
                FacilityActionEconomySpec {
                    shop_unit_level: 1,
                    ..FacilityActionEconomySpec::default()
                },
            ),
        );
    }
    if let StructureSpec::Tower {
        levels, upgrades, ..
    } = rules.structures.get_mut("research_center").unwrap()
    {
        *levels = vec![
            lvl(0, "res_loss_lv0", 8.0, None),
            lvl(10_000, "res_loss_lv1", 6.0, Some(80)),
        ];
        upgrades.insert(
            "dual_tactics".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: None,
                grants: vec![
                    GrantSpec {
                        timing: GrantTiming::OnAcquire,
                        payload: GrantPayload::Tactic {
                            tactic: "orbital_strike".to_owned(),
                        },
                    },
                    GrantSpec {
                        timing: GrantTiming::OnAcquire,
                        payload: GrantPayload::Tactic {
                            tactic: "recover".to_owned(),
                        },
                    },
                ],
                effects: Vec::new(),
            },
        );
    }
    Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap())
}

#[test]
fn normalize_uses_map_seat_tower_pricing_economy_recruit_actions_and_multi_grant_blueprints() {
    let catalog = asymmetric_normalize_catalog();
    let map = catalog.resolve_1v1_map(None).unwrap();
    let econ = &catalog.economy;
    let sniper = catalog.unit_id_from_type("sniper").unwrap();
    let loan_id = catalog.ids.facility_actions["z_loan"];
    let extra_id = catalog.ids.facility_actions["z_extra_buys"];
    let elite_id = catalog.ids.facility_actions["z_elite"];
    let dual_bp = catalog.ids.facility_upgrades["dual_tactics"];
    let recover_id = catalog.ids.tactics["recover"];

    CompiledCatalog::scope(&catalog, || {
        // 1. Red tower 0 is `research_center` (cost 80), while blue tower 0 is `energy_tower` (cost 110).
        let mut red_open = fresh_side(80);
        red_open.unlocked_units = vec![sniper];
        let red_actions = vec![Action::StrengthenTower { tower: 0 }];
        let normalized_red = crate::normalize::normalize_turn_side(
            econ,
            &map,
            1,
            &red_open,
            &red_actions,
            None,
            true,
        )
        .unwrap();
        assert_eq!(normalized_red, red_actions);

        // 2. Non-hardcoded recruitment actions + 2nd granted tactic release reconstruct cleanly.
        let mut blue_open = fresh_side(600);
        blue_open.unlocked_units = vec![sniper];
        blue_open.units.push(crate::r#match::StateUnit {
            type_name: "sniper".to_owned(),
            index: 0,
            value: Some(100),
            level: None,
            exp: None,
            position: Some(crate::Position { x: -200, y: -200 }),
            rotated: None,
            record_position: None,
            record_rotated: None,
            equipments: Vec::new(),
            travelling: None,
            source: crate::UnitSource::Legacy,
            recovered: false,
        });
        blue_open.next_index.unit = 1;
        let history = vec![
            Action::ActiveEnergyTowerSkill { skill: loan_id },
            Action::ActiveBlueprint { id: dual_bp },
            Action::ReleaseCommanderSkill {
                index: 1,
                id: recover_id,
                target: crate::r#match::SkillTarget::Unit(0),
            },
            Action::BuyUnit {
                unit: sniper,
                position: None,
                rotated: false,
            },
            Action::BuyUnit {
                unit: sniper,
                position: None,
                rotated: false,
            },
            Action::ActiveEnergyTowerSkill { skill: extra_id },
            Action::ActiveEnergyTowerSkill { skill: elite_id },
            Action::BuyUnit {
                unit: sniper,
                position: None,
                rotated: false,
            },
        ];
        let normalized_blue =
            crate::normalize::normalize_turn_side(econ, &map, 1, &blue_open, &history, None, false)
                .unwrap();
        let expected =
            transition::deployed_on_map(econ, &map, &blue_open, &history, false, None).unwrap();
        let actual =
            transition::deployed_on_map(econ, &map, &blue_open, &normalized_blue, false, None)
                .unwrap();
        assert_eq!(actual, expected);
    });
}
