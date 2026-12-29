use std::path::Path;

use mechcore_modpack::{ModPack, pack_rules};

use crate::{
    SimulationCatalog,
    data::{ExperienceRate, Stats},
    rules::UnitDomain,
};

#[test]
fn reference_specialists_upgrades_and_free_redeploy_equipment_apply_cleanly() {
    let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let sim = SimulationCatalog::load_pack(pack_dir).expect("reference catalog");
    let sniper = sim.config.units.get("sniper").unwrap();
    let brawler = sim.config.units.get("brawler").unwrap();
    let base_sniper = Stats::at_level(sniper, 1).unwrap();
    let base_brawler = Stats::at_level(brawler, 1).unwrap();

    let elite_sniper = sim.document.ids.specialists["elite_sniper_officer"];
    let tactical = sim.document.ids.specialists["tactical_officer"];
    let supply = sim.document.ids.specialists["supply_officer"];
    let attack_boost = sim.document.ids.facility_upgrade_officers["attack_boost"];
    let defense_boost = sim.document.ids.facility_upgrade_officers["defense_boost"];
    let jump_thruster = sim.document.ids.equipments["jump_thruster"];

    for id in [elite_sniper, tactical, supply, attack_boost, defense_boost] {
        sim.modifiers.check_specialist(id).unwrap();
    }

    // Elite sniper (+10% damage to snipers only) + tactical (+15%) + attack_boost (+12%)
    // + defense_boost (+12% life) + jump_thruster (+4m/s speed + free_redeploy no-op).
    let mut sniper_entries = Vec::new();
    let mut exp = ExperienceRate::default();
    let mut traits = super::UnitRuntimeTraits::default();
    sim.modifiers
        .apply_specialists(
            &[elite_sniper, tactical, supply, attack_boost, defense_boost],
            sniper,
            1,
            &mut sniper_entries,
            &mut exp,
            &mut Vec::new(),
        )
        .unwrap();
    sim.modifiers
        .apply_equipments(
            &[jump_thruster],
            1,
            sniper,
            1,
            &mut sniper_entries,
            &mut exp,
            &mut traits,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap();
    let buffed_sniper = Stats::corrected(sniper, 1, &sniper_entries).unwrap();
    assert!(
        buffed_sniper.attack_damage_against(UnitDomain::Ground)
            > base_sniper.attack_damage_against(UnitDomain::Ground)
    );
    assert!(buffed_sniper.max_life() > base_sniper.max_life());
    assert_eq!(
        buffed_sniper.move_speed_q32(),
        base_sniper.move_speed_q32() + (4_i64 << 32)
    );

    // Unit-filtered specialist (`elite_sniper_officer`) leaves brawler untouched.
    let mut brawler_entries = Vec::new();
    sim.modifiers
        .apply_specialists(
            &[elite_sniper],
            brawler,
            1,
            &mut brawler_entries,
            &mut exp,
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(brawler_entries.as_slice(), []);
    assert_eq!(
        Stats::corrected(brawler, 1, &brawler_entries)
            .unwrap()
            .attack_damage_against(UnitDomain::Ground),
        base_brawler.attack_damage_against(UnitDomain::Ground)
    );
}

#[test]
fn reference_conditional_and_allied_aura_equipments_gate_and_compound() {
    let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let mut pack = ModPack::load(pack_dir).expect("load reference pack");
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules.equipments.insert(
        "solo_boost".to_owned(),
        pack_rules::EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![pack_rules::Effect::StatModifiers(
                pack_rules::StatModifiersEffect {
                    condition: Some(pack_rules::EffectCondition::UnitSquadCountLe {
                        max_squads: 1,
                    }),
                    max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.5)),
                    ..pack_rules::StatModifiersEffect::default()
                },
            )],
        },
    );
    rules.equipments.insert(
        "drain_aura".to_owned(),
        pack_rules::EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![
                pack_rules::Effect::StatModifiers(pack_rules::StatModifiersEffect {
                    max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(1.0)),
                    ..pack_rules::StatModifiersEffect::default()
                }),
                pack_rules::Effect::StatModifiers(pack_rules::StatModifiersEffect {
                    scope: pack_rules::ModifierScope::OtherAllies,
                    exclude_equipment: Some("drain_aura".to_owned()),
                    max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(-0.1)),
                    ..pack_rules::StatModifiersEffect::default()
                }),
            ],
        },
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let solo_id = sim.document.ids.equipments["solo_boost"];
    let drain_id = sim.document.ids.equipments["drain_aura"];
    let sniper = sim.config.units.get("sniper").unwrap();
    let base_life = Stats::at_level(sniper, 1).unwrap().max_life();

    // Active when squad count <= 1, inactive when squad count == 2.
    let (mut active, mut inactive, mut exp, mut traits) = (
        Vec::new(),
        Vec::new(),
        ExperienceRate::default(),
        super::UnitRuntimeTraits::default(),
    );
    for (count, dst) in [(1, &mut active), (2, &mut inactive)] {
        sim.modifiers
            .apply_equipments(
                &[solo_id],
                count,
                sniper,
                1,
                dst,
                &mut exp,
                &mut traits,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .unwrap();
    }
    assert!(Stats::corrected(sniper, 1, &active).unwrap().max_life() > base_life);
    assert_eq!(
        Stats::corrected(sniper, 1, &inactive).unwrap().max_life(),
        base_life
    );

    // Two aura wearers exclude each other and compound 0.9 * 0.9 on a non-wearer.
    let side = [
        (1_usize, &[drain_id][..]),
        (1, &[][..]),
        (1, &[drain_id][..]),
    ];
    let mut wearer_aura = Vec::new();
    let mut ally_aura = Vec::new();
    sim.modifiers
        .apply_related_equipments(0, &side, &[drain_id], 1, &mut wearer_aura, &mut exp)
        .unwrap();
    sim.modifiers
        .apply_related_equipments(1, &side, &[], 1, &mut ally_aura, &mut exp)
        .unwrap();
    assert_eq!(wearer_aura.as_slice(), []);
    assert_eq!(ally_aura.len(), 2);
    assert!(
        ally_aura
            .iter()
            .all(|(_, entry)| entry.source == super::RELATED_SOURCE)
    );
    assert!(Stats::corrected(sniper, 1, &ally_aura).unwrap().max_life() < base_life);
}

#[test]
fn other_allies_aura_skips_wearer_even_without_exclude_equipment() {
    let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let mut pack = ModPack::load(pack_dir).expect("load reference pack");
    std::sync::Arc::make_mut(&mut pack.rules).equipments.insert(
        "allied_banner".to_owned(),
        pack_rules::EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![pack_rules::Effect::StatModifiers(
                pack_rules::StatModifiersEffect {
                    scope: pack_rules::ModifierScope::OtherAllies,
                    damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.2)),
                    ..pack_rules::StatModifiersEffect::default()
                },
            )],
        },
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let banner_id = sim.document.ids.equipments["allied_banner"];
    let side = [(1_usize, &[banner_id][..]), (1, &[][..])];
    let mut exp = ExperienceRate::default();
    let mut banner_self = Vec::new();
    let mut banner_ally = Vec::new();
    sim.modifiers
        .apply_related_equipments(0, &side, &[banner_id], 1, &mut banner_self, &mut exp)
        .unwrap();
    sim.modifiers
        .apply_related_equipments(1, &side, &[], 1, &mut banner_ally, &mut exp)
        .unwrap();
    assert_eq!(banner_self.as_slice(), []);
    assert_eq!(banner_ally.len(), 1);
    assert_eq!(banner_ally[0].1.source, super::RELATED_SOURCE);
}

#[test]
fn reference_facility_actions_filter_stats_and_treat_economy_actions_as_noops() {
    let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let sim = SimulationCatalog::load_pack(pack_dir).expect("reference catalog");
    let ids = &sim.document.ids.facility_actions;
    let range_id = ids["enhanced_range"];
    let speed_id = ids["high_mobility"];
    let econ_id = ids["mass_recruit"];

    sim.modifiers.check_facility_action(range_id).unwrap();
    sim.modifiers.check_facility_action(speed_id).unwrap();
    sim.modifiers.check_facility_action(econ_id).unwrap();
    assert!(sim.modifiers.check_facility_action(999_999).is_err());

    let sniper = sim.config.units.get("sniper").unwrap();
    let brawler = sim.config.units.get("brawler").unwrap();
    let base_sniper = Stats::at_level(sniper, 1).unwrap();
    let base_brawler = Stats::at_level(brawler, 1).unwrap();

    // Economy-only action writes no corrections.
    let mut econ_entries = Vec::new();
    let mut exp = ExperienceRate::default();
    sim.modifiers
        .apply_facility_actions(&[econ_id], sniper, 1, &mut econ_entries, &mut exp)
        .unwrap();
    assert_eq!(econ_entries.as_slice(), []);

    // Ranged unit receives both +15m range and +3m/s move speed.
    let mut sniper_entries = Vec::new();
    sim.modifiers
        .apply_facility_actions(
            &[range_id, speed_id],
            sniper,
            1,
            &mut sniper_entries,
            &mut exp,
        )
        .unwrap();
    let buffed_sniper = Stats::corrected(sniper, 1, &sniper_entries).unwrap();
    assert_eq!(
        buffed_sniper.attack_range_against(UnitDomain::Ground),
        base_sniper.attack_range_against(UnitDomain::Ground) + 15_000
    );
    assert_eq!(
        buffed_sniper.move_speed_q32(),
        base_sniper.move_speed_q32() + (3_i64 << 32)
    );

    // Melee unit ignores enhanced_range (ranged-only filter) but gains +3m/s speed.
    let mut brawler_entries = Vec::new();
    sim.modifiers
        .apply_facility_actions(
            &[range_id, speed_id],
            brawler,
            1,
            &mut brawler_entries,
            &mut exp,
        )
        .unwrap();
    let buffed_brawler = Stats::corrected(brawler, 1, &brawler_entries).unwrap();
    assert_eq!(
        buffed_brawler.attack_range_against(UnitDomain::Ground),
        base_brawler.attack_range_against(UnitDomain::Ground)
    );
    assert_eq!(
        buffed_brawler.move_speed_q32(),
        base_brawler.move_speed_q32() + (3_i64 << 32)
    );
}

#[test]
fn facility_action_with_deferred_effect_fails_closed() {
    let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let mut pack = ModPack::load(pack_dir).expect("load reference pack");
    std::sync::Arc::make_mut(&mut pack.rules)
        .facility_actions
        .insert(
            "deferred_action".to_owned(),
            pack_rules::FacilityActionSpec {
                supply: 100,
                fight_visible: true,
                mass_recruit: false,
                shop_unit_level: 0,
                granted: 0,
                owed: 0,
                filter: None,
                effects: vec![pack_rules::Effect::DeploymentTrait {
                    trait_kind: pack_rules::DeploymentTraitKind::FreeRedeploy,
                }],
            },
        );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let deferred_id = sim.document.ids.facility_actions["deferred_action"];
    let err = sim
        .modifiers
        .check_facility_action(deferred_id)
        .unwrap_err();
    assert!(
        err.to_string().contains("deferred_action") && err.to_string().contains("deployment_trait"),
        "unexpected error: {err}"
    );
}

#[test]
fn deferred_flag_fails_closed_for_technologies_equipments_and_specialists() {
    let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let mut pack = ModPack::load(pack_dir).expect("load reference pack");
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules.units.get_mut("sniper").unwrap().technologies.insert(
        "future_tech".to_owned(),
        pack_rules::TechSpec {
            supply: 200,
            emp_immune: false,
            deferred: true,
            init_order: None,
            effects: vec![pack_rules::Effect::StatModifiers(
                pack_rules::StatModifiersEffect {
                    damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.5)),
                    ..pack_rules::StatModifiersEffect::default()
                },
            )],
        },
    );
    rules.equipments.insert(
        "future_equip".to_owned(),
        pack_rules::EquipmentSpec {
            card: None,
            filter: None,
            deferred: true,
            effects: Vec::new(),
        },
    );
    rules.specialists.insert(
        "future_spec".to_owned(),
        pack_rules::SpecialistSpec {
            opening_core_hp: None,
            card: None,
            economy: None,
            filter: None,
            deferred: true,
            effects: Vec::new(),
        },
    );

    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let sniper = sim.config.units.get("sniper").unwrap();
    let tech_id = sim
        .document
        .ids
        .technology_id("sniper", "future_tech")
        .unwrap();
    let equip_id = sim.document.ids.equipments["future_equip"];
    let spec_id = sim.document.ids.specialists["future_spec"];

    assert!(
        sim.modifiers
            .check_technology(tech_id)
            .unwrap_err()
            .to_string()
            .contains("deferred")
    );
    let mut entries = Vec::new();
    let mut exp = ExperienceRate::default();
    let mut traits = super::UnitRuntimeTraits::default();
    assert!(
        sim.modifiers
            .apply_equipments(
                &[equip_id],
                1,
                sniper,
                1,
                &mut entries,
                &mut exp,
                &mut traits,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .unwrap_err()
            .to_string()
            .contains("deferred")
    );
    assert!(
        sim.modifiers
            .check_specialist(spec_id)
            .unwrap_err()
            .to_string()
            .contains("deferred")
    );
}

fn load_reference_pack() -> ModPack {
    static REFERENCE_PACK: std::sync::OnceLock<ModPack> = std::sync::OnceLock::new();
    REFERENCE_PACK
        .get_or_init(|| {
            let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            ModPack::load(pack_dir).expect("load reference pack")
        })
        .clone()
}

fn insert_tech(pack: &mut ModPack, unit: &str, slug: &str, effects: Vec<pack_rules::Effect>) {
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut(unit)
        .unwrap()
        .technologies
        .insert(
            slug.to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects,
            },
        );
}

#[test]
#[allow(clippy::too_many_lines)]
fn reference_targeting_rule_air_toggle_and_keep_work() {
    let mut pack = load_reference_pack();
    let toggle = vec![pack_rules::Effect::TargetingRule(
        pack_rules::TargetingRuleEffect {
            toggle_air_attack: true,
            ..pack_rules::TargetingRuleEffect::default()
        },
    )];
    insert_tech(&mut pack, "guardian", "aa_toggle", toggle.clone());
    insert_tech(&mut pack, "sniper", "ground_only_toggle", toggle);
    std::sync::Arc::make_mut(&mut pack.rules).equipments.insert(
        "ranged_aa_keep".to_owned(),
        pack_rules::EquipmentSpec {
            card: None,
            filter: Some(pack_rules::UnitFilter {
                attack_kind: Some(pack_rules::AttackKind::Ranged),
                ..pack_rules::UnitFilter::default()
            }),
            deferred: false,
            effects: vec![pack_rules::Effect::TargetingRule(
                pack_rules::TargetingRuleEffect {
                    skill_scope: Some(pack_rules::EffectSkillScope::Main),
                    toggle_air_attack: true,
                    keep_air_attack: true,
                    ..pack_rules::TargetingRuleEffect::default()
                },
            )],
        },
    );

    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let aa_tech = sim
        .document
        .ids
        .technology_id("guardian", "aa_toggle")
        .unwrap();
    let no_air_tech = sim
        .document
        .ids
        .technology_id("sniper", "ground_only_toggle")
        .unwrap();
    let aa_equip = sim.document.ids.equipments["ranged_aa_keep"];

    let hits_air = |unit_slug: &str, techs: &[i32], equips: &[i32]| {
        let unit = sim.config.units.get(unit_slug).unwrap();
        let (mut entries, mut exp, mut traits) = (
            Vec::new(),
            ExperienceRate::default(),
            super::UnitRuntimeTraits::default(),
        );
        sim.modifiers
            .apply_technologies(
                techs,
                unit_slug,
                unit,
                1,
                &mut entries,
                &mut exp,
                &mut traits,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut None,
                &mut None,
                &mut None,
                &mut Vec::new(),
            )
            .unwrap();
        sim.modifiers
            .apply_equipments(
                equips,
                1,
                unit,
                1,
                &mut entries,
                &mut exp,
                &mut traits,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .unwrap();
        Stats::corrected(unit, 1, &entries)
            .unwrap()
            .targets(unit.attack.targets)
            .air
    };

    assert!(hits_air("guardian", &[aa_tech], &[]));
    assert!(!hits_air("sniper", &[no_air_tech], &[]));
    assert!(hits_air("sniper", &[no_air_tech], &[aa_equip]));
    assert!(!hits_air("brawler", &[], &[aa_equip]));
}

#[test]
#[allow(clippy::too_many_lines)]
fn reference_targeting_rule_domain_bias_favors_air_target() {
    use mechcore_mcfr::Recording;

    let mut pack = load_reference_pack();
    insert_tech(
        &mut pack,
        "sniper",
        "air_focus",
        vec![pack_rules::Effect::TargetingRule(
            pack_rules::TargetingRuleEffect {
                air_range_add: Some(30.0),
                air_score_offset: Some(-30.0),
                air_damage_rate: Some(0.9),
                ..pack_rules::TargetingRuleEffect::default()
            },
        )],
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let sniper = sim.config.units.get("sniper").unwrap();
    let air_focus = sim
        .document
        .ids
        .technology_id("sniper", "air_focus")
        .unwrap();
    let mut entries = Vec::new();
    let mut exp = ExperienceRate::default();
    let mut traits = super::UnitRuntimeTraits::default();
    sim.modifiers
        .apply_technologies(
            &[air_focus],
            "sniper",
            sniper,
            1,
            &mut entries,
            &mut exp,
            &mut traits,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut None,
            &mut None,
            &mut None,
            &mut Vec::new(),
        )
        .unwrap();
    let focused = Stats::corrected(sniper, 1, &entries).unwrap();
    let base_sniper = Stats::at_level(sniper, 1).unwrap();
    assert_eq!(
        focused.attack_range_against(UnitDomain::Air),
        base_sniper.attack_range_against(UnitDomain::Air) + 30_000
    );
    assert_eq!(focused.score_offset_for(UnitDomain::Air), 30_000);
    assert_eq!(focused.score_offset_for(UnitDomain::Ground), 0);
    let air_rate_q32 = pack_rules::decimal_to_q32_trunc(0.9).unwrap();
    let expected_air_damage = super::effects::fixed_to(
        (1_i64 << 32) + air_rate_q32,
        base_sniper.attack_damage_against(UnitDomain::Air),
    );
    assert_eq!(
        focused.attack_damage_against(UnitDomain::Air),
        expected_air_damage
    );

    let locked_domain = |tech_line: &str| {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n{tech_line}  units: [{{name: sniper, index: 0, position: {{x: 0, y: -70}}}}]\nred:\n  units:\n  - {{name: brawler, index: 0, position: {{x: 35, y: -45}}}}\n  - {{name: gunship, index: 1, position: {{x: -30, y: -65}}}}\n"
        );
        let rec = crate::simulate(
            &sim,
            &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap();
        let s1 = rec.state(1).unwrap();
        let unit = s1.live_units.iter().find(|u| u.team_id == 0).unwrap();
        let lock_id = unit.skills[0]
            .enabled
            .as_ref()
            .unwrap()
            .lock_target
            .unwrap()
            .id;
        s1.live_units
            .iter()
            .find(|u| u.unit_id == lock_id)
            .unwrap()
            .domain
    };
    assert_eq!(locked_domain(""), mechcore_mcfr::Domain::Ground);
    assert_eq!(
        locked_domain("  techs: {sniper: [air_focus]}\n"),
        mechcore_mcfr::Domain::Air
    );
}

#[test]
fn reference_highest_life_priority_selects_highest_hp() {
    use mechcore_mcfr::Recording;

    let mut pack = load_reference_pack();
    insert_tech(
        &mut pack,
        "sniper",
        "heavy_lock",
        vec![pack_rules::Effect::TargetingRule(
            pack_rules::TargetingRuleEffect {
                priority: Some(pack_rules::TargetPriority::HighestLife),
                ..pack_rules::TargetingRuleEffect::default()
            },
        )],
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let base_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -20}}
  - {name: guardian, index: 1, position: {x: 0, y: -60}}
";
    let prio_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [heavy_lock]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -20}}
  - {name: guardian, index: 1, position: {x: 0, y: -60}}
";
    let base_rec = crate::simulate(
        &sim,
        &sim.document.parse_layout_yaml(base_yaml).unwrap(),
        crate::Record::Memory,
        &crate::SimulationOptions::default(),
    )
    .unwrap()
    .recording
    .unwrap();
    let prio_rec = crate::simulate(
        &sim,
        &sim.document.parse_layout_yaml(prio_yaml).unwrap(),
        crate::Record::Memory,
        &crate::SimulationOptions::default(),
    )
    .unwrap()
    .recording
    .unwrap();

    let locked_max_life = |rec: &mechcore_mcfr::MemoryRecording| {
        let s1 = rec.state(1).unwrap();
        let sniper_unit = s1.live_units.iter().find(|u| u.team_id == 0).unwrap();
        let lock_id = sniper_unit.skills[0]
            .enabled
            .as_ref()
            .unwrap()
            .lock_target
            .unwrap()
            .id;
        s1.live_units
            .iter()
            .find(|u| u.unit_id == lock_id)
            .unwrap()
            .life
            .maximum
    };
    assert_eq!(locked_max_life(&base_rec), 200);
    assert_eq!(locked_max_life(&prio_rec), 25_000);
}

#[cfg(feature = "parallel")]
#[test]
fn reference_highest_life_priority_matches_parallel_prepared_search() {
    use mechcore_mcfr::Recording;

    let mut pack = load_reference_pack();
    insert_tech(
        &mut pack,
        "sniper",
        "heavy_lock",
        vec![pack_rules::Effect::TargetingRule(
            pack_rules::TargetingRuleEffect {
                priority: Some(pack_rules::TargetPriority::HighestLife),
                ..pack_rules::TargetingRuleEffect::default()
            },
        )],
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    // 5 blue trooper squads (60) + 5 red trooper squads (60) + 1 red guardian = 121
    // ordinary searchers (>= PREPARED_SEARCH_MIN_TASKS = 48) alongside the live-path
    // HighestLife sniper, exercising parallel prepared search vs Serial parity.
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [heavy_lock]}
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -60}}
  - {name: trooper, index: 1, position: {x: -105, y: -20}}
  - {name: trooper, index: 2, position: {x: -55, y: -20}}
  - {name: trooper, index: 3, position: {x: -5, y: -20}}
  - {name: trooper, index: 4, position: {x: 45, y: -20}}
  - {name: trooper, index: 5, position: {x: 95, y: -20}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -60}}
  - {name: trooper, index: 1, position: {x: -105, y: -20}}
  - {name: trooper, index: 2, position: {x: -55, y: -20}}
  - {name: trooper, index: 3, position: {x: -5, y: -20}}
  - {name: trooper, index: 4, position: {x: 45, y: -20}}
  - {name: trooper, index: 5, position: {x: 95, y: -20}}
";
    let layout = sim.document.parse_layout_yaml(yaml).unwrap();
    let serial = crate::simulate(
        &sim,
        &layout,
        crate::Record::Memory,
        &crate::SimulationOptions {
            parallelism: crate::Parallelism::Serial,
            ..crate::SimulationOptions::default()
        },
    )
    .unwrap();
    let parallel = crate::simulate(
        &sim,
        &layout,
        crate::Record::Hash,
        &crate::SimulationOptions {
            parallelism: crate::Parallelism::Adaptive {
                active_jobs: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                max_threads: 4,
            },
            ..crate::SimulationOptions::default()
        },
    )
    .unwrap();
    assert_eq!(serial.hashes, parallel.hashes);

    let rec = serial.recording.as_ref().unwrap();
    let s1 = rec.state(1).unwrap();
    let sniper_type_id = sim.document.ids.units["sniper"];
    let sniper_unit = s1
        .live_units
        .iter()
        .find(|u| u.team_id == 0 && u.unit_type_id == sniper_type_id)
        .unwrap();
    let lock_id = sniper_unit.skills[0]
        .enabled
        .as_ref()
        .unwrap()
        .lock_target
        .unwrap()
        .id;
    let locked = s1.live_units.iter().find(|u| u.unit_id == lock_id).unwrap();
    assert_eq!(locked.life.maximum, 25_000);
}

#[test]
fn reference_burst_siege_overrides_and_free_redeploy_tech_work() {
    use mechcore_mcfr::{EventPayload, Recording};

    let mut pack = load_reference_pack();
    insert_tech(
        &mut pack,
        "sniper",
        "volley_siege",
        vec![
            pack_rules::Effect::StatModifiers(pack_rules::StatModifiersEffect {
                min_attack_range_add: Some(pack_rules::ScalarOrByLevel::Scalar(40.0)),
                projectile_count_add: Some(pack_rules::ScalarOrByLevel::Scalar(2)),
                projectile_release_interval_add: Some(pack_rules::ScalarOrByLevel::Scalar(-0.1)),
                projectile_scatter_radius_add: Some(pack_rules::ScalarOrByLevel::Scalar(4.0)),
                projectile_speed_add: Some(pack_rules::ScalarOrByLevel::Scalar(-100.0)),
                ..pack_rules::StatModifiersEffect::default()
            }),
            pack_rules::Effect::TargetingRule(pack_rules::TargetingRuleEffect {
                inverse_lock_target: true,
                ..pack_rules::TargetingRuleEffect::default()
            }),
        ],
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");

    let volley_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [volley_siege]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -60}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -60}}]
";
    let rec = crate::simulate(
        &sim,
        &sim.document.parse_layout_yaml(volley_yaml).unwrap(),
        crate::Record::Memory,
        &crate::SimulationOptions::default(),
    )
    .unwrap()
    .recording
    .unwrap();
    let mut release_ticks = Vec::new();
    for tick in 1..=rec.terminal_tick() {
        for ev in &rec.events(tick).unwrap().events {
            if matches!(ev.payload, EventPayload::ProjectileReleased { .. })
                && ev.source_team_id == Some(0)
            {
                release_ticks.push(tick);
            }
        }
    }
    assert!(
        release_ticks.len() >= 3,
        "expected at least one 3-shot burst"
    );
    assert_eq!(release_ticks[1] - release_ticks[0], 2);
    assert_eq!(release_ticks[2] - release_ticks[1], 2);

    let gunship = sim.config.units.get("gunship").unwrap();
    let afterburner = sim
        .document
        .ids
        .technology_id("gunship", "afterburner")
        .unwrap();
    let mut entries = Vec::new();
    let mut exp = ExperienceRate::default();
    let mut traits = super::UnitRuntimeTraits::default();
    sim.modifiers
        .apply_technologies(
            &[afterburner],
            "gunship",
            gunship,
            1,
            &mut entries,
            &mut exp,
            &mut traits,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut None,
            &mut None,
            &mut None,
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(
        Stats::corrected(gunship, 1, &entries)
            .unwrap()
            .move_speed_q32(),
        Stats::at_level(gunship, 1).unwrap().move_speed_q32() + (5_i64 << 32)
    );
}

#[test]
fn reference_weapon_override_bounds_fail_closed() {
    let mut pack = load_reference_pack();
    insert_tech(
        &mut pack,
        "sniper",
        "bad_speed",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                projectile_speed_add: Some(pack_rules::ScalarOrByLevel::Scalar(-500.0)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    insert_tech(
        &mut pack,
        "sniper",
        "bad_count",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                projectile_count_add: Some(pack_rules::ScalarOrByLevel::Scalar(-1)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    insert_tech(
        &mut pack,
        "sniper",
        "bad_sub_cm_scatter",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                projectile_scatter_radius_add: Some(pack_rules::ScalarOrByLevel::Scalar(0.005)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    insert_tech(
        &mut pack,
        "sniper",
        "bad_min_range",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                min_attack_range_add: Some(pack_rules::ScalarOrByLevel::Scalar(-1.0)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    insert_tech(
        &mut pack,
        "sniper",
        "bad_huge_count",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                projectile_count_add: Some(pack_rules::ScalarOrByLevel::Scalar(i32::MAX)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    for bad in [
        "bad_speed",
        "bad_count",
        "bad_huge_count",
        "bad_sub_cm_scatter",
        "bad_min_range",
    ] {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n  techs: {{sniper: [{bad}]}}\n  units: [{{name: sniper, index: 0, position: {{x: 0, y: -60}}}}]\nred:\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -60}}}}]\n"
        );
        let parsed = sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap();
        assert!(
            crate::simulate(
                &sim,
                &parsed,
                crate::Record::Hash,
                &crate::SimulationOptions::default()
            )
            .is_err(),
            "expected {bad} to fail closed"
        );
    }
}

#[test]
fn reference_sweep_override_switches_corridor_and_fails_closed() {
    use mechcore_mcfr::{EventPayload, Recording};

    let mut pack = load_reference_pack();
    let guardian_skill = std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("guardian")
        .unwrap()
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap();
    guardian_skill.delivery = mechcore_modpack::skills::SkillDelivery::Sweep {
        perpendicular: true,
        length: 120,
        width: 10,
        sweeps: 1,
        damage_times: 12,
        damage_interval: 0.1,
        damage_delay: 0.0,
        hit_caps: vec![pack_rules::SweepHitCap {
            radius: 4.0,
            hits: 1,
        }],
    };
    insert_tech(
        &mut pack,
        "guardian",
        "line_sweep",
        vec![pack_rules::Effect::SweepOverride(
            pack_rules::SweepOverrideEffect {
                perpendicular: Some(false),
                disable_direction_change: true,
                ..pack_rules::SweepOverrideEffect::default()
            },
        )],
    );
    insert_tech(
        &mut pack,
        "sniper",
        "invalid_sweep",
        vec![pack_rules::Effect::SweepOverride(
            pack_rules::SweepOverrideEffect {
                perpendicular: Some(false),
                ..pack_rules::SweepOverrideEffect::default()
            },
        )],
    );
    let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");

    let bad_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [invalid_sweep]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]
";
    assert!(
        crate::simulate(
            &sim,
            &sim.document.parse_layout_yaml(bad_yaml).unwrap(),
            crate::Record::Hash,
            &crate::SimulationOptions::default()
        )
        .is_err()
    );

    let hits_in_first_sweep = |tech_line: &str| {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n{tech_line}  units: [{{name: guardian, index: 0, position: {{x: 0, y: -50}}}}]\nred:\n  units:\n  - {{name: sniper, index: 0, position: {{x: 0, y: -20}}}}\n  - {{name: sniper, index: 1, position: {{x: 0, y: -60}}}}\n"
        );
        let rec = crate::simulate(
            &sim,
            &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap();
        let mut hit_targets = std::collections::BTreeSet::new();
        for tick in 1..=50.min(rec.terminal_tick()) {
            for ev in &rec.events(tick).unwrap().events {
                if matches!(ev.payload, EventPayload::Damage { .. })
                    && ev.source_team_id == Some(0)
                    && let Some(target) = ev.target
                {
                    hit_targets.insert(target.id);
                }
            }
        }
        hit_targets.len()
    };
    assert_eq!(hits_in_first_sweep(""), 1);
    assert_eq!(
        hits_in_first_sweep("  techs: {guardian: [line_sweep]}\n"),
        2
    );
}

#[test]
fn reference_contraption_missile_scaling_buff_retention_and_shield_refusal() {
    use mechcore_mcfr::{EventPayload, Recording};

    let mut pack = load_reference_pack();
    std::sync::Arc::make_mut(&mut pack.rules)
        .specialists
        .insert(
            "boosted_mines".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::StatModifiers(
                    pack_rules::StatModifiersEffect {
                        mine_damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(2.0)),
                        ..pack_rules::StatModifiersEffect::default()
                    },
                )],
            },
        );
    let sim = SimulationCatalog::from_pack(&pack).expect("reference pack compiles");

    let run_case = |specialist_line: &str| {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n{specialist_line}  units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n  contraptions:\n  - {{name: missile, index: 0, position: {{x: -5, y: -10}}}}\n  - {{name: missile, index: 1, position: {{x: 5, y: -10}}}}\n  - {{name: missile, index: 2, position: {{x: -150, y: -180}}}}\nred:\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -30}}}}]\n"
        );
        crate::simulate(
            &sim,
            &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap()
    };

    let missile_damages = |rec: &mechcore_mcfr::MemoryRecording| -> (Vec<i32>, bool) {
        let missile_ids: std::collections::BTreeSet<u64> = rec
            .identities()
            .missiles
            .iter()
            .map(|m| m.projectile_id)
            .collect();
        let mut damages = Vec::new();
        let mut slowed = false;
        for tick in 1..=40.min(rec.terminal_tick()) {
            for ev in &rec.events(tick).unwrap().events {
                if ev.subject.is_some_and(|s| missile_ids.contains(&s.id))
                    && ev.source_team_id == Some(0)
                    && let EventPayload::Damage { amount, .. } = ev.payload
                {
                    damages.push(amount);
                }
                if matches!(ev.payload, EventPayload::BuffApplied { .. }) {
                    slowed = true;
                }
            }
        }
        (damages, slowed)
    };

    let base_rec = run_case("");
    assert_eq!(
        base_rec
            .identities()
            .missiles
            .iter()
            .map(|m| m.contraption_index)
            .collect::<Vec<_>>(),
        vec![1, 0],
    );
    let (base_damages, slowed) = missile_damages(&base_rec);
    assert_eq!(base_damages, vec![5000, 5000]);
    assert!(slowed);
    assert_eq!(
        base_rec.settlement().teams[0].retained_contraptions,
        vec![2]
    );

    let boosted_rec = run_case("  officers: [boosted_mines]\n");
    assert_eq!(missile_damages(&boosted_rec).0, vec![15_000, 10_000]);
}

#[test]
fn reference_unit_tactical_contraption_rates_fail_closed() {
    let mut bad_pack = load_reference_pack();
    insert_tech(
        &mut bad_pack,
        "sniper",
        "bad_mine_rate",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                mine_damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(1.0)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    insert_tech(
        &mut bad_pack,
        "sniper",
        "bad_shield_rate",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                shield_energy_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.4)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    let sim = SimulationCatalog::from_pack(&bad_pack).expect("pack loads lazily");
    let shield_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -100}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    assert!(
        crate::simulate(
            &sim,
            &sim.document.parse_layout_yaml(shield_yaml).unwrap(),
            crate::Record::Hash,
            &crate::SimulationOptions::default(),
        )
        .is_ok()
    );

    for bad_tech in ["bad_mine_rate", "bad_shield_rate"] {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n  techs: {{sniper: [{bad_tech}]}}\n  units: [{{name: sniper, index: 0, position: {{x: 0, y: -60}}}}]\nred:\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -60}}}}]\n"
        );
        assert!(
            crate::simulate(
                &sim,
                &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
                crate::Record::Hash,
                &crate::SimulationOptions::default(),
            )
            .is_err(),
            "expected unit tech {bad_tech} to fail closed"
        );
    }
}

fn reference_intercept_pack() -> (ModPack, pack_rules::InterceptSpec) {
    let mut pack = load_reference_pack();
    let sample_intercept = pack_rules::InterceptSpec {
        attack: 120_000,
        range_min: 25.0,
        range_max: 150.0,
        prepare_time: 0.2,
        interval: 0.4,
        cooling_time: 0.0,
        rise_interval: 0.1,
        decline: 0.05,
        lower_limit: 0.3,
        rise: 0.001,
        probability: 1.0,
    };
    insert_tech(
        &mut pack,
        "sniper",
        "preemptive_am",
        vec![pack_rules::Effect::InterceptMissile(
            pack_rules::InterceptMissileEffect {
                intercept: sample_intercept,
                weapon_count: 1,
                preemptive: true,
            },
        )],
    );
    insert_tech(
        &mut pack,
        "guardian",
        "multi_am",
        vec![pack_rules::Effect::InterceptMissile(
            pack_rules::InterceptMissileEffect {
                intercept: pack_rules::InterceptSpec {
                    attack: 60_000,
                    prepare_time: 0.1,
                    interval: 0.1,
                    ..sample_intercept
                },
                weapon_count: 2,
                preemptive: false,
            },
        )],
    );
    let sniper_skill = std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("sniper")
        .unwrap()
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap();
    sniper_skill.delivery = mechcore_modpack::skills::SkillDelivery::Projectile {
        release_interval: 0.2,
        speed: 80.0,
        count: 1,
        target_offset_radius: 0.0,
        evenly_allocate_targets: false,
        extra_search_range: 0.0,
        pre_flight_height: 0.0,
        simulated_motion: false,
        interceptible: true,
        max_life: 100_000,
        projectile_strength: 3,
    };
    insert_tech(
        &mut pack,
        "sniper",
        "heavy_shell",
        vec![pack_rules::Effect::StatModifiers(
            pack_rules::StatModifiersEffect {
                projectile_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(1.0)),
                ..pack_rules::StatModifiersEffect::default()
            },
        )],
    );
    (pack, sample_intercept)
}

#[test]
fn reference_contraption_interceptor_and_preemptive_unit_lock() {
    use mechcore_mcfr::{BuildingKind, EventPayload, Recording, SkillMachineState};

    let (pack, _) = reference_intercept_pack();
    let sim = SimulationCatalog::from_pack(&pack).expect("reference pack compiles");

    let building_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -30}}]
  contraptions: [{name: interceptor, index: 0, position: {x: 5, y: -75}}]
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
  contraptions: [{name: missile, index: 0, position: {x: 0, y: -20}}]
";
    let building_rec = crate::simulate(
        &sim,
        &sim.document.parse_layout_yaml(building_yaml).unwrap(),
        crate::Record::Memory,
        &crate::SimulationOptions::default(),
    )
    .unwrap()
    .recording
    .unwrap();
    assert!(
        building_rec
            .identities()
            .buildings
            .iter()
            .any(|b| matches!(b.kind, BuildingKind::Interceptor { .. }))
    );
    let intercepted = (1..=60.min(building_rec.terminal_tick())).any(|tick| {
        building_rec.events(tick).unwrap().events.iter().any(|ev| {
            matches!(
                ev.payload,
                EventPayload::ProjectileRemoved {
                    intercepted: true,
                    ..
                }
            )
        })
    });
    assert!(intercepted);
    assert_eq!(
        building_rec.settlement().teams[0].retained_contraptions,
        vec![0]
    );

    let preemptive_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [preemptive_am]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -80}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
  contraptions: [{name: missile, index: 0, position: {x: 0, y: -10}}]
";
    let preemptive_rec = crate::simulate(
        &sim,
        &sim.document.parse_layout_yaml(preemptive_yaml).unwrap(),
        crate::Record::Memory,
        &crate::SimulationOptions::default(),
    )
    .unwrap()
    .recording
    .unwrap();
    let mut saw_lock = false;
    let mut saw_unlock = false;
    let mut unit_intercepted = false;
    for tick in 1..=60.min(preemptive_rec.terminal_tick()) {
        for unit in &preemptive_rec.state(tick).unwrap().live_units {
            if unit.team_id == 0
                && let Some(enabled) = unit.skills.first().and_then(|s| s.enabled.as_ref())
            {
                if enabled.state == SkillMachineState::Lock {
                    saw_lock = true;
                } else if saw_lock && enabled.state == SkillMachineState::Idle {
                    saw_unlock = true;
                }
            }
        }
        unit_intercepted |= preemptive_rec
            .events(tick)
            .unwrap()
            .events
            .iter()
            .any(|ev| {
                matches!(
                    ev.payload,
                    EventPayload::ProjectileRemoved {
                        intercepted: true,
                        ..
                    }
                )
            });
    }
    assert!(saw_lock && saw_unlock && unit_intercepted);
}

#[test]
fn reference_multi_slot_interceptor_projectile_life_rate_and_specialist_refusal() {
    use mechcore_mcfr::{EventPayload, Recording};

    let (pack, sample_intercept) = reference_intercept_pack();
    let sim = SimulationCatalog::from_pack(&pack).expect("reference pack compiles");

    let first_intercept_tick = |red_tech_line: &str| {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n  techs: {{guardian: [multi_am]}}\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -60}}}}]\nred:\n{red_tech_line}  units: [{{name: sniper, index: 0, position: {{x: 0, y: -60}}}}]\n"
        );
        let rec = crate::simulate(
            &sim,
            &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap();
        (1..=100.min(rec.terminal_tick())).find(|&tick| {
            rec.events(tick).unwrap().events.iter().any(|ev| {
                matches!(
                    ev.payload,
                    EventPayload::ProjectileRemoved {
                        intercepted: true,
                        ..
                    }
                )
            })
        })
    };
    let light_tick = first_intercept_tick("").expect("light shell intercepted");
    let heavy_tick = first_intercept_tick("  techs: {sniper: [heavy_shell]}\n")
        .expect("heavy shell intercepted");
    assert!(heavy_tick > light_tick);

    let mut bad_pack = load_reference_pack();
    std::sync::Arc::make_mut(&mut bad_pack.rules)
        .specialists
        .insert(
            "bad_spec_am".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::InterceptMissile(
                    pack_rules::InterceptMissileEffect {
                        intercept: sample_intercept,
                        weapon_count: 1,
                        preemptive: false,
                    },
                )],
            },
        );
    let bad_sim = SimulationCatalog::from_pack(&bad_pack).expect("pack loads lazily");
    let bad_yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [bad_spec_am]
  units: [{name: sniper, index: 0, position: {x: 0, y: -60}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -60}}]
";
    assert!(
        crate::simulate(
            &bad_sim,
            &bad_sim.document.parse_layout_yaml(bad_yaml).unwrap(),
            crate::Record::Hash,
            &crate::SimulationOptions::default(),
        )
        .is_err()
    );
}
