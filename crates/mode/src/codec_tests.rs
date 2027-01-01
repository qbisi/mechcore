#![cfg(test)]
//! Opt-in regression tests for standard-mode match/standalone codecs,
//! flank rules, and `solve` problem JSON serialization.

use std::collections::BTreeMap;

use mechcore_document::layout::{Experience, OilArea, Position, Standing, UnitSource};
use mechcore_document::r#match::{
    Action, Allowances, Match, MatchFormat, MatchSide, NextIndex, Offers, Opening, OpeningOffer,
    PanelSkill, PoolDelta, ReinforceChoice, Release, SideState, SkillTarget, Source, State,
    StateUnit, Turn, TurnActions, header_value, segments, validate_raw_match_result,
};
use mechcore_document::standalone::{DEFAULT_SEED, StandaloneBody};
use mechcore_document::{names, spelling};
use serde_json::{Value as JsonValue, json};
use yaml_serde::Value as YamlValue;

use super::StandardMode;
use super::codec::{
    canonical_match_yaml, canonical_match_yaml_with, check_flank_round, check_side_board,
    match_problem_json, parse_standalone_json_value, read_match, segment_values_with,
    standalone_is_round_opening, standalone_problem_json, standalone_to_json_value,
};
use super::ledger::RECOVERY_SKILLS;
use super::{opening, project, reinforcement, transition};

fn mode() -> &'static StandardMode {
    StandardMode::test_mechabellum()
}

#[test]
fn flank_round_rules_enforce_round_one_two_and_source() {
    let mode = mode();
    let map = mode.resolve_1v1_map(None).unwrap();
    let state_with = |travelling: bool, source: UnitSource| SideState {
        units: vec![StateUnit {
            type_name: "marksman".into(),
            index: 0,
            value: None,
            level: None,
            exp: None,
            position: Some(Position { x: -310, y: 20 }),
            rotated: None,
            record_position: None,
            record_rotated: None,
            equipments: Vec::new(),
            travelling: Some(travelling),
            source,
            recovered: false,
        }],
        ..Default::default()
    };
    assert!(
        check_flank_round(&state_with(false, UnitSource::Joined), 1, &map, false)
            .unwrap_err()
            .contains("in round 1")
    );
    assert!(
        check_flank_round(&state_with(true, UnitSource::Joined), 1, &map, false)
            .unwrap_err()
            .contains("in round 1")
    );
    assert!(
        check_flank_round(&state_with(false, UnitSource::Joined), 2, &map, false)
            .unwrap_err()
            .contains("first flank deployment")
    );
    assert!(check_flank_round(&state_with(true, UnitSource::Joined), 2, &map, false).is_ok());
    assert!(
        check_flank_round(&state_with(false, UnitSource::Joined), 3, &map, false)
            .unwrap_err()
            .contains("stands on a flank without travelling")
    );
    assert!(check_flank_round(&state_with(false, UnitSource::Legacy), 3, &map, false).is_ok());

    let quick_tp = mode.rules.names.perks.id("quick_teleport").unwrap();
    let supply_spec = mode.rules.names.perks.id("supply_specialist").unwrap();
    let cost_spec = mode
        .rules
        .names
        .perks
        .id("cost_control_specialist")
        .unwrap();
    assert!(
        check_side_board(
            mode,
            &SideState {
                perks: vec![quick_tp, quick_tp],
                ..Default::default()
            },
            false,
        )
        .unwrap_err()
        .contains("quick_teleport (10009) more than once")
    );
    assert!(
        check_side_board(
            mode,
            &SideState {
                perks: vec![supply_spec, cost_spec],
                ..Default::default()
            },
            false,
        )
        .unwrap_err()
        .contains(
            "opening specialists supply_specialist (10002) and cost_control_specialist (20034)"
        )
    );
    assert!(super::rules::battle_skill_area_legal(
        mode,
        100_002,
        &[Position { x: 115, y: 85 }, Position { x: -165, y: -70 }]
    ));
}

#[test]
fn hidden_and_explicit_zero_restore_the_same_level_bar() {
    let mode = mode();
    mode.scope(|| {
        for (level, maximum) in [(1, 450), (2, 1014)] {
            for exp in [String::new(), format!(", exp: 0/{maximum}")] {
                let text = format!("{{name: crawler, index: 8, level: {level}{exp}}}");
                let unit: StateUnit = yaml_serde::from_str(&text).unwrap();
                assert_eq!(
                    unit.exp,
                    Some(Experience {
                        current: 0,
                        maximum
                    })
                );
                assert!(serde_json::to_value(&unit).unwrap().get("exp").is_none());
                assert_eq!(
                    yaml_serde::from_str::<StateUnit>(&yaml_serde::to_string(&unit).unwrap())
                        .unwrap(),
                    unit
                );
            }
        }
    });
}

#[test]
fn actions_and_unit_types_roundtrip_and_refuse_lost_operands() {
    let mode = mode();
    mode.scope(|| {
        for target in [
            "{area: [{x: 10, y: -20}]}",
            "{unit: 4}",
            "{construction: 2}",
        ] {
            let yaml = format!(
                "{{type: release_commander_skill, index: 3, name: missile_strike, target: {target}}}"
            );
            let action: Action = yaml_serde::from_str(&yaml).unwrap();
            let spelled = yaml_serde::to_string(&action).unwrap();
            assert!(!spelled.contains('!'), "{spelled}");
            assert_eq!(yaml_serde::from_str::<Action>(&spelled).unwrap(), action);
        }
        for yaml in [
            "{type: buy_unit}",
            "{type: buy_unit, name: crawler, level: 1}",
            "{type: choose_advance_team, index: 1, name: vortex-fire_badger}",
            "{type: release_commander_skill, index: 0, target: {unit: 4}}",
            "{type: release_commander_skill, index: 0, name: missile_strike, target: !unit 4}",
            "{type: move_unit, index: 0, position: {x: 0, y: 0}, rotated: yes}",
            "{type: upgrade_unit, index: 0, typo: 1}",
            "{type: release_commander_skill, index: 0, name: missile_strike, target: {unknown: 1}}",
            "{type: unknown_action}",
            "{type: unlock_unit, name: 9}",
            "{type: unlock_unit, name: defensive_wall}",
            "{type: buy_unit, name: death_knell, position: {x: 0, y: -160}}",
        ] {
            assert!(yaml_serde::from_str::<Action>(yaml).is_err(), "{yaml}");
        }
    });
}

#[test]
fn loadout_names_roundtrip() {
    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Loadout {
        #[serde(with = "mechcore_document::names::loadout")]
        rows: BTreeMap<i32, Vec<i32>>,
    }
    let mode = mode();
    mode.scope(|| {
        let loadout = Loadout {
            rows: [(2002, vec![72_002]), (31, vec![631])].into(),
        };
        let yaml = yaml_serde::to_string(&loadout).unwrap();
        assert_eq!(
            yaml,
            "rows:\n  vortex:\n  - grid_integration\n  mountain:\n  - saturation_bombardment\n"
        );
        assert_eq!(yaml_serde::from_str::<Loadout>(&yaml).unwrap(), loadout);
    });
}

#[test]
fn every_action_reads_back_what_it_writes() {
    let mode = mode();
    let at = Position { x: 10, y: -20 };
    let samples = [
        Action::ChooseReinforceItem {
            index: 4,
            id: ReinforceChoice::Refund(50),
        },
        Action::ChooseReinforceItem {
            index: 2,
            id: ReinforceChoice::Card(1_305_003),
        },
        Action::ChooseAdvanceTeam {
            index: 1,
            id: 9910,
            specialist: 20005,
        },
        Action::BuyUnit {
            unit: 2,
            position: Some(at),
            rotated: true,
        },
        Action::BuyUnit {
            unit: 2,
            position: Some(at),
            rotated: false,
        },
        Action::BuyUnit {
            unit: 2,
            position: None,
            rotated: false,
        },
        Action::UpgradeUnit { index: 0 },
        Action::UnlockUnit { unit: 9 },
        Action::UpgradeTechnology { unit: 2, tech: 702 },
        Action::ActiveBlueprint { id: 5 },
        Action::ActiveEnergyTowerSkill { skill: 1 },
        Action::StrengthenTower { tower: 1 },
        Action::UseEquipment {
            equipment: 13_030_001,
            index: 0,
        },
        Action::MoveUnit {
            index: 0,
            position: at,
            rotated: true,
        },
        Action::ReleaseCommanderSkill {
            index: 0,
            id: 300_001,
            target: SkillTarget::Area(vec![at]),
        },
        Action::ReleaseCommanderSkill {
            index: 0,
            id: 300_001,
            target: SkillTarget::Unit(4),
        },
        Action::ReleaseCommanderSkill {
            index: 0,
            id: 300_001,
            target: SkillTarget::Construction(2),
        },
        Action::ReleaseContraption {
            contraption: 10_001,
            position: at,
        },
        Action::Concede,
    ];
    mode.scope(|| {
        for action in samples {
            let value = yaml_serde::to_value(&action).unwrap();
            let spelled = spelling::document(&value).unwrap();
            assert_eq!(
                yaml_serde::from_str::<Action>(&spelled).unwrap(),
                action,
                "{spelled}"
            );
        }
    });
}

#[test]
fn structured_offers_validate_and_roundtrip() {
    let mode = mode();

    let state_str = |offers: &str| {
        format!(
            "random_state: [1, 2, 3, 4]\nmode_state: {{reinforce: {{offers: {offers}}}}}\nblue: {{random_state: [1, 2, 3, 4], reactor_core: 0, supply: 0, unlocked_units: [], \
                 tower_strengthen_levels: [], next_index: {{unit: 0, contraption: 0}}, units: []}}\n\
                 red: {{random_state: [1, 2, 3, 4], reactor_core: 0, supply: 0, unlocked_units: [], tower_strengthen_levels: [], \
                 next_index: {{unit: 0, contraption: 0}}, units: []}}\n"
        )
    };
    let parse = |text: &str| {
        super::codec::read_round_state(mode, yaml_serde::from_str(text).unwrap(), 42, true)
    };
    let read: State = parse(&format!(
        "round: 2\n{}",
        state_str(
            "[{type: equipment, name: photon_coating, cost: 0}, \
              {type: commander_skill, name: missile_strike, cost: 50}, \
              {type: supply, name: refund_150, cost: -150}]",
        )
    ))
    .unwrap();
    assert_eq!(
        read.reinforce_offers,
        Some(Offers {
            dealt: vec![1_305_003, 300_001],
            refund: 150
        })
    );
    let written = mode
        .scope(|| yaml_serde::to_value(read.reinforce_offers.as_ref().unwrap()))
        .unwrap();
    assert_eq!(
        mode.scope(|| mechcore_document::r#match::decode_offers(written, 2))
            .unwrap(),
        read.reinforce_offers.unwrap()
    );

    let unit_yaml = format!(
        "kind: state\nround: 2\n{}",
        state_str(
            "[{type: perk, name: super_supply_enhancement, cost: 250}, \
                  {type: variant, name: phoenix.mass_produced, cost: 0}, \
                  {type: unit, name: rhino_1x_lv1, unit: rhino, level: 1, squads: 1, cost: 50}, \
                  {type: supply, name: refund_200, cost: -200}]"
        )
    );
    let unit_state: State = parse(&unit_yaml).unwrap();
    let phoenix_mp = mode
        .rules
        .ids
        .variant_id("phoenix", "mass_produced")
        .unwrap();
    assert_eq!(
        unit_state.reinforce_offers,
        Some(Offers {
            dealt: vec![10_003, phoenix_mp, 102_115],
            refund: 200
        })
    );

    for refused in [
        "[]",
        "[{type: supply, name: refund_-1, cost: 1}]",
        "[{type: supply, name: refund_50, cost: 50}]",
        "[{type: equipment, name: photon_coating, cost: 0}]",
        "[{type: equipment, name: photon_coating, cost: 50}, {type: supply, name: refund_50, cost: -50}]",
        "[{type: officer, name: super_supply_enhancement, cost: 250}, {type: supply, name: refund_50, cost: -50}]",
        "[{type: perk, name: phoenix.mass_produced, cost: 0}, {type: supply, name: refund_50, cost: -50}]",
        "[{type: variant, name: super_supply_enhancement, cost: 250}, {type: supply, name: refund_50, cost: -50}]",
    ] {
        assert!(
            parse(&format!("round: 2\n{}", state_str(refused))).is_err(),
            "{refused}"
        );
    }
}

#[test]
fn equipment_slots_reject_recovery_tombstones() {
    let mode = mode();
    mode.scope(||{
        let unit: StateUnit = yaml_serde::from_str(
            "{name: crawler, index: 0, position: {x: 0, y: -160}, equipments: [heavy_armor, laser_sights]}",
        )
        .unwrap();
        let equip_exp = mode.rules.names.perks.id("equipment_expansion").unwrap();
        let side = SideState {
            perks: vec![equip_exp],
            equipments: vec![13_030_001, 13_030_001],
            units: vec![unit],
            ..Default::default()
        };
        check_side_board(mode, &side, false).unwrap();
        let tombstone = StateUnit {
            recovered: true,
            position: None,
            equipments: vec![13_030_001],
            ..side.units[0].clone()
        };
        let invalid = SideState {
            battle_skills: vec![PanelSkill {
                index: 0,
                id: RECOVERY_SKILLS[0],
                cooldown: 0,
                standing: Vec::new(),
                release: Some(Release {
                    order: None,
                    target: SkillTarget::Unit(0),
                }),
            }],
            units: vec![tombstone],
            ..Default::default()
        };
        assert!(
            check_side_board(mode, &invalid, false)
                .unwrap_err()
                .contains("recovery tombstone")
        );
    });
}

const HEADER: &str =
    "kind: match\nsource: simulator\nreinforce: true\nmax_round: 40\nmap_id: 1021\nseed: 1\n";
const OPENING_STATE: &str = "---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n";
const OPENING: &str = "---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n---\nkind: action\nround: 0\nblue: []\nred: []\n";

fn state_seg(round: i32, blue_core: i32) -> String {
    format!(
        "---\nkind: state\nround: {round}\nblue: {{reactor_core: {blue_core}}}\nred: {{reactor_core: 4800}}\n"
    )
}

fn actions_seg(round: i32, red: &str) -> String {
    format!("---\nkind: action\nround: {round}\nblue: []\nred: {red}\n")
}

fn parse_stream(
    mode: &StandardMode,
    stream: &str,
) -> Result<mechcore_document::r#match::Segments, String> {
    let parsed = segments(stream.as_bytes())?.expect("a match stream");
    if let Some(ref raw_result) = parsed.result
        && parsed.header.get("max_round").is_none()
    {
        let map_id = parsed
            .header
            .get("map_id")
            .and_then(YamlValue::as_i64)
            .and_then(|id| i32::try_from(id).ok())
            .ok_or("a result requires a map_id")?;
        let max_round = opening::max_round(mode, map_id)?;
        let _ = validate_raw_match_result(raw_result, max_round)?;
    }
    Ok(parsed)
}

#[test]
fn match_stream_grammar_build_ratings_and_results() {
    let mode = mode();
    let input = b"kind: match\nsource: simulator\nreinforce: true\nmax_round: 40\nmap_id: 1021\nseed: 1\nblue: {elo_score: 1448, tech_loadout: {}}\nred: {tech_loadout: {}}\n---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n---\nkind: action\nround: 0\nblue: []\nred: []\n";
    let game = read_match(mode, input).unwrap().unwrap();
    assert_eq!(game.blue.elo_score, Some(1448));
    let written = canonical_match_yaml(mode, &game).unwrap();
    let header = segment_values_with(mode, &game, MatchFormat::Compact)
        .unwrap()
        .remove(0);
    assert_eq!(header["build"].as_str(), mode.rules.compat_build());
    assert_eq!(read_match(mode, written.as_bytes()).unwrap().unwrap(), game);
    mode.scope(|| {
        let h = header_value(&game).unwrap();
        assert_eq!(h["blue"]["elo_score"].as_i64(), Some(1448));
    });
    let foreign = written.replace(
        &format!("build: {}", mode.rules.build_or_empty()),
        "build: another-version",
    );
    assert!(
        read_match(mode, foreign.as_bytes())
            .unwrap_err()
            .contains("unsupported game build")
    );

    // Final results & round limits.
    let limit_stream = format!(
        "kind: match\nsource: simulator\nreinforce: true\nmap_id: 1012\nseed: 1\n{}{}---\nkind: result\nround: 13\nwinner: draw\nblue: {{reactor_core: 402}}\nred: {{reactor_core: 12}}\n",
        state_seg(13, 402),
        actions_seg(13, "[]"),
    );
    assert!(parse_stream(mode, &limit_stream).is_ok());
    assert!(parse_stream(mode, &limit_stream.replace("map_id: 1012", "map_id: 1011")).is_err());
    assert!(
        parse_stream(
            mode,
            &limit_stream.replace("map_id: 1012\n", "map_id: 1011\nmax_round: 13\n")
        )
        .is_ok()
    );
    assert!(parse_stream(mode, &limit_stream.replace("winner: draw", "winner: blue")).is_err());

    // Stream endings, concession, destroyed core, releases.
    assert!(parse_stream(mode, &format!("{HEADER}{OPENING_STATE}")).is_ok());
    let conceded = format!(
        "{HEADER}{OPENING}{}{}",
        state_seg(1, 4800),
        actions_seg(1, "[{type: concede}]")
    );
    assert!(parse_stream(mode, &conceded).is_ok());
    assert!(
        parse_stream(mode, &format!("{conceded}{}", state_seg(2, 4800)))
            .unwrap_err()
            .contains("follows a concession")
    );
    let ended = format!(
        "{HEADER}{OPENING}{}{}{}",
        state_seg(1, 4800),
        actions_seg(1, "[]"),
        state_seg(2, 0)
    );
    assert!(parse_stream(mode, &ended).is_ok());
    assert!(
        parse_stream(mode, &format!("{ended}{}", actions_seg(2, "[]")))
            .unwrap_err()
            .contains("follows a destroyed reactor core")
    );
}

#[test]
fn opening_offer_core_modify_validation() {
    let mode = mode();
    let pred = opening::predict(mode, 12345, 1012).unwrap();
    mode.scope(|| {
        let offer = pred.deal.blue[0];
        let expected_modify = offer.core_modify().unwrap();
        let text = yaml_serde::to_string(&offer).unwrap();
        assert_eq!(yaml_serde::from_str::<OpeningOffer>(&text).unwrap(), offer);
        let wrong = text.replace(
            &format!("core_modify: {expected_modify}"),
            &format!("core_modify: {}", expected_modify + 100),
        );
        assert!(yaml_serde::from_str::<OpeningOffer>(&wrong).is_err());
    });
}

#[test]
fn loadouts_and_expanded_reinforce_pool_roundtrip() {
    let mode = mode();
    let initial = reinforcement::initial_members(mode, 7).unwrap();
    let group1 = [30101, 30102, 30104, 30105];
    let removed = *group1.iter().find(|id| initial.contains(id)).unwrap();
    let added = *group1.iter().find(|id| !initial.contains(id)).unwrap();
    let side = || MatchSide {
        name: "side".into(),
        elo_score: None,
        opening: Opening {
            choose: None,
            offers: Vec::new(),
        },
        constructions: Vec::new(),
        tech_loadout: mode.economy.unit_technologies(),
        reactor_core: Some(4500),
        seed: None,
    };
    let side_state = || SideState {
        random_state: [1, 2, 3, 4],
        reactor_core: 4500,
        supply: 200,
        shop: Allowances {
            buys_remaining: 2,
            unlocks_remaining: 1,
            contraptions_remaining: 8,
        },
        next_index: NextIndex {
            unit: 0,
            contraption: 0,
        },
        tower_strengthen_levels: vec![0, 0],
        ..Default::default()
    };
    let game = Match {
        has_opening: true,
        game_build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce: true,
        max_round: 40,
        map_id: 1001,
        seed: 7,
        blue: side(),
        red: side(),
        turns: vec![
            Turn {
                round: 1,
                state: State {
                    random_state: [1, 2, 3, 4],
                    reinforce_pool: PoolDelta::default(),
                    reinforce_offers: None,
                    blue: side_state(),
                    red: side_state(),
                },
                actions: TurnActions::default(),
            },
            Turn {
                round: 2,
                state: State {
                    random_state: [5, 6, 7, 8],
                    reinforce_pool: PoolDelta {
                        removed: vec![removed],
                        added: vec![added],
                    },
                    reinforce_offers: None,
                    blue: side_state(),
                    red: side_state(),
                },
                actions: TurnActions::default(),
            },
        ],
        result: None,
    };
    let compact = canonical_match_yaml(mode, &game).unwrap();
    assert!(compact.contains("tech_loadout: full"));
    assert_eq!(read_match(mode, compact.as_bytes()).unwrap().unwrap(), game);
    let expanded = canonical_match_yaml_with(mode, &game, MatchFormat::Expanded).unwrap();
    assert_eq!(expanded.matches("pool: [").count(), 3);
    assert_eq!(
        read_match(mode, expanded.as_bytes()).unwrap().unwrap(),
        game
    );

    let first_card = mode.scope(|| names::card_name(initial[0]).unwrap());
    let second_card = mode.scope(|| names::card_name(initial[1]).unwrap());
    assert!(
        read_match(
            mode,
            expanded
                .replace(
                    &format!("[{first_card}, {second_card}"),
                    &format!("[{second_card}, {first_card}")
                )
                .as_bytes()
        )
        .is_err()
    );
}

#[test]
fn standalone_states_problem_json_and_battle_skill_sub_effects_roundtrip() {
    let mode = mode();
    let large_word = u64::MAX - 42;
    let doc = json!({
        "kind": "state",
        "round": 1,
        "seed": 7,
        "random_state": [large_word, 2, 3, 4],
        "blue": {
            "reactor_core": 4500,
            "supply": 200,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -50}}]
        },
        "red": {
            "reactor_core": 4500,
            "supply": 200,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "arclight", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}]
        }
    });
    let parsed = parse_standalone_json_value(mode, &doc).unwrap();
    assert!(standalone_is_round_opening(mode, &parsed));
    let expanded = standalone_to_json_value(mode, &parsed, MatchFormat::Expanded, false).unwrap();
    assert_eq!(expanded["random_state"][0].as_u64(), Some(large_word));
    let reparsed = parse_standalone_json_value(mode, &expanded).unwrap();
    assert_eq!(
        standalone_to_json_value(mode, &reparsed, MatchFormat::Expanded, false).unwrap(),
        expanded
    );
    let prob = standalone_problem_json(mode, &parsed, Some("s:1")).unwrap();
    assert!(prob["state"]["blue"]["tech_loadout"].is_object());
    assert_eq!(prob["ref"], "s:1");

    // Reject zero random_state, negative shop, round 1 offers, bad round 0 offers.
    let bad_zero = json!({
        "kind": "state", "round": 1, "random_state": [0, 0, 0, 0],
        "blue": {"reactor_core": 4500, "supply": 200, "next_index": {"unit": 0, "contraption": 0}, "units": []},
        "red": {"reactor_core": 4500, "supply": 200, "next_index": {"unit": 0, "contraption": 0}, "units": []}
    });
    assert!(parse_standalone_json_value(mode, &bad_zero).is_err());

    let bad_r0 = json!({
        "kind": "state", "round": 0,
        "blue": {"reactor_core": 4500, "offers": [], "constructions": []},
        "red": {"reactor_core": 4500, "offers": [], "constructions": []}
    });
    assert!(parse_standalone_json_value(mode, &bad_r0).is_err());

    // Omitted tower levels default to [0, 0] and explicit empty fails.
    let StandaloneBody::Round(ref r) = parsed.body else {
        panic!("expected round state");
    };
    assert_eq!(r.state.blue.tower_strengthen_levels, vec![0, 0]);
    let mut explicit_empty = doc;
    explicit_empty["blue"]["tower_strengthen_levels"] = json!([]);
    assert!(parse_standalone_json_value(mode, &explicit_empty).is_err());
    assert_eq!(DEFAULT_SEED, 1);
}

#[test]
fn match_problem_json_normalizes_history_and_round_zero() {
    let mode = mode();
    let pred = opening::predict(mode, 7, 1001).unwrap();
    let opened_side = SideState {
        random_state: [1, 2, 3, 4],
        reactor_core: 4500,
        supply: 200,
        unlocked_units: vec![6],
        ..Default::default()
    };
    let mut blue_end = opened_side.clone();
    blue_end.supply = 100;
    let r#match = Match {
        has_opening: true,
        game_build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce: true,
        max_round: 13,
        map_id: 1001,
        seed: 7,
        blue: MatchSide {
            name: "B".into(),
            elo_score: None,
            opening: Opening {
                choose: Some(0),
                offers: pred.deal.blue.clone(),
            },
            constructions: pred.constructions.blue.clone(),
            tech_loadout: mode.economy.unit_technologies(),
            reactor_core: Some(4500),
            seed: Some(101),
        },
        red: MatchSide {
            name: "R".into(),
            elo_score: None,
            opening: Opening {
                choose: Some(0),
                offers: pred.deal.red.clone(),
            },
            constructions: pred.constructions.red.clone(),
            tech_loadout: mode.economy.unit_technologies(),
            reactor_core: Some(4500),
            seed: Some(102),
        },
        turns: vec![
            Turn {
                round: 1,
                state: State {
                    random_state: [1, 2, 3, 4],
                    reinforce_pool: PoolDelta::default(),
                    reinforce_offers: None,
                    blue: opened_side.clone(),
                    red: opened_side.clone(),
                },
                actions: TurnActions {
                    blue: vec![Action::BuyUnit {
                        unit: 6,
                        position: Some(Position { x: 0, y: -120 }),
                        rotated: false,
                    }],
                    red: vec![],
                },
            },
            Turn {
                round: 2,
                state: State {
                    random_state: [5, 6, 7, 8],
                    reinforce_pool: PoolDelta::default(),
                    reinforce_offers: None,
                    blue: blue_end,
                    red: opened_side,
                },
                actions: TurnActions::default(),
            },
        ],
        result: None,
    };
    let p0 = match_problem_json(mode, &r#match, 0, Some("solve:r0")).unwrap();
    assert_eq!(p0["ref"], "solve:r0");
    assert!(p0.get("history").is_none());
    assert!(p0["state"]["mode_state"]["reinforce"]["pool"].is_array());
    let reparsed_r0 = parse_standalone_json_value(mode, &p0["state"]).unwrap();
    assert!(standalone_is_round_opening(mode, &reparsed_r0));

    let p2 = match_problem_json(mode, &r#match, 2, None).unwrap();
    let h1_blue = p2["history"][1]["actions"]["blue"].as_array().unwrap();
    assert_eq!(h1_blue.len(), 2);
    assert_eq!(h1_blue[0]["type"], "buy_unit");
    assert!(h1_blue[0].get("position").is_none());
    assert_eq!(h1_blue[1]["type"], "move_unit");
}

#[test]
fn chained_projection_and_expanded_sub_effects_preserve_invariants() {
    let mode = mode();
    let initial: SideState = mode.scope(|| {
        SideState {
            supply: 500,
            unlocked_units: vec![6],
            techs: vec![1606],
            next_index: NextIndex {
                unit: 2,
                contraption: 0,
            },
            units: vec![
                serde_json::from_value(json!({
                    "name": "wasp", "index": 0, "value": 100, "position": {"x": 0, "y": -100}
                }))
                .unwrap(),
                serde_json::from_value(json!({
                    "name": "marksman", "index": 1, "value": 100, "source": "delivered", "position": {"x": 40, "y": -100}
                }))
                .unwrap(),
            ],
            ..Default::default()
        }
    });
    let opening = State {
        blue: initial.clone(),
        ..Default::default()
    };
    let mut after_step1 = transition::deployed(
        mode,
        &initial,
        &[Action::MoveUnit {
            index: 0,
            position: Position { x: 40, y: -140 },
            rotated: false,
        }],
        false,
        None,
    )
    .unwrap();
    project::record_legacy_pose(&initial, &mut after_step1);
    let mid_state = State {
        blue: after_step1.clone(),
        ..Default::default()
    };
    let mut after_step2 = transition::deployed(
        mode,
        &after_step1,
        &[Action::MoveUnit {
            index: 0,
            position: Position { x: 80, y: -140 },
            rotated: false,
        }],
        false,
        None,
    )
    .unwrap();
    project::record_legacy_pose(&after_step1, &mut after_step2);
    let end_state = State {
        blue: after_step2,
        ..Default::default()
    };
    assert_eq!(
        project::project_standalone(
            mode,
            &opening,
            &end_state,
            2,
            mode.rules.build_or_empty(),
            Some(1001),
            Some(7)
        )
        .unwrap(),
        project::project_standalone(
            mode,
            &mid_state,
            &end_state,
            2,
            mode.rules.build_or_empty(),
            Some(1001),
            Some(7)
        )
        .unwrap()
    );
}

#[test]
fn standalone_expanded_battle_skill_sub_effects_roundtrip() {
    let mode = mode();
    let skill_doc: JsonValue = json!({
        "kind": "state",
        "round": 4,
        "seed": 11,
        "blue": {
            "reactor_core": 4000,
            "supply": 300,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}],
            "battle_skills": [
                {"index": 0, "name": "lightning_storm", "cooldown": 0, "release": {"order": 0, "target": {"area": [{"x": 20, "y": 140}]}}},
                {"index": 1, "name": "sticky_oil_bomb", "cooldown": 1, "standing": [{"control_points": [{"x": -20, "y": 40}, {"x": 40, "y": 40}]}]}
            ]
        },
        "red": {
            "reactor_core": 4000,
            "supply": 300,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}]
        }
    });
    let parsed = parse_standalone_json_value(mode, &skill_doc).unwrap();
    let expanded = standalone_to_json_value(mode, &parsed, MatchFormat::Expanded, false).unwrap();
    assert_eq!(
        expanded["blue"]["battle_skills"][0]["release"]["sub_effects"]
            .as_array()
            .unwrap()
            .len(),
        30
    );
    assert!(
        expanded["blue"]["battle_skills"][1]["standing"][0]
            .get("sub_effects")
            .is_none()
    );
    assert_eq!(
        parse_standalone_json_value(mode, &expanded).unwrap(),
        parsed
    );

    let mut bad_tick = expanded;
    bad_tick["blue"]["battle_skills"][0]["release"]["sub_effects"][0]["tick"] = json!(999);
    assert!(parse_standalone_json_value(mode, &bad_tick).is_err());
}

#[test]
fn match_expanded_standing_oil_rejects_sub_effects() {
    let mode = mode();
    let oil_id = mode.rules.standing_oil_skills()[0];
    let oil_side = SideState {
        random_state: [1, 2, 3, 4],
        reactor_core: 4000,
        tower_strengthen_levels: vec![0, 0],
        battle_skills: vec![PanelSkill {
            index: 0,
            id: oil_id,
            cooldown: 1,
            standing: vec![Standing::Oil(OilArea {
                control_points: vec![Position { x: -30, y: 20 }, Position { x: 30, y: 20 }],
                grid_rows: BTreeMap::new(),
            })],
            release: None,
        }],
        ..Default::default()
    };
    let mut game = Match {
        has_opening: false,
        game_build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce: false,
        max_round: 10,
        map_id: 1021,
        seed: 7,
        blue: MatchSide {
            name: "blue".into(),
            elo_score: None,
            opening: Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: BTreeMap::new(),
            reactor_core: None,
            seed: None,
        },
        red: MatchSide {
            name: "red".into(),
            elo_score: None,
            opening: Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: BTreeMap::new(),
            reactor_core: None,
            seed: None,
        },
        turns: vec![Turn {
            round: 1,
            state: State {
                random_state: [1, 2, 3, 4],
                reinforce_pool: PoolDelta::default(),
                reinforce_offers: None,
                blue: oil_side.clone(),
                red: oil_side,
            },
            actions: TurnActions::default(),
        }],
        result: None,
    };
    game.turns[0].state.blue.shop = Allowances {
        buys_remaining: 2,
        unlocks_remaining: 1,
        contraptions_remaining: 8,
    };
    game.turns[0].state.red.shop = game.turns[0].state.blue.shop.clone();
    let exp_yaml = canonical_match_yaml_with(mode, &game, MatchFormat::Expanded).unwrap();
    assert!(!exp_yaml.contains("sub_effects:"));
    assert_eq!(
        read_match(mode, exp_yaml.as_bytes()).unwrap().unwrap(),
        game
    );
    let tampered = exp_yaml.replace(
        "control_points: [{x: -30, y: 20}, {x: 30, y: 20}]",
        "control_points: [{x: -30, y: 20}, {x: 30, y: 20}]\n      sub_effects: []",
    );
    assert!(read_match(mode, tampered.as_bytes()).is_err());
}
