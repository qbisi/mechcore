//! Zero-pack unit tests for per-tower strengthen curves, tower-hosted
//! facility actions (`shop_buy_count`, elite level, debt, round reset), and
//! facility upgrade chains (transitive exclusion, duplicate refusal, tactic grants).

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::r#match::{Action, SideState, SkillTarget, StateUnit};
use mechcore_document::{Position, UnitSource, compile_layout_with, parse_layout_yaml_with};
use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{
    Effect, FacilityActionEconomySpec, FacilityActionSpec, FacilityUpgradeSpec, GrantPayload,
    GrantSpec, GrantTiming, ScalarOrByLevel, StatModifiersEffect, StructureSpec, TowerLevelSpec,
};

use super::StandardMode;
use super::codec::check_side_board;
use super::landing;
use super::normalize;
use super::rules::{SideDeployer, unit_shop_price};
use super::transition::{self, Unsettled};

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

fn heterogeneous_mode() -> Arc<StandardMode> {
    let mut rules = (*StandardMode::test_reference().rules.rules).clone();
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
    let compiled = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
    Arc::new(StandardMode::from_compiled_rules(compiled).unwrap())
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
    let mode = heterogeneous_mode();
    // On both blue and red, doc tower 0 is `energy_tower` (max 2, costs 110/170)
    // and doc tower 1 is `research_center` (max 4, costs 80/120/200/260).
    for red in [false, true] {
        let mut dep = SideDeployer::new(&mode, 1, red, fresh_side(2_000));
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
    let plan = parse_layout_yaml_with(&mode.rules, ok_yaml)
        .and_then(|l| compile_layout_with(&mode.rules, l))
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
    let err = parse_layout_yaml_with(&mode.rules, bad_yaml)
        .and_then(|l| compile_layout_with(&mode.rules, l))
        .unwrap_err();
    assert!(err.contains("0..=2"), "{err}");
}

#[test]
fn facility_actions_apply_buy_count_elite_debt_round_reset_and_visibility() {
    let mode = heterogeneous_mode();
    let map = mode.resolve_1v1_map(None).unwrap();
    let double_id = mode.rules.ids.facility_actions["double_recruit"];
    let elite_id = mode.rules.ids.facility_actions["elite_shop"];
    let loan_id = mode.rules.ids.facility_actions["loan_supply"];
    let sniper_id = mode.rules.unit_id_from_type("sniper").unwrap();

    let state = fresh_side(200);
    // `shop_buy_count: 2` adds +2 buys (not hardcoded EXTRA_BUYS = 1).
    let s1 = transition::step(
        &mode,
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
            &mode,
            &s1,
            &Action::ActiveEnergyTowerSkill { skill: double_id },
            None,
        ),
        Err(Unsettled::Refused(_))
    ));
    // Elite recruitment raises shop unit level by +1; loan grants +200 now and owes 300 next round.
    let s2 = transition::step(
        &mode,
        &s1,
        &Action::ActiveEnergyTowerSkill { skill: elite_id },
        None,
    )
    .unwrap();
    assert_eq!(unit_shop_price(&mode, &s2, sniper_id).unwrap().level, 2);
    let s3 = transition::step(
        &mode,
        &s2,
        &Action::ActiveEnergyTowerSkill { skill: loan_id },
        None,
    )
    .unwrap();
    assert_eq!(s3.supply, 250);

    // Next round clears temporary energy_tower_skills and deducts the 300 debt from round-2 income (400).
    let mut place = landing::placement_on_map(&mode.rules, map, false);
    let opened = transition::open_round(&mode, &s3, 2, &mut place, None).unwrap();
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
        parse_layout_yaml_with(&mode.rules, bad_layout)
            .and_then(|l| compile_layout_with(&mode.rules, l))
            .is_err()
    );
}

#[test]
fn facility_upgrade_chains_enforce_transitive_exclusion_and_grant_tactics() {
    let mode = heterogeneous_mode();
    let atk_i = mode.rules.ids.facility_upgrades["atk_i"];
    let atk_ii = mode.rules.ids.facility_upgrades["atk_ii"];
    let atk_iii = mode.rules.ids.facility_upgrades["atk_iii"];
    let grant_strike = mode.rules.ids.facility_upgrades["grant_strike"];
    let strike_id = mode.rules.ids.tactics["orbital_strike"];

    let base = SideState {
        supply: 1_000,
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    };
    // Cannot activate tier 2 before tier 1.
    assert!(matches!(
        transition::step(&mode, &base, &Action::ActiveBlueprint { id: atk_ii }, None),
        Err(Unsettled::Refused(_))
    ));
    let s1 = transition::step(&mode, &base, &Action::ActiveBlueprint { id: atk_i }, None).unwrap();
    // Duplicate activation refused.
    assert!(matches!(
        transition::step(&mode, &s1, &Action::ActiveBlueprint { id: atk_i }, None),
        Err(Unsettled::Refused(_))
    ));
    // Tier 2 replaces tier 1; tier 3 replaces tier 2.
    let s2 = transition::step(&mode, &s1, &Action::ActiveBlueprint { id: atk_ii }, None).unwrap();
    assert_eq!(s2.blueprints, vec![atk_ii]);
    let s3 = transition::step(&mode, &s2, &Action::ActiveBlueprint { id: atk_iii }, None).unwrap();
    assert_eq!(s3.blueprints, vec![atk_iii]);
    // Transitive exclusion: cannot re-activate tier 1 after tier 3 replaced tier 2.
    assert!(matches!(
        transition::step(&mode, &s3, &Action::ActiveBlueprint { id: atk_i }, None),
        Err(Unsettled::Refused(_))
    ));
    // Imported SideState holding superseded tier 1 alongside tier 3 fails check_side_board.
    let mut corrupt = s3.clone();
    corrupt.blueprints.push(atk_i);
    assert!(check_side_board(&mode, &corrupt, false).is_err());

    // Tactic grant fires on acquire and puts `orbital_strike` onto the skill panel.
    let s4 = transition::step(
        &mode,
        &s3,
        &Action::ActiveBlueprint { id: grant_strike },
        None,
    )
    .unwrap();
    assert!(s4.battle_skills.iter().any(|slot| slot.id == strike_id));
}

fn asymmetric_normalize_mode() -> Arc<StandardMode> {
    let mut rules = (*StandardMode::test_reference().rules.rules).clone();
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
    let compiled = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
    Arc::new(StandardMode::from_compiled_rules(compiled).unwrap())
}

#[test]
fn normalize_uses_map_seat_tower_pricing_economy_recruit_actions_and_multi_grant_blueprints() {
    let mode = asymmetric_normalize_mode();
    let map = mode.resolve_1v1_map(None).unwrap();
    let sniper = mode.rules.unit_id_from_type("sniper").unwrap();
    let loan_id = mode.rules.ids.facility_actions["z_loan"];
    let extra_id = mode.rules.ids.facility_actions["z_extra_buys"];
    let elite_id = mode.rules.ids.facility_actions["z_elite"];
    let dual_bp = mode.rules.ids.facility_upgrades["dual_tactics"];
    let recover_id = mode.rules.ids.tactics["recover"];

    // 1. Red tower 0 is `research_center` (cost 80), while blue tower 0 is `energy_tower` (cost 110).
    let mut red_open = fresh_side(80);
    red_open.unlocked_units = vec![sniper];
    let red_actions = vec![Action::StrengthenTower { tower: 0 }];
    let normalized_red =
        normalize::normalize_turn_side(&mode, None, 1, &red_open, &red_actions, None, true)
            .unwrap();
    assert_eq!(normalized_red, red_actions);

    // 2. Non-hardcoded recruitment actions + 2nd granted tactic release retain their order.
    let mut blue_open = fresh_side(600);
    blue_open.unlocked_units = vec![sniper];
    blue_open.units.push(StateUnit {
        type_name: "sniper".to_owned(),
        index: 0,
        value: Some(100),
        level: None,
        exp: None,
        position: Some(Position { x: -200, y: -200 }),
        rotated: None,
        record_position: None,
        record_rotated: None,
        equipments: Vec::new(),
        travelling: None,
        source: UnitSource::Legacy,
        recovered: false,
    });
    blue_open.next_index.unit = 1;
    let history = vec![
        Action::ActiveEnergyTowerSkill { skill: loan_id },
        Action::ActiveBlueprint { id: dual_bp },
        Action::ReleaseCommanderSkill {
            index: 1,
            id: recover_id,
            target: SkillTarget::Unit(0),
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
        normalize::normalize_turn_side(&mode, None, 1, &blue_open, &history, None, false).unwrap();
    assert_eq!(normalized_blue, history);
    let expected =
        transition::deployed_on_map(&mode, &map, &blue_open, &history, false, None).unwrap();
    let actual =
        transition::deployed_on_map(&mode, &map, &blue_open, &normalized_blue, false, None)
            .unwrap();
    assert_eq!(actual, expected);
}
