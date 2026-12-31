//! Zero-pack unit tests for `perks` + `variants` document codecs, same-named
//! technology/variant isolation, fail-closed rejection of illegal references
//! and legacy `officers:`/`type: officer`, and static layout migration.

use std::sync::Arc;

use mechcore_modpack::pack_rules::{
    Effect, PerkEconomySpec, ScalarOrByLevel, StatModifiersEffect, TechSpec, VariantSpec,
};

use crate::r#match::{MatchFormat, Offers, State};
use crate::migrate::migrate_layout_with_report_in;
use crate::standalone::parse_raw_standalone_yaml_bytes;
use crate::{
    CompiledRules, ModeReferenceTable, canonical_layout_yaml_with, compile_layout_with,
    parse_layout_yaml_with, scope_document,
};

fn sandbox_with_variants() -> (Arc<CompiledRules>, Arc<ModeReferenceTable>) {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    let sniper = rules.units.get_mut("sniper").unwrap();
    // Same local slug `"overdrive"` as both a technology and a variant.
    sniper.technologies.insert(
        "overdrive".to_owned(),
        TechSpec {
            supply: 150,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::StatModifiers(StatModifiersEffect {
                attack_interval_rate: Some(ScalarOrByLevel::Scalar(-0.2)),
                ..StatModifiersEffect::default()
            })],
        },
    );
    sniper.variants.insert(
        "overdrive".to_owned(),
        VariantSpec {
            supply: Some(0),
            effects: vec![Effect::StatModifiers(StatModifiersEffect {
                damage_rate: Some(ScalarOrByLevel::Scalar(0.15)),
                ..StatModifiersEffect::default()
            })],
            ..VariantSpec::default()
        },
    );
    // Economy-only variant on sniper (no combat effects or unlocked weapons).
    sniper.variants.insert(
        "discount".to_owned(),
        VariantSpec {
            supply: Some(0),
            economy: Some(PerkEconomySpec {
                unit_supply: -50,
                ..PerkEconomySpec::default()
            }),
            ..VariantSpec::default()
        },
    );
    pack.aliases
        .legacy_specialists
        .insert("old_elite_sniper".to_owned(), "sniper.elite".to_owned());
    pack.aliases.legacy_specialists.insert(
        "old_discount_sniper".to_owned(),
        "sniper.discount".to_owned(),
    );
    pack.aliases
        .perks
        .insert("old_tactical".to_owned(), "tactical_officer".to_owned());
    let compiled = pack.try_compiled_rules().unwrap();
    let (_, mode) = compiled.rules.single_mode().unwrap().unwrap();
    let mode_ids = compiled.resolve_single_mode_ids().unwrap().unwrap();
    let refs = Arc::new(ModeReferenceTable::from_mode(&compiled, mode, &mode_ids).unwrap());
    (compiled, refs)
}

#[test]
fn state_and_layout_roundtrip_perks_variants_and_same_named_techs() {
    let (rules, refs) = sandbox_with_variants();
    let tactical_id = rules.ids.perks["tactical_officer"];
    let elite_id = rules.ids.variant_id("sniper", "elite").unwrap();
    let overdrive_var_id = rules.ids.variant_id("sniper", "overdrive").unwrap();
    let overdrive_tech_id = rules.ids.technology_id("sniper", "overdrive").unwrap();

    let tactical_cost = rules.rules.perks["tactical_officer"].supply.unwrap();
    let elite_cost = rules
        .rules
        .variant("sniper", "elite")
        .unwrap()
        .supply
        .unwrap();

    // State holds coexisting stacked perks, multiple unit variants, same-named tech,
    // and typed `perk` / `variant` reinforcement offers.
    let state_yaml = format!(
        "\
random_state: [1, 2, 3, 4]
offers:
- {{type: perk, name: tactical_officer, cost: {tactical_cost}}}
- {{type: variant, name: sniper.elite, cost: {elite_cost}}}
- {{type: supply, name: refund_50, cost: -50}}
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 3000
  supply: 400
  unlocked_units: [sniper]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 0, contraption: 0}}
  perks: [tactical_officer, tactical_officer]
  variants:
    sniper: [elite, overdrive]
  techs:
    sniper: [overdrive]
  units: []
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 3000
  supply: 400
  unlocked_units: [trooper]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 0, contraption: 0}}
  units: []
"
    );
    let parsed: State = scope_document(&rules, Some(&refs), || {
        let mut raw: yaml_serde::Value = yaml_serde::from_str(&state_yaml).unwrap();
        let offers = crate::r#match::decode_offers(
            raw.as_mapping_mut().unwrap().remove("offers").unwrap(),
            2,
        )
        .unwrap();
        let mut state: State = yaml_serde::from_value(raw).unwrap();
        let written = yaml_serde::to_string(&state).unwrap();
        assert_eq!(yaml_serde::from_str::<State>(&written).unwrap(), state);
        state.reinforce_offers = Some(offers);
        state
    });
    assert_eq!(parsed.blue.perks, vec![tactical_id, tactical_id]);
    assert_eq!(parsed.blue.variants, vec![elite_id, overdrive_var_id]);
    assert_eq!(parsed.blue.techs, vec![overdrive_tech_id]);
    assert_eq!(
        parsed.reinforce_offers,
        Some(Offers {
            dealt: vec![tactical_id, elite_id],
            refund: 50,
        })
    );

    // Standalone Layout holds modifiers, two distinct variants on the same unit,
    // and the same-named technology without cross-contamination.
    let layout_yaml = "\
kind: layout
round: 1
sides:
  south:
    team: blue
    modifiers: [tactical_officer, tactical_officer]
    variants:
      sniper: [elite, overdrive]
    techs:
      sniper: [overdrive]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -120}}
";
    let layout = parse_layout_yaml_with(&rules, layout_yaml.as_bytes()).unwrap();
    let plan = compile_layout_with(&rules, layout.clone()).unwrap();
    assert_eq!(plan.blue.techs.officers, vec![tactical_id, tactical_id]);
    assert_eq!(plan.blue.techs.variants, vec![elite_id, overdrive_var_id]);
    assert_eq!(plan.blue.techs.units, vec![overdrive_tech_id]);
    let canonical = canonical_layout_yaml_with(&rules, &layout, MatchFormat::Compact).unwrap();
    assert!(canonical.contains("variants:\n      sniper: [elite, overdrive]"));
    assert!(canonical.contains("techs:\n      sniper: [overdrive]"));
}

#[test]
fn rejects_illegal_variant_owners_duplicates_legacy_officers_and_offer_mismatches() {
    let (rules, refs) = sandbox_with_variants();
    let base_layout = |extra: &str| {
        format!(
            "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n{extra}    units:\n    - {{name: sniper, index: 0, position: {{x: 0, y: -120}}}}\n  north:\n    team: red\n    units:\n    - {{name: trooper, index: 0, position: {{x: 5, y: -120}}}}\n"
        )
    };

    // Layout failure cases: duplicate variant, wrong owner, dotted local name,
    // unknown variant, variant in `modifiers`, economy-only variant in `variants`.
    for (extra, expected) in [
        (
            "    variants:\n      sniper: [elite, elite]\n",
            "duplicate variant",
        ),
        (
            "    variants:\n      trooper: [elite]\n",
            "not a variant of unit trooper",
        ),
        (
            "    variants:\n      sniper: [sniper.elite]\n",
            "not a variant of unit sniper",
        ),
        (
            "    variants:\n      sniper: [missing_var]\n",
            "not a variant of unit sniper",
        ),
        (
            "    modifiers: [sniper.elite]\n",
            "declare it under `variants:`",
        ),
        ("    variants:\n      sniper: [discount]\n", "economy-only"),
        (
            "    officers: [tactical_officer]\n",
            "unknown field `officers`",
        ),
    ] {
        let err = parse_layout_yaml_with(&rules, base_layout(extra).as_bytes())
            .and_then(|l| compile_layout_with(&rules, l))
            .unwrap_err();
        assert!(err.contains(expected), "extra={extra:?} got={err:?}");
    }

    // State failure cases: legacy `officers`, variant inside `perks`, duplicate variant,
    // legacy `type: officer`, perk/variant offer type swaps.
    let state_with = |offers: &str, blue_extra: &str| {
        format!(
            "random_state: [1, 2, 3, 4]\n{offers}blue:\n  random_state: [1, 2, 3, 4]\n  reactor_core: 3000\n  supply: 400\n  unlocked_units: []\n  tower_strengthen_levels: [0, 0]\n  next_index: {{unit: 0, contraption: 0}}\n{blue_extra}  units: []\nred:\n  random_state: [5, 6, 7, 8]\n  reactor_core: 3000\n  supply: 400\n  unlocked_units: []\n  tower_strengthen_levels: [0, 0]\n  next_index: {{unit: 0, contraption: 0}}\n  units: []\n"
        )
    };
    scope_document(&rules, Some(&refs), || {
        for (offers, blue_extra, expected) in [
            (
                "",
                "  officers: [tactical_officer]\n",
                "unknown field `officers`",
            ),
            (
                "",
                "  perks: [sniper.elite]\n",
                "no perk of this build is named sniper.elite",
            ),
            (
                "",
                "  variants:\n    sniper: [elite, elite]\n",
                "duplicate variant",
            ),
            (
                "",
                "  variants:\n    trooper: [elite]\n",
                "not a variant of unit trooper",
            ),
            (
                "offers:\n- {type: officer, name: tactical_officer, cost: 0}\n- {type: supply, name: refund_50, cost: -50}\n",
                "",
                "unknown variant `officer`",
            ),
            (
                "offers:\n- {type: perk, name: sniper.elite, cost: 0}\n- {type: supply, name: refund_50, cost: -50}\n",
                "",
                "wrong card kind",
            ),
            (
                "offers:\n- {type: variant, name: tactical_officer, cost: 0}\n- {type: supply, name: refund_50, cost: -50}\n",
                "",
                "wrong card kind",
            ),
        ] {
            let err = if offers.is_empty() {
                yaml_serde::from_str::<State>(&state_with(offers, blue_extra))
                    .unwrap_err()
                    .to_string()
            } else {
                let raw: yaml_serde::Value = yaml_serde::from_str(offers).unwrap();
                crate::r#match::decode_offers(raw["offers"].clone(), 2).unwrap_err()
            };
            assert!(err.contains(expected), "got={err:?}");
        }

        // Unknown player fields reach Mode intact for strict validation.
        let legacy_r0 = b"kind: state\nround: 0\nblue:\n  reactor_core: 3000\n  officers: [supply_officer]\n  offers: []\n  constructions: []\nred:\n  reactor_core: 3000\n  offers: []\n  constructions: []\n";
        assert!(
            parse_raw_standalone_yaml_bytes(legacy_r0)
                .unwrap()
                .mode_state
                .players[0]
                .contains_key("officers")
        );
    });
}

#[test]
fn static_layout_migration_moves_legacy_variants_without_double_projection() {
    let (rules, _) = sandbox_with_variants();
    let elite_id = rules.ids.variant_id("sniper", "elite").unwrap();
    let old_layout = br"kind: layout
game_build: 0.5.0
round: 1
seed: 7
sides:
  south:
    team: blue
    modifiers: [old_tactical, old_elite_sniper]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
    modifiers: [sniper.elite]
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -120}}
";
    let (migrated, report) = migrate_layout_with_report_in(&rules, old_layout).unwrap();
    assert_eq!(migrated.blue().unwrap().modifiers, vec!["tactical_officer"]);
    assert_eq!(migrated.blue().unwrap().variants, vec![elite_id]);
    assert_eq!(migrated.red().unwrap().modifiers, [] as [String; 0]);
    assert_eq!(migrated.red().unwrap().variants, vec![elite_id]);
    assert!(
        report
            .aliases_applied
            .iter()
            .any(|a| a.from == "old_elite_sniper" && a.to == "sniper.elite")
    );

    // Rejects duplicate/conflict between legacy `modifiers` and existing `variants`,
    // economy-only variant in `modifiers`, and unknown modifier with concrete paths.
    for (mods_line, vars_block, expected_path) in [
        (
            "modifiers: [old_elite_sniper]",
            "    variants:\n      sniper: [elite]\n",
            "sides.south.modifiers[0]",
        ),
        (
            "modifiers: [old_discount_sniper]",
            "",
            "sides.south.modifiers[0]",
        ),
        (
            "modifiers: [deleted_legacy_mod]",
            "",
            "sides.south.modifiers[0]",
        ),
    ] {
        let bad = format!(
            "kind: layout\ngame_build: 0.5.0\nround: 1\nsides:\n  south:\n    team: blue\n    {mods_line}\n{vars_block}    units:\n    - {{name: sniper, index: 0, position: {{x: 0, y: -120}}}}\n  north:\n    team: red\n    units:\n    - {{name: trooper, index: 0, position: {{x: 5, y: -120}}}}\n"
        );
        let err = migrate_layout_with_report_in(&rules, bad.as_bytes()).unwrap_err();
        assert!(err.contains(expected_path), "err={err:?}");
    }
}

#[test]
fn private_fields_cannot_shadow_reserved_or_existing_side_fields() {
    use crate::r#match::insert_private_side;
    let mut side = serde_json::json!({"supply":400});
    for key in ["supply", "shop", "tech_loadout", "offers", "units"] {
        assert!(insert_private_side(&mut side, key, serde_json::json!(0)).is_err());
    }
    insert_private_side(&mut side, "custom", serde_json::json!(1)).unwrap();
    assert!(insert_private_side(&mut side, "custom", serde_json::json!(2)).is_err());
    assert_eq!(side, serde_json::json!({"supply":400,"custom":1}));
}
