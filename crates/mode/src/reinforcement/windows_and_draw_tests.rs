#![cfg(test)]
//! Zero-pack baseline tests for round windows (`earliest`/`latest`), level-4
//! tactic next-round exclusion (without purchase and across resume), and
//! ordinary draw last-candidate RNG skip vs refresh single-candidate RNG call.

use std::collections::BTreeMap;

use mechcore_document::r#match::{Offers, PoolDelta, Turn, TurnActions};

use super::test_support::{
    BaselinePack, MAP_ID, card_absent, card_spec, card_window, formation, make_stated, make_turn,
    refund_action, side_with,
};
use super::{deal_checkpoint, expand_pool, initial_members, level_four_skills, opening, verify};

const WIN_EARLY_ONLY: i32 = 3301;
const WIN_LATE_ONLY: i32 = 3302;
const WIN_ALWAYS_A: i32 = 3303;
const WIN_ALWAYS_B: i32 = 3304;
const WIN_GRP_OLD: i32 = 3310;
const WIN_GRP_REP_LATE: i32 = 3311;

const L4_TACTIC_A: i32 = 4001;
const L4_TACTIC_B: i32 = 4002;
const L4_EQUIP_A: i32 = 4011;
const L4_PERK_B: i32 = 4012;

const SEED4_S1: [u64; 4] = [
    2_994_572_110_366_339_150,
    2_523_847_457_011_703_759,
    3_781_186_616_645_174_159,
    5_106_431_633_402_079_328,
];
const WIN_S2: [u64; 4] = [
    9_091_076_728_958_643_123,
    15_343_439_338_686_371_866,
    4_391_566_481_226_204_290,
    6_927_184_869_308_352_080,
];
const WIN_S3: [u64; 4] = [
    2_119_161_353_308_545_339,
    3_487_614_747_332_226_447,
    11_854_517_737_380_839_532,
    537_019_407_354_837_840,
];
const WIN_S4: [u64; 4] = [
    8_009_619_619_037_370_010,
    6_660_344_784_448_026_991,
    10_769_565_713_853_335_571,
    17_776_775_782_162_042_960,
];

const L4_S1: [u64; 4] = [
    3_820_217_519_954_201_574,
    15_857_652_574_804_256_159,
    9_231_310_346_383_973_134,
    9_986_142_603_682_800_042,
];
const L4_S2: [u64; 4] = [
    9_902_690_650_998_322_783,
    5_793_184_302_690_852_397,
    10_231_866_535_623_862_907,
    3_478_990_143_030_875_512,
];
const L4_S3: [u64; 4] = [
    2_338_717_294_687_416_535,
    15_378_470_924_019_545_484,
    1_077_011_349_431_211_691,
    1_218_882_946_269_743_141,
];
const L4_S4: [u64; 4] = [
    11_676_610_363_572_403_894,
    7_447_154_074_556_125_248,
    17_888_235_892_161_082_499,
    15_186_307_246_262_176_217,
];

const SKIP_S2_DRAW: [u64; 4] = [
    5_800_766_159_358_892_256,
    18_417_924_843_416_892_091,
    6_786_757_041_459_492_547,
    13_713_093_314_455_027_962,
];
const SKIP_S2_REP: [u64; 4] = [
    1_249_567_135_691_532_961,
    17_381_234_382_774_721_688,
    3_787_262_225_896_795_683,
    11_405_410_289_740_733_834,
];

fn window_turns() -> Vec<Turn> {
    let empty = side_with(Vec::new());
    let has_trooper = side_with(vec![formation(0, "trooper", 1)]);
    let decline = refund_action(2, 50);
    let rep_delta = PoolDelta {
        removed: vec![WIN_GRP_OLD],
        added: vec![WIN_GRP_REP_LATE],
    };
    vec![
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
            WIN_S2,
            rep_delta.clone(),
            Some(Offers {
                dealt: vec![WIN_ALWAYS_B, WIN_EARLY_ONLY],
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
            WIN_S3,
            rep_delta.clone(),
            Some(Offers {
                dealt: vec![WIN_ALWAYS_B, WIN_ALWAYS_A],
                refund: 50,
            }),
            empty.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![decline.clone()],
                red: vec![decline],
            },
        ),
        make_turn(
            4,
            WIN_S4,
            rep_delta,
            Some(Offers {
                dealt: vec![WIN_GRP_REP_LATE, WIN_ALWAYS_B],
                refund: 50,
            }),
            empty.clone(),
            empty,
            TurnActions::default(),
        ),
    ]
}

#[test]
fn round_windows_limit_only_candidates_and_still_allow_refresh_replacement() {
    const SEED: i32 = 4;
    let mode = BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [1, 0, 0, 0])]))
        .add_specialist_card(
            "win_early_only",
            WIN_EARLY_ONLY,
            0,
            card_window(1, 0, 2, true),
        )
        .add_specialist_card(
            "win_late_only",
            WIN_LATE_ONLY,
            0,
            card_window(1, 4, 0, true),
        )
        .add_specialist_card("win_always_a", WIN_ALWAYS_A, 0, card_spec(1, true))
        .add_specialist_card("win_always_b", WIN_ALWAYS_B, 0, card_spec(1, true))
        .add_specialist_card("win_grp_old", WIN_GRP_OLD, 0, card_absent(1, &["trooper"]))
        .add_specialist_card(
            "win_grp_rep_late",
            WIN_GRP_REP_LATE,
            0,
            card_window(1, 4, 0, false),
        )
        .add_group("group_win", 1, &["win_grp_old", "win_grp_rep_late"])
        .build();

    let pred = opening::predict(&mode, SEED, MAP_ID).unwrap();
    let verified = verify(
        &mode,
        &make_stated(&mode, SEED, true, true, window_turns()),
        &pred,
    )
    .unwrap();

    assert_eq!(
        initial_members(&mode, SEED).unwrap(),
        vec![
            WIN_EARLY_ONLY,
            WIN_LATE_ONLY,
            WIN_ALWAYS_A,
            WIN_ALWAYS_B,
            WIN_GRP_OLD
        ]
    );
    assert_eq!(
        verified.pools[3].log,
        vec![(0, WIN_GRP_OLD), (1, WIN_GRP_REP_LATE)]
    );
    // WIN_EARLY_ONLY (latest=2) remains in persistent pool on round 4 with zero removal log.
    assert_eq!(
        expand_pool(&mode, SEED, &verified.checkpoints[3].reinforce_pool).unwrap(),
        vec![
            WIN_EARLY_ONLY,
            WIN_LATE_ONLY,
            WIN_ALWAYS_A,
            WIN_ALWAYS_B,
            WIN_GRP_REP_LATE
        ]
    );
    assert_eq!(
        verified.rounds[0].offers,
        vec![WIN_ALWAYS_B, WIN_EARLY_ONLY]
    );
    assert_eq!(
        (
            verified.rounds[0].before_offset,
            verified.rounds[0].after_offset
        ),
        (22, 28)
    );
    assert_eq!(verified.rounds[1].offers, vec![WIN_ALWAYS_B, WIN_ALWAYS_A]);
    assert_eq!(
        (
            verified.rounds[1].before_offset,
            verified.rounds[1].after_offset
        ),
        (28, 31)
    );
    assert_eq!(
        verified.rounds[2].offers,
        vec![WIN_GRP_REP_LATE, WIN_ALWAYS_B]
    );
    assert_eq!(
        (
            verified.rounds[2].before_offset,
            verified.rounds[2].after_offset
        ),
        (31, 35)
    );
    assert_eq!(verified.rounds[2].after_state, WIN_S4);
}

fn l4_turns() -> Vec<Turn> {
    let empty = side_with(Vec::new());
    let decline = refund_action(2, 50);
    vec![
        make_turn(
            1,
            L4_S1,
            PoolDelta::default(),
            None,
            empty.clone(),
            empty.clone(),
            TurnActions::default(),
        ),
        // Round 2 deals [4011, 4002]; BOTH decline (neither purchases 4002!).
        make_turn(
            2,
            L4_S2,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![L4_EQUIP_A, L4_TACTIC_B],
                refund: 50,
            }),
            empty.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![decline.clone()],
                red: vec![decline.clone()],
            },
        ),
        // Round 3 excludes both L4 tactics -> deals only [4011, 4012].
        make_turn(
            3,
            L4_S3,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![L4_EQUIP_A, L4_PERK_B],
                refund: 50,
            }),
            empty.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![decline.clone()],
                red: vec![decline],
            },
        ),
        // Round 4 has no exclusion -> L4 tactic 4002 returns in [4002, 4012].
        make_turn(
            4,
            L4_S4,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![L4_TACTIC_B, L4_PERK_B],
                refund: 50,
            }),
            empty.clone(),
            empty,
            TurnActions::default(),
        ),
    ]
}

#[test]
fn level_four_tactic_excludes_next_round_without_purchase_and_survives_resume() {
    const SEED: i32 = 1;
    let mode = BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [0, 0, 0, 1])]))
        .add_tactic_card("l4_tactic_a", L4_TACTIC_A, 200, card_spec(4, true))
        .add_tactic_card("l4_tactic_b", L4_TACTIC_B, 250, card_spec(4, true))
        .add_equipment_card("l4_equip_a", L4_EQUIP_A, 200, card_spec(4, true))
        .add_specialist_card("l4_perk_b", L4_PERK_B, 200, card_spec(4, true))
        .build();
    assert_eq!(level_four_skills(&mode), vec![L4_TACTIC_A, L4_TACTIC_B]);

    let pred = opening::predict(&mode, SEED, MAP_ID).unwrap();
    let turns = l4_turns();
    let full = verify(
        &mode,
        &make_stated(&mode, SEED, true, true, turns.clone()),
        &pred,
    )
    .unwrap();
    assert_eq!(full.pools[2].excluded, vec![3]);
    assert_eq!(full.pools[3].excluded, vec![3]);
    assert_eq!(
        (full.rounds[0].before_offset, full.rounds[0].after_offset),
        (21, 25)
    );
    assert_eq!(
        (full.rounds[1].before_offset, full.rounds[1].after_offset),
        (25, 28)
    );
    assert_eq!(
        (full.rounds[2].before_offset, full.rounds[2].after_offset),
        (28, 32)
    );
    assert_eq!(full.rounds[2].after_state, L4_S4);

    // Resuming from post-deal round 2 state reconstructs round-3 exclusion via offers alone.
    let resumed = verify(
        &mode,
        &make_stated(&mode, SEED, true, false, turns[1..].to_vec()),
        &pred,
    )
    .unwrap();
    assert_eq!(resumed.rounds[0].offers, vec![L4_EQUIP_A, L4_PERK_B]);
    assert_eq!(resumed.rounds[0].before_state, L4_S2);
    assert_eq!(resumed.rounds[0].after_state, L4_S3);
    assert_eq!(
        (
            resumed.rounds[0].before_offset,
            resumed.rounds[0].after_offset
        ),
        (0, 3)
    );
    assert_eq!(resumed.rounds[1].offers, vec![L4_TACTIC_B, L4_PERK_B]);
    assert_eq!(resumed.rounds[1].after_state, L4_S4);

    let r3_cp = deal_checkpoint(
        &mode,
        &make_stated(&mode, SEED, true, false, turns[1..=2].to_vec()),
    )
    .unwrap();
    assert_eq!(
        r3_cp.offers,
        Some(Offers {
            dealt: vec![L4_EQUIP_A, L4_PERK_B],
            refund: 50
        })
    );
    assert_eq!(r3_cp.checkpoint.random_state, L4_S3);
}

#[test]
fn ordinary_draw_last_candidate_skips_rng_unlike_refresh_replacement() {
    // Power-of-two weights [2, 2, 0, 0] -> every level pick consumes exactly 1 RNG call.
    // Level 1 has 1 card (3401), Level 2 has 2 cards (3402, 3403), ordinary_count=3:
    //   Draw without refresh = 3 level picks + 1 lv2 first-card pick + 0 last-cand picks = 4.
    //   Draw with 1-candidate refresh (3401 -> 3404) adds +1 call for refresh pick(0, 1) = 5.
    const SEED: i32 = 4;
    let mode = BaselinePack::new()
        .ordinary_count(3)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [2, 2, 0, 0])]))
        .add_specialist_card("l1_solo", 3401, 0, card_absent(1, &["trooper"]))
        .add_specialist_card("l1_rep", 3404, 0, card_spec(1, false))
        .add_specialist_card("l2_a", 3402, 50, card_spec(2, true))
        .add_specialist_card("l2_b", 3403, 50, card_spec(2, true))
        .add_group("g_solo", 1, &["l1_solo", "l1_rep"])
        .build();
    let pred = opening::predict(&mode, SEED, MAP_ID).unwrap();
    let empty = side_with(Vec::new());
    let has_trooper = side_with(vec![formation(0, "trooper", 1)]);
    let r1 = make_turn(
        1,
        SEED4_S1,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );

    let draw_only = verify(
        &mode,
        &make_stated(
            &mode,
            SEED,
            true,
            true,
            vec![
                r1.clone(),
                make_turn(
                    2,
                    SKIP_S2_DRAW,
                    PoolDelta::default(),
                    Some(Offers {
                        dealt: vec![3403, 3402, 3401],
                        refund: 50,
                    }),
                    empty.clone(),
                    empty.clone(),
                    TurnActions::default(),
                ),
            ],
        ),
        &pred,
    )
    .unwrap();
    assert_eq!(draw_only.rounds[0].offers, vec![3403, 3402, 3401]);
    assert_eq!(
        (
            draw_only.rounds[0].before_offset,
            draw_only.rounds[0].after_offset
        ),
        (22, 26)
    );
    assert_eq!(draw_only.rounds[0].after_state, SKIP_S2_DRAW);

    let with_rep = verify(
        &mode,
        &make_stated(
            &mode,
            SEED,
            true,
            true,
            vec![
                r1,
                make_turn(
                    2,
                    SKIP_S2_REP,
                    PoolDelta {
                        removed: vec![3401],
                        added: vec![3404],
                    },
                    Some(Offers {
                        dealt: vec![3404, 3402, 3403],
                        refund: 50,
                    }),
                    has_trooper,
                    empty,
                    TurnActions::default(),
                ),
            ],
        ),
        &pred,
    )
    .unwrap();
    assert_eq!(with_rep.rounds[0].offers, vec![3404, 3402, 3403]);
    assert_eq!(
        (
            with_rep.rounds[0].before_offset,
            with_rep.rounds[0].after_offset
        ),
        (22, 27)
    );
    assert_eq!(with_rep.rounds[0].after_state, SKIP_S2_REP);
}
