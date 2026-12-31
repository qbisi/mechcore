#![cfg(test)]
//! Zero-pack baseline tests for choice pool updates (non-repeatable exit,
//! group clearing, dual pick of same card, repeatable & refund preservation),
//! fail-closed validation matrix, and end-to-end continuous vs post-deal State
//! resume parity across compact and expanded representations.

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::layout::Experience;
use mechcore_document::r#match::{
    Action, MatchFormat, Offers, PoolDelta, ReinforceChoice, Turn, TurnActions,
};

use super::super::codec::{
    canonical_match_yaml_with, parse_standalone_json_value, standalone_from_match_round,
    standalone_to_json_value, stated_match,
};
use super::test_support::{
    BaselinePack, MAP_ID, card_absent, card_action, card_share, card_spec, card_window, formation,
    make_match, make_stated, make_turn, refund_action, replay_log, side_with,
};
use super::{
    StandardMode, compact_pool, deal_checkpoint, expand_pool, initial_members, opening,
    validate_members, verify,
};

const CH_SEED: i32 = 14;
const CH_GA_1: i32 = 3501;
const CH_GA_2: i32 = 3502;
const CH_NONREP_SOLO: i32 = 3503;
const CH_NONREP_DUAL: i32 = 3504;
const CH_REP_KEEP: i32 = 3505;
const CH_REP_FILLER_A: i32 = 3506;
const CH_REP_FILLER_B: i32 = 3507;
const CH_REP_FILLER_C: i32 = 3508;

const CH_S1: [u64; 4] = [
    698_692_873_737_823_556,
    6_574_615_929_894_567_786,
    12_268_385_560_486_939_469,
    9_417_664_022_089_016_499,
];
const CH_S2: [u64; 4] = [
    866_346_684_204_605_324,
    143_809_290_508_669_482,
    1_813_024_111_849_111_759,
    14_485_092_209_114_206_198,
];
const CH_S3: [u64; 4] = [
    4_330_322_424_564_040_577,
    7_582_858_654_469_629_148,
    17_426_332_042_131_449_295,
    11_412_390_048_432_117_384,
];
const CH_S4: [u64; 4] = [
    10_926_419_033_035_357_002,
    18_168_338_546_151_333_452,
    1_128_028_265_694_783_093,
    16_349_763_220_938_704_298,
];
const CH_S5: [u64; 4] = [
    13_183_031_861_613_990_337,
    9_919_994_737_678_983_970,
    6_326_936_887_919_466_199,
    2_751_992_490_117_398_834,
];

fn choice_mode() -> Arc<StandardMode> {
    BaselinePack::new()
        .ordinary_count(4)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_variant_card("trooper", "ga_1", CH_GA_1, 1, 0, card_absent(&["trooper"]))
        .add_variant_card("trooper", "ga_2", CH_GA_2, 1, 0, card_spec(false))
        .add_specialist_card("nonrep_solo", CH_NONREP_SOLO, 0, card_spec(false))
        .add_specialist_card("nonrep_dual", CH_NONREP_DUAL, 0, card_spec(false))
        .add_specialist_card("rep_keep", CH_REP_KEEP, 0, card_spec(true))
        .add_specialist_card("rep_filler_a", CH_REP_FILLER_A, 0, card_spec(true))
        .add_specialist_card("rep_filler_b", CH_REP_FILLER_B, 0, card_spec(true))
        .add_specialist_card("rep_filler_c", CH_REP_FILLER_C, 0, card_spec(true))
        .build()
}

fn trooper_side(mode: &StandardMode) -> mechcore_document::r#match::SideState {
    let mut unit = formation(0, "trooper", 1);
    unit.exp = Experience::at_level_in(&mode.rules, 0, "trooper", 1);
    side_with(vec![unit])
}

fn choice_turns(mode: &StandardMode) -> Vec<Turn> {
    let empty = side_with(Vec::new());
    let has_trooper = trooper_side(mode);
    let delta_r3 = PoolDelta {
        removed: vec![CH_GA_1, CH_NONREP_SOLO],
        added: Vec::new(),
    };
    let delta_r4 = PoolDelta {
        removed: vec![CH_GA_1, CH_NONREP_SOLO, CH_NONREP_DUAL],
        added: Vec::new(),
    };
    vec![
        make_turn(
            1,
            CH_S1,
            PoolDelta::default(),
            None,
            empty.clone(),
            empty.clone(),
            TurnActions::default(),
        ),
        // Round 2: Blue takes grouped non-rep CH_GA_1 (idx 3), Red takes ungrouped CH_NONREP_SOLO (idx 2).
        make_turn(
            2,
            CH_S2,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![CH_REP_FILLER_C, CH_REP_FILLER_B, CH_NONREP_SOLO, CH_GA_1],
                refund: 50,
            }),
            empty.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![card_action(3, CH_GA_1)],
                red: vec![card_action(2, CH_NONREP_SOLO)],
            },
        ),
        // Round 3: trooper on board (cleared group_a never spawns CH_GA_2); both sides pick CH_NONREP_DUAL.
        make_turn(
            3,
            CH_S3,
            delta_r3,
            Some(Offers {
                dealt: vec![
                    CH_REP_FILLER_C,
                    CH_REP_FILLER_B,
                    CH_NONREP_DUAL,
                    CH_REP_KEEP,
                ],
                refund: 50,
            }),
            has_trooper.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![card_action(2, CH_NONREP_DUAL)],
                red: vec![card_action(2, CH_NONREP_DUAL)],
            },
        ),
        // Round 4: Blue picks repeatable CH_REP_KEEP, Red declines (refund 50) -> pool unchanged.
        make_turn(
            4,
            CH_S4,
            delta_r4.clone(),
            Some(Offers {
                dealt: vec![
                    CH_REP_KEEP,
                    CH_REP_FILLER_C,
                    CH_REP_FILLER_B,
                    CH_REP_FILLER_A,
                ],
                refund: 50,
            }),
            has_trooper.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![card_action(0, CH_REP_KEEP)],
                red: vec![refund_action(4, 50)],
            },
        ),
        make_turn(
            5,
            CH_S5,
            delta_r4,
            Some(Offers {
                dealt: vec![
                    CH_REP_FILLER_B,
                    CH_REP_KEEP,
                    CH_REP_FILLER_C,
                    CH_REP_FILLER_A,
                ],
                refund: 50,
            }),
            has_trooper,
            empty,
            TurnActions::default(),
        ),
    ]
}

#[test]
fn choice_mutations_cover_group_clear_dual_pick_repeatable_and_refund() {
    let mode = choice_mode();
    let pred = opening::predict(&mode, CH_SEED, MAP_ID).unwrap();
    let verified = verify(
        &mode,
        &make_stated(&mode, CH_SEED, true, true, choice_turns(&mode)),
        &pred,
    )
    .unwrap();
    let expected_init = vec![
        CH_GA_1,
        CH_NONREP_SOLO,
        CH_NONREP_DUAL,
        CH_REP_KEEP,
        CH_REP_FILLER_A,
        CH_REP_FILLER_B,
        CH_REP_FILLER_C,
    ];
    let expected_post = vec![
        CH_REP_KEEP,
        CH_REP_FILLER_A,
        CH_REP_FILLER_B,
        CH_REP_FILLER_C,
    ];

    assert_eq!(initial_members(&mode, CH_SEED).unwrap(), expected_init);
    assert_eq!(
        verified.pools[4].log,
        vec![(0, CH_GA_1), (0, CH_NONREP_SOLO), (0, CH_NONREP_DUAL)]
    );
    assert_eq!(verified.pools[4].choices, vec![0..2, 2..3]);
    assert_eq!(
        replay_log(&expected_init, &verified.pools[4].log),
        expected_post
    );
    assert_eq!(
        expand_pool(&mode, CH_SEED, &verified.checkpoints[4].reinforce_pool).unwrap(),
        expected_post
    );
    assert_eq!(
        (
            verified.rounds[3].before_offset,
            verified.rounds[3].after_offset
        ),
        (51, 58)
    );
    assert_eq!(verified.rounds[3].after_state, CH_S5);
}

// Golden end-to-end 5-round fixture (seed=65) exercising unit round,
// simultaneous multi-group refresh (single-cand + cross-level + empty),
// L4 tactic exclusion, round windows, non-repeatable choice, and compact /
// expanded post-deal State resume parity.
const GOLDEN_SEED: i32 = 65;
const G_CROSS_L1: i32 = 3690;
const G_CROSS_L2_A: i32 = 3710;
const G_CROSS_L2_B: i32 = 3720;
const G_SINGLE_L1: i32 = 3650;
const G_SINGLE_REP: i32 = 3660;
const G_EMPTY_L2: i32 = 3605;
const G_WIN_L1_EARLY: i32 = 3610;
const G_WIN_L3_LATE: i32 = 3810;
const G_REP_L1: i32 = 3620;
const G_REP_L2: i32 = 3730;
const G_NONREP_L3: i32 = 3820;
const G_L4_TACTIC: i32 = 4101;
const G_L4_EQUIP: i32 = 4111;

const GS1: [u64; 4] = [
    10_347_316_730_932_148_664,
    18_077_708_705_130_601_360,
    13_206_241_965_543_339_512,
    12_174_092_262_718_584_721,
];
const GS2: [u64; 4] = [
    16_793_462_740_994_075_761,
    4_151_733_403_495_863_083,
    10_678_703_660_386_342_942,
    17_739_238_840_987_344_775,
];
const GS3: [u64; 4] = [
    2_638_549_826_221_447_661,
    16_193_221_058_118_013_346,
    1_450_540_983_999_880_435,
    10_784_270_942_373_055_834,
];
const GS4: [u64; 4] = [
    11_982_197_474_502_720_972,
    10_426_159_147_051_176_878,
    10_988_789_064_940_886_104,
    12_573_160_005_077_225_093,
];
const GS5: [u64; 4] = [
    4_039_059_900_169_201_754,
    14_147_096_692_242_536_412,
    6_162_127_018_882_730_229,
    14_875_424_755_630_959_288,
];

const GOLDEN_INIT: [i32; 10] = [
    G_EMPTY_L2,
    G_WIN_L1_EARLY,
    G_REP_L1,
    G_SINGLE_L1,
    G_CROSS_L1,
    G_REP_L2,
    G_WIN_L3_LATE,
    G_NONREP_L3,
    G_L4_TACTIC,
    G_L4_EQUIP,
];
const GOLDEN_POST_REFRESH_R3: [i32; 9] = [
    G_WIN_L1_EARLY,
    G_REP_L1,
    G_SINGLE_REP,
    G_CROSS_L2_B,
    G_REP_L2,
    G_WIN_L3_LATE,
    G_NONREP_L3,
    G_L4_TACTIC,
    G_L4_EQUIP,
];
const GOLDEN_POST_CHOICE_R3: [i32; 8] = [
    G_WIN_L1_EARLY,
    G_REP_L1,
    G_SINGLE_REP,
    G_CROSS_L2_B,
    G_REP_L2,
    G_WIN_L3_LATE,
    G_L4_TACTIC,
    G_L4_EQUIP,
];

fn golden_mode() -> Arc<StandardMode> {
    BaselinePack::new()
        .ordinary_count(4)
        .unit_rounds(
            vec![2, 8, 11],
            BTreeMap::from([(2, 50), (8, 400), (11, 700)]),
        )
        .weights(BTreeMap::from([
            (2, [70, 30, 0, 0]),
            (3, [25, 25, 25, 25]),
            (4, [25, 25, 25, 25]),
        ]))
        .add_variant_card(
            "trooper",
            "g_cross_l1",
            G_CROSS_L1,
            1,
            0,
            card_absent(&["trooper"]),
        )
        .add_variant_card(
            "trooper",
            "g_cross_l2_a",
            G_CROSS_L2_A,
            1,
            50,
            card_spec(false),
        )
        .add_variant_card(
            "trooper",
            "g_cross_l2_b",
            G_CROSS_L2_B,
            1,
            50,
            card_spec(false),
        )
        .add_variant_card(
            "sniper",
            "g_single_l1",
            G_SINGLE_L1,
            2,
            0,
            card_share(0, 15, &["trooper"]),
        )
        .add_variant_card(
            "sniper",
            "g_single_rep",
            G_SINGLE_REP,
            2,
            0,
            card_spec(false),
        )
        .add_variant_card(
            "brawler",
            "g_empty_l2",
            G_EMPTY_L2,
            3,
            50,
            card_absent(&["trooper"]),
        )
        .add_specialist_card("g_win_early", G_WIN_L1_EARLY, 0, card_window(0, 3, true))
        .add_specialist_card("g_win_late", G_WIN_L3_LATE, 100, card_window(4, 0, true))
        .add_specialist_card("g_rep_l1", G_REP_L1, 0, card_spec(true))
        .add_specialist_card("g_rep_l2", G_REP_L2, 50, card_spec(true))
        .add_specialist_card("g_nonrep_l3", G_NONREP_L3, 100, card_spec(false))
        .add_tactic_card("g_l4_tactic", G_L4_TACTIC, 200, card_spec(true))
        .add_equipment_card("g_l4_equip", G_L4_EQUIP, 200, card_spec(true))
        .build()
}

fn golden_turns(mode: &StandardMode) -> Vec<Turn> {
    let empty = side_with(Vec::new());
    let has_trooper = trooper_side(mode);
    let dec = refund_action(4, 50);
    let delta_r3 = PoolDelta {
        removed: vec![G_EMPTY_L2, G_SINGLE_L1, G_CROSS_L1],
        added: vec![G_SINGLE_REP, G_CROSS_L2_B],
    };
    let delta_r4 = PoolDelta {
        removed: vec![G_EMPTY_L2, G_SINGLE_L1, G_CROSS_L1, G_NONREP_L3],
        added: vec![G_SINGLE_REP, G_CROSS_L2_B],
    };
    vec![
        make_turn(
            1,
            GS1,
            PoolDelta::default(),
            None,
            empty.clone(),
            empty.clone(),
            TurnActions::default(),
        ),
        make_turn(
            2,
            GS2,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![10206, 10204, 10205, 10202],
                refund: 50,
            }),
            has_trooper.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![dec.clone()],
                red: vec![dec.clone()],
            },
        ),
        make_turn(
            3,
            GS3,
            delta_r3,
            Some(Offers {
                dealt: vec![G_REP_L1, G_NONREP_L3, G_CROSS_L2_B, G_L4_TACTIC],
                refund: 50,
            }),
            has_trooper.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![card_action(1, G_NONREP_L3)],
                red: vec![dec.clone()],
            },
        ),
        make_turn(
            4,
            GS4,
            delta_r4.clone(),
            Some(Offers {
                dealt: vec![G_WIN_L3_LATE, G_L4_EQUIP, G_REP_L2, G_SINGLE_REP],
                refund: 50,
            }),
            has_trooper.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![dec.clone()],
                red: vec![dec],
            },
        ),
        make_turn(
            5,
            GS5,
            delta_r4,
            Some(Offers {
                dealt: vec![G_CROSS_L2_B, G_L4_TACTIC, G_REP_L1, G_SINGLE_REP],
                refund: 50,
            }),
            has_trooper,
            empty,
            TurnActions::default(),
        ),
    ]
}

#[test]
fn golden_continuous_trace_pins_members_logs_offers_rng_and_next_round() {
    let mode = golden_mode();
    let pred = opening::predict(&mode, GOLDEN_SEED, MAP_ID).unwrap();
    let full = verify(
        &mode,
        &make_stated(&mode, GOLDEN_SEED, true, true, golden_turns(&mode)),
        &pred,
    )
    .unwrap();

    let expected_log = vec![
        (0, G_SINGLE_L1),
        (1, G_SINGLE_REP),
        (0, G_CROSS_L1),
        (1, G_CROSS_L2_B),
        (0, G_EMPTY_L2),
        (0, G_NONREP_L3),
    ];

    assert_eq!(initial_members(&mode, GOLDEN_SEED).unwrap(), GOLDEN_INIT);
    assert_eq!(pred.after_opening_offset, 27);
    assert_eq!(pred.after_opening_state, GS1);

    // Round 2 (unit round): ordinary pool untouched.
    assert!(full.rounds[0].unit_reinforcement);
    assert_eq!(full.rounds[0].offers, vec![10206, 10204, 10205, 10202]);
    assert_eq!(full.rounds[0].declined, 50);
    assert_eq!(
        (full.rounds[0].before_offset, full.rounds[0].after_offset),
        (27, 31)
    );
    assert_eq!(full.rounds[0].after_state, GS2);
    assert_eq!(full.pools[2].log, Vec::<(i32, i32)>::new());

    // Round 3 (ordinary refresh + deal + choice + L4 tactic exclusion for round 4).
    assert!(!full.rounds[1].unit_reinforcement);
    assert_eq!(
        expand_pool(&mode, GOLDEN_SEED, &full.checkpoints[2].reinforce_pool).unwrap(),
        GOLDEN_POST_REFRESH_R3
    );
    assert_eq!(
        full.rounds[1].offers,
        vec![G_REP_L1, G_NONREP_L3, G_CROSS_L2_B, G_L4_TACTIC]
    );
    assert_eq!(
        (full.rounds[1].before_offset, full.rounds[1].after_offset),
        (31, 41)
    );
    assert_eq!(full.rounds[1].after_state, GS3);
    assert_eq!(full.pools[3].log, expected_log);
    assert_eq!(full.pools[3].choices, vec![5..6]);
    assert_eq!(full.pools[3].excluded, vec![4]);
    assert_eq!(
        replay_log(&GOLDEN_INIT, &full.pools[3].log),
        GOLDEN_POST_CHOICE_R3
    );

    // Round 4 (L4 tactic excluded, window unlocked) & Round 5 (next-round offers, L4 back).
    assert_eq!(
        full.rounds[2].offers,
        vec![G_WIN_L3_LATE, G_L4_EQUIP, G_REP_L2, G_SINGLE_REP]
    );
    assert_eq!(
        (full.rounds[2].before_offset, full.rounds[2].after_offset),
        (41, 47)
    );
    assert_eq!(full.rounds[2].after_state, GS4);
    assert_eq!(full.pools[4].excluded, vec![4]);
    assert_eq!(
        full.rounds[3].offers,
        vec![G_CROSS_L2_B, G_L4_TACTIC, G_REP_L1, G_SINGLE_REP]
    );
    assert_eq!(
        (full.rounds[3].before_offset, full.rounds[3].after_offset),
        (47, 54)
    );
    assert_eq!(full.rounds[3].after_state, GS5);
}

#[test]
fn golden_post_deal_resume_matches_across_compact_expanded_and_standalone() {
    let mode = golden_mode();
    let pred = opening::predict(&mode, GOLDEN_SEED, MAP_ID).unwrap();
    let turns = golden_turns(&mode);
    let expected_delta_r4 = PoolDelta {
        removed: vec![G_EMPTY_L2, G_SINGLE_L1, G_CROSS_L1, G_NONREP_L3],
        added: vec![G_SINGLE_REP, G_CROSS_L2_B],
    };
    let expected_r4_offers = vec![G_WIN_L3_LATE, G_L4_EQUIP, G_REP_L2, G_SINGLE_REP];
    let expected_r5_offers = vec![G_CROSS_L2_B, G_L4_TACTIC, G_REP_L1, G_SINGLE_REP];

    let suffix_match = make_match(&mode, GOLDEN_SEED, true, false, turns[2..].to_vec());
    let compact_yaml =
        canonical_match_yaml_with(&mode, &suffix_match, MatchFormat::Compact).unwrap();
    let expanded_yaml =
        canonical_match_yaml_with(&mode, &suffix_match, MatchFormat::Expanded).unwrap();
    assert!(compact_yaml.contains("removed:"));
    assert!(expanded_yaml.contains("reinforce_pool: ["));

    for (label, yaml) in [("compact", compact_yaml), ("expanded", expanded_yaml)] {
        let stated = stated_match(&mode, yaml.as_bytes()).unwrap().unwrap();
        let resumed = verify(&mode, &stated, &pred).unwrap();
        assert_eq!(resumed.rounds.len(), 2, "{label}");
        // Round 4: exact RNG state & offers; local before_offset resets to 0, draw delta = 6.
        assert_eq!(resumed.rounds[0].offers, expected_r4_offers, "{label}");
        assert_eq!(resumed.rounds[0].declined, 50, "{label}");
        assert_eq!(resumed.rounds[0].before_state, GS3, "{label}");
        assert_eq!(resumed.rounds[0].after_state, GS4, "{label}");
        assert_eq!(
            (
                resumed.rounds[0].before_offset,
                resumed.rounds[0].after_offset
            ),
            (0, 6),
            "{label}"
        );
        assert_eq!(
            resumed.checkpoints[0].reinforce_pool, expected_delta_r4,
            "{label}"
        );
        assert_eq!(resumed.pools[0].excluded, vec![4], "{label}");
        // Round 5: exact RNG state & offers; draw delta = 7 (6 -> 13).
        assert_eq!(resumed.rounds[1].offers, expected_r5_offers, "{label}");
        assert_eq!(resumed.rounds[1].before_state, GS4, "{label}");
        assert_eq!(resumed.rounds[1].after_state, GS5, "{label}");
        assert_eq!(
            (
                resumed.rounds[1].before_offset,
                resumed.rounds[1].after_offset
            ),
            (6, 13),
            "{label}"
        );

        let mut r4_only = stated;
        r4_only.turns.truncate(2);
        let cp_r4 = deal_checkpoint(&mode, &r4_only).unwrap();
        assert_eq!(
            cp_r4.offers,
            Some(Offers {
                dealt: expected_r4_offers.clone(),
                refund: 50
            }),
            "{label}"
        );
        assert_eq!(cp_r4.checkpoint.random_state, GS4, "{label}");
        assert_eq!(
            cp_r4.checkpoint.reinforce_pool, expected_delta_r4,
            "{label}"
        );
    }

    let full_match = make_match(&mode, GOLDEN_SEED, true, true, turns);
    let standalone = standalone_from_match_round(&mode, &full_match, 3).unwrap();
    let json_cmp =
        standalone_to_json_value(&mode, &standalone, MatchFormat::Compact, false).unwrap();
    let json_exp =
        standalone_to_json_value(&mode, &standalone, MatchFormat::Expanded, false).unwrap();
    assert_eq!(
        parse_standalone_json_value(&mode, &json_cmp).unwrap(),
        standalone
    );
    assert_eq!(
        parse_standalone_json_value(&mode, &json_exp).unwrap(),
        standalone
    );
}

#[test]
fn fail_closed_invalid_pool_deltas_and_expanded_members() {
    let mode = choice_mode();
    let init = vec![
        CH_GA_1,
        CH_NONREP_SOLO,
        CH_NONREP_DUAL,
        CH_REP_KEEP,
        CH_REP_FILLER_A,
        CH_REP_FILLER_B,
        CH_REP_FILLER_C,
    ];
    assert_eq!(initial_members(&mode, CH_SEED).unwrap(), init);

    for bad_delta in [
        PoolDelta {
            removed: vec![CH_GA_2],
            added: Vec::new(),
        },
        PoolDelta {
            removed: Vec::new(),
            added: vec![CH_GA_1],
        },
        PoolDelta {
            removed: vec![CH_GA_1],
            added: vec![CH_GA_1],
        },
        PoolDelta {
            removed: vec![999_999],
            added: Vec::new(),
        },
        PoolDelta {
            removed: Vec::new(),
            added: vec![999_999],
        },
        PoolDelta {
            removed: vec![CH_GA_1, CH_GA_1],
            added: Vec::new(),
        },
        PoolDelta {
            removed: vec![CH_NONREP_SOLO, CH_GA_1],
            added: Vec::new(),
        },
        PoolDelta {
            removed: Vec::new(),
            added: vec![CH_GA_2],
        },
    ] {
        assert!(expand_pool(&mode, CH_SEED, &bad_delta).is_err());
    }

    let dup_group = vec![
        CH_GA_1,
        CH_GA_2,
        CH_NONREP_SOLO,
        CH_NONREP_DUAL,
        CH_REP_KEEP,
        CH_REP_FILLER_A,
        CH_REP_FILLER_B,
        CH_REP_FILLER_C,
    ];
    for bad_members in [
        vec![CH_NONREP_SOLO, CH_GA_1],
        vec![CH_GA_1, CH_GA_1],
        vec![999_999],
        dup_group,
    ] {
        assert!(validate_members(&mode, &bad_members).is_err());
        assert!(compact_pool(&mode, CH_SEED, &bad_members).is_err());
    }
}

fn choice_r1_r2() -> (Turn, Turn) {
    let empty = side_with(Vec::new());
    let r2_offers = Offers {
        dealt: vec![CH_REP_FILLER_C, CH_REP_FILLER_B, CH_NONREP_SOLO, CH_GA_1],
        refund: 50,
    };
    let r1 = make_turn(
        1,
        CH_S1,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    let r2 = make_turn(
        2,
        CH_S2,
        PoolDelta::default(),
        Some(r2_offers),
        empty.clone(),
        empty,
        TurnActions::default(),
    );
    (r1, r2)
}

#[test]
fn fail_closed_invalid_choices_and_refunds() {
    let mode = choice_mode();
    let pred = opening::predict(&mode, CH_SEED, MAP_ID).unwrap();
    let (r1, r2_ok) = choice_r1_r2();

    let bad_action_cases: Vec<(&str, Vec<Action>, &str)> = vec![
        (
            "nonexistent_card",
            vec![card_action(0, 999_999)],
            "does not name a predicted offer",
        ),
        (
            "wrong_index_for_card",
            vec![card_action(0, CH_REP_FILLER_B)],
            "does not name a predicted offer",
        ),
        (
            "card_at_decline_slot",
            vec![card_action(4, CH_REP_FILLER_C)],
            "does not name a predicted offer",
        ),
        (
            "wrong_refund_amount",
            vec![refund_action(4, 60)],
            "refund amount differs",
        ),
        (
            "wrong_refund_index",
            vec![Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Refund(50),
            }],
            "declines at 0",
        ),
        (
            "duplicate_choice",
            vec![refund_action(4, 50), refund_action(4, 50)],
            "invalid reinforcement choice count",
        ),
    ];
    for (label, blue_actions, needle) in bad_action_cases {
        let mut r2_bad = r2_ok.clone();
        r2_bad.actions = TurnActions {
            blue: blue_actions,
            red: vec![refund_action(4, 50)],
        };
        let err = verify(
            &mode,
            &make_stated(&mode, CH_SEED, true, true, vec![r1.clone(), r2_bad]),
            &pred,
        )
        .unwrap_err();
        assert!(
            err.contains(needle),
            "{label}: expected {needle:?}, got {err:?}"
        );
    }

    let mut r1_bad = r1;
    r1_bad.actions.blue.push(refund_action(0, 50));
    assert!(
        verify(
            &mode,
            &make_stated(&mode, CH_SEED, true, true, vec![r1_bad]),
            &pred
        )
        .unwrap_err()
        .contains("invalid reinforcement choice count")
    );
}

#[test]
fn fail_closed_invalid_resume_checkpoints() {
    let mode = choice_mode();
    let pred = opening::predict(&mode, CH_SEED, MAP_ID).unwrap();
    let empty = side_with(Vec::new());
    let (r1, r2_ok) = choice_r1_r2();
    let dealt = r2_ok.state.reinforce_offers.as_ref().unwrap().dealt.clone();

    let r3_dummy = make_turn(
        3,
        [0; 4],
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    assert!(
        deal_checkpoint(
            &mode,
            &make_stated(
                &mode,
                CH_SEED,
                true,
                true,
                vec![r1.clone(), r2_ok.clone(), r3_dummy]
            )
        )
        .unwrap_err()
        .contains("missing its reinforcement choice")
    );

    let r4_gap = make_turn(
        4,
        [0; 4],
        PoolDelta::default(),
        None,
        empty.clone(),
        empty,
        TurnActions::default(),
    );
    assert!(
        deal_checkpoint(
            &mode,
            &make_stated(&mode, CH_SEED, true, true, vec![r1, r2_ok.clone(), r4_gap])
        )
        .unwrap_err()
        .contains("not consecutive")
    );

    let mut bad_refund = r2_ok.clone();
    bad_refund.state.reinforce_offers = Some(Offers {
        dealt: dealt.clone(),
        refund: 99,
    });
    assert!(
        verify(
            &mode,
            &make_stated(&mode, CH_SEED, true, false, vec![bad_refund]),
            &pred
        )
        .unwrap_err()
        .contains("shape or refund disagrees")
    );

    let mut bad_len = r2_ok.clone();
    bad_len.state.reinforce_offers = Some(Offers {
        dealt: vec![dealt[0]],
        refund: 50,
    });
    assert!(
        verify(
            &mode,
            &make_stated(&mode, CH_SEED, true, false, vec![bad_len]),
            &pred
        )
        .unwrap_err()
        .contains("shape or refund disagrees")
    );

    let mut zero_rng = r2_ok;
    zero_rng.state.random_state = [0; 4];
    assert!(
        verify(
            &mode,
            &make_stated(&mode, CH_SEED, true, false, vec![zero_rng]),
            &pred
        )
        .unwrap_err()
        .contains("all zero")
    );
}
