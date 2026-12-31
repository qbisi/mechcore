#![cfg(test)]
//! Zero-pack baseline tests for ordinary pool refresh order and scheduling:
//! level-then-ID traversal, simultaneous multi-group failures (cross-level
//! replacement, single-candidate replacement RNG call, zero-candidate removal),
//! deferred merge after traversal, unit-round non-refresh, and round-1 /
//! `reinforce: false` gating.

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::r#match::{Offers, PoolDelta, Turn, TurnActions};

use super::test_support::{
    BaselinePack, MAP_ID, card_absent, card_spec, formation, make_stated, make_turn, refund_action,
    replay_log, side_with,
};
use super::{StandardMode, deal_checkpoint, expand_pool, initial_members, opening, verify};

// Group 1 (cross-level lv1 -> lv2): high lv1 ID (3190) > Group 3 lv2 ID (3105)
// so traversal order proves level ascending precedes native ID ascending.
const G1_L1_HIGH: i32 = 3190;
const G1_L2_REP_A: i32 = 3210;
const G1_L2_REP_B: i32 = 3220;

// Group 2 (single eligible replacement): mid lv1 ID (3150) < 3190.
const G2_L1_MID: i32 = 3150;
const G2_L1_ONLY_REP: i32 = 3160;
const G2_L1_ALSO_BAD: i32 = 3170;

// Group 3 (zero eligible replacements): low lv2 ID (3105) < both lv1 group IDs.
const G3_L2_LOW: i32 = 3105;
const G3_L2_ALSO_BAD: i32 = 3106;

const FILLER_L1: i32 = 3101;
const FILLER_L2: i32 = 3290;

const REF_SEED: i32 = 63;
const REF_S1: [u64; 4] = [
    5_411_422_996_410_747_247,
    14_928_865_497_080_695_313,
    3_441_029_511_224_242_069,
    1_229_692_094_103_232_437,
];
const REF_S2: [u64; 4] = [
    2_799_739_246_904_430_179,
    14_420_116_732_155_601_726,
    12_277_758_250_375_048_473,
    12_754_033_012_650_445_141,
];
const REF_S3: [u64; 4] = [
    9_320_541_024_184_928_493,
    6_688_817_046_031_179_109,
    6_964_955_459_828_832_851,
    4_808_030_006_202_256_742,
];

const SEED4_S1: [u64; 4] = [
    2_994_572_110_366_339_150,
    2_523_847_457_011_703_759,
    3_781_186_616_645_174_159,
    5_106_431_633_402_079_328,
];
const UNIT_S2: [u64; 4] = [
    5_800_766_159_358_892_256,
    18_417_924_843_416_892_091,
    6_786_757_041_459_492_547,
    13_713_093_314_455_027_962,
];
const UNIT_S3: [u64; 4] = [
    2_119_161_353_308_545_339,
    3_487_614_747_332_226_447,
    11_854_517_737_380_839_532,
    537_019_407_354_837_840,
];

fn refresh_mode() -> Arc<StandardMode> {
    BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [4, 4, 0, 0])]))
        .add_variant_card(
            "trooper",
            "g1_l1_high",
            G1_L1_HIGH,
            1,
            0,
            card_absent(&["trooper"]),
        )
        .add_variant_card(
            "trooper",
            "g1_l2_rep_a",
            G1_L2_REP_A,
            1,
            50,
            card_spec(false),
        )
        .add_variant_card(
            "trooper",
            "g1_l2_rep_b",
            G1_L2_REP_B,
            1,
            50,
            card_spec(false),
        )
        .add_variant_card(
            "sniper",
            "g2_l1_mid",
            G2_L1_MID,
            2,
            0,
            card_absent(&["trooper"]),
        )
        .add_variant_card(
            "sniper",
            "g2_l1_only_rep",
            G2_L1_ONLY_REP,
            2,
            0,
            card_spec(false),
        )
        .add_variant_card(
            "sniper",
            "g2_l1_also_bad",
            G2_L1_ALSO_BAD,
            2,
            0,
            card_absent(&["trooper"]),
        )
        .add_variant_card(
            "brawler",
            "g3_l2_low",
            G3_L2_LOW,
            3,
            50,
            card_absent(&["trooper"]),
        )
        .add_variant_card(
            "brawler",
            "g3_l2_also_bad",
            G3_L2_ALSO_BAD,
            3,
            50,
            card_absent(&["trooper"]),
        )
        .add_specialist_card("filler_l1", FILLER_L1, 0, card_spec(true))
        .add_specialist_card("filler_l2", FILLER_L2, 50, card_spec(true))
        .build()
}

fn refresh_turns(r2_delta: &PoolDelta) -> Vec<Turn> {
    let empty = side_with(Vec::new());
    let has_trooper = side_with(vec![formation(0, "trooper", 1)]);
    let decline = refund_action(2, 50);
    vec![
        make_turn(
            1,
            REF_S1,
            PoolDelta::default(),
            None,
            empty.clone(),
            empty.clone(),
            TurnActions::default(),
        ),
        make_turn(
            2,
            REF_S2,
            r2_delta.clone(),
            Some(Offers {
                dealt: vec![G1_L2_REP_B, G2_L1_ONLY_REP],
                refund: 50,
            }),
            has_trooper,
            empty.clone(),
            TurnActions {
                blue: vec![decline.clone()],
                red: vec![decline.clone()],
            },
        ),
        make_turn(
            3,
            REF_S3,
            r2_delta.clone(),
            Some(Offers {
                dealt: vec![FILLER_L2, G1_L2_REP_B],
                refund: 50,
            }),
            empty.clone(),
            empty,
            TurnActions {
                blue: vec![decline.clone()],
                red: vec![decline],
            },
        ),
    ]
}

#[test]
fn refresh_traverses_level_then_id_handles_simultaneous_groups_and_deferred_merge() {
    let mode = refresh_mode();
    let pred = opening::predict(&mode, REF_SEED, MAP_ID).unwrap();
    let r2_delta = PoolDelta {
        removed: vec![G3_L2_LOW, G2_L1_MID, G1_L1_HIGH],
        added: vec![G2_L1_ONLY_REP, G1_L2_REP_B],
    };
    let verified = verify(
        &mode,
        &make_stated(&mode, REF_SEED, true, true, refresh_turns(&r2_delta)),
        &pred,
    )
    .unwrap();

    let expected_init = vec![FILLER_L1, G3_L2_LOW, G2_L1_MID, G1_L1_HIGH, FILLER_L2];
    let expected_post = vec![FILLER_L1, G2_L1_ONLY_REP, G1_L2_REP_B, FILLER_L2];
    let expected_log = vec![
        (0, G2_L1_MID),
        (1, G2_L1_ONLY_REP),
        (0, G1_L1_HIGH),
        (1, G1_L2_REP_B),
        (0, G3_L2_LOW),
    ];

    assert_eq!(initial_members(&mode, REF_SEED).unwrap(), expected_init);
    assert_eq!(verified.pools[1].log, Vec::<(i32, i32)>::new());
    // Exact order: lv1 (3150 -> 3160, then 3190 -> 3220 cross-level), then lv2 (3105 -> none).
    assert_eq!(verified.pools[2].log, expected_log);
    assert_eq!(
        replay_log(&expected_init, &verified.pools[2].log),
        expected_post
    );
    assert_eq!(
        expand_pool(&mode, REF_SEED, &verified.checkpoints[1].reinforce_pool).unwrap(),
        expected_post
    );
    // Round 2: 1 (3150 single rep) + 1 (3190 2-cand rep) + 0 (3105 empty) + 4 (2 picks) = 6 draws.
    assert_eq!(verified.rounds[0].offers, vec![G1_L2_REP_B, G2_L1_ONLY_REP]);
    assert_eq!(
        (
            verified.rounds[0].before_offset,
            verified.rounds[0].after_offset
        ),
        (24, 30)
    );
    assert_eq!(verified.rounds[0].before_state, REF_S1);
    assert_eq!(verified.rounds[0].after_state, REF_S2);
    // Round 3: lv2 pick 1 (1+1) + lv2 last candidate (1+0) = 3 draws; Group 3 stays retired.
    assert_eq!(verified.rounds[1].offers, vec![FILLER_L2, G1_L2_REP_B]);
    assert_eq!(
        (
            verified.rounds[1].before_offset,
            verified.rounds[1].after_offset
        ),
        (30, 33)
    );
    assert_eq!(verified.rounds[1].after_state, REF_S3);
    assert_eq!(verified.checkpoints[2].reinforce_pool, r2_delta);
}

#[test]
fn single_candidate_replacement_still_consumes_one_rng_draw() {
    const SEED: i32 = 4;
    const S2_NO_REF: [u64; 4] = [
        1_463_992_075_095_337_078,
        7_824_062_196_342_380_590,
        1_526_408_264_736_175_136,
        11_957_878_348_436_462_285,
    ];
    const S2_WITH_REF: [u64; 4] = [
        15_940_324_943_244_585_621,
        7_920_536_720_877_438_072,
        5_712_132_412_944_063_574,
        16_166_929_995_619_612_173,
    ];

    let mode = BaselinePack::new()
        .ordinary_count(1)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [1, 0, 0, 0])]))
        .add_variant_card("trooper", "s_old", 3110, 1, 0, card_absent(&["trooper"]))
        .add_variant_card("trooper", "s_only", 3111, 1, 0, card_spec(false))
        .add_specialist_card("filler", 3120, 0, card_spec(true))
        .build();
    let pred = opening::predict(&mode, SEED, MAP_ID).unwrap();
    let empty = side_with(Vec::new());
    let has_trooper = side_with(vec![formation(0, "trooper", 1)]);
    assert_eq!(initial_members(&mode, SEED).unwrap(), vec![3110, 3120]);

    let r1 = make_turn(
        1,
        SEED4_S1,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    let r2_no = make_turn(
        2,
        S2_NO_REF,
        PoolDelta::default(),
        Some(Offers {
            dealt: vec![3120],
            refund: 50,
        }),
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    let no_refresh = verify(
        &mode,
        &make_stated(&mode, SEED, true, true, vec![r1.clone(), r2_no]),
        &pred,
    )
    .unwrap();
    assert_eq!(
        (
            no_refresh.rounds[0].before_offset,
            no_refresh.rounds[0].after_offset
        ),
        (22, 24)
    );
    assert_eq!(no_refresh.rounds[0].after_state, S2_NO_REF);

    let r2_yes = make_turn(
        2,
        S2_WITH_REF,
        PoolDelta {
            removed: vec![3110],
            added: vec![3111],
        },
        Some(Offers {
            dealt: vec![3120],
            refund: 50,
        }),
        has_trooper,
        empty,
        TurnActions::default(),
    );
    let with_refresh = verify(
        &mode,
        &make_stated(&mode, SEED, true, true, vec![r1, r2_yes]),
        &pred,
    )
    .unwrap();
    assert_eq!(
        (
            with_refresh.rounds[0].before_offset,
            with_refresh.rounds[0].after_offset
        ),
        (22, 25)
    );
    assert_eq!(with_refresh.rounds[0].after_state, S2_WITH_REF);
}

#[test]
fn unit_round_does_not_refresh_ordinary_pool_until_next_ordinary_round() {
    const SEED: i32 = 4;
    let mode = BaselinePack::new()
        .ordinary_count(2)
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_variant_card(
            "trooper",
            "absent_trp",
            3110,
            1,
            0,
            card_absent(&["trooper"]),
        )
        .add_variant_card("trooper", "rep_trp", 3111, 1, 0, card_spec(false))
        .add_specialist_card("filler_a", 3120, 0, card_spec(true))
        .add_specialist_card("filler_b", 3121, 0, card_spec(true))
        .build();
    let pred = opening::predict(&mode, SEED, MAP_ID).unwrap();
    let empty = side_with(Vec::new());
    let has_trooper = side_with(vec![formation(0, "trooper", 1)]);
    let decline_unit = refund_action(4, 50);
    let decline_ord = refund_action(2, 50);

    let turns = vec![
        make_turn(
            1,
            SEED4_S1,
            PoolDelta::default(),
            None,
            empty.clone(),
            empty.clone(),
            TurnActions::default(),
        ),
        make_turn(
            2,
            UNIT_S2,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![10206, 10204, 10205, 10202],
                refund: 50,
            }),
            has_trooper.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![decline_unit.clone()],
                red: vec![decline_unit],
            },
        ),
        make_turn(
            3,
            UNIT_S3,
            PoolDelta {
                removed: vec![3110],
                added: vec![3111],
            },
            Some(Offers {
                dealt: vec![3111, 3121],
                refund: 50,
            }),
            has_trooper,
            empty,
            TurnActions {
                blue: vec![decline_ord.clone()],
                red: vec![decline_ord],
            },
        ),
    ];

    let verified = verify(&mode, &make_stated(&mode, SEED, true, true, turns), &pred).unwrap();
    assert!(verified.rounds[0].unit_reinforcement);
    assert_eq!(verified.rounds[0].offers, vec![10206, 10204, 10205, 10202]);
    assert_eq!(verified.rounds[0].declined, 50);
    assert_eq!(
        (
            verified.rounds[0].before_offset,
            verified.rounds[0].after_offset
        ),
        (22, 26)
    );
    assert_eq!(verified.checkpoints[1].reinforce_pool, PoolDelta::default());
    assert_eq!(verified.pools[2].log, Vec::<(i32, i32)>::new());

    assert!(!verified.rounds[1].unit_reinforcement);
    assert_eq!(verified.rounds[1].offers, vec![3111, 3121]);
    assert_eq!(
        (
            verified.rounds[1].before_offset,
            verified.rounds[1].after_offset
        ),
        (26, 31)
    );
    assert_eq!(
        verified.checkpoints[2].reinforce_pool,
        PoolDelta {
            removed: vec![3110],
            added: vec![3111]
        }
    );
}

#[test]
fn round_one_and_disabled_reinforcements_deal_nothing() {
    let mode = refresh_mode();
    let pred = opening::predict(&mode, REF_SEED, MAP_ID).unwrap();
    assert_eq!(pred.after_opening_state, REF_S1);
    let empty = side_with(Vec::new());

    let r1 = make_turn(
        1,
        REF_S1,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    let dealt_r1 = deal_checkpoint(
        &mode,
        &make_stated(&mode, REF_SEED, true, true, vec![r1.clone()]),
    )
    .unwrap();
    assert_eq!(dealt_r1.offers, None);
    assert_eq!(dealt_r1.checkpoint.random_state, REF_S1);
    assert_eq!(dealt_r1.checkpoint.reinforce_pool, PoolDelta::default());

    let r2 = make_turn(
        2,
        REF_S1,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    let r3 = make_turn(
        3,
        REF_S1,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty,
        TurnActions::default(),
    );
    let stated_off = make_stated(&mode, REF_SEED, false, true, vec![r1, r2, r3]);
    let verified_off = verify(&mode, &stated_off, &pred).unwrap();
    assert!(verified_off.rounds.is_empty());
    assert_eq!(verified_off.offers_checked, 0);
    assert_eq!(verified_off.checkpoints.len(), 3);
    for cp in &verified_off.checkpoints {
        assert_eq!(cp.random_state, REF_S1);
        assert_eq!(cp.reinforce_pool, PoolDelta::default());
    }
    let dealt_off = deal_checkpoint(&mode, &stated_off).unwrap();
    assert_eq!(dealt_off.offers, None);
    assert_eq!(dealt_off.checkpoint.random_state, REF_S1);

    let mut bad = stated_off;
    bad.turns[1].state.random_state = [9, 9, 9, 9];
    assert!(
        verify(&mode, &bad, &pred)
            .unwrap_err()
            .contains("disabled reinforcement checkpoint")
    );
}
