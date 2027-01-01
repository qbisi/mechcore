//! Zero-pack unit tests for `perks` + `variants` match policy, projection
//! filtering, migration splitting, and checkpoint resume semantics.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::opening::Stream;
use mechcore_document::layout::{Position, Team, UnitSource};
use mechcore_document::r#match::{
    Action, Match, MatchFormat, MatchSide, NextIndex, Offers, Opening, ReinforceChoice, SideState,
    Source, State, StateUnit, Turn, TurnActions,
};
use mechcore_document::standalone::{
    StandaloneBody, StandaloneOpening, StandaloneOpeningSide, StandaloneState,
};
use mechcore_modpack::pack_rules::{
    DeploymentTraitKind, Effect, PerkEconomySpec, PerkSpec, ScalarOrByLevel, StatModifiersEffect,
    TechSpec, VariantSpec,
};

use crate::{StandardMode, codec, migrate, opening, project, transition};

fn sandbox_mode_with_variants() -> StandardMode {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    let sniper = rules.units.get_mut("sniper").unwrap();
    sniper.variants.insert(
        "cheap".to_owned(),
        VariantSpec {
            supply: Some(0),
            economy: Some(PerkEconomySpec {
                unit_supply: -50,
                ..PerkEconomySpec::default()
            }),
            ..VariantSpec::default()
        },
    );
    sniper.technologies.insert(
        "mobile_only".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::FreeRedeploy,
            }],
        },
    );
    sniper.variants.insert(
        "assault".to_owned(),
        VariantSpec {
            supply: Some(0),
            economy: Some(PerkEconomySpec {
                shop_unit_level: 2,
                ..PerkEconomySpec::default()
            }),
            effects: vec![Effect::StatModifiers(StatModifiersEffect {
                max_life_rate: Some(ScalarOrByLevel::Scalar(0.2)),
                ..StatModifiersEffect::default()
            })],
            ..VariantSpec::default()
        },
    );
    // Add a third 100-supply unit, 7 more opening specialists, and a 3x3 starter matrix
    // so `opening::deal` can draw 4 distinct offers per side cleanly.
    let scout = rules.units["trooper"].clone();
    rules.units.insert("scout".to_owned(), scout);
    for idx in 1..=7 {
        rules.perks.insert(
            format!("open_spec_{idx}"),
            PerkSpec {
                core_hp_delta: Some(0),
                ..PerkSpec::default()
            },
        );
    }
    let scripts = &mut rules.modes.values_mut().next().unwrap().scripts;
    append_opening_matrix(scripts.get_mut("opening.star").unwrap());
    let pool = [
        "tactical_officer",
        "command_officer",
        "range_optic",
        "vital_core",
    ];
    scripts.insert(
        "pool.star".into(),
        mechcore_modpack::testing::test_pool_script(&["command_officer"], &pool),
    );
    pack.aliases.variants.insert(
        "sniper".into(),
        [("old_elite".into(), "elite".into())].into(),
    );
    pack.aliases
        .perks
        .insert("old_tactical".into(), "tactical_officer".into());
    let compiled = pack.try_compiled_rules().unwrap();
    StandardMode::from_compiled_rules(compiled).unwrap()
}

fn append_opening_matrix(opening_star: &mut String) {
    for idx in 1..=7 {
        writeln!(
            opening_star,
            "    mode.opening.add_specialist(\"open_spec_{idx}\")"
        )
        .unwrap();
    }
    for (idx, (u1, u2)) in [
        ("trooper", "brawler"),
        ("trooper", "tank"),
        ("trooper", "gunship"),
        ("sniper", "brawler"),
        ("sniper", "tank"),
        ("sniper", "gunship"),
        ("scout", "brawler"),
        ("scout", "tank"),
        ("scout", "gunship"),
    ]
    .into_iter()
    .enumerate()
    {
        writeln!(
            opening_star,
            "    mode.opening.add_starter(\"starter_{idx}\", [{u1:?}, {u2:?}], 0)"
        )
        .unwrap();
    }
}

#[test]
fn zero_pack_perks_variants_stacking_duplicate_refusal_and_projection_filter() {
    let mode = sandbox_mode_with_variants();
    let supply_perk = mode.rules.ids.perks["supply_officer"];
    let tactical_perk = mode.rules.ids.perks["tactical_officer"];
    let elite_var = mode.rules.ids.variant_id("sniper", "elite").unwrap();
    let cheap_var = mode.rules.ids.variant_id("sniper", "cheap").unwrap();
    let assault_var = mode.rules.ids.variant_id("sniper", "assault").unwrap();
    let long_barrel = mode
        .rules
        .ids
        .technology_id("sniper", "long_barrel")
        .unwrap();
    let mobile_only = mode
        .rules
        .ids
        .technology_id("sniper", "mobile_only")
        .unwrap();
    let sniper_id = mode.rules.unit_id_from_type("sniper").unwrap();

    let mut state = SideState {
        supply: 500,
        unlocked_units: vec![sniper_id],
        perks: vec![supply_perk, tactical_perk],
        techs: vec![long_barrel, mobile_only],
        ..Default::default()
    };
    transition::open_allowances(&mode, &mut state);
    let offers = Offers {
        dealt: vec![tactical_perk, elite_var, cheap_var, assault_var],
        refund: 50,
    };
    state.reinforce_choice = Some(Offers::UNANSWERED);

    let after_perk = transition::step(
        &mode,
        &state,
        &Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(tactical_perk),
        },
        Some(&offers),
    )
    .unwrap();
    assert_eq!(
        after_perk.perks,
        vec![supply_perk, tactical_perk, tactical_perk]
    );

    let mut pick_var = after_perk.clone();
    pick_var.reinforce_choice = Some(Offers::UNANSWERED);
    let after_var = transition::step(
        &mode,
        &pick_var,
        &Action::ChooseReinforceItem {
            index: 1,
            id: ReinforceChoice::Card(elite_var),
        },
        Some(&offers),
    )
    .unwrap();
    assert_eq!(after_var.variants, vec![elite_var]);
    let mut dup_try = after_var.clone();
    dup_try.reinforce_choice = Some(Offers::UNANSWERED);
    assert!(
        transition::step(
            &mode,
            &dup_try,
            &Action::ChooseReinforceItem {
                index: 1,
                id: ReinforceChoice::Card(elite_var),
            },
            Some(&offers),
        )
        .is_err()
    );

    let mut full = after_var;
    full.variants.extend([cheap_var, assault_var]);
    full.variants.sort_unstable();
    let price = crate::rules::unit_shop_price(&mode, &full, sniper_id).unwrap();
    assert_eq!(price.base_buy, 50);
    assert_eq!(price.level, 2);

    let mut bad_dup = full.clone();
    bad_dup.variants.push(elite_var);
    assert!(
        codec::check_side_board(&mode, &bad_dup, false)
            .unwrap_err()
            .contains("more than once")
    );

    let projected = project::project_side(&mode, &full, Team::Blue, "blue").unwrap();
    assert_eq!(
        projected.modifiers,
        vec!["tactical_officer".to_owned(), "tactical_officer".to_owned()]
    );
    let mut expected_vars = vec![assault_var, elite_var];
    expected_vars.sort_unstable();
    assert_eq!(projected.variants, expected_vars);
    assert_eq!(projected.techs, vec![long_barrel]);
}

#[test]
fn zero_pack_match_migration_splits_officers_offers_and_rejects_conflicts() {
    let mode = sandbox_mode_with_variants();
    let tactical_id = mode.rules.ids.perks["tactical_officer"];
    let elite_id = mode.rules.ids.variant_id("sniper", "elite").unwrap();

    let legacy_match = br"kind: match
build: 0.5.0
source: game
reinforce: true
max_round: 10
map_id: 1
seed: 42
blue:
  name: Blue
  tech_loadout: full
red:
  name: Red
  tech_loadout: full
---
kind: state
round: 2
random_state: [1, 2, 3, 4]
reinforce_offers:
- {type: officer, name: old_tactical, cost: 999}
- {type: officer, name: sniper.old_elite, cost: 999}
- {type: supply, name: refund_50, cost: -50}
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 2000
  supply: 400
  unlocked_units: [sniper]
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 1, contraption: 0}
  officers: [old_tactical, sniper.old_elite]
  units:
  - {name: sniper, index: 0, value: 100, position: {x: 0, y: -120}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 2000
  supply: 400
  unlocked_units: [trooper]
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 1, contraption: 0}
  officers: []
  units:
  - {name: trooper, index: 0, value: 100, position: {x: 5, y: -120}}
---
kind: action
round: 2
blue:
- {type: choose_reinforce_item, index: 0, name: old_tactical}
red:
- {type: choose_reinforce_item, index: 1, name: sniper.old_elite}
";
    let (migrated, report) = migrate::migrate_match_turn_with_report(&mode, legacy_match, Some(2))
        .expect("legacy match migrates");
    let turn = &migrated.game.turns[0];
    assert_eq!(turn.state.blue.perks, vec![tactical_id]);
    assert_eq!(turn.state.blue.variants, vec![elite_id]);
    assert_eq!(
        turn.state.reinforce_offers,
        Some(Offers {
            dealt: vec![tactical_id, elite_id],
            refund: 50,
        })
    );
    assert!(
        report
            .aliases_applied
            .iter()
            .any(|a| a.namespace == "variants" && a.from == "old_elite" && a.to == "elite")
    );

    let yaml = migrated
        .canonical_yaml_with(&mode, MatchFormat::Compact)
        .unwrap();
    assert!(yaml.contains("type: perk"));
    assert!(yaml.contains("type: variant"));
    assert!(yaml.contains("name: sniper.elite"));
    assert!(!yaml.contains("officers:"));

    let conflict = std::str::from_utf8(legacy_match).unwrap().replace(
        "  officers: [old_tactical, sniper.old_elite]",
        "  officers: [old_tactical]\n  perks: [tactical_officer]",
    );
    let err =
        migrate::migrate_match_turn_with_report(&mode, conflict.as_bytes(), Some(2)).unwrap_err();
    assert!(
        err.contains("round 2 blue") && err.contains("conflicting"),
        "{err}"
    );

    let unknown = std::str::from_utf8(legacy_match)
        .unwrap()
        .replace("sniper.old_elite", "deleted_officer_xyz");
    let err =
        migrate::migrate_match_turn_with_report(&mode, unknown.as_bytes(), Some(2)).unwrap_err();
    assert!(err.contains("round 2"), "{err}");
}

#[test]
fn zero_pack_opening_single_side_choice_resumes_without_double_apply() {
    let mode = sandbox_mode_with_variants();
    let seed = 77;
    let map_id = mode.default_map_id();
    let mut stream = Stream::seeded(seed);
    let dealt = opening::deal(&mode.economy, &mut stream).unwrap();
    let base_core = opening::reactor_core(&mode, map_id, 0).unwrap();

    let mut r0 = StandaloneState {
        build: mode.rules.compat_build.clone(),
        reinforce: Some(true),
        max_round: Some(10),
        map_id: Some(map_id),
        seed,
        round: 0,
        body: StandaloneBody::Opening(Box::new(StandaloneOpening {
            blue: StandaloneOpeningSide {
                tech_loadout: None,
                reactor_core: base_core,
                seed: Some(11),
                offers: dealt.blue.clone(),
                constructions: Vec::new(),
                supply: None,
                perks: Vec::new(),
                shop: None,
            },
            red: StandaloneOpeningSide {
                tech_loadout: None,
                reactor_core: base_core,
                seed: Some(22),
                offers: dealt.red.clone(),
                constructions: Vec::new(),
                supply: None,
                perks: Vec::new(),
                shop: None,
            },
        })),
    };
    assert!(codec::standalone_is_round_opening(&mode, &r0));
    let blue_pick = dealt.blue[0];
    let blue_after = transition::step(
        &mode,
        &transition::before_opening(base_core, Vec::new()),
        &Action::ChooseAdvanceTeam {
            index: 0,
            id: blue_pick.team,
            specialist: blue_pick.specialist,
        },
        None,
    )
    .unwrap();
    if let StandaloneBody::Opening(op) = &mut r0.body {
        op.blue.reactor_core = blue_after.reactor_core;
        op.blue.supply = Some(blue_after.supply);
        op.blue.perks = blue_after.perks.clone();
        op.blue.shop = Some(blue_after.shop.clone());
    }
    assert!(!codec::standalone_is_round_opening(&mode, &r0));
    let json = codec::standalone_to_json_value(&mode, &r0, MatchFormat::Expanded, false).unwrap();
    let resumed = codec::parse_standalone_json_value(&mode, &json).unwrap();
    let StandaloneBody::Opening(op_resumed) = &resumed.body else {
        panic!("expected round 0 opening");
    };
    assert!(op_resumed.blue.has_chosen());
    assert!(!op_resumed.red.has_chosen());
    assert_eq!(op_resumed.blue.perks, vec![blue_pick.specialist]);
    assert_eq!(op_resumed.blue.reactor_core, blue_after.reactor_core);
}

fn build_truncated_round2_match(mode: &StandardMode, seed: i32, map_id: i32) -> (Match, i32) {
    let sniper_id = mode.rules.unit_id_from_type("sniper").unwrap();
    let elite_id = mode.rules.ids.variant_id("sniper", "elite").unwrap();
    let supply_spec = mode.rules.ids.perks["supply_officer"];
    let full_loadout = mode.rules.unit_technologies();
    let mk_unit = || {
        vec![StateUnit {
            type_name: "sniper".into(),
            index: 0,
            value: Some(100),
            level: Some(1),
            source: UnitSource::Legacy,
            recovered: false,
            position: Some(Position { x: 0, y: -120 }),
            exp: None,
            rotated: None,
            equipments: Vec::new(),
            travelling: None,
            record_position: None,
            record_rotated: None,
        }]
    };
    let mut r2_state = State {
        random_state: [1, 2, 3, 4],
        reinforce_pool: mechcore_document::r#match::PoolDelta::default(),
        reinforce_offers: Some(Offers {
            dealt: vec![mode.rules.ids.perks["tactical_officer"], elite_id],
            refund: 50,
        }),
        blue: SideState {
            random_state: [11, 12, 13, 14],
            reactor_core: 2500,
            supply: 400,
            unlocked_units: vec![sniper_id],
            tower_strengthen_levels: vec![0, 0],
            next_index: NextIndex {
                unit: 1,
                contraption: 0,
            },
            perks: vec![supply_spec],
            variants: vec![elite_id],
            units: mk_unit(),
            ..Default::default()
        },
        red: SideState {
            random_state: [21, 22, 23, 24],
            reactor_core: 2500,
            supply: 400,
            unlocked_units: vec![sniper_id],
            tower_strengthen_levels: vec![0, 0],
            next_index: NextIndex {
                unit: 1,
                contraption: 0,
            },
            perks: vec![supply_spec],
            units: mk_unit(),
            ..Default::default()
        },
    };
    r2_state.open_reinforcement();
    transition::open_allowances(mode, &mut r2_state.blue);
    transition::open_allowances(mode, &mut r2_state.red);

    let mk_match_side = |name: &str| MatchSide {
        name: name.into(),
        elo_score: None,
        opening: Opening {
            choose: None,
            offers: Vec::new(),
        },
        constructions: Vec::new(),
        tech_loadout: full_loadout.clone(),
        reactor_core: None,
        seed: None,
    };
    let truncated = Match {
        has_opening: false,
        game_build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce: true,
        max_round: 10,
        map_id,
        seed,
        blue: mk_match_side("Blue"),
        red: mk_match_side("Red"),
        turns: vec![Turn {
            round: 2,
            state: r2_state,
            actions: TurnActions {
                blue: vec![Action::ChooseReinforceItem {
                    index: 2,
                    id: ReinforceChoice::Refund(50),
                }],
                red: vec![Action::ChooseReinforceItem {
                    index: 1,
                    id: ReinforceChoice::Card(elite_id),
                }],
            },
        }],
        result: None,
    };
    (truncated, elite_id)
}

#[test]
fn zero_pack_compact_expanded_truncated_and_mid_deploy_refund_resume_match() {
    let mode = sandbox_mode_with_variants();
    let (truncated, elite_id) = build_truncated_round2_match(&mode, 77, mode.default_map_id());
    let compact_yaml =
        codec::canonical_match_yaml_with(&mode, &truncated, MatchFormat::Compact).unwrap();
    let expanded_yaml =
        codec::canonical_match_yaml_with(&mode, &truncated, MatchFormat::Expanded).unwrap();
    let from_compact = codec::read_match(&mode, compact_yaml.as_bytes())
        .unwrap()
        .unwrap();
    let from_expanded = codec::read_match(&mode, expanded_yaml.as_bytes())
        .unwrap()
        .unwrap();
    assert_eq!(from_compact, from_expanded);
    assert_eq!(from_compact.turns[0].state.blue.variants, vec![elite_id]);

    let mut mid = codec::standalone_from_match_round(&mode, &from_compact, 2).unwrap();
    if let StandaloneBody::Round(r) = &mut mid.body {
        let offers = r.state.reinforce_offers.clone();
        r.state.blue = transition::step(
            &mode,
            &r.state.blue,
            &Action::ChooseReinforceItem {
                index: 2,
                id: ReinforceChoice::Refund(50),
            },
            offers.as_ref(),
        )
        .unwrap();
        r.explicit_shop[0] = true;
    }
    let mid_json =
        codec::standalone_to_json_value(&mode, &mid, MatchFormat::Compact, false).unwrap();
    let mid_resumed = codec::parse_standalone_json_value(&mode, &mid_json).unwrap();
    let StandaloneBody::Round(resumed_round) = mid_resumed.body else {
        panic!("expected round 2");
    };
    assert_eq!(resumed_round.state.blue.supply, 450);
    assert_eq!(resumed_round.state.blue.reinforce_choice, Some(2));
    assert_eq!(resumed_round.state.blue.variants, vec![elite_id]);
}

#[test]
fn private_snapshot_preserves_zero_choice_empty_pool_and_random_streams() {
    let mode = sandbox_mode_with_variants();
    let (game, _) = build_truncated_round2_match(&mode, 77, mode.default_map_id());
    let start = codec::standalone_from_match_round(&mode, &game, 2).unwrap();
    let mut json =
        codec::standalone_to_json_value(&mode, &start, MatchFormat::Compact, false).unwrap();
    assert!(json["mode_state"]["reinforce"].get("pool").is_none());
    assert!(json["blue"].get("reinforce").is_none());
    json["mode_state"]["reinforce"]["pool"] = serde_json::json!([]);
    json["blue"]["reinforce"] = serde_json::json!({"choice":0});
    let snapshot = codec::parse_standalone_json_value(&mode, &json).unwrap();
    let StandaloneBody::Round(r) = &snapshot.body else {
        panic!()
    };
    assert!(!r.state.reinforce_pool.is_empty());
    assert_eq!(r.state.blue.reinforce_choice, Some(0));
    assert_eq!(r.state.red.reinforce_choice, Some(Offers::UNANSWERED));
    assert_eq!(r.state.random_state, game.turns[0].state.random_state);
    assert_eq!(r.state.blue.supply, game.turns[0].state.blue.supply);
    for format in [MatchFormat::Compact, MatchFormat::Expanded] {
        let out = codec::standalone_to_json_value(&mode, &snapshot, format, false).unwrap();
        let pool = &out["mode_state"]["reinforce"]["pool"];
        if format == MatchFormat::Expanded {
            assert_eq!(pool, &serde_json::json!([]));
        } else {
            assert!(pool["removed"].is_array());
        }
        assert_eq!(out["blue"]["reinforce"]["choice"], 0);
        assert_eq!(out["red"]["reinforce"]["choice"], -1);
        assert_eq!(
            codec::parse_standalone_json_value(&mode, &out).unwrap(),
            snapshot
        );
    }
}

#[test]
fn private_fields_are_strict_and_match_answers_only_belong_in_actions() {
    let mode = sandbox_mode_with_variants();
    let (game, _) = build_truncated_round2_match(&mode, 77, mode.default_map_id());
    let yaml = codec::canonical_match_yaml(&mode, &game).unwrap();
    let explicit = yaml.replace("  supply: 400", "  reinforce: {choice: -1}\n  supply: 400");
    assert_ne!(explicit, yaml);
    assert!(
        codec::read_match(&mode, explicit.as_bytes())
            .unwrap_err()
            .contains("deployment snapshots")
    );
    let start = codec::standalone_from_match_round(&mode, &game, 2).unwrap();
    let json = codec::standalone_to_json_value(&mode, &start, MatchFormat::Compact, false).unwrap();
    for (path, bad) in [
        ("/mode_state", serde_json::Value::Null),
        ("/mode_state", serde_json::json!({"other":1})),
        ("/mode_state/reinforce", serde_json::json!({"extra":true})),
        ("/mode_state/reinforce", serde_json::json!({"pool":null})),
        ("/mode_state/reinforce", serde_json::json!({"offers":null})),
        (
            "/mode_state/reinforce",
            serde_json::json!({"pool":{"added":["bogus"]}}),
        ),
        ("/reinforce", serde_json::json!(false)),
    ] {
        let mut copy = json.clone();
        *copy.pointer_mut(path).unwrap() = bad;
        assert!(
            codec::parse_standalone_json_value(&mode, &copy).is_err(),
            "{copy}"
        );
    }
    for bad in [
        serde_json::json!({"choice":3}),
        serde_json::json!({"choice":-2}),
        serde_json::json!({"choice":null}),
        serde_json::json!({"choice":0,"other":1}),
    ] {
        let mut copy = json.clone();
        copy["blue"]["reinforce"] = bad;
        assert!(codec::parse_standalone_json_value(&mode, &copy).is_err());
    }
    for old in ["reinforce_chosen", "reinforce_choice", "unknown"] {
        let mut copy = json.clone();
        copy["red"][old] = serde_json::json!(0);
        assert!(codec::parse_standalone_json_value(&mode, &copy).is_err());
    }
}
