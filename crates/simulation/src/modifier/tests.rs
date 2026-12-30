use std::collections::BTreeSet;

use mechcore_mcfr::{BuildingKind, Domain, EventPayload, Recording, SkillMachineState};
use mechcore_modpack::pack_rules::{
    self, AttackKind, DeploymentTraitKind, Effect, EffectCondition, EffectSkillScope,
    EquipmentSpec, FacilityActionSpec, InterceptMissileEffect, InterceptSpec, ModifierScope,
    ScalarOrByLevel, SpecialistSpec, StatModifiersEffect, SweepHitCap, SweepOverrideEffect,
    TargetPriority, TargetingRuleEffect, UnitFilter,
};

use crate::{
    Record, SimulationCatalog, SimulationOptions,
    data::{Channel, Entry, ExperienceRate, Stats},
    modifier::UnitLoadoutDraft,
    rules::{UnitConfig, UnitDomain},
    test_support::{LayoutDraft, PackDraft, sandbox_catalog},
};

fn apply_equips(
    sim: &SimulationCatalog,
    equips: &[i32],
    squad_count: usize,
    unit: &UnitConfig,
    entries: &mut Vec<(Channel, Entry)>,
) -> crate::Result<()> {
    let mut draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_equipments(equips, squad_count, unit, 1, &mut draft)?;
    entries.extend(draft.corrections);
    Ok(())
}

fn apply_techs(
    sim: &SimulationCatalog,
    techs: &[i32],
    unit_slug: &str,
    unit: &UnitConfig,
    entries: &mut Vec<(Channel, Entry)>,
) -> crate::Result<()> {
    let mut draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_technologies(techs, unit_slug, unit, 1, &mut draft)?;
    entries.extend(draft.corrections);
    Ok(())
}

fn try_simulate(sim: &SimulationCatalog, draft: &LayoutDraft) -> crate::Result<()> {
    let layout = sim
        .document
        .parse_layout_yaml(draft.to_yaml().as_bytes())
        .unwrap();
    crate::simulate(sim, &layout, Record::Hash, &SimulationOptions::default()).map(|_| ())
}

fn locked_unit_on_tick1(
    rec: &mechcore_mcfr::MemoryRecording,
    team_id: u32,
    unit_type_id: Option<u32>,
) -> mechcore_mcfr::LiveUnitState {
    let s1 = rec.state(1).unwrap();
    let unit = s1
        .live_units
        .iter()
        .find(|u| u.team_id == team_id && unit_type_id.is_none_or(|t| u.unit_type_id == t))
        .unwrap();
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
        .clone()
}

#[test]
fn reference_specialists_upgrades_and_free_redeploy_equipment_apply_cleanly() {
    let sim = sandbox_catalog();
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

    let mut draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_specialists(
            &[elite_sniper, tactical, supply, attack_boost, defense_boost],
            sniper,
            1,
            &mut draft,
        )
        .unwrap();
    sim.modifiers
        .apply_equipments(&[jump_thruster], 1, sniper, 1, &mut draft)
        .unwrap();
    let buffed = Stats::corrected(sniper, 1, &draft.corrections).unwrap();
    assert!(
        buffed.attack_damage_against(UnitDomain::Ground)
            > base_sniper.attack_damage_against(UnitDomain::Ground)
    );
    assert!(buffed.max_life() > base_sniper.max_life());
    assert_eq!(
        buffed.move_speed_q32(),
        base_sniper.move_speed_q32() + (4_i64 << 32)
    );

    let mut brawler_draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_specialists(&[elite_sniper], brawler, 1, &mut brawler_draft)
        .unwrap();
    assert_eq!(brawler_draft.corrections.len(), 0);
    assert_eq!(
        Stats::corrected(brawler, 1, &brawler_draft.corrections)
            .unwrap()
            .attack_damage_against(UnitDomain::Ground),
        base_brawler.attack_damage_against(UnitDomain::Ground)
    );
}

#[test]
fn conditional_and_other_allies_aura_equipments_gate_and_compound() {
    let mut draft = PackDraft::sandbox();
    draft
        .equipment(
            "solo_boost",
            vec![Effect::StatModifiers(StatModifiersEffect {
                condition: Some(EffectCondition::UnitSquadCountLe { max_squads: 1 }),
                max_life_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                ..StatModifiersEffect::default()
            })],
        )
        .equipment(
            "drain_aura",
            vec![
                Effect::StatModifiers(StatModifiersEffect {
                    max_life_rate: Some(ScalarOrByLevel::Scalar(1.0)),
                    ..StatModifiersEffect::default()
                }),
                Effect::StatModifiers(StatModifiersEffect {
                    scope: ModifierScope::OtherAllies,
                    exclude_equipment: Some("drain_aura".to_owned()),
                    max_life_rate: Some(ScalarOrByLevel::Scalar(-0.1)),
                    ..StatModifiersEffect::default()
                }),
            ],
        )
        .equipment(
            "allied_banner",
            vec![Effect::StatModifiers(StatModifiersEffect {
                scope: ModifierScope::OtherAllies,
                damage_rate: Some(ScalarOrByLevel::Scalar(0.2)),
                ..StatModifiersEffect::default()
            })],
        );
    let sim = draft.compile();
    let solo = sim.document.ids.equipments["solo_boost"];
    let drain = sim.document.ids.equipments["drain_aura"];
    let banner = sim.document.ids.equipments["allied_banner"];
    let sniper = sim.config.units.get("sniper").unwrap();
    let base_life = Stats::at_level(sniper, 1).unwrap().max_life();

    let (mut active, mut inactive) = (Vec::new(), Vec::new());
    apply_equips(&sim, &[solo], 1, sniper, &mut active).unwrap();
    apply_equips(&sim, &[solo], 2, sniper, &mut inactive).unwrap();
    assert!(Stats::corrected(sniper, 1, &active).unwrap().max_life() > base_life);
    assert_eq!(
        Stats::corrected(sniper, 1, &inactive).unwrap().max_life(),
        base_life
    );

    let mut exp = ExperienceRate::default();
    let side = [(1_usize, &[drain][..]), (1, &[][..]), (1, &[drain][..])];
    let (mut wearer, mut ally) = (Vec::new(), Vec::new());
    sim.modifiers
        .apply_related_equipments(0, &side, &[drain], 1, &mut wearer, &mut exp)
        .unwrap();
    sim.modifiers
        .apply_related_equipments(1, &side, &[], 1, &mut ally, &mut exp)
        .unwrap();
    assert!(wearer.is_empty() && ally.len() == 2);
    assert!(ally.iter().all(|(_, e)| e.source == super::RELATED_SOURCE));
    assert!(Stats::corrected(sniper, 1, &ally).unwrap().max_life() < base_life);

    // OtherAllies skips wearer even without explicit exclude_equipment.
    let banner_side = [(1_usize, &[banner][..]), (1, &[][..])];
    let (mut self_b, mut ally_b) = (Vec::new(), Vec::new());
    sim.modifiers
        .apply_related_equipments(0, &banner_side, &[banner], 1, &mut self_b, &mut exp)
        .unwrap();
    sim.modifiers
        .apply_related_equipments(1, &banner_side, &[], 1, &mut ally_b, &mut exp)
        .unwrap();
    assert!(self_b.is_empty() && ally_b.len() == 1 && ally_b[0].1.source == super::RELATED_SOURCE);
}

#[test]
fn facility_actions_filter_stats_noop_economy_and_fail_closed_on_deferred() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.facility_actions.insert(
            "deferred_action".to_owned(),
            FacilityActionSpec {
                supply: 100,
                fight_visible: true,
                mass_recruit: false,
                shop_unit_level: 0,
                granted: 0,
                owed: 0,
                filter: None,
                effects: vec![Effect::DeploymentTrait {
                    trait_kind: DeploymentTraitKind::FreeRedeploy,
                }],
            },
        );
    });
    let sim = draft.compile();
    let ids = &sim.document.ids.facility_actions;
    let (range_id, speed_id, econ_id, deferred_id) = (
        ids["enhanced_range"],
        ids["high_mobility"],
        ids["mass_recruit"],
        ids["deferred_action"],
    );

    for id in [range_id, speed_id, econ_id] {
        sim.modifiers.check_facility_action(id).unwrap();
    }
    assert!(sim.modifiers.check_facility_action(999_999).is_err());
    let err = sim
        .modifiers
        .check_facility_action(deferred_id)
        .unwrap_err()
        .to_string();
    assert!(err.contains("deferred_action") && err.contains("deployment_trait"));

    let (sniper, brawler) = (
        sim.config.units.get("sniper").unwrap(),
        sim.config.units.get("brawler").unwrap(),
    );
    let (base_sniper, base_brawler) = (
        Stats::at_level(sniper, 1).unwrap(),
        Stats::at_level(brawler, 1).unwrap(),
    );
    let mut exp = ExperienceRate::default();

    let mut econ_entries = Vec::new();
    sim.modifiers
        .apply_facility_actions(&[econ_id], sniper, 1, &mut econ_entries, &mut exp)
        .unwrap();
    assert_eq!(econ_entries.len(), 0);

    let (mut s_entries, mut b_entries) = (Vec::new(), Vec::new());
    sim.modifiers
        .apply_facility_actions(&[range_id, speed_id], sniper, 1, &mut s_entries, &mut exp)
        .unwrap();
    sim.modifiers
        .apply_facility_actions(&[range_id, speed_id], brawler, 1, &mut b_entries, &mut exp)
        .unwrap();
    let buffed_s = Stats::corrected(sniper, 1, &s_entries).unwrap();
    let buffed_b = Stats::corrected(brawler, 1, &b_entries).unwrap();
    assert_eq!(
        buffed_s.attack_range_against(UnitDomain::Ground),
        base_sniper.attack_range_against(UnitDomain::Ground) + 15_000
    );
    assert_eq!(
        buffed_s.move_speed_q32(),
        base_sniper.move_speed_q32() + (3_i64 << 32)
    );
    assert_eq!(
        buffed_b.attack_range_against(UnitDomain::Ground),
        base_brawler.attack_range_against(UnitDomain::Ground)
    );
    assert_eq!(
        buffed_b.move_speed_q32(),
        base_brawler.move_speed_q32() + (3_i64 << 32)
    );
}

#[test]
fn deferred_flag_fails_closed_for_technologies_equipments_and_specialists() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.units.get_mut("sniper").unwrap().technologies.insert(
            "future_tech".to_owned(),
            pack_rules::TechSpec {
                deferred: true,
                ..crate::test_support::tech_spec(vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                })])
            },
        );
        rules.equipments.insert(
            "future_equip".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: true,
                effects: Vec::new(),
            },
        );
        rules.specialists.insert(
            "future_spec".to_owned(),
            SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: true,
                effects: Vec::new(),
            },
        );
    });
    let sim = draft.compile();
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
    assert!(
        apply_equips(&sim, &[equip_id], 1, sniper, &mut Vec::new())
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

#[test]
fn targeting_rule_air_toggle_keep_and_domain_bias_work() {
    let mut draft = PackDraft::sandbox();
    let toggle = vec![Effect::TargetingRule(TargetingRuleEffect {
        toggle_air_attack: true,
        ..TargetingRuleEffect::default()
    })];
    draft
        .tech("guardian", "aa_toggle", toggle.clone())
        .tech("sniper", "ground_only_toggle", toggle)
        .tech(
            "sniper",
            "air_focus",
            vec![Effect::TargetingRule(TargetingRuleEffect {
                air_range_add: Some(30.0),
                air_score_offset: Some(-30.0),
                air_damage_rate: Some(0.9),
                ..TargetingRuleEffect::default()
            })],
        )
        .rules_mut(|rules| {
            rules.equipments.insert(
                "ranged_aa_keep".to_owned(),
                EquipmentSpec {
                    card: None,
                    filter: Some(UnitFilter {
                        attack_kind: Some(AttackKind::Ranged),
                        ..UnitFilter::default()
                    }),
                    deferred: false,
                    effects: vec![Effect::TargetingRule(TargetingRuleEffect {
                        skill_scope: Some(EffectSkillScope::Main),
                        toggle_air_attack: true,
                        keep_air_attack: true,
                        ..TargetingRuleEffect::default()
                    })],
                },
            );
        });
    let sim = draft.compile();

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
    let air_focus = sim
        .document
        .ids
        .technology_id("sniper", "air_focus")
        .unwrap();
    let aa_equip = sim.document.ids.equipments["ranged_aa_keep"];

    let hits_air = |slug: &str, techs: &[i32], equips: &[i32]| {
        let unit = sim.config.units.get(slug).unwrap();
        let mut entries = Vec::new();
        apply_techs(&sim, techs, slug, unit, &mut entries).unwrap();
        apply_equips(&sim, equips, 1, unit, &mut entries).unwrap();
        Stats::corrected(unit, 1, &entries)
            .unwrap()
            .targets(unit.attack.targets)
            .air
    };
    assert!(hits_air("guardian", &[aa_tech], &[]));
    assert!(!hits_air("sniper", &[no_air_tech], &[]));
    assert!(hits_air("sniper", &[no_air_tech], &[aa_equip]));
    assert!(!hits_air("brawler", &[], &[aa_equip]));

    let sniper = sim.config.units.get("sniper").unwrap();
    let mut entries = Vec::new();
    apply_techs(&sim, &[air_focus], "sniper", sniper, &mut entries).unwrap();
    let focused = Stats::corrected(sniper, 1, &entries).unwrap();
    let base = Stats::at_level(sniper, 1).unwrap();
    assert_eq!(
        focused.attack_range_against(UnitDomain::Air),
        base.attack_range_against(UnitDomain::Air) + 30_000
    );
    assert_eq!(
        (
            focused.score_offset_for(UnitDomain::Air),
            focused.score_offset_for(UnitDomain::Ground)
        ),
        (30_000, 0)
    );
    let expected_dmg = super::effects::fixed_to(
        (1_i64 << 32) + pack_rules::decimal_to_q32_trunc(0.9).unwrap(),
        base.attack_damage_against(UnitDomain::Air),
    );
    assert_eq!(focused.attack_damage_against(UnitDomain::Air), expected_dmg);

    let locked = |with_tech: bool| {
        let mut layout = LayoutDraft::new()
            .blue("sniper", 0, -70)
            .red("brawler", 35, -45)
            .red("gunship", -30, -65);
        if with_tech {
            layout = layout.blue_tech("sniper", &["air_focus"]);
        }
        locked_unit_on_tick1(&layout.record(&sim), 0, None).domain
    };
    assert_eq!((locked(false), locked(true)), (Domain::Ground, Domain::Air));
}

#[test]
fn highest_life_priority_selects_highest_hp_and_matches_parallel_search() {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "sniper",
        "heavy_lock",
        vec![Effect::TargetingRule(TargetingRuleEffect {
            priority: Some(TargetPriority::HighestLife),
            ..TargetingRuleEffect::default()
        })],
    );
    let sim = draft.compile();

    let base_rec = LayoutDraft::new()
        .blue("sniper", 0, -50)
        .red("trooper", 5, -20)
        .red("guardian", 0, -60)
        .record(&sim);
    let prio_rec = LayoutDraft::new()
        .blue_tech("sniper", &["heavy_lock"])
        .blue("sniper", 0, -50)
        .red("trooper", 5, -20)
        .red("guardian", 0, -60)
        .record(&sim);
    assert_eq!(locked_unit_on_tick1(&base_rec, 0, None).life.maximum, 200);
    assert_eq!(
        locked_unit_on_tick1(&prio_rec, 0, None).life.maximum,
        25_000
    );

    #[cfg(feature = "parallel")]
    {
        let mut big = LayoutDraft::new()
            .blue_tech("sniper", &["heavy_lock"])
            .blue("sniper", 0, -60)
            .red("guardian", 0, -60);
        for x in [-105, -55, -5, 45, 95] {
            big = big.blue("trooper", x, -20).red("trooper", x, -20);
        }
        let layout = sim
            .document
            .parse_layout_yaml(big.to_yaml().as_bytes())
            .unwrap();
        let serial = crate::simulate(
            &sim,
            &layout,
            Record::Memory,
            &SimulationOptions {
                parallelism: crate::Parallelism::Serial,
                ..SimulationOptions::default()
            },
        )
        .unwrap();
        let parallel = crate::simulate(
            &sim,
            &layout,
            Record::Hash,
            &SimulationOptions {
                parallelism: crate::Parallelism::Adaptive {
                    active_jobs: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    max_threads: 4,
                },
                ..SimulationOptions::default()
            },
        )
        .unwrap();
        assert_eq!(serial.hashes, parallel.hashes);
        let sniper_type = sim.document.ids.units["sniper"];
        assert_eq!(
            locked_unit_on_tick1(serial.recording.as_ref().unwrap(), 0, Some(sniper_type))
                .life
                .maximum,
            25_000
        );
    }
}

#[test]
fn burst_siege_overrides_and_afterburner_work() {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "sniper",
        "volley_siege",
        vec![
            Effect::StatModifiers(StatModifiersEffect {
                min_attack_range_add: Some(ScalarOrByLevel::Scalar(40.0)),
                projectile_count_add: Some(ScalarOrByLevel::Scalar(2)),
                projectile_release_interval_add: Some(ScalarOrByLevel::Scalar(-0.1)),
                projectile_scatter_radius_add: Some(ScalarOrByLevel::Scalar(4.0)),
                projectile_speed_add: Some(ScalarOrByLevel::Scalar(-100.0)),
                ..StatModifiersEffect::default()
            }),
            Effect::TargetingRule(TargetingRuleEffect {
                inverse_lock_target: true,
                ..TargetingRuleEffect::default()
            }),
        ],
    );
    let sim = draft.compile();

    let rec = LayoutDraft::new()
        .blue_tech("sniper", &["volley_siege"])
        .blue("sniper", 0, -60)
        .red("guardian", 0, -60)
        .record(&sim);
    let mut ticks = Vec::new();
    for t in 1..=rec.terminal_tick() {
        for ev in &rec.events(t).unwrap().events {
            if matches!(ev.payload, EventPayload::ProjectileReleased { .. })
                && ev.source_team_id == Some(0)
            {
                ticks.push(t);
            }
        }
    }
    assert!(ticks.len() >= 3 && ticks[1] - ticks[0] == 2 && ticks[2] - ticks[1] == 2);

    let gunship = sim.config.units.get("gunship").unwrap();
    let afterburner = sim
        .document
        .ids
        .technology_id("gunship", "afterburner")
        .unwrap();
    let mut entries = Vec::new();
    apply_techs(&sim, &[afterburner], "gunship", gunship, &mut entries).unwrap();
    assert_eq!(
        Stats::corrected(gunship, 1, &entries)
            .unwrap()
            .move_speed_q32(),
        Stats::at_level(gunship, 1).unwrap().move_speed_q32() + (5_i64 << 32)
    );
}

#[test]
fn weapon_override_bounds_fail_closed() {
    let mut draft = PackDraft::sandbox();
    for (slug, effect) in [
        (
            "bad_speed",
            StatModifiersEffect {
                projectile_speed_add: Some(ScalarOrByLevel::Scalar(-500.0)),
                ..StatModifiersEffect::default()
            },
        ),
        (
            "bad_count",
            StatModifiersEffect {
                projectile_count_add: Some(ScalarOrByLevel::Scalar(-1)),
                ..StatModifiersEffect::default()
            },
        ),
        (
            "bad_sub_cm_scatter",
            StatModifiersEffect {
                projectile_scatter_radius_add: Some(ScalarOrByLevel::Scalar(0.005)),
                ..StatModifiersEffect::default()
            },
        ),
        (
            "bad_min_range",
            StatModifiersEffect {
                min_attack_range_add: Some(ScalarOrByLevel::Scalar(-1.0)),
                ..StatModifiersEffect::default()
            },
        ),
        (
            "bad_huge_count",
            StatModifiersEffect {
                projectile_count_add: Some(ScalarOrByLevel::Scalar(i32::MAX)),
                ..StatModifiersEffect::default()
            },
        ),
    ] {
        draft.tech("sniper", slug, vec![Effect::StatModifiers(effect)]);
    }
    let sim = draft.compile();

    for bad in [
        "bad_speed",
        "bad_count",
        "bad_huge_count",
        "bad_sub_cm_scatter",
        "bad_min_range",
    ] {
        assert!(
            try_simulate(
                &sim,
                &LayoutDraft::new()
                    .blue_tech("sniper", &[bad])
                    .blue("sniper", 0, -60)
                    .red("guardian", 0, -60)
            )
            .is_err(),
            "{bad} must fail closed"
        );
    }
}

#[test]
fn sweep_override_switches_corridor_and_fails_closed() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            rules
                .units
                .get_mut("guardian")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap()
                .delivery = mechcore_modpack::skills::SkillDelivery::Sweep {
                perpendicular: true,
                length: 120,
                width: 10,
                sweeps: 1,
                damage_times: 12,
                damage_interval: 0.1,
                damage_delay: 0.0,
                hit_caps: vec![SweepHitCap {
                    radius: 4.0,
                    hits: 1,
                }],
            };
        })
        .tech(
            "guardian",
            "line_sweep",
            vec![Effect::SweepOverride(SweepOverrideEffect {
                perpendicular: Some(false),
                disable_direction_change: true,
                ..SweepOverrideEffect::default()
            })],
        )
        .tech(
            "sniper",
            "invalid_sweep",
            vec![Effect::SweepOverride(SweepOverrideEffect {
                perpendicular: Some(false),
                ..SweepOverrideEffect::default()
            })],
        );
    let sim = draft.compile();

    assert!(
        try_simulate(
            &sim,
            &LayoutDraft::new()
                .blue_tech("sniper", &["invalid_sweep"])
                .blue("sniper", 0, -50)
                .red("brawler", 5, -55)
        )
        .is_err()
    );

    let hits = |with_tech: bool| {
        let mut layout = LayoutDraft::new()
            .blue("guardian", 0, -50)
            .red("sniper", 0, -20)
            .red("sniper", 0, -60);
        if with_tech {
            layout = layout.blue_tech("guardian", &["line_sweep"]);
        }
        let rec = layout.record(&sim);
        let mut targets = BTreeSet::new();
        for t in 1..=50.min(rec.terminal_tick()) {
            for ev in &rec.events(t).unwrap().events {
                if matches!(ev.payload, EventPayload::Damage { .. })
                    && ev.source_team_id == Some(0)
                    && let Some(target) = ev.target
                {
                    targets.insert(target.id);
                }
            }
        }
        targets.len()
    };
    assert_eq!((hits(false), hits(true)), (1, 2));
}

#[test]
fn contraption_missile_scaling_and_retention_work() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.specialists.insert(
            "boosted_mines".to_owned(),
            SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    mine_damage_rate: Some(ScalarOrByLevel::Scalar(2.0)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
    });
    let sim = draft.compile();

    let run = |boosted: bool| {
        let mut layout = LayoutDraft::new()
            .blue("sniper", 0, -150)
            .blue_contraption("{name: missile, index: 0, position: {x: -5, y: -10}}")
            .blue_contraption("{name: missile, index: 1, position: {x: 5, y: -10}}")
            .blue_contraption("{name: missile, index: 2, position: {x: -150, y: -180}}")
            .red("guardian", 0, -30);
        if boosted {
            layout = layout.blue_raw("officers: [boosted_mines]");
        }
        layout.record(&sim)
    };
    let missile_damages = |rec: &mechcore_mcfr::MemoryRecording| {
        let ids: BTreeSet<u64> = rec
            .identities()
            .missiles
            .iter()
            .map(|m| m.projectile_id)
            .collect();
        let (mut dmgs, mut slowed) = (Vec::new(), false);
        for t in 1..=40.min(rec.terminal_tick()) {
            for ev in &rec.events(t).unwrap().events {
                if ev.subject.is_some_and(|s| ids.contains(&s.id))
                    && ev.source_team_id == Some(0)
                    && let EventPayload::Damage { amount, .. } = ev.payload
                {
                    dmgs.push(amount);
                }
                slowed |= matches!(ev.payload, EventPayload::BuffApplied { .. });
            }
        }
        (dmgs, slowed)
    };

    let base_rec = run(false);
    assert_eq!(
        base_rec
            .identities()
            .missiles
            .iter()
            .map(|m| m.contraption_index)
            .collect::<Vec<_>>(),
        vec![1, 0]
    );
    assert_eq!(missile_damages(&base_rec), (vec![5000, 5000], true));
    assert_eq!(
        base_rec.settlement().teams[0].retained_contraptions,
        vec![2]
    );
    assert_eq!(missile_damages(&run(true)).0, vec![15_000, 10_000]);
}

#[test]
fn unit_tactical_contraption_rates_fail_closed() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "sniper",
            "bad_mine_rate",
            vec![Effect::StatModifiers(StatModifiersEffect {
                mine_damage_rate: Some(ScalarOrByLevel::Scalar(1.0)),
                ..StatModifiersEffect::default()
            })],
        )
        .tech(
            "sniper",
            "bad_shield_rate",
            vec![Effect::StatModifiers(StatModifiersEffect {
                shield_energy_rate: Some(ScalarOrByLevel::Scalar(0.4)),
                ..StatModifiersEffect::default()
            })],
        );
    let sim = draft.compile();

    assert!(
        try_simulate(
            &sim,
            &LayoutDraft::new()
                .blue("sniper", 0, -150)
                .blue_contraption("{name: shield, index: 0, position: {x: 0, y: -100}}")
                .red("guardian", 0, -50)
        )
        .is_ok()
    );
    for bad in ["bad_mine_rate", "bad_shield_rate"] {
        assert!(
            try_simulate(
                &sim,
                &LayoutDraft::new()
                    .blue_tech("sniper", &[bad])
                    .blue("sniper", 0, -60)
                    .red("guardian", 0, -60)
            )
            .is_err()
        );
    }
}

fn intercept_catalog() -> SimulationCatalog {
    let sample = InterceptSpec {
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
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "sniper",
            "preemptive_am",
            vec![Effect::InterceptMissile(InterceptMissileEffect {
                intercept: sample,
                weapon_count: 1,
                preemptive: true,
            })],
        )
        .tech(
            "guardian",
            "multi_am",
            vec![Effect::InterceptMissile(InterceptMissileEffect {
                intercept: InterceptSpec {
                    attack: 60_000,
                    prepare_time: 0.1,
                    interval: 0.1,
                    ..sample
                },
                weapon_count: 2,
                preemptive: false,
            })],
        )
        .tech(
            "sniper",
            "heavy_shell",
            vec![Effect::StatModifiers(StatModifiersEffect {
                projectile_life_rate: Some(ScalarOrByLevel::Scalar(1.0)),
                ..StatModifiersEffect::default()
            })],
        )
        .rules_mut(|rules| {
            rules
                .units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap()
                .delivery = mechcore_modpack::skills::SkillDelivery::Projectile {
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
            rules.specialists.insert(
                "bad_spec_am".to_owned(),
                SpecialistSpec {
                    opening_core_hp: None,
                    card: None,
                    economy: None,
                    filter: None,
                    deferred: false,
                    effects: vec![Effect::InterceptMissile(InterceptMissileEffect {
                        intercept: sample,
                        weapon_count: 1,
                        preemptive: false,
                    })],
                },
            );
        });
    draft.compile()
}

#[test]
fn interceptor_contraption_preemptive_lock_multi_slot_and_specialist_refusal() {
    let sim = intercept_catalog();
    let intercepted_tick = |rec: &mechcore_mcfr::MemoryRecording, max_t: u32| {
        (1..=max_t.min(rec.terminal_tick())).find(|&t| {
            rec.events(t).unwrap().events.iter().any(|ev| {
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

    let building_rec = LayoutDraft::new()
        .blue("guardian", 0, -30)
        .blue_contraption("{name: interceptor, index: 0, position: {x: 5, y: -75}}")
        .red("sniper", 0, -150)
        .red_contraption("{name: missile, index: 0, position: {x: 0, y: -20}}")
        .record(&sim);
    assert!(
        building_rec
            .identities()
            .buildings
            .iter()
            .any(|b| matches!(b.kind, BuildingKind::Interceptor { .. }))
    );
    assert!(intercepted_tick(&building_rec, 60).is_some());
    assert_eq!(
        building_rec.settlement().teams[0].retained_contraptions,
        vec![0]
    );

    let pre_rec = LayoutDraft::new()
        .blue_tech("sniper", &["preemptive_am"])
        .blue("sniper", 0, -80)
        .red("guardian", 0, -150)
        .red_contraption("{name: missile, index: 0, position: {x: 0, y: -10}}")
        .record(&sim);
    let (mut saw_lock, mut saw_unlock) = (false, false);
    for t in 1..=60.min(pre_rec.terminal_tick()) {
        for u in &pre_rec.state(t).unwrap().live_units {
            if u.team_id == 0
                && let Some(en) = u.skills.first().and_then(|s| s.enabled.as_ref())
            {
                saw_lock |= en.state == SkillMachineState::Lock;
                saw_unlock |= saw_lock && en.state == SkillMachineState::Idle;
            }
        }
    }
    assert!(saw_lock && saw_unlock && intercepted_tick(&pre_rec, 60).is_some());

    let light_t = intercepted_tick(
        &LayoutDraft::new()
            .blue_tech("guardian", &["multi_am"])
            .blue("guardian", 0, -60)
            .red("sniper", 0, -60)
            .record(&sim),
        100,
    )
    .expect("light shell intercepted");
    let heavy_t = intercepted_tick(
        &LayoutDraft::new()
            .blue_tech("guardian", &["multi_am"])
            .blue("guardian", 0, -60)
            .red_tech("sniper", &["heavy_shell"])
            .red("sniper", 0, -60)
            .record(&sim),
        100,
    )
    .expect("heavy shell intercepted");
    assert!(heavy_t > light_t);

    assert!(
        try_simulate(
            &sim,
            &LayoutDraft::new()
                .blue_raw("officers: [bad_spec_am]")
                .blue("sniper", 0, -60)
                .red("guardian", 0, -60)
        )
        .is_err()
    );
}

fn build_modifier_group_pack() -> SimulationCatalog {
    use mechcore_modpack::skills::SkillSlotSpec;
    let mut draft = PackDraft::sandbox();
    let slot_json = |order: u32, group: &str, dmg_json: &str| {
        serde_json::from_str::<SkillSlotSpec>(&format!(
            r#"{{
                "order": {order},
                "unlock": {{"tech": "slots_bundle"}},
                "modifier_group": "{group}",
                "scheduling": {{"kind": "independent"}},
                "topology": {{"layout": "single", "indices": [0]}},
                "skill": {{
                    "targeting": {{"targets": {{"ground": true, "air": false}}, "range": 100, "attack_half_angle": 360, "lock_target": true, "quick_switch_target": true}},
                    "cadence": {{"timing": {{"interval": 2.0}}}},
                    "delivery": {{"type": "instant"}},
                    "effects": {{"on_hit": [{{"type": "damage", "amount": {dmg_json}}}]}}
                }}
            }}"#
        ))
        .unwrap()
    };
    draft
        .tech("guardian", "slots_bundle", Vec::new())
        .rules_mut(|rules| {
            let g = rules.units.get_mut("guardian").unwrap();
            g.skill_slots.insert(
                "main_grp".into(),
                slot_json(10, "main", r#"{"kind": "rate_of_main", "rate": 0.5}"#),
            );
            g.skill_slots.insert(
                "extra_grp".into(),
                slot_json(20, "extra", r#"{"kind": "flat", "value": 1000}"#),
            );
            g.skill_slots.insert(
                "iso_grp".into(),
                slot_json(30, "isolated", r#"{"kind": "flat", "value": 1000}"#),
            );
            rules.specialists.insert(
                "spec_default".into(),
                SpecialistSpec {
                    opening_core_hp: None,
                    card: None,
                    economy: None,
                    filter: None,
                    deferred: false,
                    effects: vec![Effect::StatModifiers(StatModifiersEffect {
                        damage_rate: Some(ScalarOrByLevel::Scalar(0.25)),
                        ..StatModifiersEffect::default()
                    })],
                },
            );
            rules.facility_actions.insert(
                "fac_range_all".into(),
                FacilityActionSpec {
                    supply: 0,
                    fight_visible: true,
                    mass_recruit: false,
                    shop_unit_level: 0,
                    granted: 0,
                    owed: 0,
                    filter: None,
                    effects: vec![Effect::StatModifiers(StatModifiersEffect {
                        attack_range_add: Some(ScalarOrByLevel::Scalar(15.0)),
                        ..StatModifiersEffect::default()
                    })],
                },
            );
        })
        .tech(
            "guardian",
            "tech_default_main",
            vec![Effect::StatModifiers(StatModifiersEffect {
                damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                ..StatModifiersEffect::default()
            })],
        )
        .tech(
            "guardian",
            "tech_extra_only",
            vec![Effect::StatModifiers(StatModifiersEffect {
                skill_scope: Some(EffectSkillScope::Extra),
                damage_rate: Some(ScalarOrByLevel::Scalar(0.25)),
                ..StatModifiersEffect::default()
            })],
        )
        .equipment(
            "equip_split_aura",
            vec![
                Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                }),
                Effect::StatModifiers(StatModifiersEffect {
                    scope: ModifierScope::OtherAllies,
                    skill_scope: Some(EffectSkillScope::AllSkills),
                    damage_rate: Some(ScalarOrByLevel::Scalar(-0.25)),
                    ..StatModifiersEffect::default()
                }),
            ],
        );
    draft.compile()
}

fn eval_extra_dmg_range(
    base_main: i64,
    main_stats: &Stats,
    extra: &crate::rules::ExtraSkillConfig,
) -> (i64, i64) {
    let crate::rules::CompiledSlotKind::Extra(slot) = &extra.kind else {
        panic!("expected extra slot");
    };
    let is_main = slot.policy.modifiers.group == mechcore_modpack::skills::ModifierGroup::Main;
    let base_dmg = match slot.attack.base_damage {
        0 => base_main / 2,
        v => v,
    };
    let dmg = if is_main {
        main_stats
            .damage_from(base_dmg, UnitDomain::Ground)
            .unwrap()
    } else {
        main_stats
            .damage_with(base_dmg, &slot.skill_corrections, UnitDomain::Ground)
            .unwrap()
    };
    #[allow(clippy::cast_possible_truncation)]
    let range_space = (slot.attack.range * 1000.0) as i64;
    let skill_entries = (!is_main).then_some(slot.skill_corrections.as_slice());
    let range = main_stats
        .extra_attack_range_q32(range_space, skill_entries)
        .unwrap()
        >> 32;
    (dmg, range)
}

#[test]
fn modifier_group_tech_scope_and_rate_of_main_apply_once() {
    let sim = build_modifier_group_pack();
    let unit = sim.config.units.get("guardian").unwrap();
    let base_main = unit.attack.base_damage;
    let (slots_bundle, tech_main, tech_extra) = (
        sim.document
            .ids
            .technology_id("guardian", "slots_bundle")
            .unwrap(),
        sim.document
            .ids
            .technology_id("guardian", "tech_default_main")
            .unwrap(),
        sim.document
            .ids
            .technology_id("guardian", "tech_extra_only")
            .unwrap(),
    );
    let techs = [slots_bundle, tech_main, tech_extra];
    let mut draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_technologies(&techs, "guardian", unit, 1, &mut draft)
        .unwrap();
    let mut extras = draft.extra_skills;
    assert_eq!(extras.len(), 3);
    sim.modifiers
        .apply_extra_skill_modifiers(
            "guardian",
            unit,
            1,
            1,
            &[],
            None,
            &[],
            &[],
            &techs,
            &mut extras,
        )
        .unwrap();
    let stats = Stats::corrected(unit, 1, &draft.corrections).unwrap();
    assert_eq!(
        eval_extra_dmg_range(base_main, &stats, &extras[0]).0,
        (base_main / 2) * 3 / 2
    );
    assert_eq!(eval_extra_dmg_range(base_main, &stats, &extras[1]).0, 1250);
    assert_eq!(eval_extra_dmg_range(base_main, &stats, &extras[2]).0, 1000);
}

#[test]
fn modifier_group_routes_equipment_allied_aura_specialist_and_facility_uniformly() {
    let sim = build_modifier_group_pack();
    let unit = sim.config.units.get("guardian").unwrap();
    let base_main = unit.attack.base_damage;
    let slots_bundle = sim
        .document
        .ids
        .technology_id("guardian", "slots_bundle")
        .unwrap();
    let (equip_id, spec_id, fac_id) = (
        sim.document.ids.equipments["equip_split_aura"],
        sim.document.ids.specialists["spec_default"],
        sim.document.ids.facility_actions["fac_range_all"],
    );
    let side = [(1_usize, &[equip_id][..]), (1, &[equip_id][..])];
    let mut draft = UnitLoadoutDraft::default();
    sim.modifiers
        .apply_technologies(&[slots_bundle], "guardian", unit, 1, &mut draft)
        .unwrap();
    sim.modifiers
        .apply_equipments(&[equip_id], 1, unit, 1, &mut draft)
        .unwrap();
    sim.modifiers
        .apply_related_equipments(
            0,
            &side,
            &[equip_id],
            1,
            &mut draft.corrections,
            &mut draft.experience_rate,
        )
        .unwrap();
    sim.modifiers
        .apply_specialists(&[spec_id], unit, 1, &mut draft)
        .unwrap();
    sim.modifiers
        .apply_facility_actions(
            &[fac_id],
            unit,
            1,
            &mut draft.corrections,
            &mut draft.experience_rate,
        )
        .unwrap();
    let mut extras = draft.extra_skills;
    sim.modifiers
        .apply_extra_skill_modifiers(
            "guardian",
            unit,
            1,
            1,
            &[equip_id],
            Some((0, &side)),
            &[fac_id],
            &[spec_id],
            &[],
            &mut extras,
        )
        .unwrap();
    let stats = Stats::corrected(unit, 1, &draft.corrections).unwrap();
    // main_grp: (1 + 0.5 equip + 0.25 spec) * (1 - 0.25 allied aura) = 1.75 * 0.75 on base_main / 2 = 1640.
    assert_eq!(
        eval_extra_dmg_range(base_main, &stats, &extras[0]),
        ((base_main / 2) * 7 / 4 * 3 / 4, 115)
    );
    // extra_grp: (1 + 0.5 equip) * (1 - 0.25 allied aura) = 1.5 * 0.75 on 1000 = 1125 (no spec).
    assert_eq!(
        eval_extra_dmg_range(base_main, &stats, &extras[1]),
        (1125, 115)
    );
    // iso_grp: (1 - 0.25 allied aura) only on 1000 = 750; facility range +15m reaches isolated.
    assert_eq!(
        eval_extra_dmg_range(base_main, &stats, &extras[2]),
        (750, 115)
    );
}
