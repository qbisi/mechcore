#![cfg(test)]
//! Zero-pack baseline tests for ordinary reinforcement appearance conditions:
//! bilateral per-player supply-share accounting (zero, 15% exact, over-limit),
//! formation/upgrade/unlock/tech investment formula, `absent_units`,
//! pre-delivery (`delivered_before`) sampling, and fail-closed validation.

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::r#match::{Offers, PoolDelta, SideState, Turn, TurnActions};
use mechcore_modpack::pack_rules::{GrantPayload, GrantSpec, GrantTiming, UnitCostSpec};

use super::test_support::{
    BaselinePack, MAP_ID, UNIT_GUARDIAN, UNIT_TANK, card_absent, card_share, card_spec, formation,
    make_stated, make_turn, refund_action, replay_log, side_with,
};
use super::{StandardMode, deal_checkpoint, expand_pool, initial_members, opening, verify};

const CARD_SHARE_ZERO: i32 = 3101;
const CARD_SHARE_FLOOR: i32 = 3102;
const CARD_FILLER_A: i32 = 3111;
const CARD_FILLER_B: i32 = 3112;
const CARD_ABSENT_TANK: i32 = 3120;
const CARD_ABSENT_TROOPER: i32 = 3131;
const CARD_SHARE_TROOPER: i32 = 3132;
const OFFICER_DELIVER_TROOPER_R3: i32 = 7001;
const OFFICER_UNLOCK_R2: i32 = 7002;

const PRE_SEED: i32 = 23;
const PRE_S1: [u64; 4] = [
    2_276_861_688_353_088_210,
    7_139_577_422_058_071_421,
    13_149_559_343_359_236_197,
    3_543_887_315_002_687_839,
];
const PRE_S2: [u64; 4] = [
    10_931_569_316_490_547_890,
    10_692_631_834_412_947_596,
    3_414_599_106_973_712_656,
    16_259_006_513_237_637_371,
];
const PRE_S3: [u64; 4] = [
    16_185_534_006_513_135_567,
    17_641_527_123_925_201_885,
    18_291_061_755_574_337_111,
    1_642_543_212_606_316_927,
];
const PRE_S4: [u64; 4] = [
    11_124_189_137_816_730_756,
    872_632_794_468_824_176,
    3_352_309_826_971_143_670,
    4_668_126_053_962_540_519,
];
const PRE_S5: [u64; 4] = [
    601_797_378_927_079_180,
    10_911_773_457_200_165_379,
    17_248_487_185_475_726_176,
    216_658_236_709_690_994,
];

fn share_mode() -> Arc<StandardMode> {
    BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_specialist_card(
            "share_zero",
            CARD_SHARE_ZERO,
            0,
            card_share(1, 0, 15, &["trooper"]),
        )
        .add_specialist_card(
            "share_floor",
            CARD_SHARE_FLOOR,
            0,
            card_share(1, 1, 15, &["trooper"]),
        )
        .add_specialist_card("filler_a", CARD_FILLER_A, 0, card_spec(1, true))
        .add_specialist_card("filler_b", CARD_FILLER_B, 0, card_spec(1, true))
        .build()
}

fn deal_r2(mode: &StandardMode, seed: i32, blue: SideState, red: SideState) -> super::Dealt {
    let pred = opening::predict(mode, seed, MAP_ID).unwrap();
    let r1 = make_turn(
        1,
        pred.after_opening_state,
        PoolDelta::default(),
        None,
        side_with(Vec::new()),
        side_with(Vec::new()),
        TurnActions::default(),
    );
    let r2 = make_turn(
        2,
        [0; 4],
        PoolDelta::default(),
        None,
        blue,
        red,
        TurnActions::default(),
    );
    deal_checkpoint(mode, &make_stated(mode, seed, true, true, vec![r1, r2])).unwrap()
}

#[test]
fn bilateral_supply_share_handles_zero_exact_15_and_single_side_over_limit() {
    let mode = share_mode();
    let seed = 17;

    // 1. Both sides at zero investment: low==0 passes (3101 stays), low==1 fails (3102 removed).
    let zero_dealt = deal_r2(&mode, seed, side_with(Vec::new()), side_with(Vec::new()));
    assert_eq!(
        zero_dealt.checkpoint.reinforce_pool,
        PoolDelta {
            removed: vec![CARD_SHARE_FLOOR],
            added: Vec::new(),
        }
    );
    assert_eq!(
        expand_pool(&mode, seed, &zero_dealt.checkpoint.reinforce_pool).unwrap(),
        vec![CARD_SHARE_ZERO, CARD_FILLER_A, CARD_FILLER_B]
    );
    assert_eq!(zero_dealt.offers.as_ref().unwrap().refund, 50);

    // 2. Both sides invest to exact 15% (150 / 1000) via different compositions:
    //    Blue: trooper lv2 (150) + guardian lv1 (400 + 200 unlock) + sniper lv2 (150) + sniper lv1 (100) = 1000.
    //    Red:  trooper lv2 (150) + brawler lv1 (200) + armor_plates (200) + tank lv2 (300) + sniper lv2 (150) = 1000.
    let blue_exact = side_with(vec![
        formation(0, "trooper", 2),
        formation(1, "guardian", 1),
        formation(2, "sniper", 2),
        formation(3, "sniper", 1),
    ]);
    let mut red_exact = side_with(vec![
        formation(0, "trooper", 2),
        formation(1, "brawler", 1),
        formation(2, "tank", 2),
        formation(3, "sniper", 2),
    ]);
    red_exact.techs.push(
        mode.rules
            .ids
            .technology_id("brawler", "armor_plates")
            .unwrap(),
    );

    let exact_dealt = deal_r2(&mode, seed, blue_exact.clone(), red_exact.clone());
    assert_eq!(exact_dealt.checkpoint.reinforce_pool, PoolDelta::default());
    assert_eq!(
        expand_pool(&mode, seed, &exact_dealt.checkpoint.reinforce_pool).unwrap(),
        vec![
            CARD_SHARE_ZERO,
            CARD_SHARE_FLOOR,
            CARD_FILLER_A,
            CARD_FILLER_B
        ]
    );

    // 3. Only red exceeds 15% (trooper lv3 -> 200 / 1050 = 19.05%), blue stays at 15%: both removed.
    let mut red_over = red_exact;
    red_over.units[0].level = Some(3);
    assert_eq!(
        deal_r2(&mode, seed, blue_exact, red_over)
            .checkpoint
            .reinforce_pool,
        PoolDelta {
            removed: vec![CARD_SHARE_ZERO, CARD_SHARE_FLOOR],
            added: Vec::new(),
        }
    );

    // 4. Only blue exceeds 15% (trooper lv1 alone -> 100/100 = 100%), red at zero: both removed.
    let blue_over = side_with(vec![formation(0, "trooper", 1)]);
    assert_eq!(
        deal_r2(&mode, seed, blue_over, side_with(Vec::new()))
            .checkpoint
            .reinforce_pool,
        PoolDelta {
            removed: vec![CARD_SHARE_ZERO, CARD_SHARE_FLOOR],
            added: Vec::new(),
        }
    );
}

#[test]
fn investment_formula_applies_tech_step_cap_and_excludes_unfielded_unlocks() {
    // brawler: base 200 + 3 techs (base 200) under tech_step=100, tech_cap=250
    //   => 200 + 200 + min(300,250) + min(400,250) = 900.
    // trooper supply=159 => 159/1059 = 15.014% > 15% (fails ONLY when cap holds).
    // trooper supply=158 => 158/1058 = 14.934% <= 15% (passes).
    let build_with_trooper_supply = |trooper_supply: i32| {
        BaselinePack::new()
            .ordinary_count(2)
            .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
            .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
            .unit_cost_override(
                "trooper",
                UnitCostSpec {
                    supply: trooper_supply,
                    unlock: 0,
                    upgrade: 50,
                    tech_step: 0,
                    tech_cap: 0,
                },
            )
            .unit_cost_override(
                "brawler",
                UnitCostSpec {
                    supply: 200,
                    unlock: 0,
                    upgrade: 100,
                    tech_step: 100,
                    tech_cap: 250,
                },
            )
            .add_specialist_card(
                "share_zero",
                CARD_SHARE_ZERO,
                0,
                card_share(1, 0, 15, &["trooper"]),
            )
            .add_specialist_card("filler_a", CARD_FILLER_A, 0, card_spec(1, true))
            .add_specialist_card("filler_b", CARD_FILLER_B, 0, card_spec(1, true))
            .build()
    };

    let make_side = |mode: &StandardMode, field_guardian: bool| {
        let mut units = vec![formation(0, "trooper", 1), formation(1, "brawler", 1)];
        if field_guardian {
            units.push(formation(2, "guardian", 1));
        }
        let mut s = side_with(units);
        s.unlocked_units.push(UNIT_GUARDIAN);
        for tech in ["armor_plates", "heavy_plating", "close_quarters_stance"] {
            s.techs
                .push(mode.rules.ids.technology_id("brawler", tech).unwrap());
        }
        s
    };

    let mode_158 = build_with_trooper_supply(158);
    assert_eq!(
        deal_r2(
            &mode_158,
            17,
            make_side(&mode_158, false),
            side_with(Vec::new())
        )
        .checkpoint
        .reinforce_pool,
        PoolDelta::default()
    );

    let mode_159 = build_with_trooper_supply(159);
    assert_eq!(
        deal_r2(
            &mode_159,
            17,
            make_side(&mode_159, false),
            side_with(Vec::new())
        )
        .checkpoint
        .reinforce_pool,
        PoolDelta {
            removed: vec![CARD_SHARE_ZERO],
            added: Vec::new(),
        }
    );

    // Fielding guardian adds supply(400) + unlock(200) = 600 => 159/1659 = 9.58% <= 15%.
    assert_eq!(
        deal_r2(
            &mode_159,
            17,
            make_side(&mode_159, true),
            side_with(Vec::new())
        )
        .checkpoint
        .reinforce_pool,
        PoolDelta::default()
    );
}

#[test]
fn absent_units_fails_when_either_side_fields_and_ignores_unfielded_unlocks() {
    let mode = BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_specialist_card(
            "absent_tank",
            CARD_ABSENT_TANK,
            0,
            card_absent(1, &["tank"]),
        )
        .add_specialist_card("filler_a", CARD_FILLER_A, 0, card_spec(1, true))
        .add_specialist_card("filler_b", CARD_FILLER_B, 0, card_spec(1, true))
        .build();
    let seed = 19;

    let mut blue_unlocked = side_with(Vec::new());
    blue_unlocked.unlocked_units.push(UNIT_TANK);
    let mut red_unlocked = side_with(Vec::new());
    red_unlocked.unlocked_units.push(UNIT_TANK);
    assert_eq!(
        deal_r2(&mode, seed, blue_unlocked, red_unlocked)
            .checkpoint
            .reinforce_pool,
        PoolDelta::default()
    );

    assert_eq!(
        deal_r2(
            &mode,
            seed,
            side_with(vec![formation(0, "tank", 1)]),
            side_with(Vec::new()),
        )
        .checkpoint
        .reinforce_pool,
        PoolDelta {
            removed: vec![CARD_ABSENT_TANK],
            added: Vec::new(),
        }
    );

    assert_eq!(
        deal_r2(
            &mode,
            seed,
            side_with(Vec::new()),
            side_with(vec![formation(0, "tank", 1)]),
        )
        .checkpoint
        .reinforce_pool,
        PoolDelta {
            removed: vec![CARD_ABSENT_TANK],
            added: Vec::new(),
        }
    );
}

fn pre_delivery_mode() -> Arc<StandardMode> {
    BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![2], BTreeMap::from([(2, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_grant_officer(
            "deliver_trooper_r3",
            OFFICER_DELIVER_TROOPER_R3,
            vec![GrantSpec {
                timing: GrantTiming::Round(3),
                payload: GrantPayload::Unit {
                    unit: "trooper".to_owned(),
                    level: 2,
                },
            }],
        )
        .add_specialist_card(
            "absent_trooper",
            CARD_ABSENT_TROOPER,
            0,
            card_absent(1, &["trooper"]),
        )
        .add_specialist_card(
            "share_trooper",
            CARD_SHARE_TROOPER,
            0,
            card_share(1, 0, 15, &["trooper"]),
        )
        .add_specialist_card("filler_a", CARD_FILLER_A, 0, card_spec(1, true))
        .add_specialist_card("filler_b", CARD_FILLER_B, 0, card_spec(1, true))
        .build()
}

fn pre_delivery_turns() -> Vec<Turn> {
    let empty = side_with(Vec::new());
    let mut blue_delivered = side_with(vec![formation(0, "trooper", 2)]);
    blue_delivered.officers.push(OFFICER_DELIVER_TROOPER_R3);
    let decline_unit = refund_action(4, 50);
    let decline_ord = refund_action(2, 50);
    let removed_both = PoolDelta {
        removed: vec![CARD_ABSENT_TROOPER, CARD_SHARE_TROOPER],
        added: Vec::new(),
    };
    vec![
        make_turn(
            1,
            PRE_S1,
            PoolDelta::default(),
            None,
            empty.clone(),
            empty.clone(),
            TurnActions::default(),
        ),
        make_turn(
            2,
            PRE_S2,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![10205, 10204, 10206, 10201],
                refund: 50,
            }),
            empty.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![decline_unit.clone()],
                red: vec![decline_unit],
            },
        ),
        // Round 3: granted squad sits at index 0, next_index.unit=1 -> delivered_before = 0.
        make_turn(
            3,
            PRE_S3,
            PoolDelta::default(),
            Some(Offers {
                dealt: vec![CARD_SHARE_TROOPER, CARD_FILLER_A],
                refund: 50,
            }),
            blue_delivered.clone(),
            empty.clone(),
            TurnActions {
                blue: vec![decline_ord.clone()],
                red: vec![decline_ord.clone()],
            },
        ),
        // Round 4: same surviving squad, no grant on round 4 -> delivered_before = 1.
        make_turn(
            4,
            PRE_S4,
            removed_both.clone(),
            Some(Offers {
                dealt: vec![CARD_FILLER_A, CARD_FILLER_B],
                refund: 50,
            }),
            blue_delivered,
            empty.clone(),
            TurnActions {
                blue: vec![decline_ord.clone()],
                red: vec![decline_ord],
            },
        ),
        make_turn(
            5,
            PRE_S5,
            removed_both,
            Some(Offers {
                dealt: vec![CARD_FILLER_A, CARD_FILLER_B],
                refund: 50,
            }),
            empty.clone(),
            empty,
            TurnActions::default(),
        ),
    ]
}

#[test]
fn pre_delivery_sampling_excludes_round_opening_granted_squad_until_next_round() {
    let mode = pre_delivery_mode();
    let pred = opening::predict(&mode, PRE_SEED, MAP_ID).unwrap();
    let verified = verify(
        &mode,
        &make_stated(&mode, PRE_SEED, true, true, pre_delivery_turns()),
        &pred,
    )
    .unwrap();

    let expected_init = vec![
        CARD_FILLER_A,
        CARD_FILLER_B,
        CARD_ABSENT_TROOPER,
        CARD_SHARE_TROOPER,
    ];
    assert_eq!(initial_members(&mode, PRE_SEED).unwrap(), expected_init);
    assert_eq!(verified.pools[2].log, Vec::<(i32, i32)>::new());
    assert_eq!(verified.pools[3].log, Vec::<(i32, i32)>::new());
    assert_eq!(
        verified.pools[4].log,
        vec![(0, CARD_ABSENT_TROOPER), (0, CARD_SHARE_TROOPER)]
    );
    assert_eq!(
        replay_log(&expected_init, &verified.pools[4].log),
        vec![CARD_FILLER_A, CARD_FILLER_B]
    );
    assert_eq!(
        verified.rounds[1].offers,
        vec![CARD_SHARE_TROOPER, CARD_FILLER_A]
    );
    assert_eq!(
        (
            verified.rounds[1].before_offset,
            verified.rounds[1].after_offset
        ),
        (27, 31)
    );
    assert_eq!(
        verified.rounds[2].offers,
        vec![CARD_FILLER_A, CARD_FILLER_B]
    );
    assert_eq!(
        (
            verified.rounds[2].before_offset,
            verified.rounds[2].after_offset
        ),
        (31, 35)
    );
    assert_eq!(verified.rounds[3].after_state, PRE_S5);
}

fn deal_r2_err(mode: &StandardMode, seed: i32, blue: SideState, red: SideState) -> String {
    let pred = opening::predict(mode, seed, MAP_ID).unwrap();
    let r1 = make_turn(
        1,
        pred.after_opening_state,
        PoolDelta::default(),
        None,
        side_with(Vec::new()),
        side_with(Vec::new()),
        TurnActions::default(),
    );
    let r2 = make_turn(
        2,
        [0; 4],
        PoolDelta::default(),
        None,
        blue,
        red,
        TurnActions::default(),
    );
    deal_checkpoint(mode, &make_stated(mode, seed, true, true, vec![r1, r2])).unwrap_err()
}

#[test]
fn fail_closed_invalid_share_bounds_late_unlock_and_out_of_loadout_tech() {
    let empty = side_with(Vec::new());

    // 1. Inverted supply_share (low > high) refused.
    let bad_share = BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_specialist_card("bad_share", 3199, 0, card_share(1, 20, 10, &["trooper"]))
        .add_specialist_card("filler_a", CARD_FILLER_A, 0, card_spec(1, true))
        .add_specialist_card("filler_b", CARD_FILLER_B, 0, card_spec(1, true))
        .build();
    let err = deal_r2_err(&bad_share, 17, empty.clone(), empty.clone());
    assert!(err.contains("above its floor"), "unexpected error: {err}");

    // 2. Officer unlocking a unit on round > 1 refused by delivered_before.
    let unlock_mode = BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        .add_grant_officer(
            "late_unlock",
            OFFICER_UNLOCK_R2,
            vec![GrantSpec {
                timing: GrantTiming::Round(2),
                payload: GrantPayload::Unlock {
                    unit: "tank".to_owned(),
                },
            }],
        )
        .add_specialist_card("filler_a", CARD_FILLER_A, 0, card_spec(1, true))
        .add_specialist_card("filler_b", CARD_FILLER_B, 0, card_spec(1, true))
        .build();
    let mut blue_u = empty.clone();
    blue_u.officers.push(OFFICER_UNLOCK_R2);
    let err = deal_r2_err(&unlock_mode, 17, blue_u, empty.clone());
    assert!(
        err.contains("unlocks a unit as round 2 opens"),
        "unexpected error: {err}"
    );

    // 3. Technology outside side's tech_loadout refused.
    let mode = share_mode();
    let pred = opening::predict(&mode, 17, MAP_ID).unwrap();
    let mut blue_t = side_with(vec![formation(0, "brawler", 1)]);
    blue_t.techs.push(
        mode.rules
            .ids
            .technology_id("brawler", "armor_plates")
            .unwrap(),
    );
    let r1_t = make_turn(
        1,
        pred.after_opening_state,
        PoolDelta::default(),
        None,
        empty.clone(),
        empty.clone(),
        TurnActions::default(),
    );
    let r2_t = make_turn(
        2,
        [0; 4],
        PoolDelta::default(),
        None,
        blue_t,
        empty,
        TurnActions::default(),
    );
    let mut stated_t = make_stated(&mode, 17, true, true, vec![r1_t, r2_t]);
    stated_t.blue.tech_loadout.clear();
    let err = deal_checkpoint(&mode, &stated_t).unwrap_err();
    assert!(
        err.contains("outside its unit loadout"),
        "unexpected error: {err}"
    );
}
