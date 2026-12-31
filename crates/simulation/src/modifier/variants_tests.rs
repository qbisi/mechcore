//! Zero-pack unit tests for unit-owned variants in combat simulation:
//! EMP immunity defaults (`emp_immune: true` vs explicit `false`), experience
//! rate routing (`experience_rate` vs `unit_experience_rate`), same-named
//! technology/variant isolation, multi-variant static layouts, inline variant
//! weapons, and economy-only filtering.

use mechcore_modpack::pack_rules::{
    Effect, PerkEconomySpec, ScalarOrByLevel, StatModifiersEffect, TechSpec, VariantSpec,
};
use mechcore_modpack::skills::{
    RangeSource, SkillSlotSpec, SlotPolicySpec, SlotScheduling, SlotTopology, SlotUnlock,
};

use crate::{
    SimulationOptions,
    data::{Channel, ExperienceRate, Stats},
    modifier::{MODIFIER_SOURCE, RuleSourceKind, TECH_MODIFIER_SOURCE, UnitLoadoutDraft},
    rules::UnitDomain,
    test_support::{LayoutDraft, PackDraft},
};

#[test]
fn variant_emp_default_immune_vs_opt_in_suppressible_and_exp_routing() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let sniper = rules.units.get_mut("sniper").unwrap();
        sniper.variants.insert(
            "smart_default".to_owned(),
            VariantSpec {
                supply: Some(0),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    exp_rate: Some(ScalarOrByLevel::Scalar(0.75)),
                    ..StatModifiersEffect::default()
                })],
                ..VariantSpec::default()
            },
        );
        sniper.variants.insert(
            "emp_fragile".to_owned(),
            VariantSpec {
                supply: Some(0),
                emp_immune: false,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    exp_rate: Some(ScalarOrByLevel::Scalar(0.75)),
                    ..StatModifiersEffect::default()
                })],
                ..VariantSpec::default()
            },
        );
    });
    let sim = draft.compile();
    let unit = sim.config.units.get("sniper").unwrap();
    let immune_id = sim.rules.ids.variant_id("sniper", "smart_default").unwrap();
    let fragile_id = sim.rules.ids.variant_id("sniper", "emp_fragile").unwrap();

    let mut immune_draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_variants(&[immune_id], "sniper", unit, 1, &mut immune_draft)
        .unwrap();
    assert_eq!(immune_draft.emp_tech_sources.len(), 0);
    assert!(
        immune_draft
            .corrections
            .iter()
            .all(|(_, e)| e.source == MODIFIER_SOURCE)
    );
    assert_ne!(immune_draft.experience_rate, ExperienceRate::default());
    assert_eq!(immune_draft.unit_experience_rate, ExperienceRate::default());

    let mut fragile_draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_variants(&[fragile_id], "sniper", unit, 1, &mut fragile_draft)
        .unwrap();
    assert_eq!(fragile_draft.emp_tech_sources.len(), 1);
    assert_eq!(
        fragile_draft.emp_tech_sources[0].source_kind,
        RuleSourceKind::Variant
    );
    assert_eq!(fragile_draft.emp_tech_sources[0].source_id, fragile_id);
    assert!(
        fragile_draft
            .corrections
            .iter()
            .all(|(_, e)| e.source == TECH_MODIFIER_SOURCE)
    );
    assert_eq!(fragile_draft.experience_rate, ExperienceRate::default());
    assert_ne!(
        fragile_draft.unit_experience_rate,
        ExperienceRate::default()
    );
}

#[test]
fn economy_only_variant_is_noop_in_table_and_refused_in_layout() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.units.get_mut("sniper").unwrap().variants.insert(
            "cheap".to_owned(),
            VariantSpec {
                supply: Some(0),
                economy: Some(PerkEconomySpec {
                    unit_supply: -50,
                    ..PerkEconomySpec::default()
                }),
                ..VariantSpec::default()
            },
        );
    });
    let sim = draft.compile();
    let unit = sim.config.units.get("sniper").unwrap();
    let cheap_id = sim.rules.ids.variant_id("sniper", "cheap").unwrap();

    let mut econ_draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_variants(&[cheap_id], "sniper", unit, 1, &mut econ_draft)
        .unwrap();
    assert_eq!(econ_draft.corrections.len(), 0);
    let econ_layout = "\
kind: layout
round: 1
seed: 7
sides:
  south:
    team: blue
    variants:
      sniper: [cheap]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -120}}
";
    assert!(
        mechcore_document::parse_layout_yaml_with(&sim.rules, econ_layout.as_bytes())
            .unwrap_err()
            .contains("economy-only")
    );
}

#[test]
fn same_named_tech_and_variant_and_multi_variants_compose_cleanly() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let sniper = rules.units.get_mut("sniper").unwrap();
        sniper.technologies.insert(
            "overdrive".to_owned(),
            TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    attack_range_add: Some(ScalarOrByLevel::Scalar(20.0)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
        sniper.variants.insert(
            "overdrive".to_owned(),
            VariantSpec {
                supply: Some(0),
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                })],
                ..VariantSpec::default()
            },
        );
    });
    let sim = draft.compile();
    let unit = sim.config.units.get("sniper").unwrap();
    let base = Stats::at_level(unit, 1).unwrap();
    let tech_id = sim.rules.ids.technology_id("sniper", "overdrive").unwrap();
    let var_id = sim.rules.ids.variant_id("sniper", "overdrive").unwrap();
    let elite_id = sim.rules.ids.variant_id("sniper", "elite").unwrap();

    let mut loadout = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_variants(&[elite_id, var_id], "sniper", unit, 1, &mut loadout)
        .unwrap();
    sim.modifiers
        .apply_technologies(&[tech_id], "sniper", unit, 1, &mut loadout)
        .unwrap();
    assert_eq!(loadout.emp_tech_sources.len(), 1);
    assert_eq!(
        loadout.emp_tech_sources[0].source_kind,
        RuleSourceKind::Technology
    );
    assert_eq!(loadout.emp_tech_sources[0].source_id, tech_id);
    let stats = Stats::corrected(unit, 1, &loadout.corrections).unwrap();
    assert!(
        stats.attack_damage_against(UnitDomain::Ground)
            > base.attack_damage_against(UnitDomain::Ground)
    );
    assert_eq!(
        stats.attack_range_against(UnitDomain::Ground),
        base.attack_range_against(UnitDomain::Ground) + 20_000
    );

    let layout_yaml = "\
kind: layout
round: 1
seed: 19
sides:
  south:
    team: blue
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
    let layout =
        mechcore_document::parse_layout_yaml_with(&sim.rules, layout_yaml.as_bytes()).unwrap();
    let res =
        crate::test_support::hash_layout(&sim, &layout, &SimulationOptions::default()).unwrap();
    assert!(res.steps > 0);
}

#[test]
fn variant_unlocked_extra_weapon_compiles_and_fights_cleanly() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let sniper = rules.units.get_mut("sniper").unwrap();
        let main_skill = sniper.main_skill().unwrap().2.clone();
        sniper.variants.insert(
            "aux_gun".to_owned(),
            VariantSpec {
                supply: Some(0),
                ..VariantSpec::default()
            },
        );
        sniper.skill_slots.insert(
            "aux_gun".to_owned(),
            SkillSlotSpec {
                unlock: SlotUnlock::Variant {
                    variant: "aux_gun".to_owned(),
                },
                order: 1,
                scheduling: SlotScheduling::Independent,
                topology: SlotTopology::single(vec![1]),
                group: None,
                deferred_on_travel: false,
                initially_locked: false,
                overrides: None,
                policy: Some(SlotPolicySpec::default()),
                range_source: RangeSource::Own,
                modifier_group: None,
                skill: Some(main_skill),
            },
        );
    });
    let sim = draft.compile();
    let unit = sim.config.units.get("sniper").unwrap();
    let var_id = sim.rules.ids.variant_id("sniper", "aux_gun").unwrap();
    assert!(sim.rules.is_combat_variant(var_id));

    let mut loadout = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_variants(&[var_id], "sniper", unit, 1, &mut loadout)
        .unwrap();
    assert_eq!(loadout.extra_skills.len(), 1);
    assert_eq!(loadout.extra_skills[0].slot_id, "aux_gun");
    assert!(loadout.extra_skills[0].emp_immune);
    assert!(loadout.corrections.iter().all(|(c, _)| *c != Channel::Buff));

    let base_layout = LayoutDraft::new()
        .seed(11)
        .blue("sniper", 0, -120)
        .red("brawler", 5, -125);
    let base_parsed =
        mechcore_document::parse_layout_yaml_with(&sim.rules, base_layout.to_yaml().as_bytes())
            .unwrap();
    let base_res =
        crate::test_support::hash_layout(&sim, &base_parsed, &SimulationOptions::default())
            .unwrap();

    let with_var = base_layout.to_yaml().replace(
        "    team: blue\n",
        "    team: blue\n    variants:\n      sniper: [aux_gun]\n",
    );
    let var_parsed =
        mechcore_document::parse_layout_yaml_with(&sim.rules, with_var.as_bytes()).unwrap();
    let var_res =
        crate::test_support::hash_layout(&sim, &var_parsed, &SimulationOptions::default()).unwrap();
    assert!(var_res.steps > 0 && base_res.steps > 0);
    assert_ne!(var_res.output, base_res.output);
}
