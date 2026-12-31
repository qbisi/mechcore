//! Zero-pack in-memory tests for economy attributes and typed grants.

use std::sync::Arc;

use mechcore_document::layout::{Position, UnitSource};
use mechcore_document::r#match::{
    Action, Offers, PanelSkill, ReinforceChoice, SideState, SkillTarget,
};
use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{
    CardEconomy, EquipmentEconomySpec, EquipmentSpec, GrantPayload, GrantSpec, GrantTiming,
    OpeningSpecialistSpec, PerkEconomySpec, PerkSpec,
};

use super::StandardMode;
use super::landing;
use super::opening::Stream;
use super::rules;
use super::transition::{
    Unsettled, open_allowances, open_round, player_draws, step, step_placing, step_with_grants,
};

fn perk_spec(core_hp_delta: Option<i32>, supply: Option<i32>, grants: Vec<GrantSpec>) -> PerkSpec {
    PerkSpec {
        core_hp_delta,
        supply,
        economy: None,
        grants,
        filter: None,
        deferred: false,
        effects: Vec::new(),
    }
}

fn econ_equipment(card_supply: i32, round_supply: i32, upgrade_supply: i32) -> EquipmentSpec {
    EquipmentSpec {
        card: Some(CardEconomy {
            supply: card_supply,
        }),
        economy: Some(EquipmentEconomySpec {
            round_supply,
            upgrade_supply,
        }),
        filter: None,
        deferred: false,
        effects: Vec::new(),
    }
}

fn insert_grants_perks(rules: &mut mechcore_modpack::PackRules) {
    rules.perks.insert(
        "multi_unit_spec".to_owned(),
        perk_spec(
            Some(-200),
            None,
            vec![
                GrantSpec {
                    timing: GrantTiming::Round(1),
                    payload: GrantPayload::Unlock {
                        unit: "tank".to_owned(),
                    },
                },
                GrantSpec {
                    timing: GrantTiming::Round(2),
                    payload: GrantPayload::Unit {
                        unit: "tank".to_owned(),
                        level: 2,
                    },
                },
                GrantSpec {
                    timing: GrantTiming::Round(4),
                    payload: GrantPayload::Unit {
                        unit: "reward_plain".to_owned(),
                        level: 1,
                    },
                },
            ],
        ),
    );
    rules.perks.insert(
        "every_round_equip_spec".to_owned(),
        perk_spec(
            Some(0),
            None,
            vec![GrantSpec {
                timing: GrantTiming::EveryRound,
                payload: GrantPayload::RandomEquipment {
                    pool: vec!["vital_core".to_owned(), "range_optic".to_owned()],
                },
            }],
        ),
    );
    rules.perks.insert(
        "triple_equip_card".to_owned(),
        perk_spec(
            None,
            Some(100),
            vec![GrantSpec {
                timing: GrantTiming::OnAcquire,
                payload: GrantPayload::Equipment {
                    equipment: "range_optic".to_owned(),
                    count: 3,
                },
            }],
        ),
    );
    rules.perks.insert(
        "round_tactic_spec".to_owned(),
        perk_spec(
            Some(100),
            None,
            vec![GrantSpec {
                timing: GrantTiming::Round(3),
                payload: GrantPayload::Tactic {
                    tactic: "orbital_strike".to_owned(),
                },
            }],
        ),
    );
    let opening = &mut rules.modes.get_mut("standard_1v1").unwrap().opening;
    for slug in [
        "multi_unit_spec",
        "every_round_equip_spec",
        "round_tactic_spec",
    ] {
        opening
            .specialists
            .insert(slug.to_owned(), OpeningSpecialistSpec::default());
    }
}

fn build_grants_mode() -> Arc<StandardMode> {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);

    rules
        .units
        .get_mut("tank")
        .unwrap()
        .price
        .as_mut()
        .unwrap()
        .upgrade_supply = Some(150);

    for (slug, wears) in [("reward_plain", true), ("reward_bare", false)] {
        let mut u = rules.units["trooper"].clone();
        u.price = None;
        u.wears_equipment = wears;
        rules.units.insert(slug.to_owned(), u);
    }

    rules
        .equipments
        .insert("income_core".to_owned(), econ_equipment(50, 50, 0));
    rules
        .equipments
        .insert("discount_mod".to_owned(), econ_equipment(200, 0, -100));
    rules
        .tactics
        .get_mut("orbital_strike")
        .unwrap()
        .cooldown
        .initial = 1;
    insert_grants_perks(rules);

    rules.validate().expect("grants test rules validate");
    let compiled = pack
        .try_compiled_rules()
        .expect("grants test rules compile");
    Arc::new(StandardMode::from_compiled_rules(compiled).expect("grants mode compiles"))
}

#[test]
fn multi_round_grants_every_round_random_equipment_and_tactic_cooldown_stay_deterministic() {
    let mode = build_grants_mode();
    let econ = &mode.economy;
    let map = mode.resolve_1v1_map(None).unwrap();
    let multi_spec = mode.rules.ids.perks["multi_unit_spec"];
    let rand_spec = mode.rules.ids.perks["every_round_equip_spec"];
    let tactic_spec = mode.rules.ids.perks["round_tactic_spec"];
    let tank_id = i32::try_from(mode.rules.ids.unit_id("tank").unwrap()).unwrap();
    let orbital_id = mode.rules.ids.tactics["orbital_strike"];
    let vital_id = mode.rules.ids.equipments["vital_core"];
    let optic_id = mode.rules.ids.equipments["range_optic"];

    assert_eq!(player_draws(econ, &[rand_spec], 1), 1);
    assert_eq!(player_draws(econ, &[rand_spec], 60), 1);
    assert_eq!(player_draws(econ, &[multi_spec, tactic_spec], 2), 0);

    let mut state = SideState {
        perks: vec![multi_spec, rand_spec, tactic_spec],
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    };
    let mut stream = Stream::seeded(77_777);
    let mut expected_stream = Stream::seeded(77_777);
    let pool = [vital_id, optic_id];
    let mut place = landing::placement_on_map(&mode.rules, map, false);

    // Round 1: unlocks tank, draws 1 random equipment, delivers no units or tactics.
    state = open_round(&mode, &state, 1, &mut place, Some(stream)).unwrap();
    stream = Stream::from_state(state.random_state).unwrap();
    let r1_item = pool[expected_stream.pick(0, pool.len())];
    assert_eq!(state.unlocked_units, vec![tank_id]);
    assert_eq!(state.equipments, vec![r1_item]);
    assert_eq!(state.units.len(), 0);
    assert_eq!(state.battle_skills.len(), 0);
    assert_eq!(state.random_state, expected_stream.state());

    // Round 2: delivers level-2 tank as Delivered, draws 2nd random equipment.
    state = open_round(&mode, &state, 2, &mut place, Some(stream)).unwrap();
    stream = Stream::from_state(state.random_state).unwrap();
    let r2_item = pool[expected_stream.pick(0, pool.len())];
    assert_eq!(state.units.len(), 1);
    assert_eq!(state.units[0].type_name, "tank");
    assert_eq!(state.units[0].level, Some(2));
    assert_eq!(state.units[0].source, UnitSource::Delivered);
    assert_eq!(state.units[0].value, Some(200));
    let mut expected_eq = vec![r1_item, r2_item];
    expected_eq.sort_unstable();
    assert_eq!(state.equipments, expected_eq);

    // Round 3: delivers orbital_strike AFTER reset -> cooldown stays at initial (1).
    state = open_round(&mode, &state, 3, &mut place, Some(stream)).unwrap();
    stream = Stream::from_state(state.random_state).unwrap();
    let r3_item = pool[expected_stream.pick(0, pool.len())];
    expected_eq.push(r3_item);
    expected_eq.sort_unstable();
    assert_eq!(state.equipments, expected_eq);
    assert_eq!(state.battle_skills.len(), 1);
    assert_eq!(state.battle_skills[0].id, orbital_id);
    assert_eq!(state.battle_skills[0].cooldown, 1);

    // Round 4: delivers unpriced reward_plain (value: Some(0), Delivered), orbital_strike ticks down to 0.
    state = open_round(&mode, &state, 4, &mut place, Some(stream)).unwrap();
    let r4_item = pool[expected_stream.pick(0, pool.len())];
    expected_eq.push(r4_item);
    expected_eq.sort_unstable();
    assert_eq!(state.battle_skills[0].cooldown, 0);
    assert_eq!(state.units.len(), 2);
    assert_eq!(state.units[1].type_name, "reward_plain");
    assert_eq!(state.units[1].source, UnitSource::Delivered);
    assert_eq!(state.units[1].value, Some(0));
    assert_eq!(state.random_state, expected_stream.state());

    // Surviving unpriced reward_plain still carries a valid 0-cost reinforcement entry in later rounds.
    let reward_plain_id = i32::try_from(mode.rules.ids.unit_id("reward_plain").unwrap()).unwrap();
    assert!(mode.reinforcement.has_unit_cost(reward_plain_id));

    // Round 60 still draws via `every_round: true` without any 1..=50 limit.
    let r60 = open_round(
        &mode,
        &state,
        60,
        &mut place,
        Some(Stream::from_state(state.random_state).unwrap()),
    )
    .unwrap();
    assert_eq!(r60.equipments.len(), expected_eq.len() + 1);
}

#[test]
fn on_acquire_multi_equipment_and_unpriced_unit_guards() {
    let mode = build_grants_mode();
    let econ = &mode.economy;
    let map = mode.resolve_1v1_map(None).unwrap();
    let triple_card = mode.rules.ids.perks["triple_equip_card"];
    let optic_id = mode.rules.ids.equipments["range_optic"];
    let tank_id = i32::try_from(mode.rules.ids.unit_id("tank").unwrap()).unwrap();
    let trooper_id = i32::try_from(mode.rules.ids.unit_id("trooper").unwrap()).unwrap();
    let reward_plain_id = i32::try_from(mode.rules.ids.unit_id("reward_plain").unwrap()).unwrap();
    let reward_bare_id = i32::try_from(mode.rules.ids.unit_id("reward_bare").unwrap()).unwrap();

    assert_eq!(econ.unit(tank_id).unwrap().upgrade_supply, 150);
    assert_eq!(econ.unit(trooper_id).unwrap().upgrade_supply, 50);

    mode.scope(|| {
        assert!(
            mechcore_document::compile::wears("reward_plain", reward_plain_id, optic_id).is_ok()
        );
        assert!(
            mechcore_document::compile::wears("reward_bare", reward_bare_id, optic_id)
                .unwrap_err()
                .contains("wears no equipment")
        );
    });

    let offers = Offers {
        dealt: vec![triple_card],
        refund: 50,
    };
    let mut state = SideState {
        supply: 500,
        reinforce_choice: Some(Offers::UNANSWERED),
        unlocked_units: vec![tank_id],
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    };
    open_allowances(&mode, &mut state);
    let mut granted_log = Vec::new();
    let mut place = landing::placement_on_map(&mode.rules, map, false);
    state = step_with_grants(
        &mode,
        &state,
        &Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(triple_card),
        },
        Some(&offers),
        &mut place,
        &mut |items| granted_log.extend_from_slice(items),
    )
    .unwrap();
    assert_eq!(granted_log, vec![optic_id, optic_id, optic_id]);
    assert_eq!(state.equipments, vec![optic_id, optic_id, optic_id]);
    assert_eq!(state.supply, 400);

    assert_eq!(
        step(
            &mode,
            &state,
            &Action::UnlockUnit {
                unit: reward_plain_id
            },
            None
        ),
        Err(Unsettled::Unpriced("unlock"))
    );
    let mut with_unpriced_unlock = state;
    with_unpriced_unlock.unlocked_units.push(reward_plain_id);
    assert_eq!(
        step(
            &mode,
            &with_unpriced_unlock,
            &Action::BuyUnit {
                unit: reward_plain_id,
                position: Some(Position { x: 0, y: -100 }),
                rotated: false,
            },
            None,
        ),
        Err(Unsettled::Unpriced("unit"))
    );
}

#[test]
fn equipment_economy_pays_active_wearers_only_and_applies_upgrade_discount() {
    let mode = build_grants_mode();
    let map = mode.resolve_1v1_map(None).unwrap();
    let income_core = mode.rules.ids.equipments["income_core"];
    let discount_mod = mode.rules.ids.equipments["discount_mod"];
    let recover_id = mode.rules.ids.tactics["recover"];
    let tank_id = i32::try_from(mode.rules.ids.unit_id("tank").unwrap()).unwrap();

    let mut state = SideState {
        supply: 500,
        unlocked_units: vec![tank_id],
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    };
    open_allowances(&mode, &mut state);
    state = step(
        &mode,
        &state,
        &Action::BuyUnit {
            unit: tank_id,
            position: Some(Position { x: 0, y: -100 }),
            rotated: false,
        },
        None,
    )
    .unwrap();
    state.equipments.push(discount_mod);
    state.equipments.push(income_core);
    state.equipments.sort_unstable();
    state = step(
        &mode,
        &state,
        &Action::UseEquipment {
            equipment: discount_mod,
            index: 0,
        },
        None,
    )
    .unwrap();
    assert_eq!(rules::formation_upgrade_price(&mode, &state, 0), Some(50));

    let mut place = landing::placement_on_map(&mode.rules, map, false);
    state.units[0].equipments = vec![income_core];
    let r2_active = open_round(&mode, &state, 2, &mut place, None).unwrap();
    assert_eq!(r2_active.supply - state.supply, 400 + 50);

    state.battle_skills.push(PanelSkill {
        index: 0,
        id: recover_id,
        cooldown: 0,
        standing: Vec::new(),
        release: None,
    });
    let after_recover = step(
        &mode,
        &state,
        &Action::ReleaseCommanderSkill {
            index: 0,
            id: recover_id,
            target: SkillTarget::Unit(0),
        },
        None,
    )
    .unwrap();
    let r2_recovered = open_round(&mode, &after_recover, 2, &mut place, None).unwrap();
    assert_eq!(r2_recovered.supply - after_recover.supply, 400);
}

#[test]
fn compiled_rules_bounds_unit_max_level_fail_closed() {
    for bad_max in [0, (i32::MAX as u32) + 1] {
        let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
        Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("trooper")
            .unwrap()
            .max_level = bad_max;
        assert!(pack.try_compiled_rules().unwrap_err().contains("max_level"));
        assert!(
            CompiledRules::from_rules(Arc::clone(&pack.rules), None)
                .unwrap_err()
                .contains("max_level")
        );
    }
    let mut high_pack = mechcore_modpack::testing::sandbox_pack().clone();
    Arc::make_mut(&mut high_pack.rules)
        .units
        .get_mut("trooper")
        .unwrap()
        .max_level = i32::MAX as u32;
    let high_rules = high_pack.try_compiled_rules().unwrap();
    assert_eq!(high_rules.unit_max_level("trooper"), Some(i32::MAX));
}

#[test]
fn transition_place_and_shop_price_enforce_unit_max_level() {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    rules.units.get_mut("trooper").unwrap().max_level = 1;
    rules.perks.insert(
        "elite_recruiter".to_owned(),
        PerkSpec {
            core_hp_delta: None,
            supply: Some(0),
            economy: Some(PerkEconomySpec {
                shop_unit_level: 2,
                ..Default::default()
            }),
            grants: Vec::new(),
            filter: None,
            deferred: false,
            effects: Vec::new(),
        },
    );
    rules
        .validate()
        .expect("max_level=1 shop officer pack validates");

    // Mutate trooper's unit_card to level 2 after validate() to cover both
    // PackRules::validate() rejection and transition::place defense-in-depth.
    let trooper_card = rules
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .reinforcements
        .unit_cards
        .iter_mut()
        .find(|card| card.unit == "trooper")
        .unwrap();
    trooper_card.level = 2;
    let trooper_card_slug = trooper_card.slug.clone();
    assert!(rules.validate().unwrap_err().contains("1..=1"));

    let compiled = pack.try_compiled_rules().unwrap();
    let mode = Arc::new(StandardMode::from_compiled_rules(compiled).unwrap());
    let trooper_id = i32::try_from(mode.rules.ids.units["trooper"]).unwrap();
    let officer_id = mode.rules.ids.perks["elite_recruiter"];
    let card_id = mode.mode_ids.unit_cards[&trooper_card_slug];

    let mut base = SideState {
        supply: 1000,
        unlocked_units: vec![trooper_id],
        ..SideState::default()
    };
    base.shop.buys_remaining = 2;

    let buy_trooper = Action::BuyUnit {
        unit: trooper_id,
        position: Some(Position { x: 0, y: -150 }),
        rotated: false,
    };
    assert_eq!(
        rules::unit_shop_price(&mode, &base, trooper_id)
            .unwrap()
            .level,
        1
    );
    let bought = step(&mode, &base, &buy_trooper, None).unwrap();
    assert_eq!(bought.units.len(), 1);
    assert_eq!(bought.units[0].level, None);

    let mut raised = base.clone();
    raised.perks.push(officer_id);
    assert_eq!(rules::unit_shop_price(&mode, &raised, trooper_id), None);
    let expected_err = Err(Unsettled::Refused(
        "placing a unit outside its allowed levels",
    ));
    assert_eq!(step(&mode, &raised, &buy_trooper, None), expected_err);

    let mut card_state = base;
    card_state.reinforce_choice = Some(Offers::UNANSWERED);
    let offers = Offers {
        dealt: vec![card_id],
        refund: 50,
    };
    let mut placement = |_: &SideState, _: &str| Some(Position { x: 0, y: -150 });
    assert_eq!(
        step_placing(
            &mode,
            &card_state,
            &Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(card_id),
            },
            Some(&offers),
            &mut placement,
        ),
        expected_err
    );
}

#[test]
fn opening_whitelist_override_and_owner_scoped_variant_economy() {
    use mechcore_modpack::pack_rules::VariantSpec;
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    rules.perks.insert(
        "default_open".to_owned(),
        perk_spec(Some(-250), None, Vec::new()),
    );
    rules.perks.insert(
        "overridden_open".to_owned(),
        perk_spec(Some(-250), None, Vec::new()),
    );
    rules.perks.insert(
        "unlisted_open".to_owned(),
        perk_spec(Some(500), None, Vec::new()),
    );
    rules.units.get_mut("sniper").unwrap().variants.insert(
        "mass_produced".to_owned(),
        VariantSpec {
            supply: Some(0),
            economy: Some(PerkEconomySpec {
                unit_supply: -50,
                ..PerkEconomySpec::default()
            }),
            ..VariantSpec::default()
        },
    );
    let opening = &mut rules.modes.get_mut("standard_1v1").unwrap().opening;
    opening
        .starters
        .get_mut("vanguard_squad")
        .unwrap()
        .core_hp_delta = -100;
    opening
        .specialists
        .insert("default_open".to_owned(), OpeningSpecialistSpec::default());
    opening.specialists.insert(
        "overridden_open".to_owned(),
        OpeningSpecialistSpec {
            core_hp_delta: Some(150),
        },
    );
    rules.validate().unwrap();
    let compiled = pack.try_compiled_rules().unwrap();
    let mode = Arc::new(StandardMode::from_compiled_rules(compiled).unwrap());

    let default_id = mode.rules.ids.perks["default_open"];
    let overridden_id = mode.rules.ids.perks["overridden_open"];
    let unlisted_id = mode.rules.ids.perks["unlisted_open"];
    let starter_id = mode.mode_ids.starters["vanguard_squad"];
    assert_eq!(
        mode.economy.advance_team(default_id).unwrap().reactor_core,
        -250
    );
    assert_eq!(
        mode.economy
            .advance_team(overridden_id)
            .unwrap()
            .reactor_core,
        150
    );
    assert!(mode.economy.advance_team(unlisted_id).is_none());
    assert_eq!(
        mode.name_refs
            .opening_core_modify(starter_id, default_id)
            .unwrap(),
        -350
    );
    assert_eq!(
        mode.name_refs
            .opening_core_modify(starter_id, overridden_id)
            .unwrap(),
        50
    );

    let sniper_id = i32::try_from(mode.rules.ids.units["sniper"]).unwrap();
    let trooper_id = i32::try_from(mode.rules.ids.units["trooper"]).unwrap();
    let var_id = mode
        .rules
        .ids
        .variant_id("sniper", "mass_produced")
        .unwrap();
    let state = SideState {
        variants: vec![var_id],
        ..SideState::default()
    };
    assert_eq!(
        rules::unit_shop_price(&mode, &state, sniper_id)
            .unwrap()
            .buy,
        50
    );
    assert_eq!(
        rules::unit_shop_price(&mode, &state, trooper_id)
            .unwrap()
            .buy,
        100
    );
}
