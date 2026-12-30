use mechcore_document::random::GrRandom;
use mechcore_frame::{EventPayload, QVec3};
use mechcore_modpack::pack_rules::{
    DamageRuleAction, DamageRuleEffect, DamageRuleGuard, DamageRuleTrigger, DamageTargetFilter,
    Effect, EffectSkillScope, ScalarOrByLevel, StatModifiersEffect,
};

use crate::{
    SimulationCatalog,
    data::{Channel, Correction, Entry, Index},
    fight::{DamageHit, EffectTarget, FightActorRef, HitKind, Provider, Reach, Simulation},
    rules::UnitDomain,
    test_support::{LayoutDraft, PackDraft, sandbox_catalog, unit_by_index, unit_on},
};

fn build_sim(catalog: &SimulationCatalog, draft: &LayoutDraft) -> Simulation {
    let mut sim = draft.sim(catalog);
    sim.team_random.insert(0, GrRandom::team_stream(1, 0));
    sim.team_random.insert(1, GrRandom::team_stream(1, 1));
    sim
}

fn direct_hit(sim: &Simulation, attacker: u64, target: FightActorRef, amount: i64) -> DamageHit {
    let source = &sim.actors[&attacker];
    let center_q32 = match target {
        FightActorRef::Unit(id) => (sim.actors[&id].x_q32, sim.actors[&id].z_q32),
        FightActorRef::Building(id) => {
            let b = sim.buildings.iter().find(|b| b.building_id == id).unwrap();
            (b.position.x, b.position.z)
        }
    };
    DamageHit {
        cause: None,
        source: Some(source.object_ref()),
        source_team: source.placement.team,
        team: source.placement.team,
        effect: EffectTarget::Opponent,
        amount,
        provider: Provider::Skill { melee: false },
        crosses_shields: false,
        shield_damage: None,
        projectile: None,
        skill_slot: Some(0),
        aimed: Some(target),
        center_q32,
        center_y_q32: None,
        strikes_buildings: true,
        splash_radius: 0,
        reach: Reach::Domain(UnitDomain::Ground),
        skill_damage: None,
        kind: HitKind::Primary,
        shield: None,
    }
}

fn rule_effect(
    trigger: DamageRuleTrigger,
    skill_scope: EffectSkillScope,
    guard: DamageRuleGuard,
    action: DamageRuleAction,
) -> Effect {
    Effect::DamageRule(DamageRuleEffect {
        trigger,
        skill_scope,
        guard,
        action,
    })
}

#[test]
fn flat_armor_scales_by_level_floors_at_one_withholds_on_flank_and_disables_on_emp() {
    let mut sim = build_sim(
        sandbox_catalog(),
        &LayoutDraft::new()
            .round(2)
            .blue_tech("brawler", &["armor_plates"])
            .blue_opts("brawler", 5, -105, "level: 3")
            .blue_opts("brawler", -325, 255, "level: 1, travelling: true")
            .red("sniper", 0, -100),
    );
    let (lv3, travelling, sniper) = (
        unit_by_index(&sim, 0, 0),
        unit_by_index(&sim, 0, 1),
        unit_on(&sim, 1),
    );

    let actor = sim.actors.get_mut(&lv3).unwrap();
    actor.stats.overlays.channel(Channel::Buff).write(Entry {
        index: Index::AmplifyDamage,
        source: "TestAmp".into(),
        correction: Correction::Rate {
            add: 1_i64 << 31,
            reduce: 0,
        },
    });
    actor.stats.refresh(&actor.rules).unwrap();

    let deal = |sim: &mut Simulation, victim: u64, dmg: i64| {
        let before = sim.actors[&victim].life;
        sim.perform_damage(
            direct_hit(sim, sniper, FightActorRef::Unit(victim), dmg),
            &mut Vec::new(),
        )
        .unwrap();
        before - sim.actors[&victim].life
    };
    assert_eq!(deal(&mut sim, lv3, 200), 150);
    assert_eq!(deal(&mut sim, lv3, 10), 1);
    assert_eq!(deal(&mut sim, travelling, 100), 100);

    sim.end_super_deployment();
    assert_eq!(deal(&mut sim, travelling, 100), 50);

    sim.damage_rules.set_tech_disabled(travelling, true);
    assert_eq!(deal(&mut sim, travelling, 100), 100);
}

#[test]
fn lifesteal_truncates_q32_enforces_exclusivity_priority_emp_and_recover_disable() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "brawler",
            "tech_leech",
            vec![rule_effect(
                DamageRuleTrigger::OnDamageDealt,
                EffectSkillScope::Main,
                DamageRuleGuard {
                    exclusivity_group: Some("lifesteal".to_owned()),
                    priority: 0,
                    ..DamageRuleGuard::default()
                },
                DamageRuleAction::HealAttacker { ratio: 0.8 },
            )],
        )
        .equipment(
            "equip_leech",
            vec![rule_effect(
                DamageRuleTrigger::OnDamageDealt,
                EffectSkillScope::AllSkills,
                DamageRuleGuard {
                    exclusivity_group: Some("lifesteal".to_owned()),
                    priority: 100,
                    ..DamageRuleGuard::default()
                },
                DamageRuleAction::HealAttacker { ratio: 0.9 },
            )],
        );
    let catalog = draft.compile();
    let mut sim = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("brawler", &["tech_leech"])
            .blue_opts("brawler", 5, -105, "equipments: [equip_leech]")
            .blue("brawler", 45, -105)
            .red("brawler", 5, -105),
    );
    let (both, tech_only, enemy) = (
        unit_by_index(&sim, 0, 0),
        unit_by_index(&sim, 0, 1),
        unit_on(&sim, 1),
    );

    // Equipment (0.9) overrides tech (0.8); Q32 trunc of 0.9*100 == 89, 0.8*20 == 15.
    sim.actors.get_mut(&both).unwrap().life = 1000;
    let mut events = Vec::new();
    sim.perform_damage(
        direct_hit(&sim, both, FightActorRef::Unit(enemy), 100),
        &mut events,
    )
    .unwrap();
    assert_eq!(sim.actors[&both].life, 1089);
    assert!(
        events
            .iter()
            .any(|e| e.payload == EventPayload::Healing { amount: 89 })
    );

    sim.actors.get_mut(&tech_only).unwrap().life = 1000;
    sim.perform_damage(
        direct_hit(&sim, tech_only, FightActorRef::Unit(enemy), 20),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(sim.actors[&tech_only].life, 1015);

    let max_life = sim.actors[&tech_only].stats.max_life();
    sim.actors.get_mut(&tech_only).unwrap().life = max_life - 5;
    sim.perform_damage(
        direct_hit(&sim, tech_only, FightActorRef::Unit(enemy), 100),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(sim.actors[&tech_only].life, max_life);

    // EMP disables tech lifesteal only; recovery disable suppresses equipment too.
    sim.damage_rules.set_tech_disabled(tech_only, true);
    sim.damage_rules.set_tech_disabled(both, true);
    for id in [tech_only, both] {
        sim.actors.get_mut(&id).unwrap().life = 1000;
        sim.perform_damage(
            direct_hit(&sim, id, FightActorRef::Unit(enemy), 100),
            &mut Vec::new(),
        )
        .unwrap();
    }
    assert_eq!(
        (sim.actors[&tech_only].life, sim.actors[&both].life),
        (1000, 1089)
    );

    sim.damage_rules.set_recover_disabled(both, true);
    sim.actors.get_mut(&both).unwrap().life = 1000;
    sim.perform_damage(
        direct_hit(&sim, both, FightActorRef::Unit(enemy), 100),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(sim.actors[&both].life, 1000);
}

#[test]
fn execute_rule_uses_level_threshold_skips_normal_damage_and_excludes_towers() {
    let mut draft = PackDraft::sandbox();
    let unit_guard = DamageRuleGuard {
        target_kind: DamageTargetFilter::Unit,
        ..DamageRuleGuard::default()
    };
    draft.tech(
        "sniper",
        "exec_rounds",
        vec![rule_effect(
            DamageRuleTrigger::OnPreDamage,
            EffectSkillScope::Main,
            unit_guard,
            DamageRuleAction::Execute {
                threshold: ScalarOrByLevel::ByLevel(vec![300, 600, 900]),
                ignores_shield: true,
            },
        )],
    );
    let catalog = draft.compile();

    let mut sim = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["exec_rounds"])
            .blue_opts("sniper", 0, -100, "level: 2")
            .red("brawler", 5, -105)
            .red("brawler", 45, -105),
    );
    let (sniper, low, high) = (
        unit_on(&sim, 0),
        unit_by_index(&sim, 1, 0),
        unit_by_index(&sim, 1, 1),
    );

    sim.actors.get_mut(&low).unwrap().life = 450;
    let mut events = Vec::new();
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(low), 50),
        &mut events,
    )
    .unwrap();
    assert!(!sim.actors[&low].alive());
    let dmg_ev = events
        .iter()
        .find(|e| matches!(e.payload, EventPayload::Damage { .. }))
        .unwrap();
    assert_eq!(
        (dmg_ev.subject, &dmg_ev.payload),
        (
            None,
            &EventPayload::Damage {
                amount: 450,
                skill_slot: None
            }
        )
    );

    sim.actors.get_mut(&high).unwrap().life = 601;
    events.clear();
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(high), 50),
        &mut events,
    )
    .unwrap();
    assert_eq!(sim.actors[&high].life, 551);
    assert!(events.iter().any(|e| {
        e.payload
            == EventPayload::Damage {
                amount: 50,
                skill_slot: Some(0),
            }
    }));

    let tower = sim.buildings.iter_mut().find(|b| b.team_id == 1).unwrap();
    tower.life.current = 400;
    let tid = tower.building_id;
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Building(tid), 50),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(
        sim.buildings
            .iter()
            .find(|b| b.building_id == tid)
            .unwrap()
            .life
            .current,
        350
    );
}

#[test]
fn execute_evaluates_threshold_inside_rule_search_so_higher_matches() {
    let mut draft = PackDraft::sandbox();
    let unit_guard = DamageRuleGuard {
        target_kind: DamageTargetFilter::Unit,
        ..DamageRuleGuard::default()
    };
    draft
        .tech(
            "sniper",
            "a_low_exec",
            vec![rule_effect(
                DamageRuleTrigger::OnPreDamage,
                EffectSkillScope::Main,
                unit_guard.clone(),
                DamageRuleAction::Execute {
                    threshold: ScalarOrByLevel::Scalar(100),
                    ignores_shield: true,
                },
            )],
        )
        .tech(
            "sniper",
            "z_high_exec",
            vec![rule_effect(
                DamageRuleTrigger::OnPreDamage,
                EffectSkillScope::Main,
                unit_guard,
                DamageRuleAction::Execute {
                    threshold: ScalarOrByLevel::Scalar(500),
                    ignores_shield: true,
                },
            )],
        );
    let catalog = draft.compile();
    let mut sim = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["a_low_exec", "z_high_exec"])
            .blue("sniper", 0, -100)
            .red("brawler", 5, -105),
    );
    let (sniper, brawler) = (unit_on(&sim, 0), unit_on(&sim, 1));
    sim.actors.get_mut(&brawler).unwrap().life = 300;
    let mut events = Vec::new();
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(brawler), 50),
        &mut events,
    )
    .unwrap();
    assert!(!sim.actors[&brawler].alive());
    assert!(events.iter().any(|e| {
        e.payload
            == EventPayload::Damage {
                amount: 300,
                skill_slot: None,
            }
    }));
}

#[test]
fn percent_remaining_life_and_unit_only_lifesteal_behave_accurately() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "sniper",
            "ion_burn",
            vec![
                Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(-0.7)),
                    ..StatModifiersEffect::default()
                }),
                rule_effect(
                    DamageRuleTrigger::OnHit,
                    EffectSkillScope::AllSkills,
                    DamageRuleGuard {
                        target_kind: DamageTargetFilter::Unit,
                        ..DamageRuleGuard::default()
                    },
                    DamageRuleAction::PercentRemainingLife { rate: 0.5 },
                ),
            ],
        )
        .tech(
            "sniper",
            "unit_only_leech",
            vec![rule_effect(
                DamageRuleTrigger::OnDamageDealt,
                EffectSkillScope::Main,
                DamageRuleGuard {
                    target_kind: DamageTargetFilter::Unit,
                    ..DamageRuleGuard::default()
                },
                DamageRuleAction::HealAttacker { ratio: 0.5 },
            )],
        );
    let catalog = draft.compile();

    // 1. PercentRemainingLife drains sourceless bypassing armor without extra Damage event.
    let mut sim = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["ion_burn"])
            .blue("sniper", 0, -100)
            .red_tech("brawler", &["armor_plates"])
            .red_opts("brawler", 5, -105, "level: 3"),
    );
    let (sniper, brawler) = (unit_on(&sim, 0), unit_on(&sim, 1));
    assert_eq!(
        sim.actors[&sniper]
            .stats
            .normal_damage(&sim.actors[&sniper].rules),
        600
    );
    sim.actors.get_mut(&brawler).unwrap().life = 10_000;
    let mut events = Vec::new();
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(brawler), 600),
        &mut events,
    )
    .unwrap();
    assert_eq!(sim.actors[&brawler].life, 4775);
    let dmgs: Vec<_> = events
        .iter()
        .filter_map(|e| match e.payload {
            EventPayload::Damage { amount, .. } => Some(amount),
            _ => None,
        })
        .collect();
    assert_eq!(dmgs, vec![450]);

    // 2. Unit-only lifesteal ignores tower hits and heals only from unit portion in mixed splash.
    let mut sim2 = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["unit_only_leech"])
            .blue("sniper", 0, -100)
            .red("brawler", 5, -105),
    );
    let (s2, b2) = (unit_on(&sim2, 0), unit_on(&sim2, 1));
    let tid = sim2
        .buildings
        .iter()
        .find(|b| b.team_id == 1)
        .unwrap()
        .building_id;
    sim2.actors.get_mut(&s2).unwrap().life = 500;
    sim2.perform_damage(
        direct_hit(&sim2, s2, FightActorRef::Building(tid), 200),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(sim2.actors[&s2].life, 500);

    let (bx, bz) = (sim2.actors[&b2].x_q32, sim2.actors[&b2].z_q32);
    sim2.buildings
        .iter_mut()
        .find(|b| b.building_id == tid)
        .unwrap()
        .position = QVec3 { x: bx, y: 0, z: bz };
    let mut splash = direct_hit(&sim2, s2, FightActorRef::Unit(b2), 200);
    splash.splash_radius = 20_000;
    sim2.perform_damage(splash, &mut Vec::new()).unwrap();
    assert_eq!(sim2.actors[&s2].life, 600);
}

#[test]
fn secondary_splash_excludes_primary_and_stops_after_shooter_death_cleanup() {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "sniper",
        "shock_ring",
        vec![rule_effect(
            DamageRuleTrigger::OnHit,
            EffectSkillScope::Main,
            DamageRuleGuard::default(),
            DamageRuleAction::SecondarySplash {
                damage: 75,
                splash_radius: 30.0,
                hits_main_target: false,
                affected_by_buff: true,
                apply_buff: None,
            },
        )],
    );
    let catalog = draft.compile();
    let mut sim = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["shock_ring"])
            .blue("sniper", 0, -100)
            .red("brawler", 5, -105)
            .red("brawler", 35, -105),
    );
    let (sniper, primary, neighbor) = (
        unit_on(&sim, 0),
        unit_by_index(&sim, 1, 0),
        unit_by_index(&sim, 1, 1),
    );

    let actor = sim.actors.get_mut(&sniper).unwrap();
    actor.stats.overlays.channel(Channel::Buff).write(Entry {
        index: Index::AttackDamage,
        source: "OrdinaryDamageBuff".into(),
        correction: Correction::Rate {
            add: 1_i64 << 32,
            reduce: 0,
        },
    });
    actor.stats.refresh(&actor.rules).unwrap();

    let (p0, n0) = (sim.actors[&primary].life, sim.actors[&neighbor].life);
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(primary), 200),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(
        (
            p0 - sim.actors[&primary].life,
            n0 - sim.actors[&neighbor].life
        ),
        (200, 75)
    );

    sim.actors.get_mut(&sniper).unwrap().life = 0;
    let n1 = sim.actors[&neighbor].life;
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(primary), 200),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(n1 - sim.actors[&neighbor].life, 75);

    sim.on_damage_rules_unit_dead(sniper);
    let n2 = sim.actors[&neighbor].life;
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(primary), 200),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(n2 - sim.actors[&neighbor].life, 0);
}

fn chain_bounce_catalog() -> SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    let bounce = DamageRuleAction::ChainBounce {
        select_range: 60.0,
        preferred_range: 25.0,
        delay: 0.2,
        max_hops: 1,
        damage_rate_per_hop: 0.35,
    };
    draft
        .tech(
            "sniper",
            "arc_chain",
            vec![rule_effect(
                DamageRuleTrigger::OnHit,
                EffectSkillScope::Main,
                DamageRuleGuard::default(),
                bounce.clone(),
            )],
        )
        .tech(
            "sniper",
            "arc_chain_default_guard",
            vec![rule_effect(
                DamageRuleTrigger::OnHit,
                EffectSkillScope::Main,
                DamageRuleGuard {
                    primary_only: false,
                    ..DamageRuleGuard::default()
                },
                bounce,
            )],
        );
    draft.compile()
}

#[test]
fn chain_bounce_delays_four_ticks_scales_damage_draws_rng_and_clears_ignore_on_death() {
    let catalog = chain_bounce_catalog();
    let mut sim = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["arc_chain"])
            .blue("sniper", 0, -100)
            .red("brawler", 5, -105)
            .red("brawler", 35, -105)
            .red("brawler", 75, -105),
    );
    let (sniper, primary, near, far) = (
        unit_on(&sim, 0),
        unit_by_index(&sim, 1, 0),
        unit_by_index(&sim, 1, 1),
        unit_by_index(&sim, 1, 2),
    );

    let mut expected_rng = sim.team_random[&0];
    let _ = expected_rng.next_between_inclusive(0, 0);
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(primary), 200),
        &mut Vec::new(),
    )
    .unwrap();

    let (near0, far0) = (sim.actors[&near].life, sim.actors[&far].life);
    for step in 1..=3 {
        sim.update_timers(step, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&near].life, near0);
    }
    sim.update_timers(4, &mut Vec::new()).unwrap();
    let expected_bounce = i64::try_from((2000_i128 * 1_503_238_553_i128) >> 32).unwrap();
    assert_eq!(
        (near0 - sim.actors[&near].life, sim.actors[&far].life),
        (expected_bounce, far0)
    );
    assert_eq!(
        sim.team_random
            .get_mut(&0)
            .unwrap()
            .next_between_inclusive(0, 1000),
        expected_rng.next_between_inclusive(0, 1000)
    );

    sim.actors.get_mut(&near).unwrap().life = 0;
    sim.actors.get_mut(&far).unwrap().life = 0;
    let p0 = sim.actors[&primary].life;
    sim.perform_damage(
        direct_hit(&sim, sniper, FightActorRef::Unit(primary), 200),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(p0 - sim.actors[&primary].life, 200);
    sim.on_damage_rules_unit_dead(sniper);
    let after_p = sim.actors[&primary].life;
    for step in 5..=8 {
        sim.update_timers(step, &mut Vec::new()).unwrap();
    }
    assert_eq!(after_p - sim.actors[&primary].life, expected_bounce);
}

#[test]
fn chain_bounce_never_reschedules_nested_chain_even_when_primary_only_is_false() {
    let catalog = chain_bounce_catalog();
    let mut sim2 = build_sim(
        &catalog,
        &LayoutDraft::new()
            .blue_tech("sniper", &["arc_chain_default_guard"])
            .blue("sniper", 0, -100)
            .red("brawler", 5, -105)
            .red("brawler", 35, -105)
            .red("brawler", 65, -105),
    );
    let (s2, u0, u1, u2) = (
        unit_on(&sim2, 0),
        unit_by_index(&sim2, 1, 0),
        unit_by_index(&sim2, 1, 1),
        unit_by_index(&sim2, 1, 2),
    );
    sim2.perform_damage(
        direct_hit(&sim2, s2, FightActorRef::Unit(u0), 200),
        &mut Vec::new(),
    )
    .unwrap();
    let mut events = Vec::new();
    for step in 1..=16 {
        sim2.update_timers(step, &mut events).unwrap();
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::Damage { .. }))
            .count(),
        1
    );
    assert_eq!(sim2.actors[&u2].life, sim2.actors[&u2].stats.max_life());
    assert!(sim2.actors[&u1].life < sim2.actors[&u1].stats.max_life());
}
