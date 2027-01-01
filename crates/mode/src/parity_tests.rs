//! Zero-pack in-memory parity and fail-closed boundary tests for `mechcore-mode`.
//!
//! Runs strictly on `mechcore_modpack::testing::sandbox_pack()` and mutated
//! in-memory `ModPack` fixtures with ZERO disk pack reads and ZERO mode TLS.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use mechcore_document::layout::{
    BattleSkillEntry, Experience, OilArea, Position, Standing, StandingBattleSkill, Team,
    UnitSource,
};
use mechcore_document::r#match::{
    Action, FinalCore, Match, MatchFormat, MatchResult, MatchSide, NextIndex, Offers, Opening,
    PanelSkill, PoolDelta, ReinforceChoice, SideState, SkillTarget, Source, State, StateUnit, Turn,
    TurnActions, Winner,
};
use mechcore_document::{
    OutcomeSide, ShieldOutcome, ShieldSource, UnitOutcome, compile_layout_with,
    parse_layout_yaml_with,
};
use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{
    Effect, FacilityUpgradeSpec, PackRules, PerkEconomySpec, PerkSpec, ScalarOrByLevel,
    StatModifiersEffect, StructureSpec, VariantSpec,
};

use super::StandardMode;
use super::codec::{
    canonical_match_yaml, canonical_match_yaml_with, check_flank_round, check_side_board,
    parse_standalone_json_value, parse_standalone_yaml_bytes, read_match, read_match_with_segments,
    standalone_from_match_round, standalone_is_round_opening, standalone_to_json_value,
};
use super::migrate::{adapt_match_all_rounds, migrate_match_turn_with_report};
use super::opening;
use super::project;
use super::reinforcement;
use super::rules::{BoardGeometry, SideDeployer, evaluate_match_result};
use super::transition::{self, Unsettled};

fn add_opening_and_reinforcement_variety(rules: &mut PackRules) {
    // Ensure price tier 100 has 3 distinct units (trooper, sniper, scout) so
    // DIFFERENT_UNIT_FLOOR (3) is always satisfiable across 4 opening offers.
    let scout = rules.units["trooper"].clone();
    rules.units.insert("scout".to_owned(), scout);
    let mut extra_opening = String::new();
    for idx in 1..=7 {
        let slug = format!("open_spec_{idx}");
        rules.perks.insert(
            slug.clone(),
            PerkSpec {
                core_hp_delta: Some(0),
                supply: None,
                economy: None,
                grants: Vec::new(),
                filter: None,
                deferred: false,
                effects: Vec::new(),
            },
        );
        writeln!(extra_opening, "    mode.opening.add_specialist({slug:?})").unwrap();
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
            extra_opening,
            "    mode.opening.add_starter(\"starter_{idx}\", [{u1:?}, {u2:?}], core_hp_delta = 0)"
        )
        .unwrap();
    }
    let scripts = &mut rules.modes.get_mut("standard").unwrap().scripts;
    scripts
        .get_mut("opening.star")
        .unwrap()
        .push_str(&extra_opening);
    scripts
        .get_mut("reinforcements.star")
        .unwrap()
        .push_str("    mode.reinforcements.set_weights(3, [100, 0, 0, 0])\n");
}

fn rich_sandbox_mode() -> Arc<StandardMode> {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);

    // Add two mutually exclusive unit-owned variants on `trooper` (auto-grouped
    // by owning unit, level 1 from supply=0), a level-1 perk, and an upgrade
    // chain (tier 1 -> tier 2) so all mode paths exercise cleanly in memory.
    let trooper = rules.units.get_mut("trooper").unwrap();
    trooper.variants.insert(
        "alpha".to_owned(),
        VariantSpec {
            supply: Some(0),
            ..VariantSpec::default()
        },
    );
    trooper.variants.insert(
        "beta".to_owned(),
        VariantSpec {
            supply: Some(0),
            ..VariantSpec::default()
        },
    );
    rules.perks.insert(
        "slot_expander".to_owned(),
        PerkSpec {
            core_hp_delta: None,
            supply: Some(0),
            economy: Some(PerkEconomySpec {
                equipment_slots: 1,
                ..PerkEconomySpec::default()
            }),
            grants: Vec::new(),
            filter: None,
            deferred: false,
            effects: Vec::new(),
        },
    );
    if let StructureSpec::Tower { upgrades, .. } =
        rules.structures.get_mut("research_center").unwrap()
    {
        upgrades.insert(
            "tier_one".to_owned(),
            FacilityUpgradeSpec {
                supply: 100,
                successor: Some("tier_two".to_owned()),
                grants: Vec::new(),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.1)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
        upgrades.insert(
            "tier_two".to_owned(),
            FacilityUpgradeSpec {
                supply: 200,
                successor: None,
                grants: Vec::new(),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.25)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
    }

    add_opening_and_reinforcement_variety(rules);
    rules.build = Some("1.0.0".to_owned());

    let compiled = CompiledRules::from_rules(Arc::new(rules.clone()), None).unwrap();
    Arc::new(StandardMode::from_compiled_rules(compiled).unwrap())
}

fn build_r1_match(mode: &StandardMode, seed: i32) -> (Match, PoolDelta, SideState) {
    let map_id = mode.default_map_id();
    let pred = opening::predict(mode, seed, map_id).unwrap();
    assert_eq!(pred.deal.blue.len(), opening::CHOOSE_COUNT);
    assert_eq!(pred.deal.red.len(), opening::CHOOSE_COUNT);

    let before = transition::before_opening(
        mode.opening_reactor_core(map_id, 0).unwrap(),
        pred.constructions.blue.clone(),
    );
    let pick = pred.deal.blue[0];
    let r0_action = Action::ChooseAdvanceTeam {
        index: 0,
        id: pick.team,
        specialist: pick.specialist,
    };
    let r1_blue = transition::predict(mode, 0, &before, &[r0_action], false, None, None).unwrap();
    assert_eq!(r1_blue.perks, vec![pick.specialist]);
    assert_ne!(r1_blue.units.len(), 0);

    let initial = reinforcement::initial_members(mode, seed).unwrap();
    let alpha = mode.rules.ids.variant_id("trooper", "alpha").unwrap();
    let beta = mode.rules.ids.variant_id("trooper", "beta").unwrap();
    let (in_pool, out_pool) = if initial.contains(&alpha) {
        (alpha, beta)
    } else {
        (beta, alpha)
    };
    let delta = PoolDelta {
        removed: vec![in_pool],
        added: vec![out_pool],
    };

    let mut r1_state = State {
        random_state: [0; 4],
        reinforce_pool: delta.clone(),
        reinforce_offers: None,
        blue: r1_blue.clone(),
        red: r1_blue.clone(),
    };
    r1_state.blue.random_state = [11, 22, 33, 44];
    r1_state.red.random_state = [55, 66, 77, 88];
    let mut game = Match {
        has_opening: true,
        game_build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce: true,
        max_round: mode.opening_max_round(map_id).unwrap(),
        map_id,
        seed,
        blue: MatchSide {
            name: "blue".into(),
            elo_score: None,
            opening: Opening {
                choose: Some(0),
                offers: pred.deal.blue,
            },
            constructions: pred.constructions.blue,
            tech_loadout: mode.economy.unit_technologies(),
            reactor_core: Some(mode.opening_reactor_core(map_id, 0).unwrap()),
            seed: Some(101),
        },
        red: MatchSide {
            name: "red".into(),
            elo_score: None,
            opening: Opening {
                choose: Some(0),
                offers: pred.deal.red,
            },
            constructions: pred.constructions.red,
            tech_loadout: mode.economy.unit_technologies(),
            reactor_core: Some(mode.opening_reactor_core(map_id, 1).unwrap()),
            seed: Some(102),
        },
        turns: vec![Turn {
            round: 1,
            state: r1_state,
            actions: TurnActions::default(),
        }],
        result: Some(MatchResult {
            round: 1,
            winner: Winner::Blue,
            blue: FinalCore { reactor_core: 4000 },
            red: FinalCore { reactor_core: -100 },
        }),
    };
    game.turns[0].state.open_reinforcement();
    let init_yaml = canonical_match_yaml(mode, &game).unwrap();
    let init_stated = mode.stated_match(init_yaml.as_bytes()).unwrap().unwrap();
    let r1_dealt = reinforcement::deal_checkpoint(mode, &init_stated).unwrap();
    game.turns[0].state.random_state = r1_dealt.checkpoint.random_state;
    (game, delta, r1_blue)
}

#[test]
fn opening_reinforcement_pool_roundtrip_preserves_streams() {
    let mode = rich_sandbox_mode();
    let seed = 42;
    let (game, delta, r1_blue) = build_r1_match(&mode, seed);
    let expanded = reinforcement::expand_pool(&mode, seed, &delta).unwrap();
    let recompacted = reinforcement::compact_pool(&mode, seed, &expanded).unwrap();
    assert_eq!(recompacted, delta);

    let mut match_from_delta = game;
    match_from_delta.result = None;
    match_from_delta.turns.push(Turn {
        round: 2,
        state: State {
            random_state: [0; 4],
            reinforce_pool: PoolDelta::default(),
            reinforce_offers: None,
            blue: r1_blue.clone(),
            red: r1_blue,
        },
        actions: TurnActions::default(),
    });
    let mut match_from_expanded = match_from_delta.clone();
    match_from_expanded.turns[0].state.reinforce_pool = recompacted;

    let stated_a = mode
        .stated_match(
            canonical_match_yaml(&mode, &match_from_delta)
                .unwrap()
                .as_bytes(),
        )
        .unwrap()
        .unwrap();
    let stated_b = mode
        .stated_match(
            canonical_match_yaml_with(&mode, &match_from_expanded, MatchFormat::Expanded)
                .unwrap()
                .as_bytes(),
        )
        .unwrap()
        .unwrap();
    let round2_a = reinforcement::deal_checkpoint(&mode, &stated_a).unwrap();
    let round2_b = reinforcement::deal_checkpoint(&mode, &stated_b).unwrap();
    assert_eq!(round2_a, round2_b);
    let r2_offers = round2_a.offers.as_ref().expect("round 2 unit offers");
    assert_eq!(r2_offers.dealt.len(), 4);
    let decline = Action::ChooseReinforceItem {
        index: i32::try_from(r2_offers.dealt.len()).unwrap(),
        id: ReinforceChoice::Refund(r2_offers.refund),
    };

    // Advance to round 3 (ordinary round) from round 2 checkpoint and verify parity.
    let mut r3_delta = match_from_delta;
    r3_delta.turns[1].state.reinforce_offers = round2_a.offers;
    round2_a.checkpoint.write_to(&mut r3_delta.turns[1].state);
    r3_delta.turns[1].state.open_reinforcement();
    r3_delta.turns[1].actions = TurnActions {
        blue: vec![decline.clone()],
        red: vec![decline],
    };
    r3_delta.turns.push(Turn {
        round: 3,
        state: r3_delta.turns[0].state.clone(),
        actions: TurnActions::default(),
    });
    let r3_stated_a = mode
        .stated_match(canonical_match_yaml(&mode, &r3_delta).unwrap().as_bytes())
        .unwrap()
        .unwrap();
    let r3_stated_b = mode
        .stated_match(
            canonical_match_yaml_with(&mode, &r3_delta, MatchFormat::Expanded)
                .unwrap()
                .as_bytes(),
        )
        .unwrap()
        .unwrap();
    let round3_a = reinforcement::deal_checkpoint(&mode, &r3_stated_a).unwrap();
    let round3_b = reinforcement::deal_checkpoint(&mode, &r3_stated_b).unwrap();
    assert_eq!(round3_a, round3_b);
    assert_eq!(
        round3_a
            .offers
            .as_ref()
            .expect("round 3 ordinary offers")
            .dealt
            .len(),
        4
    );
}

#[test]
fn match_and_standalone_compact_expanded_roundtrip() {
    let mode = rich_sandbox_mode();
    let (game, _, _) = build_r1_match(&mode, 42);
    let compact = canonical_match_yaml(&mode, &game).unwrap();
    let expanded_yaml = canonical_match_yaml_with(&mode, &game, MatchFormat::Expanded).unwrap();
    let (parsed_compact, segs) = read_match_with_segments(&mode, compact.as_bytes())
        .unwrap()
        .unwrap();
    let parsed_expanded = read_match(&mode, expanded_yaml.as_bytes())
        .unwrap()
        .unwrap();
    assert_eq!(parsed_compact, parsed_expanded);
    assert_eq!(segs.header["kind"], "match");
    assert_eq!(segs.rounds.len(), 1);
    assert_eq!(parsed_compact.result, game.result);

    let standalone = standalone_from_match_round(&mode, &parsed_compact, 1).unwrap();
    assert!(standalone_is_round_opening(&mode, &standalone));
    let json_exp =
        standalone_to_json_value(&mode, &standalone, MatchFormat::Expanded, false).unwrap();
    let json_cmp =
        standalone_to_json_value(&mode, &standalone, MatchFormat::Compact, false).unwrap();
    assert_eq!(
        parse_standalone_json_value(&mode, &json_exp).unwrap(),
        standalone
    );
    assert_eq!(
        parse_standalone_json_value(&mode, &json_cmp).unwrap(),
        standalone
    );
    let yaml = serde_json::from_value::<yaml_serde::Value>(json_cmp).unwrap();
    let yaml_str = yaml_serde::to_string(&yaml).unwrap();
    assert_eq!(
        parse_standalone_yaml_bytes(&mode, yaml_str.as_bytes()).unwrap(),
        standalone
    );
}

#[test]
fn fail_closed_pool_group_and_officer_duplication() {
    let mode = rich_sandbox_mode();
    let seed = 42;
    let alpha = mode.rules.ids.variant_id("trooper", "alpha").unwrap();
    let beta = mode.rules.ids.variant_id("trooper", "beta").unwrap();
    let tactical = mode.rules.ids.perks["tactical_officer"];

    let mut conflict = reinforcement::initial_members(&mode, seed).unwrap();
    for card in [alpha, beta] {
        if !conflict.contains(&card) {
            conflict.push(card);
        }
    }
    conflict.sort_unstable();
    assert!(reinforcement::compact_pool(&mode, seed, &conflict).is_err());

    let dup_officer = SideState {
        perks: vec![tactical, tactical],
        ..SideState::default()
    };
    assert!(
        check_side_board(&mode, &dup_officer, false)
            .unwrap_err()
            .contains("more than once")
    );
}

#[test]
fn fail_closed_deployer_preserves_state_on_illegal_actions() {
    let mode = rich_sandbox_mode();
    let tactical = mode.rules.ids.perks["tactical_officer"];
    let tier_two = mode.rules.ids.facility_upgrades["tier_two"];
    let sniper = mode.rules.unit_id_from_type("sniper").unwrap();
    let offers = Offers {
        dealt: vec![tactical],
        refund: 50,
    };
    let mut open = SideState {
        supply: 50,
        reinforce_choice: Some(Offers::UNANSWERED),
        unlocked_units: vec![sniper],
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    };
    transition::open_allowances(&mode, &mut open);
    let mut deployer = SideDeployer::new(&mode, 2, false, open.clone()).with_offers(Some(&offers));

    // Action before answering reinforcement offer refused, state unchanged.
    assert!(
        deployer
            .step(&Action::BuyUnit {
                unit: sniper,
                position: Some(Position { x: 0, y: -150 }),
                rotated: false,
            })
            .is_err()
    );
    assert_eq!(deployer.state(), &open);

    // Decline offer (+50 -> 100 supply), then tier-2 before tier-1 fails without mutating state.
    deployer
        .step(&Action::ChooseReinforceItem {
            index: 1,
            id: ReinforceChoice::Refund(50),
        })
        .unwrap();
    let after_decline = deployer.state().clone();
    assert_eq!(after_decline.supply, 100);
    assert!(
        deployer
            .step(&Action::ActiveBlueprint { id: tier_two })
            .is_err()
    );
    assert_eq!(deployer.state(), &after_decline);

    // Duplicate reinforcement answer and insufficient supply both fail closed.
    let orbital = mode.rules.ids.tactics["orbital_strike"];
    assert_eq!(
        transition::step(
            &mode,
            &after_decline,
            &Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(orbital),
            },
            Some(&Offers {
                dealt: vec![orbital],
                refund: 50,
            }),
        ),
        Err(Unsettled::Refused(
            "a round takes one answer to its reinforcement offer"
        ))
    );
    let broke = SideState {
        supply: 50,
        ..after_decline.clone()
    };
    let mut broke_dep = SideDeployer::new(&mode, 2, false, broke.clone());
    assert!(
        broke_dep
            .step(&Action::BuyUnit {
                unit: sniper,
                position: Some(Position { x: 0, y: -150 }),
                rotated: false,
            })
            .is_err()
    );
    assert_eq!(broke_dep.state(), &broke);

    // Concede followed by another action is rejected, state stays post-concede.
    deployer.step(&Action::Concede).unwrap();
    let after_concede = deployer.state().clone();
    assert!(
        deployer
            .step(&Action::BuyUnit {
                unit: sniper,
                position: Some(Position { x: 0, y: -150 }),
                rotated: false,
            })
            .is_err()
    );
    assert_eq!(deployer.state(), &after_concede);
}

fn build_parity_deployment_fixture(mode: &StandardMode) -> (SideState, Vec<Action>) {
    let sniper = mode.rules.unit_id_from_type("sniper").unwrap();
    let recover = mode.rules.ids.tactics["recover"];
    let shield_drop = mode.rules.ids.tactics["shield_drop"];
    let oil_drop = mode.rules.ids.tactics["oil_drop"];
    let optic = mode.rules.ids.equipments["range_optic"];

    let mut open_blue = SideState {
        reactor_core: 2000,
        supply: 600,
        unlocked_units: vec![sniper],
        tower_strengthen_levels: vec![0, 0],
        equipments: vec![optic],
        battle_skills: vec![
            PanelSkill {
                index: 0,
                id: recover,
                cooldown: 0,
                standing: Vec::new(),
                release: None,
            },
            PanelSkill {
                index: 1,
                id: shield_drop,
                cooldown: 0,
                standing: vec![Standing::Shield {
                    position: Position { x: -120, y: -100 },
                }],
                release: None,
            },
            PanelSkill {
                index: 2,
                id: oil_drop,
                cooldown: 0,
                standing: Vec::new(),
                release: None,
            },
        ],
        next_index: NextIndex {
            unit: 1,
            contraption: 0,
        },
        units: vec![StateUnit {
            type_name: "sniper".into(),
            index: 0,
            value: Some(100),
            level: None,
            exp: Experience::at_level_in(&mode.rules, 0, "sniper", 1),
            position: Some(Position { x: 0, y: -120 }),
            rotated: None,
            record_position: None,
            record_rotated: None,
            equipments: Vec::new(),
            travelling: None,
            source: UnitSource::Legacy,
            recovered: false,
        }],
        ..SideState::default()
    };
    transition::open_allowances(mode, &mut open_blue);

    let actions = vec![
        Action::BuyUnit {
            unit: sniper,
            position: Some(Position { x: 60, y: -120 }),
            rotated: false,
        },
        Action::MoveUnit {
            index: 1,
            position: Position { x: -330, y: 100 },
            rotated: false,
        },
        Action::UseEquipment {
            equipment: optic,
            index: 1,
        },
        Action::ReleaseCommanderSkill {
            index: 0,
            id: recover,
            target: SkillTarget::Unit(0),
        },
        Action::ReleaseCommanderSkill {
            index: 1,
            id: shield_drop,
            target: SkillTarget::Area(vec![Position { x: 100, y: -100 }]),
        },
        Action::ReleaseCommanderSkill {
            index: 2,
            id: oil_drop,
            target: SkillTarget::Area(vec![Position { x: -50, y: 40 }, Position { x: 55, y: 40 }]),
        },
    ];
    (open_blue, actions)
}

#[test]
fn single_step_vs_unified_advance_parity() {
    let mode = rich_sandbox_mode();
    let map = mode.resolve_1v1_map(None).unwrap();
    let (open_blue, actions) = build_parity_deployment_fixture(&mode);

    let mut deployer = SideDeployer::new(&mode, 2, false, open_blue.clone());
    for action in &actions {
        deployer.step(action).unwrap();
    }
    deployer.finish(false).unwrap();
    let step_state = deployer.into_state();

    let unified_state =
        transition::deployed_on_map(&mode, &map, &open_blue, &actions, false, None).unwrap();
    assert_eq!(step_state, unified_state);
    assert!(step_state.units[0].recovered);
    assert_eq!(step_state.units[1].travelling, Some(true));
}

#[test]
fn settlement_and_result_evaluation_match_expected_state() {
    let mode = rich_sandbox_mode();
    let (open_blue, actions) = build_parity_deployment_fixture(&mode);
    let red = SideState {
        reactor_core: 2000,
        supply: 400,
        tower_strengthen_levels: vec![0, 0],
        next_index: NextIndex {
            unit: 1,
            contraption: 0,
        },
        units: open_blue.units.clone(),
        ..SideState::default()
    };
    let open_both = State {
        blue: open_blue,
        red,
        ..State::default()
    };
    let turn_actions = TurnActions {
        blue: actions,
        red: Vec::new(),
    };
    let projected = project::deployment(
        &mode,
        &open_both,
        &turn_actions,
        2,
        mode.default_map_id(),
        7,
    )
    .unwrap();
    assert!(compile_layout_with(&mode.rules, projected.layout.clone()).is_ok());

    let outcome_blue = OutcomeSide {
        core_damage: 250,
        units: vec![UnitOutcome {
            index: 1,
            exp: 200,
            stats: None,
        }],
        shields: vec![ShieldOutcome {
            index: None,
            source: ShieldSource::BattleSkill,
            ordinal: Some(0),
            retained: false,
            stats: None,
        }],
        ..OutcomeSide::default()
    };
    let r3_blue = transition::settle(
        &mode,
        2,
        &projected.state.blue,
        projected.layout.blue().unwrap(),
        &outcome_blue,
        false,
        None,
    )
    .unwrap();
    assert_eq!(r3_blue.reactor_core, 1750);
    assert_eq!(r3_blue.units.len(), 1);
    assert_eq!(r3_blue.units[0].index, 1);
    assert_eq!(r3_blue.units[0].source, UnitSource::Legacy);
    assert_eq!(r3_blue.units[0].travelling, None);
    assert_eq!(r3_blue.units[0].exp.unwrap().current, 200);
    assert_eq!(
        r3_blue.battle_skills[1].standing,
        vec![Standing::Shield {
            position: Position { x: 100, y: -100 }
        }]
    );
    assert_eq!(
        r3_blue.battle_skills[2].standing,
        vec![Standing::Oil(OilArea {
            control_points: vec![Position { x: -50, y: 40 }, Position { x: 55, y: 40 }],
            grid_rows: BTreeMap::new(),
        })]
    );
    assert_eq!(
        evaluate_match_result(3, Some(40), 1750, 0),
        (
            Some(MatchResult {
                round: 3,
                winner: Winner::Blue,
                blue: FinalCore { reactor_core: 1750 },
                red: FinalCore { reactor_core: 0 },
            }),
            false
        )
    );
    let layout_blue = projected.layout.blue().unwrap();
    assert!(layout_blue.tactics.iter().any(|entry| matches!(
        entry,
        BattleSkillEntry::Standing(StandingBattleSkill { type_name, .. }) if type_name == "shield_drop"
    )));
}

#[test]
fn mode_migration_top_up_and_adapt_all_rounds() {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    pack.aliases
        .units
        .insert("old_sniper".to_owned(), "sniper".to_owned());
    let rules = pack.try_compiled_rules().unwrap();
    let mode = Arc::new(StandardMode::from_compiled_rules(rules).unwrap());

    let old_match = br"kind: match
build: 0.9.0
source: simulator
reinforce: false
max_round: 10
map_id: 1
seed: 7
blue:
  name: blue
  tech_loadout:
    old_sniper: [long_barrel, dropped_old_tech]
red:
  name: red
  tech_loadout: full
---
kind: state
round: 1
random_state: [1, 2, 3, 4]
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 2000
  supply: 40
  unlocked_units: [old_sniper]
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 1, contraption: 0}
  officers: []
  units:
  - {name: old_sniper, index: 0, value: 100, position: {x: 0, y: -120}}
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
round: 1
blue:
- {type: buy_unit, name: old_sniper, position: {x: 60, y: -120}}
red: []
";
    let (migrated, report) = migrate_match_turn_with_report(&mode, old_match, Some(1)).unwrap();
    assert_eq!(report.supply_top_up.blue, 60);
    assert_eq!(migrated.game.turns[0].state.blue.supply, 100);
    assert_eq!(report.dropped_techs.len(), 1);
    let yaml = migrated
        .canonical_yaml_with(&mode, MatchFormat::Compact)
        .unwrap();
    assert_eq!(
        read_match(&mode, yaml.as_bytes()).unwrap().unwrap().turns[0]
            .state
            .blue
            .supply,
        100
    );

    let adapted = adapt_match_all_rounds(&mode, old_match).unwrap();
    assert_eq!(adapted.turns.len(), 1);
    assert_eq!(adapted.turns[0].state.blue.supply, 100);
}

#[test]
fn multi_mode_fail_closed_and_mode_vs_layout_boundary() {
    let rules = mechcore_modpack::testing::sandbox_pack()
        .try_compiled_rules()
        .unwrap();
    let mut multi_rules = (*rules.rules).clone();
    let mut blitz = multi_rules.modes["standard"].clone();
    let patched_econ = blitz.scripts["economy.star"]
        .replace("set_reinforce_decline(50)", "set_reinforce_decline(80)");
    blitz.scripts.insert("economy.star".into(), patched_econ);
    multi_rules.modes.insert("blitz_1v1".to_owned(), blitz);
    let multi = CompiledRules::from_rules(Arc::new(multi_rules.clone()), None).unwrap();
    assert!(StandardMode::validate_all_modes(&multi).is_ok());
    // Default selection picks `standard` even when another mode is present.
    assert_eq!(
        StandardMode::from_compiled_rules(Arc::clone(&multi))
            .unwrap()
            .economy
            .reinforce_decline(),
        50
    );
    assert_eq!(
        StandardMode::from_mode(multi, "blitz_1v1")
            .unwrap()
            .economy
            .reinforce_decline(),
        80
    );
    // Without `standard`, default selection fails closed rather than silently picking `blitz_1v1`.
    multi_rules.modes.remove("standard");
    let no_default = CompiledRules::from_rules(Arc::new(multi_rules), None).unwrap();
    let err = StandardMode::from_compiled_rules(no_default).unwrap_err();
    assert!(
        err.contains("standard") && err.contains("blitz_1v1"),
        "{err}"
    );

    let rich = rich_sandbox_mode();
    let map = rich.resolve_1v1_map(None).unwrap();
    let range_id = rich.rules.names.equipment.id("range_optic").unwrap();
    let vital_id = rich.rules.names.equipment.id("vital_core").unwrap();
    let expander_id = rich.rules.ids.perks["slot_expander"];
    let supply_id = rich.rules.ids.perks["supply_officer"];
    let tactical_id = rich.rules.ids.perks["tactical_officer"];
    let mut state = SideState {
        perks: vec![supply_id, tactical_id],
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
    assert!(
        check_side_board(&rich, &state, false)
            .unwrap_err()
            .contains("exceeding")
    );
    state.perks.push(expander_id);
    assert!(check_side_board(&rich, &state, false).is_ok());
    assert!(check_flank_round(&state, 1, &map, false).is_err());
    assert!(check_flank_round(&state, 2, &map, false).is_ok());
    let projected = project::project_side(&rich, &state, Team::Blue, "blue").unwrap();
    assert_eq!(projected.modifiers, vec!["tactical_officer".to_owned()]);

    let geom = BoardGeometry::for_map(&rich.rules, &map, true, &SideState::default());
    let sniper_id = rich.rules.unit_id_from_type("sniper").unwrap();
    assert!(!geom.unit_position_legal(1, sniper_id, Position { x: -140, y: -170 }, false, None));
    assert!(geom.unit_position_legal(1, sniper_id, Position { x: 0, y: -120 }, false, None));
    assert!(
        parse_layout_yaml_with(
            &rich.rules,
            b"kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]\n  north:\n    team: red\n    units: [{name: trooper, index: 0, position: {x: 5, y: -120}}]\n",
        )
        .is_ok()
    );
}
