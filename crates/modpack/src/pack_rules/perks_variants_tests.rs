//! Zero-pack in-memory tests for `perks`, unit-owned `variants`, inline
//! variant weapons, EMP default separation, opening specialist whitelists,
//! and shared card/officer ID resolution.

use std::collections::HashSet;

use super::{
    AliasesCatalog, AttackKind, Effect, GrantPayload, GrantSpec, GrantTiming, NativeIds,
    OpeningSpecialistSpec, PackRules, PerkEconomySpec, PerkSpec, ReinforcementCardSpec,
    ResolvedIds, ScalarOrByLevel, StatModifiersEffect, UnitDomain, UnitFilter, UnitSpec,
    VariantSpec, format_variant_ref, parse_variant_ref,
};
use crate::behaviors::BehaviorOwnerKey;
use crate::compiled::CompiledRules;
use crate::skills::{SkillSlotRole, SlotUnlock, resolve_unit_skill_slots_with_variants};
use crate::testing::{TestPackBuilder, sandbox_builder};

fn weapon_json() -> serde_json::Value {
    serde_json::json!({
        "mounts": [1],
        "targets": "air",
        "range": 120,
        "attack_half_angle": 360,
        "timing": {"interval": 1.0},
        "delivery": {"type": "projectile", "speed": 300},
        "damage": 250
    })
}

fn plain_card() -> ReinforcementCardSpec {
    ReinforcementCardSpec::default()
}

#[test]
fn variants_allow_same_local_slug_across_units_and_with_unit_technologies() {
    let mut rules = sandbox_builder().rules;
    for unit_slug in ["sniper", "trooper"] {
        let unit = rules.units.get_mut(unit_slug).unwrap();
        unit.variants.insert(
            "mass_produced".to_owned(),
            VariantSpec {
                supply: Some(0),
                economy: Some(PerkEconomySpec {
                    unit_supply: -50,
                    ..PerkEconomySpec::default()
                }),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    max_life_rate: Some(ScalarOrByLevel::Scalar(-0.3)),
                    ..StatModifiersEffect::default()
                })],
                ..VariantSpec::default()
            },
        );
    }
    let sniper = rules.units.get_mut("sniper").unwrap();
    sniper.variants.insert(
        "long_barrel".to_owned(),
        VariantSpec {
            supply: Some(50),
            emp_immune: false,
            effects: vec![Effect::StatModifiers(StatModifiersEffect {
                attack_range_add: Some(ScalarOrByLevel::Scalar(15.0)),
                ..StatModifiersEffect::default()
            })],
            ..VariantSpec::default()
        },
    );
    sniper
        .technologies
        .get_mut("long_barrel")
        .unwrap()
        .emp_immune = true;

    rules.validate().unwrap();
    let compiled = CompiledRules::from_rules(std::sync::Arc::new(rules.clone()), None).unwrap();

    let sniper_mp = compiled.ids.variant_id("sniper", "mass_produced").unwrap();
    let trooper_mp = compiled.ids.variant_id("trooper", "mass_produced").unwrap();
    assert_ne!(sniper_mp, trooper_mp);
    assert_eq!(
        compiled.variant_owner(sniper_mp),
        compiled.unit_id_from_type("sniper")
    );
    assert_eq!(
        compiled.variant_owner(trooper_mp),
        compiled.unit_id_from_type("trooper")
    );
    assert_eq!(
        compiled.specialist_key(sniper_mp),
        Some("sniper.mass_produced")
    );
    assert_eq!(
        compiled.specialist_key(trooper_mp),
        Some("trooper.mass_produced")
    );

    let sniper_id = compiled.unit_id_from_type("sniper").unwrap();
    let tech_id = compiled.ids.technology_id("sniper", "long_barrel").unwrap();
    let var_id = compiled.ids.variant_id("sniper", "long_barrel").unwrap();
    assert_eq!(
        compiled.technology_key(sniper_id, tech_id),
        Some("long_barrel")
    );
    assert_eq!(compiled.variant_key(sniper_id, var_id), Some("long_barrel"));
    assert!(compiled.unit_technologies()[&sniper_id].contains(&tech_id));
    assert!(!compiled.unit_technologies()[&sniper_id].contains(&var_id));

    let unit_json = serde_json::to_value(&rules.units["sniper"]).unwrap();
    let roundtrip: UnitSpec = serde_json::from_value(unit_json.clone()).unwrap();
    assert!(!roundtrip.technologies["double_burst"].emp_immune);
    assert!(roundtrip.technologies["long_barrel"].emp_immune);
    assert!(roundtrip.variants["mass_produced"].emp_immune);
    assert!(!roundtrip.variants["long_barrel"].emp_immune);
    assert!(
        unit_json["technologies"]["double_burst"]
            .get("emp_immune")
            .is_none()
    );
    assert_eq!(unit_json["technologies"]["long_barrel"]["emp_immune"], true);
    assert!(
        unit_json["variants"]["mass_produced"]
            .get("emp_immune")
            .is_none()
    );
    assert_eq!(unit_json["variants"]["long_barrel"]["emp_immune"], false);
    assert_eq!(unit_json["variants"]["mass_produced"]["supply"], 0);
}

#[test]
fn variant_weapons_behaviors_and_non_owner_filters_compile_cleanly() {
    let mut builder = sandbox_builder();
    let mut sniper_json = serde_json::to_value(&builder.rules.units["sniper"]).unwrap();
    sniper_json["variants"]["flak"] = serde_json::json!({
        "supply": 50,
        "filter": {"attack_kind": "ranged"},
        "weapon": weapon_json(),
        "effects": [{
            "type": "behavior",
            "template": "proximity_stance",
            "params": {"threshold": 20, "damage_rate": 0.25, "move_speed_add": 2}
        }]
    });
    sniper_json["technologies"]["flak"] = serde_json::json!({"supply": 200});
    let expanded: UnitSpec = serde_json::from_value(sniper_json).unwrap();
    assert_eq!(
        expanded.skill_slots["flak"].unlock,
        SlotUnlock::Variant {
            variant: "flak".to_owned()
        }
    );
    assert_eq!(expanded.skill_slots["flak"].role(), SkillSlotRole::Extra);
    let projected = serde_json::to_value(&expanded).unwrap();
    assert!(projected["variants"]["flak"].get("weapon").is_some());
    assert!(projected.get("skill_slots").is_none());

    builder.rules.units.insert("sniper".to_owned(), expanded);
    let pack = builder.build();
    let compiled = pack.compiled_rules();
    let flak_id = compiled.ids.variant_id("sniper", "flak").unwrap();
    assert!(
        compiled
            .behaviors
            .get(&BehaviorOwnerKey::Variant {
                unit: "sniper".to_owned(),
                variant: "flak".to_owned(),
                effect_index: 0,
            })
            .is_some()
    );
    let resolved_slots = resolve_unit_skill_slots_with_variants(
        &compiled.rules,
        &compiled.ids,
        "sniper",
        &HashSet::new(),
        &HashSet::from([flak_id]),
    );
    assert!(
        resolved_slots
            .iter()
            .find(|s| s.slot_id == "flak")
            .unwrap()
            .emp_immune
    );
    assert!(compiled.rules.side_modifier("sniper.flak").is_none());
    assert!(compiled.is_combat_variant(flak_id));
    let (_, _, flak_spec) = compiled.rules.variant_by_ref("sniper.flak").unwrap();
    let eff_filter = flak_spec.effective_filter("sniper");
    assert_eq!(eff_filter.units, vec!["sniper".to_owned()]);
    assert_eq!(eff_filter.attack_kind, Some(AttackKind::Ranged));
}

#[test]
fn variant_validation_rejects_contradictory_owners() {
    let base = sandbox_builder().rules;
    let bad_variants: [(&str, VariantSpec, &str); 5] = [
        (
            "wrong_filter_owner",
            VariantSpec {
                supply: Some(0),
                filter: Some(UnitFilter {
                    units: vec!["trooper".to_owned()],
                    ..UnitFilter::default()
                }),
                ..VariantSpec::default()
            },
            "contradicting owning unit",
        ),
        (
            "non_unit_filter",
            VariantSpec {
                supply: Some(0),
                filter: Some(UnitFilter {
                    non_unit: true,
                    ..UnitFilter::default()
                }),
                ..VariantSpec::default()
            },
            "non_unit",
        ),
        (
            "wrong_econ_owner",
            VariantSpec {
                supply: Some(0),
                economy: Some(PerkEconomySpec {
                    unit_supply: -50,
                    units: vec!["trooper".to_owned()],
                    ..PerkEconomySpec::default()
                }),
                ..VariantSpec::default()
            },
            "contradicting owning unit",
        ),
        (
            "unknown_econ_unit",
            VariantSpec {
                supply: Some(0),
                economy: Some(PerkEconomySpec {
                    unit_supply: -50,
                    units: vec!["ghost_unit".to_owned()],
                    ..PerkEconomySpec::default()
                }),
                ..VariantSpec::default()
            },
            "unknown unit",
        ),
        (
            "neg_supply",
            VariantSpec {
                supply: Some(-50),
                ..VariantSpec::default()
            },
            "supply must be >= 0",
        ),
    ];
    for (slug, spec, token) in bad_variants {
        let mut r = base.clone();
        r.units
            .get_mut("sniper")
            .unwrap()
            .variants
            .insert(slug.to_owned(), spec);
        let err = r.validate().unwrap_err();
        assert!(err.contains(token), "case {slug}: got {err}");
    }
}

#[test]
fn variant_weapons_reject_reserved_duplicate_and_unknown_unlocks() {
    let base = sandbox_builder().rules;
    let raw_sniper = serde_json::to_value(&base.units["sniper"]).unwrap();
    let w = weapon_json();
    let mut main_var = raw_sniper.clone();
    main_var["variants"]["main"] = serde_json::json!({"supply": 0, "weapon": w});
    assert!(
        serde_json::from_value::<UnitSpec>(main_var)
            .unwrap_err()
            .to_string()
            .contains("reserved slot id \"main\"")
    );

    let mut collide = raw_sniper.clone();
    collide["technologies"]["twin"] = serde_json::json!({"supply": 100, "weapon": w});
    collide["variants"]["twin"] = serde_json::json!({"supply": 0, "weapon": w});
    assert!(
        serde_json::from_value::<UnitSpec>(collide)
            .unwrap_err()
            .to_string()
            .contains("duplicate slot \"twin\"")
    );

    let mut bad_unlock_wire = raw_sniper.clone();
    let mut w_with_unlock = w.clone();
    w_with_unlock["unlock"] = serde_json::json!({"variant": "foo"});
    bad_unlock_wire["variants"]["foo"] = serde_json::json!({"supply": 0, "weapon": w_with_unlock});
    assert!(
        serde_json::from_value::<UnitSpec>(bad_unlock_wire)
            .unwrap_err()
            .to_string()
            .contains("cannot specify `unlock`")
    );

    let mut unknown_unlock = base;
    let mut u_json = raw_sniper;
    let mut slot_w = w;
    slot_w["unlock"] = serde_json::json!({"variant": "no_such_variant"});
    u_json["skill_slots"] = serde_json::json!({"extra_gun": slot_w});
    unknown_unlock
        .units
        .insert("sniper".to_owned(), serde_json::from_value(u_json).unwrap());
    let err = unknown_unlock.validate().unwrap_err();
    assert!(
        err.contains("unknown variant sniper.no_such_variant"),
        "{err}"
    );
    assert!(serde_json::from_str::<SlotUnlock>(r#"{"tech":"a","variant":"b"}"#).is_err());
}

#[test]
fn perks_enforce_xor_zero_values_and_opening_whitelist_boundaries() {
    let base = sandbox_builder().rules;
    let mut valid = base.clone();
    valid.perks.insert(
        "zero_opening".to_owned(),
        PerkSpec {
            core_hp_delta: Some(0),
            ..PerkSpec::default()
        },
    );
    valid.perks.insert(
        "neg_opening".to_owned(),
        PerkSpec {
            core_hp_delta: Some(-600),
            ..PerkSpec::default()
        },
    );
    valid.perks.insert(
        "free_perk".to_owned(),
        PerkSpec {
            supply: Some(0),
            grants: vec![GrantSpec {
                timing: GrantTiming::OnAcquire,
                payload: GrantPayload::Equipment {
                    equipment: "vital_core".to_owned(),
                    count: 1,
                },
            }],
            ..PerkSpec::default()
        },
    );
    let opening = &mut valid.modes.get_mut("standard_1v1").unwrap().opening;
    opening
        .specialists
        .insert("zero_opening".to_owned(), OpeningSpecialistSpec::default());
    opening.specialists.insert(
        "neg_opening".to_owned(),
        OpeningSpecialistSpec {
            core_hp_delta: Some(-450),
        },
    );
    valid.validate().unwrap();
    let roundtrip: PackRules =
        serde_json::from_value(serde_json::to_value(&valid).unwrap()).unwrap();
    assert_eq!(roundtrip.perks["zero_opening"].core_hp_delta, Some(0));
    assert_eq!(roundtrip.perks["free_perk"].supply, Some(0));

    let bad_perks: [(&str, PerkSpec, &str); 4] = [
        ("neither", PerkSpec::default(), "exactly one"),
        (
            "both",
            PerkSpec {
                core_hp_delta: Some(0),
                supply: Some(0),
                ..PerkSpec::default()
            },
            "cannot declare both",
        ),
        (
            "neg_supply",
            PerkSpec {
                supply: Some(-10),
                ..PerkSpec::default()
            },
            "supply must be >= 0",
        ),
        (
            "opening_on_acquire",
            PerkSpec {
                core_hp_delta: Some(0),
                grants: vec![GrantSpec {
                    timing: GrantTiming::OnAcquire,
                    payload: GrantPayload::Equipment {
                        equipment: "vital_core".to_owned(),
                        count: 1,
                    },
                }],
                ..PerkSpec::default()
            },
            "opening specialists",
        ),
    ];
    for (slug, spec, token) in bad_perks {
        let mut r = base.clone();
        r.perks.insert(slug.to_owned(), spec);
        let err = r.validate().unwrap_err();
        assert!(err.contains(token), "case {slug}: got {err}");
    }
}

#[test]
fn mode_references_reject_unknown_or_misclassified_perks_and_variants() {
    type MutateCase = (&'static str, fn(&mut PackRules), &'static str);
    let base = sandbox_builder().rules;
    let cases: [MutateCase; 5] = [
        (
            "whitelist_unknown",
            |r| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .opening
                    .specialists
                    .insert("ghost_perk".to_owned(), OpeningSpecialistSpec::default());
            },
            "unknown perk",
        ),
        (
            "whitelist_supply_perk",
            |r| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .opening
                    .specialists
                    .insert(
                        "tactical_officer".to_owned(),
                        OpeningSpecialistSpec::default(),
                    );
            },
            "must be an opening perk",
        ),
        (
            "card_opening_perk",
            |r| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .reinforcements
                    .cards
                    .insert("supply_officer".to_owned(), plain_card());
            },
            "cannot reference an opening perk",
        ),
        (
            "card_unknown_variant",
            |r| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .reinforcements
                    .cards
                    .insert("sniper.no_such".to_owned(), plain_card());
            },
            "unknown unit variant",
        ),
        (
            "prevented_unknown_variant",
            |r| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .reinforcements
                    .prevented
                    .insert("sniper.missing".to_owned(), vec!["sniper".to_owned()]);
            },
            "unknown perk or variant",
        ),
    ];
    for (name, mutate, token) in cases {
        let mut r = base.clone();
        mutate(&mut r);
        let err = r.validate().unwrap_err();
        assert!(err.contains(token), "case {name}: got {err}");
    }
}

#[test]
fn resolved_ids_enforce_shared_uniqueness_and_positive_pins() {
    assert_eq!(
        parse_variant_ref("sniper.mass_produced"),
        Some(("sniper", "mass_produced"))
    );
    assert_eq!(
        format_variant_ref("sniper", "mass_produced"),
        "sniper.mass_produced"
    );
    assert_eq!(parse_variant_ref("flat_slug"), None);
    assert_eq!(parse_variant_ref("a.b.c"), None);
    assert_eq!(parse_variant_ref("true.mass_produced"), None);

    let rules = TestPackBuilder::minimal()
        .with_variant_json("ranged", "elite", r#"{"supply": 0}"#)
        .with_variant_json("melee", "elite", r#"{"supply": 50}"#)
        .rules;

    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    let p_id = ids.perk_id("tactical_officer").unwrap();
    let v1_id = ids.variant_id("ranged", "elite").unwrap();
    let v2_id = ids.variant_id("melee", "elite").unwrap();
    assert_eq!(HashSet::from([p_id, v1_id, v2_id]).len(), 3);
    assert_eq!(
        ids.perk_or_variant_ref(p_id).as_deref(),
        Some("tactical_officer")
    );
    assert_eq!(
        ids.perk_or_variant_ref(v1_id).as_deref(),
        Some("ranged.elite")
    );
    assert_eq!(ids.perk_or_variant_id("melee.elite"), Some(v2_id));

    let mut dup_perk_variant = NativeIds::default();
    dup_perk_variant
        .perks
        .insert("tactical_officer".to_owned(), 500);
    dup_perk_variant
        .variants
        .entry("ranged".to_owned())
        .or_default()
        .insert("elite".to_owned(), 500);
    assert!(
        ResolvedIds::resolve(&rules, Some(&dup_perk_variant))
            .unwrap_err()
            .contains("duplicate id 500")
    );

    let mut dup_variants = NativeIds::default();
    for unit in ["ranged", "melee"] {
        dup_variants
            .variants
            .entry(unit.to_owned())
            .or_default()
            .insert("elite".to_owned(), 600);
    }
    assert!(
        ResolvedIds::resolve(&rules, Some(&dup_variants))
            .unwrap_err()
            .contains("duplicate id 600")
    );

    for bad_id in [0, -7] {
        let mut bad_perk = NativeIds::default();
        bad_perk.perks.insert("tactical_officer".to_owned(), bad_id);
        assert!(
            ResolvedIds::resolve(&rules, Some(&bad_perk))
                .unwrap_err()
                .contains("non-positive id")
        );
        let mut bad_var = NativeIds::default();
        bad_var
            .variants
            .entry("ranged".to_owned())
            .or_default()
            .insert("elite".to_owned(), bad_id);
        assert!(
            ResolvedIds::resolve(&rules, Some(&bad_var))
                .unwrap_err()
                .contains("non-positive id")
        );
    }
}

#[test]
fn aliases_and_air_init_order_route_perks_and_variants() {
    let mut aliases = AliasesCatalog::default();
    aliases
        .perks
        .insert("old_perk".to_owned(), "new_perk".to_owned());
    aliases
        .variants
        .entry("sniper".to_owned())
        .or_default()
        .insert("old_var".to_owned(), "mass_produced".to_owned());
    aliases.legacy_specialists.insert(
        "mass_produced_sniper".to_owned(),
        "sniper.mass_produced".to_owned(),
    );
    assert_eq!(aliases.perk("old_perk"), "new_perk");
    assert_eq!(aliases.variant("sniper", "old_var"), "mass_produced");
    assert_eq!(aliases.officer("old_perk"), "new_perk");
    assert_eq!(
        aliases.officer("mass_produced_sniper"),
        "sniper.mass_produced"
    );

    let mut air_rules = sandbox_builder().rules;
    air_rules.perks.insert(
        "air_perk".to_owned(),
        PerkSpec {
            core_hp_delta: Some(400),
            filter: Some(UnitFilter {
                domain: Some(UnitDomain::Air),
                ..UnitFilter::default()
            }),
            effects: vec![Effect::StatModifiers(StatModifiersEffect {
                damage_rate: Some(ScalarOrByLevel::Scalar(0.1)),
                ..StatModifiersEffect::default()
            })],
            ..PerkSpec::default()
        },
    );
    let compiled_air = CompiledRules::from_rules(std::sync::Arc::new(air_rules), None).unwrap();
    let air_id = compiled_air.ids.perks["air_perk"];
    assert!(
        compiled_air
            .init_order()
            .air_officers
            .iter()
            .any(|(id, _)| *id == air_id)
    );
}

#[test]
fn variant_groups_preserve_pinned_holes_and_synthesize_deterministically() {
    let rules = TestPackBuilder::minimal()
        .with_variant_json("melee", "v1", r#"{"supply": 0}"#)
        .with_variant_json("ranged", "v1", r#"{"supply": 50}"#)
        .with_variant_json("air", "v1", r#"{"supply": 0}"#)
        .rules;

    // Without compat pins: deterministic 1, 2, 3 in sorted unit slug order (air, melee, ranged).
    let synth = ResolvedIds::resolve(&rules, None).unwrap();
    assert_eq!(synth.variant_group_id("air"), Some(1));
    assert_eq!(synth.variant_group_id("melee"), Some(2));
    assert_eq!(synth.variant_group_id("ranged"), Some(3));

    // With non-contiguous pinned IDs (holes at 2 and 4): holes preserved, unpinned gets max+1.
    let mut native = NativeIds::default();
    native
        .opening_groups
        .variant_groups
        .insert("ranged".to_owned(), 1);
    native
        .opening_groups
        .variant_groups
        .insert("melee".to_owned(), 5);
    let pinned = ResolvedIds::resolve(&rules, Some(&native)).unwrap();
    assert_eq!(pinned.variant_group_id("ranged"), Some(1));
    assert_eq!(pinned.variant_group_id("melee"), Some(5));
    assert_eq!(pinned.variant_group_id("air"), Some(6));

    // Fail-closed on duplicate or non-positive pinned group IDs.
    let mut dup = NativeIds::default();
    dup.opening_groups
        .variant_groups
        .insert("ranged".to_owned(), 3);
    dup.opening_groups
        .variant_groups
        .insert("melee".to_owned(), 3);
    assert!(
        ResolvedIds::resolve(&rules, Some(&dup))
            .unwrap_err()
            .contains("duplicate id 3")
    );
    for bad in [0, -2] {
        let mut neg = NativeIds::default();
        neg.opening_groups
            .variant_groups
            .insert("melee".to_owned(), bad);
        assert!(
            ResolvedIds::resolve(&rules, Some(&neg))
                .unwrap_err()
                .contains("non-positive id")
        );
    }
}

#[test]
fn ordinary_card_rules_reject_legacy_level_cardless_refs_and_flat_collisions() {
    assert!(serde_json::from_str::<ReinforcementCardSpec>(r#"{"level": 1}"#).is_err());

    let mut rules = sandbox_builder().rules;
    rules
        .equipments
        .insert("grant_only_eq".to_owned(), super::EquipmentSpec::default());
    rules
        .units
        .get_mut("sniper")
        .unwrap()
        .variants
        .insert("supply_less".to_owned(), VariantSpec::default());
    rules.validate().unwrap();

    let mut bad_eq_card = rules.clone();
    bad_eq_card
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .reinforcements
        .cards
        .insert("grant_only_eq".to_owned(), plain_card());
    assert!(
        bad_eq_card
            .validate()
            .unwrap_err()
            .contains("without `card`")
    );

    let mut bad_var_card = rules.clone();
    bad_var_card
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .reinforcements
        .cards
        .insert("sniper.supply_less".to_owned(), plain_card());
    assert!(
        bad_var_card
            .validate()
            .unwrap_err()
            .contains("without `supply`")
    );

    let mut flat_collide = rules.clone();
    flat_collide.perks.insert(
        "range_optic".to_owned(),
        PerkSpec {
            supply: Some(50),
            ..PerkSpec::default()
        },
    );
    assert!(
        flat_collide
            .validate()
            .unwrap_err()
            .contains("duplicate ordinary card identity")
    );

    let mut neg_eq = rules;
    neg_eq.equipments.get_mut("range_optic").unwrap().card =
        Some(super::CardEconomy { supply: -1 });
    assert!(
        neg_eq
            .validate()
            .unwrap_err()
            .contains("card.supply must be >= 0")
    );
}
