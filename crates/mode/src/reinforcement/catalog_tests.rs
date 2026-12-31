#![cfg(test)]
//! Zero-pack in-memory tests for [`OrdinaryCatalog`], [`OrdinaryCatalogBuilder`],
//! auto-discovery eligibility, supply-to-level derivation, cross-tier overrides,
//! construction-time exclusions before group/pool formation, native group/member
//! ordering, canonical-ref vs native-ID query parity, and fail-closed validation.

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::r#match::{
    Action, Offers, PoolDelta, ReinforceChoice, SideState, TurnActions,
};
use mechcore_document::names::OfferCardRef;
use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{
    CardEconomy, EquipmentSpec, PerkSpec, ReinforcementCardSpec, UnitCardSpec, VariantSpec,
};

use super::test_support::{BaselinePack, MAP_ID, make_stated, make_turn, side_with};
use super::{
    OrdinaryCardCategory, OrdinaryCatalogBuilder, StandardMode, compact_pool, deal_checkpoint,
    derive_ordinary_level, expand_pool, initial_members, level_four_skills, opening, repeatable,
    validate_members,
};
use crate::codec::check_side_board;
use crate::transition;

#[test]
fn derive_ordinary_level_covers_all_tier_bounds_and_rejects_negative() {
    for (supply, expected) in [
        (0, 1),
        (1, 1),
        (49, 1),
        (50, 2),
        (99, 2),
        (100, 3),
        (150, 3),
        (199, 3),
        (200, 4),
        (250, 4),
        (300, 4),
        (350, 4),
        (400, 4),
        (950, 4),
    ] {
        assert_eq!(derive_ordinary_level(supply).unwrap(), expected, "{supply}");
    }
    for bad in [-1, -50, i32::MIN] {
        assert!(derive_ordinary_level(bad).is_err(), "{bad}");
    }
}

fn build_auto_discovery_mode() -> Arc<StandardMode> {
    let mut bp = BaselinePack::new()
        .ordinary_count(4)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [25, 25, 25, 25])]));

    bp.rules.perks.insert(
        "free_perk".to_owned(),
        PerkSpec {
            supply: Some(0),
            ..PerkSpec::default()
        },
    );
    bp.native.perks.insert("free_perk".to_owned(), 5001);

    let trooper = bp.rules.units.get_mut("trooper").unwrap();
    trooper.variants.insert(
        "armored".to_owned(),
        VariantSpec {
            supply: Some(50),
            ..VariantSpec::default()
        },
    );
    trooper
        .variants
        .insert("internal_only".to_owned(), VariantSpec::default());
    bp.native
        .variants
        .entry("trooper".to_owned())
        .or_default()
        .extend([
            ("armored".to_owned(), 5002),
            ("internal_only".to_owned(), 5099),
        ]);
    bp.native
        .opening_groups
        .variant_groups
        .insert("trooper".to_owned(), 7);

    bp.rules.equipments.insert(
        "card_equip".to_owned(),
        EquipmentSpec {
            card: Some(CardEconomy { supply: 150 }),
            ..EquipmentSpec::default()
        },
    );
    bp.rules
        .equipments
        .insert("grant_only_equip".to_owned(), EquipmentSpec::default());
    bp.native.equipments.insert("card_equip".to_owned(), 5003);
    bp.native
        .equipments
        .insert("grant_only_equip".to_owned(), 5098);

    let mut card_tactic = bp.rules.tactics["orbital_strike"].clone();
    card_tactic.card = Some(CardEconomy { supply: 250 });
    bp.rules
        .tactics
        .insert("card_tactic".to_owned(), card_tactic);
    bp.native.tactics.insert("card_tactic".to_owned(), 5004);

    bp.rules
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .reinforcements
        .unit_cards
        .push(UnitCardSpec {
            slug: "trooper_1x_lv3@2".to_owned(),
            unit: "trooper".to_owned(),
            squads: 1,
            level: 3,
            from_round: 2,
            supply: 0,
            retired: false,
        });
    bp.native
        .unit_cards
        .insert("trooper_1x_lv3@2".to_owned(), 10299);
    assert!(
        bp.rules.modes["standard_1v1"]
            .reinforcements
            .cards
            .is_empty()
    );
    bp.build()
}

fn deal_round_two(mode: &StandardMode, seed: i32) -> Vec<i32> {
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
        side_with(Vec::new()),
        side_with(Vec::new()),
        TurnActions::default(),
    );
    deal_checkpoint(mode, &make_stated(mode, seed, true, true, vec![r1, r2]))
        .unwrap()
        .offers
        .unwrap()
        .dealt
}

#[test]
fn unregistered_ordinary_cards_auto_discover_and_exclude_non_card_entities() {
    let mode = build_auto_discovery_mode();
    let cat = &mode.ordinary_catalog;
    assert_eq!(cat.len(), 4);
    assert_eq!(
        initial_members(&mode, 7).unwrap(),
        vec![5001, 5002, 5003, 5004]
    );

    for absent in [
        "open_spec_1",
        "trooper.internal_only",
        "grant_only_equip",
        "orbital_strike",
        "trooper_1x_lv3@2",
        "long_barrel",
        "enhanced_range",
    ] {
        assert!(!cat.contains(absent), "unexpectedly discovered {absent}");
    }
    for spec in mode.rules.rules.modes["standard_1v1"]
        .opening
        .specialists
        .keys()
    {
        assert!(!cat.contains(spec));
        assert!(!cat.contains_id(mode.rules.ids.perks[spec]));
    }

    for (canonical, id, category, supply, level, rep) in [
        ("free_perk", 5001, OrdinaryCardCategory::Perk, 0, 1, true),
        (
            "trooper.armored",
            5002,
            OrdinaryCardCategory::Variant,
            50,
            2,
            false,
        ),
        (
            "card_equip",
            5003,
            OrdinaryCardCategory::Equipment,
            150,
            3,
            true,
        ),
        (
            "card_tactic",
            5004,
            OrdinaryCardCategory::Tactic,
            250,
            4,
            true,
        ),
    ] {
        let by_ref = cat.get(canonical).unwrap();
        assert_eq!(by_ref, cat.by_id(id).unwrap());
        assert_eq!(
            (
                by_ref.category,
                by_ref.supply,
                by_ref.level,
                by_ref.repeatable
            ),
            (category, supply, level, rep)
        );
        assert_eq!(repeatable(&mode, id), rep);
        assert_eq!(mode.economy.card(id), Some(supply));
    }
    let var_entry = cat.get("trooper.armored").unwrap();
    assert_eq!(var_entry.owner_unit.as_deref(), Some("trooper"));
    assert_eq!(var_entry.variant_slug.as_deref(), Some("armored"));
    assert_eq!(var_entry.group_id, Some(7));
    assert_eq!(cat.group_members("trooper.armored"), &["trooper.armored"]);
    assert_eq!(cat.group_member_ids(5002), &[5002]);
    assert_eq!(cat.group_members("free_perk"), &[] as &[String]);

    // Unit card level (3) is never overwritten by supply-to-level derivation (0 -> L1).
    assert_eq!(mode.economy.unit_reinforcement(10299).unwrap().level, 3);
    assert_eq!(
        mode.name_refs.offer_cards.get(&10299),
        Some(&OfferCardRef::Unit {
            unit: "trooper".to_owned(),
            level: 3,
            squads: 1,
            cost: 0,
        })
    );

    let mut got = deal_round_two(&mode, 7);
    got.sort_unstable();
    assert_eq!(got, vec![5001, 5002, 5003, 5004]);
}

fn build_supply_override_rules() -> Arc<CompiledRules> {
    let mut bp = BaselinePack::new()
        .ordinary_count(1)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [0, 0, 0, 100])]));
    bp.rules.perks.insert(
        "scalable_perk".to_owned(),
        PerkSpec {
            supply: Some(0),
            ..PerkSpec::default()
        },
    );
    bp.native.perks.insert("scalable_perk".to_owned(), 6001);
    let mut tac = bp.rules.tactics["orbital_strike"].clone();
    tac.card = Some(CardEconomy { supply: 150 });
    bp.rules.tactics.insert("promo_tactic".to_owned(), tac);
    bp.native.tactics.insert("promo_tactic".to_owned(), 6002);
    bp.native.legacy.level_four_powers_extra = vec![999_001];
    bp.rules.validate().unwrap();
    CompiledRules::from_rules(Arc::new(bp.rules), Some(&bp.native)).unwrap()
}

#[test]
fn supply_override_updates_tier_weights_economy_charge_offer_display_and_l4_tactics() {
    let compiled = build_supply_override_rules();

    // Baseline: perk is L1 (0), tactic is L3 (150); legacy extra stays non-candidate.
    let base = StandardMode::from_compiled_rules(Arc::clone(&compiled)).unwrap();
    assert_eq!(base.ordinary_catalog.effective_level(6001), Some(1));
    assert_eq!(base.ordinary_catalog.effective_level(6002), Some(3));
    assert_eq!(base.ordinary_catalog.level_four_tactics(), &[] as &[i32]);
    assert_eq!(level_four_skills(&base), vec![999_001]);
    assert!(!base.ordinary_catalog.contains_id(999_001));

    let boosted = StandardMode::from_compiled_rules_with_catalog(compiled, |builder| {
        assert_eq!(builder.get("scalable_perk").unwrap().level, 1);
        builder.override_supply("scalable_perk", 350)?;
        builder.override_supply("promo_tactic", 200)?;
        assert_eq!(builder.get("scalable_perk").unwrap().level, 4);
        assert_eq!(builder.get("promo_tactic").unwrap().level, 4);
        Ok(())
    })
    .unwrap();

    assert_eq!(boosted.ordinary_catalog.effective_supply(6001), Some(350));
    assert_eq!(boosted.ordinary_catalog.effective_level(6001), Some(4));
    assert_eq!(boosted.ordinary_catalog.effective_supply(6002), Some(200));
    assert_eq!(boosted.ordinary_catalog.effective_level(6002), Some(4));
    assert_eq!(boosted.ordinary_catalog.level_four_tactics(), &[6002]);
    assert_eq!(level_four_skills(&boosted), vec![6002, 999_001]);
    assert_eq!(boosted.economy.card(6001), Some(350));
    assert_eq!(boosted.economy.card(6002), Some(200));
    assert_eq!(
        boosted.name_refs.offer_cards.get(&6001),
        Some(&OfferCardRef::Perk { cost: 350 })
    );
    assert_eq!(
        boosted.name_refs.offer_cards.get(&6002),
        Some(&OfferCardRef::CommanderSkill { cost: 200 })
    );

    let dealt = deal_round_two(&boosted, 5);
    assert!([6001, 6002].contains(&dealt[0]));

    let mut side = SideState {
        supply: 400,
        reinforce_choice: Some(Offers::UNANSWERED),
        ..side_with(Vec::new())
    };
    transition::open_allowances(&boosted, &mut side);
    let offers = Offers {
        dealt: vec![6001],
        refund: 50,
    };
    let after = transition::step(
        &boosted,
        &side,
        &Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(6001),
        },
        Some(&offers),
    )
    .unwrap();
    assert_eq!(after.supply, 50);
    assert_eq!(after.perks, vec![6001]);
}

fn build_three_group_rules() -> Arc<CompiledRules> {
    let bp = BaselinePack::new()
        .ordinary_count(2)
        .unit_rounds(vec![99], BTreeMap::from([(99, 50)]))
        .weights(BTreeMap::from([(2, [100, 0, 0, 0])]))
        // Pin non-contiguous group IDs intentionally out of alphabetical and unit-ID order:
        // brawler (unit 4) -> group 2; trooper (unit 1) -> group 10 (zeta ID < alpha ID);
        // sniper (unit 2) -> group 25.
        .add_variant_card(
            "brawler",
            "v_b1",
            3101,
            2,
            0,
            ReinforcementCardSpec::default(),
        )
        .add_variant_card(
            "brawler",
            "v_b2",
            3102,
            2,
            0,
            ReinforcementCardSpec::default(),
        )
        .add_variant_card(
            "trooper",
            "zeta",
            3201,
            10,
            0,
            ReinforcementCardSpec::default(),
        )
        .add_variant_card(
            "trooper",
            "alpha",
            3202,
            10,
            0,
            ReinforcementCardSpec::default(),
        )
        .add_variant_card(
            "sniper",
            "solo",
            3301,
            25,
            0,
            ReinforcementCardSpec::default(),
        );
    bp.rules.validate().unwrap();
    CompiledRules::from_rules(Arc::new(bp.rules), Some(&bp.native)).unwrap()
}

#[test]
fn exclusions_run_before_group_and_pool_formation_and_preserve_native_group_order() {
    let compiled = build_three_group_rules();

    let full = StandardMode::from_compiled_rules(Arc::clone(&compiled)).unwrap();
    let group_ids: Vec<i32> = full
        .ordinary_catalog
        .groups()
        .iter()
        .map(|g| g.group_id)
        .collect();
    assert_eq!(group_ids, vec![2, 10, 25]);
    assert_eq!(
        full.ordinary_catalog.group_members("trooper.alpha"),
        &["trooper.zeta", "trooper.alpha"]
    );
    assert_eq!(full.ordinary_catalog.group_member_ids(3202), &[3201, 3202]);
    assert_eq!(opening::initialize(&full, 9).unwrap().officer_draws, 2);

    // Exclude one member of group 2 (becomes singleton -> skips RNG) and the sole
    // member of group 25 (group dropped completely).
    let trimmed = StandardMode::from_compiled_rules_with_catalog(compiled, |builder| {
        builder.exclude("brawler.v_b1")?;
        builder.exclude("sniper.solo")?;
        assert!(!builder.contains("brawler.v_b1"));
        assert!(builder.is_excluded("brawler.v_b1"));
        Ok(())
    })
    .unwrap();

    let trimmed_ids: Vec<i32> = trimmed
        .ordinary_catalog
        .groups()
        .iter()
        .map(|g| g.group_id)
        .collect();
    assert_eq!(trimmed_ids, vec![2, 10]);
    assert_eq!(
        trimmed.ordinary_catalog.group_members("brawler.v_b2"),
        &["brawler.v_b2"]
    );
    assert!(trimmed.ordinary_catalog.group_by_id(25).is_none());

    let init = opening::initialize(&trimmed, 9).unwrap();
    assert_eq!(init.officer_draws, 1);
    assert_eq!(init.officers.get(&2), Some(&3102));
    assert!(!init.officers.contains_key(&25));

    // Excluded cards cannot enter `reinforce_pool`, yet static offer metadata
    // remains intact so historical offers decode without consulting active pools.
    assert!(validate_members(&trimmed, &[3101]).is_err());
    assert!(validate_members(&trimmed, &[3301]).is_err());
    assert!(trimmed.name_refs.offer_cards.contains_key(&3101));
    assert!(trimmed.name_refs.offer_cards.contains_key(&3301));
    assert_eq!(trimmed.economy.card(3101), Some(0));

    // Two active variants in the same unit group are rejected fail-closed.
    assert!(validate_members(&trimmed, &[3102, 3201, 3202]).is_err());
    assert!(compact_pool(&trimmed, 9, &[3102, 3201, 3202]).is_err());
    let init_members = initial_members(&trimmed, 9).unwrap();
    let other_trooper = if init_members.contains(&3201) {
        3202
    } else {
        3201
    };
    assert!(
        expand_pool(
            &trimmed,
            9,
            &PoolDelta {
                removed: Vec::new(),
                added: vec![other_trooper],
            },
        )
        .is_err()
    );
}

#[test]
fn builder_fail_closed_matrix_and_r3_repeatable_separation() {
    let mut bp = BaselinePack::new()
        .add_variant_card(
            "trooper",
            "alpha",
            3501,
            1,
            0,
            ReinforcementCardSpec::default(),
        )
        .add_specialist_card("perk_a", 3502, 50, ReinforcementCardSpec::default());
    bp.rules
        .equipments
        .insert("grant_only_eq".to_owned(), EquipmentSpec::default());
    bp.rules.validate().unwrap();
    let compiled = CompiledRules::from_rules(Arc::new(bp.rules), Some(&bp.native)).unwrap();

    for bad_ref in [
        "ghost_card",
        "open_spec_1",
        "grant_only_eq",
        "orbital_strike",
        "long_barrel",
        "trooper_1x_lv1@2",
    ] {
        let mut b = OrdinaryCatalogBuilder::from_rules(&compiled).unwrap();
        assert!(b.exclude(bad_ref).is_err(), "exclude {bad_ref}");
        assert!(
            b.override_supply(bad_ref, 50).is_err(),
            "override_supply {bad_ref}"
        );
        assert!(
            b.override_repeatable(bad_ref, false).is_err(),
            "override_repeatable {bad_ref}"
        );
    }

    let mut b_neg = OrdinaryCatalogBuilder::from_rules(&compiled).unwrap();
    assert!(b_neg.override_supply("perk_a", -1).is_err());

    let mut b_dup_ex = OrdinaryCatalogBuilder::from_rules(&compiled).unwrap();
    b_dup_ex.exclude("perk_a").unwrap();
    assert!(b_dup_ex.exclude("perk_a").is_err());
    assert!(b_dup_ex.override_supply("perk_a", 100).is_err());
    assert!(b_dup_ex.override_repeatable("perk_a", false).is_err());

    let mut b_ovr_then_ex = OrdinaryCatalogBuilder::from_rules(&compiled).unwrap();
    b_ovr_then_ex.override_supply("perk_a", 100).unwrap();
    assert!(b_ovr_then_ex.override_supply("perk_a", 150).is_err());
    assert!(b_ovr_then_ex.exclude("perk_a").is_err());

    let mut b_rep_dup = OrdinaryCatalogBuilder::from_rules(&compiled).unwrap();
    b_rep_dup.override_repeatable("perk_a", false).unwrap();
    assert!(b_rep_dup.override_repeatable("perk_a", true).is_err());
    assert!(b_rep_dup.exclude("perk_a").is_err());

    let r3_mode = StandardMode::from_compiled_rules_with_catalog(compiled, |builder| {
        builder.override_repeatable("trooper.alpha", true)?;
        builder.override_repeatable("perk_a", false)?;
        Ok(())
    })
    .unwrap();
    assert!(repeatable(&r3_mode, 3501));
    assert!(!repeatable(&r3_mode, 3502));
    let dup_var_side = SideState {
        variants: vec![3501, 3501],
        ..SideState::default()
    };
    assert!(check_side_board(&r3_mode, &dup_var_side, false).is_err());
    let dup_perk_side = SideState {
        perks: vec![3502, 3502],
        ..SideState::default()
    };
    assert!(check_side_board(&r3_mode, &dup_perk_side, false).is_err());
}

#[test]
fn reinforcements_cards_rejects_non_ordinary_perks_and_policies() {
    let mut supply_less = BaselinePack::new();
    supply_less
        .rules
        .perks
        .insert("supply_less_perk".to_owned(), PerkSpec::default());
    supply_less
        .rules
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .reinforcements
        .cards
        .insert(
            "supply_less_perk".to_owned(),
            ReinforcementCardSpec::default(),
        );
    assert!(
        CompiledRules::from_rules(Arc::new(supply_less.rules), Some(&supply_less.native))
            .unwrap_err()
            .contains("must declare exactly one of `core_hp_delta` or `supply`")
    );

    let mut opening_ref = BaselinePack::new();
    opening_ref
        .rules
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .reinforcements
        .cards
        .insert("open_spec_1".to_owned(), ReinforcementCardSpec::default());
    assert!(
        CompiledRules::from_rules(Arc::new(opening_ref.rules), Some(&opening_ref.native))
            .unwrap_err()
            .contains("cannot reference an opening perk")
    );
}
