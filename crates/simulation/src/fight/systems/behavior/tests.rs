use mechcore_frame::{
    EventPayload, ObjectKind, ObjectRef, ShieldRoundPolicy, ShieldSourceKind, UnitDeathReason,
    UnitOrigin, Visibility,
};
use mechcore_modpack::{
    BehaviorDomainRef, BehaviorTemplateSpec,
    behaviors::{BehaviorEffect, CompareOp, CompiledGuard},
    pack_rules::{
        self, BattleSkillDeploymentSpec, BattleSkillMapRuleSpec, BattleSkillShapeSpec,
        TacticEffectSpec,
    },
    testing::{BURROW_TEMPLATE_JSON, TestMovementBuilder},
};

use crate::{
    SimulationOptions,
    data::{Channel, Correction, Entry, Index, OverlaySource},
    fight::{
        FightActorRef, MotionState, SkillRef, SkillSlot, math::space_to_q32, skill::SkillState,
    },
    rules::UnitDomain,
    test_support::{LayoutDraft, PackDraft, sandbox_catalog, unit_of, unit_on, units_on},
};

fn emp_policy_json(policy: &str) -> String {
    let extra = if policy == "explicit" {
        r#",{"from":"*","on":"on_emp_disabled","guard":{"kind":"emp_disabled"},"to":"emp_fallback"},{"from":"emp_fallback","on":"on_emp_enabled","to":"active"}"#
    } else {
        ""
    };
    format!(
        r#"{{"initial":"idle","emp_policy":"{policy}","states":{{"idle":{{"overlays":[{{"type":"stat_modifiers","move_speed_add":1}}]}},"active":{{"overlays":[{{"type":"stat_modifiers","move_speed_add":5}}]}},"emp_fallback":{{"overlays":[{{"type":"stat_modifiers","move_speed_add":9}}]}}}},"transitions":[{{"from":"idle","on":"on_pre_step","guard":{{"kind":"has_lock_target"}},"to":"active"}}{extra}]}}"#
    )
}

#[test]
fn dynamic_rvo_spacing_widens_advancing_squad_and_skips_travelling() {
    let catalog = sandbox_catalog();
    let x_spread = |with_tech: bool, travelling: bool, sample_tick: u32| {
        let mut draft = LayoutDraft::new().round(2).red("brawler", 5, -115);
        if with_tech {
            draft = draft.blue_tech("trooper", &["wide_formation"]);
        }
        draft = if travelling {
            draft.blue_opts("trooper", -330, 45, "travelling: true")
        } else {
            draft.blue("trooper", 5, -110)
        };
        let mut sim = draft.sim(catalog);
        for tick in 1..=u64::from(sample_tick) {
            if sim.naturally_finished() {
                break;
            }
            let _ = sim.step(tick).unwrap();
        }
        let xs: Vec<i64> = units_on(&sim, 0)
            .into_iter()
            .map(|id| sim.actors[&id].x_q32)
            .collect();
        *xs.iter().max().unwrap() - *xs.iter().min().unwrap()
    };

    assert!(x_spread(true, false, 60) > x_spread(false, false, 60));
    assert_eq!(x_spread(true, true, 200), x_spread(false, true, 200));
}

#[test]
fn reversible_stat_modifiers_overlay_restores_bit_identical_stats() {
    let mut sim = LayoutDraft::new()
        .blue_tech("brawler", &["close_quarters_stance"])
        .blue("brawler", 5, -85)
        .red("guardian", 0, -80)
        .sim(sandbox_catalog());
    let id = unit_on(&sim, 0);
    let base_speed = sim.actors[&id].stats.move_speed_q32();
    let base_dmg = sim.actors[&id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    let base_hp = sim.actors[&id].stats.max_life();

    let boosted = (1..=300).any(|tick| {
        let _ = sim.step(tick).unwrap();
        sim.actors[&id].alive()
            && sim.actors[&id].stats.move_speed_q32() == base_speed + (4_i64 << 32)
            && sim.actors[&id]
                .stats
                .attack_damage_against(UnitDomain::Ground)
                > base_dmg
    });
    assert!(boosted, "brawler never entered engaged stance");

    sim.on_behaviors_fight_ending().unwrap();
    sim.on_behaviors_fight_end().unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
    assert_eq!(
        sim.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        base_dmg
    );
    assert_eq!(sim.actors[&id].stats.max_life(), base_hp);
}

#[test]
fn emp_policies_suspend_reset_and_explicit_behave_deterministically() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech("sniper", "emp_suspend", &emp_policy_json("suspend"))
        .behavior_tech("sniper", "emp_reset", &emp_policy_json("reset"))
        .behavior_tech("sniper", "emp_explicit", &emp_policy_json("explicit"));
    let catalog = draft.compile();
    let base = space_to_q32(catalog.config.units.get("sniper").unwrap().move_speed());

    let run = |tech: &str| {
        let mut sim = LayoutDraft::new()
            .blue_tech("sniper", &[tech])
            .blue("sniper", 0, -50)
            .red("guardian", 0, -50)
            .sim(&catalog);
        let id = unit_on(&sim, 0);
        assert_eq!(sim.actors[&id].stats.move_speed_q32(), base + (1_i64 << 32));
        let _ = sim.step(1).unwrap();
        assert_eq!(sim.actors[&id].stats.move_speed_q32(), base + (5_i64 << 32));
        (sim, id)
    };

    // Suspend: retracts overlay, preserves active state, restores +5 on release.
    let (mut sim, id) = run("emp_suspend");
    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base);
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base + (5_i64 << 32));

    // Reset: clears counter/timer and returns to idle (+1) on release.
    let (mut sim, id) = run("emp_reset");
    let inst = &mut sim.behaviors.instances.get_mut(&id).unwrap()[0];
    (inst.counter, inst.timer_q32) = (7, 1234);
    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base);
    assert_eq!(
        (
            sim.behaviors.instances[&id][0].counter,
            sim.behaviors.instances[&id][0].timer_q32
        ),
        (0, 0)
    );
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base + (1_i64 << 32));

    // Explicit: transitions to emp_fallback (+9), back to active (+5), then death retracts.
    let (mut sim, id) = run("emp_explicit");
    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base + (9_i64 << 32));
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base + (5_i64 << 32));
    sim.on_behaviors_unit_dead(id).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base);
    assert!(!sim.behaviors.instances[&id][0].is_active());
}

#[test]
fn conflicting_overlays_and_max_life_overflow_fail_closed() {
    let mut draft = PackDraft::sandbox();
    let rvo = |r: f64| {
        format!(
            r#"{{"initial":"s","states":{{"s":{{"overlays":[{{"type":"rvo_team_radius","radius":{r}}}]}}}},"transitions":[]}}"#
        )
    };
    let siege = r#"{"initial":"e","emp_policy":"explicit","states":{"e":{"overlays":[{"type":"export_siege_elapsed"}]}},"transitions":[]}"#;
    draft
        .behavior_tech("trooper", "rvo_a", &rvo(4.0))
        .behavior_tech("trooper", "rvo_b", &rvo(5.0))
        .behavior_tech("guardian", "siege_a", siege)
        .behavior_tech("guardian", "siege_b", siege)
        .behavior_tech(
            "guardian",
            "overflow_life",
            r#"{"initial":"idle","states":{"idle":{},"giant":{"overlays":[{"type":"stat_modifiers","max_life_rate":1000000}]}},"transitions":[{"from":"idle","on":"on_pre_step","guard":{"kind":"always"},"to":"giant"}]}"#,
        );
    let catalog = draft.compile();

    let sim_err = |yaml: String| {
        let layout =
            mechcore_document::parse_layout_yaml_with(&catalog.rules, yaml.as_bytes()).unwrap();
        crate::test_support::hash_layout(&catalog, &layout, &SimulationOptions::default())
            .unwrap_err()
            .to_string()
    };

    assert!(
        sim_err(
            LayoutDraft::new()
                .blue_tech("trooper", &["rvo_a", "rvo_b"])
                .blue("trooper", 5, -50)
                .red("brawler", 5, -55)
                .to_yaml()
        )
        .contains("conflicting simultaneous rvo_team_radius")
    );
    assert!(
        sim_err(
            LayoutDraft::new()
                .blue_tech("guardian", &["siege_a", "siege_b"])
                .blue("guardian", 0, -50)
                .red("guardian", 0, -50)
                .to_yaml()
        )
        .contains("export_siege_elapsed")
    );
    assert!(
        sim_err(
            LayoutDraft::new()
                .blue_tech("guardian", &["overflow_life"])
                .blue("guardian", 0, -50)
                .red("guardian", 0, -50)
                .to_yaml()
        )
        .contains("outside i32 range")
    );
}

#[test]
fn state_transition_preserves_exact_hp_and_guards_track_held_lock_target() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "trooper",
        "same_hp_swap",
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers","max_life_rate":0.5,"move_speed_add":1}]},"b":{"overlays":[{"type":"stat_modifiers","max_life_rate":0.5,"move_speed_add":2}]}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"always"},"to":"b"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("trooper", &["same_hp_swap"])
        .blue("trooper", 5, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);

    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));
    assert_eq!(sim.actors[&blue].stats.max_life(), 300);
    sim.actors.get_mut(&blue).unwrap().life = 149;
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(
        (sim.actors[&blue].stats.max_life(), sim.actors[&blue].life),
        (300, 149)
    );

    let dist_guard = CompiledGuard::LockTargetEdgeDistance {
        op: CompareOp::Ge,
        value_q32: 0,
    };
    sim.actors.get_mut(&red).unwrap().life = 0;
    let inst = sim.behaviors.instances[&blue][0].clone();
    assert!(sim.eval_behavior_guard(
        blue,
        &inst,
        super::BehaviorHookContext::None,
        &CompiledGuard::HasLockTarget
    ));
    assert!(sim.eval_behavior_guard(blue, &inst, super::BehaviorHookContext::None, &dist_guard));

    sim.actors.get_mut(&blue).unwrap().skills.main.drop_lock();
    assert!(!sim.eval_behavior_guard(
        blue,
        &inst,
        super::BehaviorHookContext::None,
        &CompiledGuard::HasLockTarget
    ));
    assert!(!sim.eval_behavior_guard(blue, &inst, super::BehaviorHookContext::None, &dist_guard));
}

#[test]
fn charged_damage_reduction_depletes_same_tick_and_emp_preserves_charges() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "guardian",
        "reactive_plates",
        r#"{"initial":"charged","states":{"charged":{"overlays":[{"type":"stat_modifiers","amplify_damage_rate":-0.8}],"on_enter":[{"kind":"set_counter","value":2}]},"depleted":{}},"transitions":[{"from":"charged","on":"on_damaged","guard":{"kind":"counter","op":"le","value":1},"actions":[{"kind":"set_counter","value":0}],"to":"depleted"},{"from":"charged","on":"on_damaged","guard":{"kind":"counter","op":"gt","value":1},"actions":[{"kind":"add_counter","by":-1}],"to":"charged"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["reactive_plates"])
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);

    let id = unit_on(&sim, 0);
    let taken = |s: &crate::fight::Simulation| {
        s.actors[&id]
            .stats
            .apply_damage_taken_rate(1_000, false)
            .unwrap()
            .1
    };
    let reduced = taken(&sim);
    assert!((199..=200).contains(&reduced), "got {reduced}");

    sim.on_behaviors_unit_damaged(id).unwrap();
    assert_eq!(
        (sim.behaviors.instances[&id][0].counter, taken(&sim)),
        (1, reduced)
    );

    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(
        (sim.behaviors.instances[&id][0].counter, taken(&sim)),
        (1, 1_000)
    );
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(taken(&sim), reduced);

    sim.on_behaviors_unit_damaged(id).unwrap();
    assert_eq!(
        (sim.behaviors.instances[&id][0].counter, taken(&sim)),
        (0, 1_000)
    );
}

#[test]
fn hit_counter_spawns_temporary_shields_on_linear_schedule() {
    let mut draft = PackDraft::sandbox();
    let template=mechcore_modpack::testing::parse_fsm("skill
        var remaining: integer
        var spawns: integer
        initial charging
        state charging {
            enter remaining = 2
            on primary_hit if remaining <= 1 && spawns < 2 -> charging {
                spawn_temporary_shield(radius: 40, energy: [1000,2000,3000,4000,5000,6000,7000,8000,9000])
                spawns += 1
                remaining = 2 + spawns * 3
            }
            on primary_hit if remaining > 1 && spawns < 2 -> charging {remaining -= 1}
            on primary_hit if spawns >= 2 -> exhausted
        }
        state exhausted {}
    ");
    draft.rules_mut(|rules| {
        rules.behaviors.insert("dome".into(), template);
    });
    draft.behavior_tech("guardian", "accum_dome", r#"{"template":"dome"}"#);
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["accum_dome"])
        .blue_opts("guardian", 0, -50, "level: 2")
        .red("guardian", 0, -50)
        .sim(&catalog);

    let id = unit_on(&sim, 0);
    assert_eq!(sim.shields.snapshots().len(), 0);
    sim.on_behaviors_primary_hit(id).unwrap();
    assert_eq!(sim.shields.snapshots().len(), 0);

    sim.on_behaviors_primary_hit(id).unwrap();
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].source_kind, ShieldSourceKind::SpawnedTemporary);
    assert_eq!(snaps[0].round_policy, ShieldRoundPolicy::DestroyAtRoundEnd);
    assert_eq!(
        (snaps[0].energy.maximum, snaps[0].radius, snaps[0].owner),
        (2_000, 40_i64 << 32, None)
    );
    assert_eq!(sim.behaviors.instances[&id][0].locals.get(0), 5);

    for _ in 0..4 {
        sim.on_behaviors_primary_hit(id).unwrap();
    }
    assert_eq!(sim.shields.snapshots().len(), 1);
    sim.on_behaviors_primary_hit(id).unwrap();
    assert_eq!(sim.shields.snapshots().len(), 2);
    for _ in 0..10 {
        sim.on_behaviors_primary_hit(id).unwrap();
    }
    assert_eq!(sim.shields.snapshots().len(), 2);
}

#[test]
fn spawn_shield_on_initial_enter_and_fight_ending_flushes_cleanly() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "guardian",
        "lifecycle_shields",
        r#"{"initial":"opening","states":{"opening":{"on_enter":[{"kind":"spawn_temporary_shield","radius":30,"energy":1000}]},"closing":{"on_enter":[{"kind":"spawn_temporary_shield","radius":25,"energy":500}]}},"transitions":[{"from":"opening","on":"on_fight_ending","to":"closing"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["lifecycle_shields"])
        .blue_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .blue("guardian", 0, -50)
        .red("sniper", 0, -50)
        .sim(&catalog);

    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 2);
    assert_eq!(
        (snaps[0].shield_id, snaps[0].source_kind),
        (1, ShieldSourceKind::Contraption)
    );
    assert_eq!(
        (snaps[1].shield_id, snaps[1].source_kind),
        (2, ShieldSourceKind::SpawnedTemporary)
    );
    assert_eq!(sim.manifest.shields.len(), 2);

    let red = unit_on(&sim, 1);
    sim.actors.get_mut(&red).unwrap().life = 0;
    sim.on_actor_dead(red);
    let emitted = (0..40_u64).any(|step| {
        sim.step(step).unwrap().events.iter().any(|ev| {
            ev.subject == Some(ObjectRef::new(ObjectKind::Shield, 3))
                && matches!(
                    ev.payload,
                    EventPayload::ShieldCreated {
                        source_kind: ShieldSourceKind::SpawnedTemporary,
                        ..
                    }
                )
        })
    });
    assert!(emitted, "on_fight_ending ShieldCreated must flush");
}

#[test]
fn timer_self_recovery_and_area_healing_respect_exact_intervals() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech(
            "guardian",
            "self_repair",
            r#"{"initial":"warmup","states":{"warmup":{"on_enter":[{"kind":"set_timer","slot":"delay","value":-1},{"kind":"set_timer","slot":"primary","value":0}]},"ready":{}},"transitions":[{"from":"warmup","on":"on_post_deployment_tick","guard":{"kind":"all","guards":[{"kind":"life_below_max"},{"kind":"timer","slot":"delay","op":"ge","value":0,"after_step":true}]},"actions":[{"kind":"advance_timer","slot":"delay"},{"kind":"advance_timer","slot":"primary"}],"to":"ready"},{"from":"warmup","on":"on_post_deployment_tick","guard":{"kind":"life_below_max"},"actions":[{"kind":"advance_timer","slot":"delay"}],"to":"warmup"},{"from":"ready","on":"on_post_deployment_tick","guard":{"kind":"all","guards":[{"kind":"life_below_max"},{"kind":"timer","slot":"primary","op":"ge","value":0.1,"after_step":true}]},"actions":[{"kind":"set_timer","slot":"primary","value":0},{"kind":"heal_self","life_rate":0.1}],"to":"ready"},{"from":"ready","on":"on_post_deployment_tick","guard":{"kind":"life_below_max"},"actions":[{"kind":"advance_timer","slot":"primary"}],"to":"ready"}]}"#,
        )
        .behavior_tech(
            "sniper",
            "repair_pulse",
            r#"{"initial":"active","emp_policy":"reset","states":{"active":{"on_enter":[{"kind":"set_timer","slot":"primary","value":0}]}},"transitions":[{"from":"active","on":"on_late_healing_tick","guard":{"kind":"timer","slot":"primary","op":"ge","value":3,"exact":true,"after_step":true},"actions":[{"kind":"set_timer","slot":"primary","value":0},{"kind":"heal_area","range":100,"flat_heal":250,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"active"},{"from":"active","on":"on_late_healing_tick","actions":[{"kind":"advance_timer","slot":"primary"}],"to":"active"}]}"#,
        );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["self_repair"])
        .blue_tech("sniper", &["repair_pulse"])
        .blue("guardian", 0, -100)
        .blue("sniper", 40, -100)
        .red("sniper", 0, -300)
        .sim(&catalog);

    let gid = unit_of(&sim, 0, "guardian");
    let max_hp = sim.actors[&gid].stats.max_life();
    sim.actors.get_mut(&gid).unwrap().life = max_hp - 1000;

    let mut events = Vec::new();
    for _ in 0..20 {
        sim.step_post_deployment_behaviors(&mut events).unwrap();
    }
    assert_eq!(events.len(), 0);
    sim.step_post_deployment_behaviors(&mut events).unwrap();
    assert_eq!(events.len(), 1);
    assert!(sim.actors[&gid].life > max_hp - 1000);

    sim.actors.get_mut(&gid).unwrap().life = max_hp - 500;
    let mut late = Vec::new();
    for _ in 0..60 {
        sim.step_late_healing_behaviors(&mut late).unwrap();
    }
    assert_eq!(late.len(), 0);
    sim.step_late_healing_behaviors(&mut late).unwrap();
    assert_eq!((late.len(), sim.actors[&gid].life), (1, max_hp - 250));
}

#[test]
fn stealth_visibility_nested_emp_and_exact_duration_timer() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "guardian",
        "cloak_trigger",
        r#"{"initial":"pending","emp_policy":"explicit","states":{"pending":{},"suppressed":{},"active":{"overlays":[{"type":"visibility","visibility":"stealth"}],"on_enter":[{"kind":"set_timer","slot":"primary","value":0}]},"spent":{}},"transitions":[{"from":"pending","on":"on_damaged","guard":{"kind":"life_ratio","op":"le","value":0.5},"to":"active"},{"from":"pending","on":"on_emp_disabled","actions":[{"kind":"set_counter","value":1}],"to":"suppressed"},{"from":"suppressed","on":"on_emp_enabled","guard":{"kind":"all","guards":[{"kind":"counter","op":"le","value":1},{"kind":"life_ratio","op":"le","value":0.5}]},"actions":[{"kind":"set_counter","value":0}],"to":"active"},{"from":"suppressed","on":"on_emp_enabled","guard":{"kind":"counter","op":"le","value":1},"actions":[{"kind":"set_counter","value":0}],"to":"pending"},{"from":"active","on":"on_emp_disabled","to":"spent"},{"from":"active","on":"on_before_repair","guard":{"kind":"timer","slot":"primary","op":"gt","value":4,"exact":true},"to":"spent"},{"from":"active","on":"on_before_repair","actions":[{"kind":"advance_timer","slot":"primary"}],"to":"active"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["cloak_trigger"])
        .blue("guardian", 0, -100)
        .red("sniper", 0, -300)
        .sim(&catalog);

    let gid = unit_on(&sim, 0);
    let max_hp = sim.actors[&gid].stats.max_life();
    sim.set_tech_disabled(gid, true).unwrap();
    sim.actors.get_mut(&gid).unwrap().life = max_hp / 2;
    sim.on_behaviors_unit_damaged(gid).unwrap();
    assert_eq!(sim.actors[&gid].visibility, Visibility::Normal);

    sim.set_tech_disabled(gid, false).unwrap();
    assert_eq!(sim.actors[&gid].visibility, Visibility::Stealth);
    for _ in 0..81 {
        sim.step_before_repair_behaviors().unwrap();
        assert_eq!(sim.actors[&gid].visibility, Visibility::Stealth);
    }
    sim.step_before_repair_behaviors().unwrap();
    assert_eq!(sim.actors[&gid].visibility, Visibility::Normal);
}

fn kill_scaling_catalog() -> crate::SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    let scaler_eff: BehaviorEffect = mechcore_modpack::testing::decode_rule(
        r#"{"initial":"active","emp_policy":"explicit","states":{"active":{"overlays":[{"type":"scaled_stat_modifiers","damage_rate_per_counter":0.1}]}},"transitions":[{"from":"active","on":"on_hit_target_killed","actions":[{"kind":"add_counter","by":1}],"to":"active"}]}"#,
    )
    .unwrap();
    let filter = Some(pack_rules::UnitFilter {
        units: vec!["brawler".to_owned()],
        ..pack_rules::UnitFilter::default()
    });
    draft
        .rules_mut(|rules| {
            rules.perks.insert(
                "kill_scaler".to_owned(),
                pack_rules::PerkSpec {
                    core_hp_delta: None,
                    supply: Some(0),
                    economy: None,
                    grants: Vec::new(),
                    filter,
                    deferred: false,
                    effects: vec![pack_rules::Effect::Behavior(scaler_eff)],
                },
            );
        })
        .behavior_tech(
            "brawler",
            "salvage",
            r#"{"initial":"t","states":{"t":{}},"transitions":[{"from":"t","on":"on_hit_target_died","guard":{"kind":"all","guards":[{"kind":"life_below_max"},{"kind":"hit_context","max_window":2,"max_distance":100}]},"actions":[{"kind":"recycle_wreckage_heal"}],"to":"t"}]}"#,
        )
        .behavior_equipment(
            "core_anchor",
            r#"{"initial":"anchored","emp_policy":"explicit","states":{"anchored":{"overlays":[{"type":"stat_modifiers","max_life_rate":1},{"type":"team_anchor"}]},"detached":{}},"transitions":[{"from":"anchored","on":"on_death","actions":[{"kind":"collapse_team_if_last_anchor","reason":"dominion_core"}],"to":"detached"},{"from":"anchored","on":"on_team_changed","actions":[{"kind":"collapse_team_if_last_anchor","reason":"dominion_core"}],"to":"detached"}]}"#,
        );
    draft.compile()
}

#[test]
fn kill_scaling_wreckage_recycling_and_team_anchor_collapse() {
    let catalog = kill_scaling_catalog();
    let mut sim = LayoutDraft::new()
        .blue_raw("modifiers: [kill_scaler]")
        .blue_tech("brawler", &["salvage"])
        .blue("brawler", -15, -35)
        .blue("brawler", 15, -35)
        .red_opts("guardian", 0, -40, "equipments: [core_anchor]")
        .red("sniper", 0, -200)
        .sim(&catalog);

    let blues = units_on(&sim, 0);
    let (red_anchor, red_mate) = (unit_of(&sim, 1, "guardian"), unit_of(&sim, 1, "sniper"));
    let dmg = |s: &crate::fight::Simulation, id: u64| {
        s.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
    };
    let (base_dmg, anchor_max) = (
        dmg(&sim, blues[0]),
        sim.actors[&red_anchor].stats.max_life(),
    );

    for &b in &blues {
        let max_hp = sim.actors[&b].stats.max_life();
        sim.actors.get_mut(&b).unwrap().life = max_hp - 3000;
        let hit = super::DamageHit::of_skill(
            &sim.actors[&b],
            0,
            (FightActorRef::Unit(red_anchor), UnitDomain::Ground),
            10,
        );
        sim.record_behavior_hit(&hit, FightActorRef::Unit(red_anchor));
    }
    let lethal = sim.actors[&red_anchor].life;
    let _ = sim
        .land(
            red_anchor,
            Some((Some(sim.actors[&blues[0]].object_ref()), 0)),
            (lethal, lethal),
            true,
            &mut Vec::new(),
        )
        .unwrap();
    assert!(blues.iter().all(|b| {
        sim.actors[b]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            > base_dmg
    }));

    sim.on_behaviors_unit_dead(red_anchor).unwrap();
    assert!(!sim.actors[&red_mate].alive());
    assert!(sim.fallen_buildings.iter().any(|ev| {
        ev.subject == Some(sim.actors[&red_mate].object_ref())
            && matches!(
                ev.payload,
                EventPayload::UnitDied {
                    reason: UnitDeathReason::DominionCore,
                    ..
                }
            )
    }));
    let follow = sim.behaviors.take_death_follow_events(red_anchor);
    let expected = i32::try_from((anchor_max / 2).min(3000)).unwrap();
    assert_eq!(follow.len(), 2);
    assert!(
        follow
            .iter()
            .all(|ev| ev.payload == EventPayload::Healing { amount: expected })
    );
    sim.on_behaviors_fight_ending().unwrap();
    sim.on_behaviors_fight_end().unwrap();
    assert!(blues.iter().all(|b| {
        sim.actors[b]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            == base_dmg
    }));
}

#[test]
fn detonate_target_halts_on_survivor_and_respects_domain() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "sniper",
        "lethal_blast",
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":true,"extra_skill":false,"allow_secondary":false},"actions":[{"kind":"detonate_target","damage_base":80,"range":60,"include_allies":true,"scale_with_tower":false}],"to":"a"}]}"#,
    );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("sniper", &["lethal_blast"])
        .blue("sniper", 0, -150)
        .red("trooper", 5, -50)
        .red("gunship", 0, -85)
        .sim(&catalog);
    let sniper = unit_on(&sim, 0);
    let troopers: Vec<u64> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 1 && a.placement.type_name == "trooper")
        .map(|a| a.placement.unit_id)
        .collect();
    let flyers: Vec<u64> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 1 && a.placement.type_name == "gunship")
        .map(|a| a.placement.unit_id)
        .collect();
    let (t0, t1, t2, t3, t4) = (
        troopers[0],
        troopers[1],
        troopers[2],
        troopers[3],
        troopers[4],
    );

    sim.actors.get_mut(&t1).unwrap().life = 0;
    let hit = super::DamageHit::of_skill(
        &sim.actors[&sniper],
        0,
        (FightActorRef::Unit(t0), UnitDomain::Ground),
        10,
    );
    let mut events = Vec::new();
    let mut struck = super::Struck {
        targets: vec![FightActorRef::Unit(t0), FightActorRef::Unit(t1)],
        ..super::Struck::default()
    };
    sim.on_behaviors_lethal_hit(&hit, &mut struck, &mut events)
        .unwrap();
    assert_eq!(events.len(), 0);

    let flyer_hp: Vec<i64> = flyers.iter().map(|id| sim.actors[id].life).collect();
    for (id, hp) in [(t0, 50), (t2, 50), (t3, 100), (t4, 200)] {
        sim.actors.get_mut(&id).unwrap().life = hp;
    }
    let mut struck2 = super::Struck {
        targets: vec![FightActorRef::Unit(t1), FightActorRef::Unit(t0)],
        ..super::Struck::default()
    };
    sim.on_behaviors_lethal_hit(&hit, &mut struck2, &mut events)
        .unwrap();
    assert!(!sim.actors[&t0].alive() && !sim.actors[&t2].alive() && !sim.actors[&t3].alive());
    assert_eq!(sim.actors[&t4].life, 40);
    assert_eq!(
        events
            .iter()
            .filter(|ev| ev.target == Some(sim.actors[&t4].object_ref())
                && matches!(ev.payload, EventPayload::Damage { .. }))
            .count(),
        2
    );
    assert!(
        flyers
            .iter()
            .zip(flyer_hp)
            .all(|(id, before)| sim.actors[id].life == before)
    );
}

#[test]
fn detonate_target_curve_clamping_and_tower_only_scaling() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech(
            "sniper",
            "flat_blast",
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":115,"range":60,"include_allies":true,"scale_with_tower":false}],"to":"a"}]}"#,
        )
        .behavior_tech(
            "sniper",
            "curve_tower_blast",
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":[100,220],"range":60,"include_allies":true,"scale_with_tower":true}],"to":"a"}]}"#,
        )
        .behavior_tech(
            "sniper",
            "curve_unscaled_blast",
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":[100,220],"range":60,"include_allies":true,"scale_with_tower":false}],"to":"a"}]}"#,
        )
        .tech_json(
            "sniper",
            "normal_dmg_buffs",
            r#"{"supply":100,"effects":[{"type":"stat_modifiers","damage_rate":1.0},{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"non_tower_dmg","duration":10,"damage_rate":1.0}}]}"#,
        );
    let catalog = draft.compile();

    let run_blast = |techs: &[&str], level: i32, lose_blue_tower: bool| -> i64 {
        let mut sim = LayoutDraft::new()
            .blue_tech("sniper", techs)
            .blue_opts("sniper", 0, -150, &format!("level: {level}"))
            .red("trooper", 5, -50)
            .sim(&catalog);
        sim.step(0).unwrap();
        if lose_blue_tower {
            let blue_tower = sim
                .buildings
                .iter()
                .find(|b| b.team_id == 0)
                .expect("blue tower")
                .building_id;
            sim.lose_tower(blue_tower).unwrap();
        }
        let sniper = unit_on(&sim, 0);
        let reds = units_on(&sim, 1);
        sim.actors.get_mut(&reds[0]).unwrap().life = 0;
        sim.actors.get_mut(&reds[1]).unwrap().life = 500;
        let hit = super::DamageHit::of_skill(
            &sim.actors[&sniper],
            0,
            (FightActorRef::Unit(reds[0]), UnitDomain::Ground),
            10,
        );
        let mut struck = super::Struck {
            targets: vec![FightActorRef::Unit(reds[0])],
            ..super::Struck::default()
        };
        sim.on_behaviors_lethal_hit(&hit, &mut struck, &mut Vec::new())
            .unwrap();
        500 - sim.actors[&reds[1]].life
    };

    // Scalar base ignores attacker level.
    assert_eq!(run_blast(&["flat_blast"], 6, false), 115);
    // Curve indexes by attacker level and clamps at the last entry (lv6 -> 220).
    assert_eq!(run_blast(&["curve_tower_blast"], 1, false), 100);
    assert_eq!(run_blast(&["curve_tower_blast"], 2, false), 220);
    assert_eq!(run_blast(&["curve_tower_blast"], 6, false), 220);
    // Normal stat/buff damage_rate does NOT scale detonation even with scale_with_tower: true.
    assert_eq!(
        run_blast(&["curve_tower_blast", "normal_dmg_buffs"], 6, false),
        220
    );
    // Tower destruction debuff (-90%) scales detonation iff scale_with_tower: true.
    assert_eq!(
        run_blast(&["curve_tower_blast", "normal_dmg_buffs"], 6, true),
        22
    );
    assert_eq!(
        run_blast(&["curve_unscaled_blast", "normal_dmg_buffs"], 6, true),
        220
    );
}

#[test]
fn hit_record_tracks_ages_per_bucket_without_refreshing_primary() {
    let mut rec = super::HitRecord::default();
    rec.record(true, false);
    let window = 2_i64 << 32;
    for _ in 0..41 {
        let _ = rec.advance_and_prune(super::NATIVE_LOGIC_DELTA_Q32, None);
    }
    assert!(!rec.matches(true, false, false, Some(window)));

    rec.record(true, true);
    assert!(rec.matches(true, false, true, Some(window)));
    assert!(!rec.matches(true, false, false, Some(window)));
    assert!(!rec.matches(false, true, true, Some(window)));
}

#[test]
fn travelling_unit_activates_equipment_at_s0_and_receives_arrival_hook() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_equipment(
            "core_anchor",
            r#"{"initial":"anchored","emp_policy":"explicit","states":{"anchored":{"overlays":[{"type":"stat_modifiers","max_life_rate":1},{"type":"team_anchor"}]}},"transitions":[]}"#,
        )
        .behavior_equipment(
            "travel_arrival_equip",
            r#"{"initial":"waiting","states":{"waiting":{},"arrived":{"overlays":[{"type":"visibility","visibility":"disappear"}]}},"transitions":[{"from":"waiting","on":"on_unit_joined","guard":{"kind":"from_travel"},"to":"arrived"}]}"#,
        )
        .behavior_tech(
            "guardian",
            "tech_armor",
            r#"{"initial":"c","states":{"c":{"overlays":[{"type":"stat_modifiers","amplify_damage_rate":-0.8}]}},"transitions":[]}"#,
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .round(2)
        .blue_tech("guardian", &["tech_armor"])
        .blue_opts(
            "guardian",
            -330,
            40,
            "equipments: [core_anchor], travelling: true",
        )
        .blue_opts(
            "sniper",
            -320,
            120,
            "equipments: [travel_arrival_equip], travelling: true",
        )
        .red("guardian", 0, -50)
        .sim(&catalog);

    let gid = unit_of(&sim, 0, "guardian");
    let sid = unit_of(&sim, 0, "sniper");
    let base_life = sim.actors[&gid].rules.max_life;

    assert_eq!(sim.actors[&gid].stats.max_life(), base_life * 2);
    assert_eq!(
        sim.actors[&gid]
            .stats
            .apply_damage_taken_rate(1000, false)
            .unwrap()
            .1,
        1000
    );
    assert_eq!(sim.actors[&sid].visibility, Visibility::Normal);

    sim.on_behaviors_unit_arrived(gid).unwrap();
    assert_eq!(sim.actors[&gid].stats.max_life(), base_life * 2);
    assert_eq!(
        sim.actors[&gid]
            .stats
            .apply_damage_taken_rate(1000, false)
            .unwrap()
            .1,
        200
    );

    sim.finish_travel(0).unwrap();
    assert_eq!(sim.actors[&sid].visibility, Visibility::Disappear);
}

#[test]
fn transient_preemption_lease_releases_under_emp_and_around_applies_buff() {
    let negated = CompiledGuard::All(vec![
        CompiledGuard::Not(Box::new(CompiledGuard::SlotIs {
            slot: "main".to_owned(),
        })),
        CompiledGuard::LifeRatio {
            op: CompareOp::Le,
            value_q32: crate::fight::Q32_ONE / 2,
        },
    ]);
    assert!(!super::guard_may_match_slot(&negated, |s| s == "main"));
    assert!(super::guard_may_match_slot(&negated, |s| s == "aux"));
    assert!(super::guard_may_match_slot(&CompiledGuard::Always, |s| {
        s == "main"
    }));

    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            let brawler = rules.units.get_mut("brawler").unwrap();
            for (slot, json) in [
                (
                    "fsm_punch",
                    r#"{"order":10,"unlock":{"tech":"fsm_punch_tech"},"scheduling":"fsm_controlled","mounts":[0],"targets":"ground","range":60,"attack_half_angle":360,"melee":true,"timing":{"interval":1,"attack_point":0.1},"delivery":"instant","damage":100}"#,
                ),
                (
                    "transient_shot",
                    r#"{"order":11,"unlock":{"tech":"transient_shot_tech"},"scheduling":"transient_preemptive","mounts":[0],"targets":"ground","range":60,"attack_half_angle":360,"melee":true,"timing":{"interval":1,"attack_point":0.1},"delivery":"instant","damage":50}"#,
                ),
                (
                    "around_chill",
                    r#"{"order":12,"unlock":{"tech":"around_chill_tech"},"scheduling":"transient_preemptive","mounts":[],"targets":"ground","range":60,"attack_half_angle":360,"quick_switch_target":false,"melee":true,"timing":{"interval":1.5,"attack_point":0.2},"delivery":"instant","origin":"self","splash_radius":60,"on_hit":[{"type":"damage","amount":{"kind":"flat","value":10}},{"type":"apply_buff","buff":{"slug":"around_slow","duration":2,"debuff":true,"move_speed_rate":-0.25}}]}"#,
                ),
            ] {
                brawler
                    .skill_slots
                    .insert(slot.to_owned(), mechcore_modpack::testing::decode_rule(json).unwrap());
            }
        })
        .behavior_tech(
            "brawler",
            "fsm_punch_tech",
            r#"{"initial":"r","states":{"r":{}},"transitions":[{"from":"r","on":"on_slot_leave_idle","guard":{"kind":"slot_is","slot":"fsm_punch"},"actions":[{"kind":"try_preempt","slot":"fsm_punch","mode":"transient"}],"to":"r"},{"from":"r","on":"on_slot_enter_idle","guard":{"kind":"slot_is","slot":"fsm_punch"},"actions":[{"kind":"release_preemption","slot":"fsm_punch"}],"to":"r"}]}"#,
        )
        .tech("brawler", "transient_shot_tech", Vec::new())
        .tech("brawler", "around_chill_tech", Vec::new());
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .round(2)
        .blue_tech(
            "brawler",
            &["fsm_punch_tech", "transient_shot_tech", "around_chill_tech"],
        )
        .blue("brawler", 5, -25)
        .red("guardian", 0, -30)
        .sim(&catalog);

    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));
    let (owner, target) = (FightActorRef::Unit(blue), FightActorRef::Unit(red));
    let fsm_ref = SkillRef {
        owner,
        slot: SkillSlot::Extra(0),
    };
    let shot_ref = SkillRef {
        owner,
        slot: SkillSlot::Extra(1),
    };
    let around_ref = SkillRef {
        owner,
        slot: SkillSlot::Extra(2),
    };

    let order = sim.target_search_order();
    sim.on_behaviors_slot_leave_idle(fsm_ref, &order).unwrap();
    assert_eq!(sim.actors[&blue].skills.active_preemptive_extra(), Some(0));
    assert_eq!(sim.actors[&blue].skills.main.state, SkillState::Lock);

    sim.skill_mut(shot_ref).write_lock(Some(target));
    assert!(!sim.may_start_attack(shot_ref).unwrap());

    sim.set_tech_disabled(blue, true).unwrap();
    sim.on_behaviors_slot_enter_idle(blue, SkillSlot::Extra(0))
        .unwrap();
    assert!(sim.actors[&blue].skills.can_preempt());
    assert!(matches!(
        sim.actors[&blue].skills.main.state,
        SkillState::Idle { .. }
    ));
    assert!(sim.may_start_attack(shot_ref).unwrap());

    sim.around_effect(around_ref, target, &mut Vec::new())
        .unwrap();
    assert_ne!(sim.actors[&red].buffs.len(), 0);
}

#[test]
fn movement_emerge_scale_and_slot_attack_strike_lifecycle() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            rules.behaviors.insert(
                "burrow".to_owned(),
                mechcore_modpack::testing::decode_rule(BURROW_TEMPLATE_JSON).unwrap(),
            );
            rules.units.get_mut("brawler").unwrap().locomotion =
                Some(TestMovementBuilder::burrow_call(1.0, 1.0, 0.5, 30.0));
        })
        .behavior_tech(
            "brawler",
            "ambush_strike",
            r#"{"initial":"inactive","emp_policy":"explicit","states":{"inactive":{},"ready":{},"enhanced":{"overlays":[{"type":"stat_modifiers","damage_rate":0.5,"splash_range_add":10}]}},"transitions":[{"from":"*","on":{"machine":"movement","event":"burrow_start"},"actions":[{"kind":"set_counter","value":0}],"to":"inactive"},{"from":"inactive","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5}}],"to":"inactive"},{"from":"*","on":{"machine":"movement","event":"emerge_finish"},"actions":[{"kind":"set_counter","value":0}],"to":"ready"},{"from":["ready","enhanced"],"on":"on_slot_attack_started","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"counter","op":"ge","value":1}]},"actions":[{"kind":"add_counter","by":1}],"to":"inactive"},{"from":"ready","on":"on_slot_attack_started","guard":{"kind":"slot_is","slot":"main"},"actions":[{"kind":"add_counter","by":1}],"to":"enhanced"},{"from":"*","on":"on_slot_reset","guard":{"kind":"slot_is","slot":"main"},"to":"inactive"}]}"#,
        );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("brawler", &["ambush_strike"])
        .blue("brawler", 5, -105)
        .red("guardian", 0, -100)
        .sim(&catalog);

    let id = unit_on(&sim, 0);
    let base_dmg = sim.actors[&id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    let base_splash = sim.actors[&id].stats.splash_radius();
    let mut evs = Vec::new();

    sim.begin_transition(id, MotionState::Idle, MotionState::Moving, &mut evs)
        .unwrap();
    for _ in 0..20 {
        sim.update_transition(id, &mut evs).unwrap();
    }
    assert_eq!(sim.actors[&id].motion.state, MotionState::Moving);

    // `emerge_start` scales 1.0s exit time by -50% -> 10 ticks.
    sim.begin_transition(id, MotionState::Moving, MotionState::Attacking, &mut evs)
        .unwrap();
    for _ in 0..9 {
        sim.update_transition(id, &mut evs).unwrap();
        assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
    }
    sim.update_transition(id, &mut evs).unwrap();
    assert_eq!(sim.actors[&id].motion.state, MotionState::Attacking);

    // 1st attack enters enhanced; 2nd retracts; slot reset retracts after another emerge.
    sim.on_behaviors_slot_attack_started(id, SkillSlot::Main, 0)
        .unwrap();
    assert!(
        sim.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            > base_dmg
    );
    assert_eq!(sim.actors[&id].stats.splash_radius(), base_splash + 10_000);

    sim.on_behaviors_slot_attack_started(id, SkillSlot::Main, 0)
        .unwrap();
    assert_eq!(
        (
            sim.actors[&id]
                .stats
                .attack_damage_against(UnitDomain::Ground),
            sim.actors[&id].stats.splash_radius()
        ),
        (base_dmg, base_splash)
    );

    sim.begin_transition(id, MotionState::Attacking, MotionState::Moving, &mut evs)
        .unwrap();
    for _ in 0..20 {
        sim.update_transition(id, &mut evs).unwrap();
    }
    sim.begin_transition(id, MotionState::Moving, MotionState::Attacking, &mut evs)
        .unwrap();
    sim.exit_transition(id, &mut evs).unwrap();
    sim.on_behaviors_slot_attack_started(id, SkillSlot::Main, 0)
        .unwrap();
    assert!(sim.actors[&id].stats.splash_radius() > base_splash);
    sim.on_behaviors_slot_reset(id, SkillSlot::Main, 0).unwrap();
    assert_eq!(sim.actors[&id].stats.splash_radius(), base_splash);
}

#[test]
fn cloak_travel_arrival_and_domain_transition_primitives() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            rules.units.get_mut("brawler").unwrap().has_body = true;
        })
        .behavior_tech(
            "sniper",
            "test_cloak",
            r#"{"initial":"u","emp_policy":"explicit","states":{"u":{},"none":{},"entering":{},"cloaked":{"overlays":[{"type":"visibility","visibility":"disappear"}]}},"transitions":[{"from":"*","on":"on_unit_joined","guard":{"kind":"from_travel"},"actions":[{"kind":"set_timer","slot":"primary","value":2.5}],"to":"none"},{"from":"*","on":"on_unit_joined","actions":[{"kind":"set_timer","slot":"primary","value":0}],"to":"none"},{"from":"none","on":"on_pre_step","to":"entering"},{"from":"entering","on":"on_pre_step","guard":{"kind":"timer","slot":"primary","op":"ge","value":2.5,"after_step":true},"to":"cloaked"},{"from":"cloaked","on":"on_slot_blow_committed","to":"none"}]}"#,
        )
        .behavior_tech(
            "brawler",
            "test_flight",
            r#"{"initial":"idle","start_phase":"early","emp_policy":"explicit","states":{"idle":{},"stopped":{"overlays":[{"type":"motion_stop"}]},"restored":{}},"transitions":[{"from":"idle","on":"on_fight_start","actions":[{"kind":"set_physical_domain","domain":"opposite"},{"kind":"set_modifier_domain","domain":"opposite"},{"kind":"schedule_timer","delay":0.1}],"to":"stopped"},{"from":"stopped","on":"on_timer_fired","guard":{"kind":"domain_is","domain":"opposite"},"actions":[{"kind":"set_body_enabled","enabled":false},{"kind":"enter_motion_idle"}],"to":"restored"},{"from":"restored","on":"on_slot_cycle_completed","actions":[{"kind":"heal_self","life_rate":0.5,"ignore_disable":true}],"to":"restored"},{"from":"*","on":"on_fight_end","actions":[{"kind":"cancel_timers"},{"kind":"set_body_enabled","enabled":true},{"kind":"set_physical_domain","domain":"base"}],"to":"idle"}]}"#,
        );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .round(2)
        .blue_tech("sniper", &["test_cloak"])
        .blue_tech("brawler", &["test_flight"])
        .blue_opts("sniper", -320, 120, "travelling: true")
        .blue("brawler", 5, -145)
        .red("guardian", 0, -100)
        .sim(&catalog);

    let (sniper, brawler) = (unit_of(&sim, 0, "sniper"), unit_of(&sim, 0, "brawler"));
    assert_eq!(
        (
            sim.actors[&brawler].domain,
            sim.actors[&brawler].has_body(),
            sim.actors[&brawler].motion.state
        ),
        (UnitDomain::Air, true, MotionState::Stopped)
    );

    let bonus = Entry {
        index: Index::AttackDamage,
        source: OverlaySource::Module("TestDomainSpec"),
        correction: Correction::Value(250),
    };
    sim.behaviors.domain_state.insert(
        brawler,
        (
            UnitDomain::Air,
            vec![(UnitDomain::Air, Channel::Skill, bonus)],
        ),
    );
    let actor = sim.actors.get_mut(&brawler).unwrap();
    actor.stats.overlays.channel(Channel::Skill).write(bonus);
    actor.stats.refresh(&actor.rules).unwrap();
    let dmg_air = sim.actors[&brawler]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    sim.set_behavior_modifier_domain(brawler, BehaviorDomainRef::Base)
        .unwrap();
    assert!(
        dmg_air
            > sim.actors[&brawler]
                .stats
                .attack_damage_against(UnitDomain::Ground)
    );

    sim.step_now = 2;
    sim.update_timers(2, &mut Vec::new()).unwrap();
    assert!(
        !sim.actors[&brawler].has_body() && sim.actors[&brawler].motion.state == MotionState::Idle
    );

    let max_hp = sim.actors[&brawler].stats.max_life();
    sim.actors.get_mut(&brawler).unwrap().life = 10;
    let main_ref = SkillRef::main(FightActorRef::Unit(brawler));
    sim.skill_mut(main_ref).perform_count = 1;
    sim.notify_slot_cycle_completed(main_ref, 0, 0, &mut Vec::new())
        .unwrap();
    assert_eq!(sim.actors[&brawler].life, 10 + max_hp / 2);

    sim.finish_travel(0).unwrap();
    sim.step_pre_step_behaviors().unwrap();
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(sim.actors[&sniper].visibility, Visibility::Disappear);
    sim.on_behaviors_slot_blow_committed(sniper, SkillSlot::Main, 0)
        .unwrap();
    assert_eq!(sim.actors[&sniper].visibility, Visibility::Normal);

    sim.on_behaviors_fight_end().unwrap();
    assert_eq!(
        (sim.actors[&brawler].domain, sim.actors[&brawler].has_body()),
        (UnitDomain::Ground, true)
    );
}

#[test]
fn emp_suspend_vs_reset_timers_motion_stop_and_domain_cancel() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech(
            "guardian",
            "suspend_stop",
            r#"{"initial":"stopped","emp_policy":"suspend","states":{"stopped":{"overlays":[{"type":"motion_stop"}]},"released":{}},"transitions":[{"from":"stopped","on":"on_fight_start","actions":[{"kind":"schedule_timer","delay":0.1}],"to":"stopped"},{"from":"stopped","on":"on_timer_fired","to":"released"}]}"#,
        )
        .behavior_tech(
            "guardian",
            "reset_timer",
            r#"{"initial":"arming","emp_policy":"reset","states":{"arming":{},"fired":{"overlays":[{"type":"visibility","visibility":"stealth"}]}},"transitions":[{"from":"arming","on":"on_fight_start","actions":[{"kind":"schedule_timer","delay":0.1}],"to":"arming"},{"from":"arming","on":"on_timer_fired","to":"fired"}]}"#,
        )
        .rules_mut(|rules| {
            let tpl: BehaviorTemplateSpec = mechcore_modpack::testing::decode_rule(
                r#"{"params":{"landing_duration":"seconds"},"initial":"idle","start_phase":"early","emp_policy":"explicit","states":{"idle":{},"pending_base":{},"pending_opposite":{}},"transitions":[{"from":"*","on":"on_fight_start","actions":[{"kind":"set_physical_domain","domain":"opposite"}],"to":"idle"},{"from":"*","on":"on_emp_disabled","guard":{"kind":"domain_is","domain":"opposite"},"actions":[{"kind":"schedule_timer","delay":{"param":"landing_duration"},"allow_dead":true}],"to":"pending_base"},{"from":"pending_base","on":"on_emp_enabled","actions":[{"kind":"cancel_timers"}],"to":"idle"},{"from":"*","on":"on_emp_enabled","guard":{"kind":"domain_is","domain":"base"},"actions":[{"kind":"set_physical_domain","domain":"opposite"},{"kind":"schedule_timer","delay":{"param":"landing_duration"},"allow_dead":true}],"to":"pending_opposite"},{"from":"pending_base","on":"on_timer_fired","actions":[{"kind":"set_physical_domain","domain":"base"}],"to":"idle"},{"from":"pending_opposite","on":"on_timer_fired","actions":[{"kind":"set_physical_domain","domain":"opposite"}],"to":"idle"}]}"#,
            )
            .unwrap();
            rules.behaviors.insert("domain_transition".to_owned(), tpl.into());
        })
        .behavior_tech(
            "brawler",
            "test_domain_toggle",
            r#"{"template":"domain_transition","params":{"landing_duration":0.5}}"#,
        );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .round(2)
        .blue_tech("guardian", &["suspend_stop", "reset_timer"])
        .blue_tech("brawler", &["test_domain_toggle"])
        .blue("guardian", -60, -150)
        .blue("brawler", 5, -145)
        .red("trooper", 5, -100)
        .sim(&catalog);

    let (gid, bid) = (unit_of(&sim, 0, "guardian"), unit_of(&sim, 0, "brawler"));
    assert_eq!(sim.actors[&gid].motion.state, MotionState::Stopped);
    sim.set_tech_disabled(gid, true).unwrap();
    assert_eq!(sim.actors[&gid].motion.state, MotionState::Idle);
    sim.step_now = 2;
    sim.update_timers(2, &mut Vec::new()).unwrap();
    assert_eq!(sim.actors[&gid].visibility, Visibility::Normal);

    sim.set_tech_disabled(gid, false).unwrap();
    assert_eq!(sim.actors[&gid].motion.state, MotionState::Stopped);
    sim.step_now = 3;
    sim.update_timers(3, &mut Vec::new()).unwrap();
    assert_eq!(
        (sim.actors[&gid].motion.state, sim.actors[&gid].visibility),
        (MotionState::Idle, Visibility::Normal)
    );

    assert_eq!(sim.actors[&bid].domain, UnitDomain::Air);
    sim.step_now = 3;
    sim.set_tech_disabled(bid, true).unwrap();
    sim.step_now = 5;
    sim.set_tech_disabled(bid, false).unwrap();
    sim.step_now = 20;
    sim.update_timers(20, &mut Vec::new()).unwrap();
    assert_eq!(sim.actors[&bid].domain, UnitDomain::Air);
}

#[test]
fn airdrop_surviving_unit_triggers_on_damaged_behavior() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech(
            "guardian",
            "airdrop_on_damaged",
            r#"{"initial":"fresh","states":{"fresh":{},"triggered":{"overlays":[{"type":"visibility","visibility":"stealth"}]}},"transitions":[{"from":"fresh","on":"on_damaged","to":"triggered"}]}"#,
        )
        .power(
            "test_airdrop",
            Some(BattleSkillDeploymentSpec {
                positions: 1,
                shape: BattleSkillShapeSpec::Circle { radius: 25 },
                map_rule: BattleSkillMapRuleSpec::Overlap,
                tower_exclusion_radius: None,
            }),
            TacticEffectSpec::Support {
                unit: "guardian".to_owned(),
                max_count: 1,
                per_time: 1,
                appear: "airdrop".to_owned(),
                start_time: 0.2,
                move_speed: 0.0,
                move_time: 0.0,
                create_interval: 0.0,
            },
        );
    let catalog = draft.compile();

    let rec = LayoutDraft::new()
        .blue_tech("guardian", &["airdrop_on_damaged"])
        .blue_power("{name: test_airdrop, positions: [{x: -5, y: 100}]}")
        .blue("sniper", -200, -150)
        .red("trooper", 5, -100)
        .record(&catalog);
    let summon_id = rec
        .identities()
        .units
        .iter()
        .find(|u| matches!(u.origin, UnitOrigin::Summon { .. }))
        .expect("air-dropped guardian summon identity exists")
        .unit_id;
    let first = (0..=rec.terminal_tick())
        .find_map(|tick| {
            rec.state(tick).ok().and_then(|s| {
                s.live_units
                    .iter()
                    .find(|u| u.unit_id == summon_id)
                    .cloned()
            })
        })
        .expect("air-dropped guardian must survive landing");
    assert!(first.life.current < first.life.maximum);
    assert_eq!(first.visibility, Visibility::Stealth);
}

#[test]
fn joined_group_per_skill_member_identity_mcfr_mapping_and_fsm_addressing() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            let u = rules.units.get_mut("guardian").unwrap();
            let topo = &mut u.skill_slots.get_mut("main").unwrap().topology;
            topo.layout = mechcore_modpack::skills::WeaponLayout::Group;
            topo.indices = vec![0, 1, 2, 3];
            topo.per_skill = Some(2);
            topo.fusillade = Some(false);
            topo.allow_same_target = Some(true);
            u.technologies.insert("aux_pod".into(), mechcore_modpack::testing::decode_rule(r#"{"supply":200}"#).unwrap());
            u.skill_slots.insert(
                "aux_pod".into(),
                mechcore_modpack::testing::decode_rule(r#"{"order":10,"unlock":{"tech":"aux_pod"},"scheduling":"join_group","mounts":{"layout":"group","indices":[4,5],"per_skill":2,"fusillade":false,"allow_same_target":true},"range":{"main_plus":5},"attack_half_angle":180}"#).unwrap(),
            );
        })
        .behavior_tech(
            "guardian",
            "pod_watcher",
            r#"{"initial":"idle","states":{"idle":{},"pod_fired":{"overlays":[{"type":"visibility","visibility":"stealth"}]},"locked":{}},"transitions":[{"from":"idle","on":"on_slot_blow_committed","guard":{"kind":"all","guards":[{"kind":"has_slot","slot":"aux_pod"},{"kind":"slot_is","slot":"aux_pod"}]},"to":"pod_fired"},{"from":"pod_fired","on":"on_slot_cycle_completed","guard":{"kind":"slot_is","slot":"aux_pod"},"actions":[{"kind":"lock_slot","slot":"aux_pod"}],"to":"locked"}]}"#,
        );
    let catalog = draft.compile();

    let sim_base = LayoutDraft::new()
        .blue_tech("guardian", &["pod_watcher"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .sim(&catalog);
    let b0 = unit_on(&sim_base, 0);
    assert_eq!(sim_base.slot_mcfr_indices(b0, "main"), vec![0, 1]);
    assert_eq!(sim_base.slot_mcfr_indices(b0, "aux_pod"), [0usize; 0]);
    assert!(
        sim_base
            .resolve_behavior_slot_members(b0, "aux_pod")
            .is_none()
    );

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["aux_pod", "pod_watcher"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .sim(&catalog);
    let b = unit_on(&sim, 0);
    assert_eq!(sim.actors[&b].skills.total_slots(), 3);
    assert_eq!(sim.slot_mcfr_indices(b, "main"), vec![0, 1]);
    assert_eq!(sim.slot_mcfr_indices(b, "aux_pod"), vec![2]);
    assert_eq!(
        (
            sim.flat_slot_identity(b, 0),
            sim.flat_slot_identity(b, 1),
            sim.flat_slot_identity(b, 2),
        ),
        (
            Some(("main", SkillSlot::Main, 0)),
            Some(("main", SkillSlot::Main, 1)),
            Some(("aux_pod", SkillSlot::Main, 2)),
        )
    );
    assert!(sim.actors[&b].skills.main.joined(1).is_none());
    assert_eq!(
        sim.actors[&b]
            .skills
            .main
            .joined(2)
            .map(|j| j.slot_id.as_str()),
        Some("aux_pod")
    );
    let by_slot: Vec<(usize, i32)> = sim.actors[&b]
        .slot_weapons(sim.extra_skills.get(&b).map(Vec::as_slice))
        .into_iter()
        .map(|(s, w)| (s, w.weapon_index))
        .collect();
    assert_eq!(
        by_slot,
        vec![(0, 0), (0, 1), (1, 2), (1, 3), (2, 4), (2, 5)]
    );

    sim.on_behaviors_slot_blow_committed(b, SkillSlot::Main, 0)
        .unwrap();
    assert_eq!(sim.actors[&b].visibility, Visibility::Normal);
    sim.on_behaviors_slot_blow_committed(b, SkillSlot::Main, 2)
        .unwrap();
    assert_eq!(sim.actors[&b].visibility, Visibility::Stealth);
    let main_ref = SkillRef::main(FightActorRef::Unit(b));
    sim.skill_mut(main_ref).group_skill_mut(2).perform_count = 1;
    sim.notify_slot_cycle_completed(main_ref, 2, 0, &mut Vec::new())
        .unwrap();
    assert_ne!(sim.actors[&b].skills.main.state, SkillState::Lock);
    assert_eq!(
        sim.actors[&b].skills.main.group_skill(2).state,
        SkillState::Lock
    );
}

#[test]
fn merged_heal_self_covers_normal_anti_heal_full_hp_forced_and_high_max_life() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| rules.units.get_mut("guardian").unwrap().max_life = 1_200_000_000)
        .behavior_tech(
            "guardian",
            "normal_heal",
            r#"{"initial":"r","states":{"r":{}},"transitions":[{"from":"r","on":"on_late_healing_tick","actions":[{"kind":"heal_self","life_rate":0.25}],"to":"r"}]}"#,
        )
        .behavior_tech(
            "guardian",
            "forced_restore",
            r#"{"initial":"r","states":{"r":{}},"transitions":[{"from":"r","on":"on_late_healing_tick","actions":[{"kind":"heal_self","life_rate":1,"ignore_disable":true}],"to":"r"}]}"#,
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["normal_heal"])
        .blue("guardian", 0, -40)
        .red("sniper", 0, -200)
        .sim(&catalog);
    let id = unit_on(&sim, 0);
    sim.actors.get_mut(&id).unwrap().life = 100_000_000;
    let mut events = Vec::new();
    sim.step_late_healing_behaviors(&mut events).unwrap();
    assert_eq!(sim.actors[&id].life, 400_000_000);
    assert_eq!(events.len(), 1);
    sim.actors.get_mut(&id).unwrap().life = 1_200_000_000;
    events.clear();
    sim.step_late_healing_behaviors(&mut events).unwrap();
    assert_eq!(events.len(), 0);
    sim.actors.get_mut(&id).unwrap().life = 100_000_000;
    sim.damage_rules.recover_disabled_units.insert(id);
    sim.step_late_healing_behaviors(&mut events).unwrap();
    assert_eq!(sim.actors[&id].life, 100_000_000);
    assert_eq!(events.len(), 0);

    let mut sim_forced = LayoutDraft::new()
        .blue_tech("guardian", &["forced_restore"])
        .blue("guardian", 0, -40)
        .red("sniper", 0, -200)
        .sim(&catalog);
    let fid = unit_on(&sim_forced, 0);
    sim_forced.actors.get_mut(&fid).unwrap().life = 100;
    sim_forced.damage_rules.recover_disabled_units.insert(fid);
    let mut forced_events = Vec::new();
    sim_forced
        .step_late_healing_behaviors(&mut forced_events)
        .unwrap();
    assert_eq!(sim_forced.actors[&fid].life, 1_200_000_000);
    assert_eq!(forced_events.len(), 0);
}

#[test]
fn dead_allow_dead_timer_cannot_reactivate_or_register_team_anchor_or_unlock_weapons() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "guardian",
        "probe",
        r#"{"initial":"waiting","emp_policy":"explicit","states":{"waiting":{},"armed":{"overlays":[{"type":"team_anchor"}]}},"transitions":[{"from":"waiting","on":"on_fight_start","actions":[{"kind":"schedule_timer","delay":1,"allow_dead":true}],"to":"waiting"},{"from":"waiting","on":"on_timer_fired","actions":[{"kind":"set_physical_domain","domain":"opposite"},{"kind":"unlock_slot","slot":"main"}],"to":"armed"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["probe"])
        .blue("guardian", 0, -40)
        .red("sniper", 0, -200)
        .sim(&catalog);
    let id = unit_on(&sim, 0);
    let idx = sim.behaviors.instances[&id]
        .iter()
        .position(|i| i.active_timer.is_some())
        .unwrap();
    let (timer, due, _) = sim.behaviors.instances[&id][idx].active_timer.unwrap();

    sim.actors
        .get_mut(&id)
        .unwrap()
        .skills
        .lock_slot(SkillSlot::Main);
    sim.actors.get_mut(&id).unwrap().life = 0;
    sim.on_behaviors_unit_dead(id).unwrap();
    assert!(!sim.behaviors.instances[&id][idx].is_active());

    sim.step_behavior_timer(id, idx, timer, due).unwrap();
    assert_eq!(sim.actors[&id].domain, UnitDomain::Air);
    assert!(!sim.behaviors.instances[&id][idx].is_active());
    assert!(!sim.behaviors.anchor_teams.contains_key(&(id, idx)));
    assert_eq!(sim.actors[&id].skills.main.state, SkillState::Lock);
}

#[test]
fn on_death_overlay_transition_withdraws_stats_before_rebirth_and_applies_preserved_death_stats() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech(
            "guardian",
            "entrench",
            r#"{"initial":"unlisted","emp_policy":"explicit","states":{"unlisted":{},"entrenched":{"overlays":[{"type":"stat_modifiers","max_life_rate":0.7,"attack_range_add":30}]}},"transitions":[{"from":"unlisted","on":"on_fight_start","to":"entrenched"},{"from":"unlisted","on":"on_unit_joined","to":"entrenched"},{"from":"entrenched","on":"on_death","to":"unlisted"}]}"#,
        )
        .rules_mut(|rules| {
            let eq = rules.equipments.get_mut("vital_core").unwrap();
            eq.effects = vec![
                mechcore_modpack::testing::decode_rule(
                    r#"{"type":"behavior","initial":"anchored","emp_policy":"explicit","states":{"anchored":{"overlays":[{"type":"stat_modifiers","damage_rate":0.5},{"type":"team_anchor"}]},"detached":{},"collapsed":{"overlays":[{"type":"stat_modifiers","damage_rate":0.5}]}},"transitions":[{"from":"anchored","on":"on_team_changed","to":"detached"},{"from":"detached","on":"on_death","to":"collapsed"}]}"#,
                )
                .unwrap(),
            ];
        });
    let catalog = draft.compile();

    // 1. Outgoing `entrenched -> unlisted` on death must withdraw stat overlays cleanly
    // so rebirth does not stack a second copy of `+70% max_life` / `+30m range`.
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["entrench"])
        .blue("guardian", 0, -40)
        .red("sniper", 0, -200)
        .sim(&catalog);
    let id = unit_on(&sim, 0);
    let boosted_life = sim.actors[&id].stats.max_life();
    let boosted_range = sim.main_attack_range(id);
    assert_eq!(boosted_life, 42_499);
    assert_eq!(boosted_range, 140_000);

    sim.actors.get_mut(&id).unwrap().life = 0;
    sim.on_behaviors_unit_dead(id).unwrap();
    assert_eq!(sim.actors[&id].stats.max_life(), 25_000);
    assert_eq!(sim.main_attack_range(id), 110_000);

    sim.actors.get_mut(&id).unwrap().life = 25_000;
    sim.on_behaviors_unit_reborn(id).unwrap();
    assert_eq!(sim.actors[&id].stats.max_life(), boosted_life);
    assert_eq!(sim.main_attack_range(id), boosted_range);

    // 2. Equipment `detached -> collapsed` on death must apply death-state stat overlays
    // before non-stat retraction preserves them for in-flight projectiles.
    let mut eq_sim = LayoutDraft::new()
        .blue_opts("guardian", 0, -40, "equipments: [vital_core]")
        .red("sniper", 0, -200)
        .sim(&catalog);
    let eq_id = unit_on(&eq_sim, 0);
    let dmg = |sim: &crate::fight::Simulation| {
        sim.actors[&eq_id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
    };
    let base_damage = 2_500;
    assert_eq!(dmg(&eq_sim), 3_750);
    eq_sim.on_behaviors_team_changed(eq_id).unwrap();
    assert_eq!(dmg(&eq_sim), base_damage);
    eq_sim.actors.get_mut(&eq_id).unwrap().life = 0;
    eq_sim.on_behaviors_unit_dead(eq_id).unwrap();
    assert_eq!(dmg(&eq_sim), 3_750);
    assert!(!eq_sim.behaviors.instances[&eq_id][0].is_active());
    assert!(eq_sim.behaviors.anchor_teams.is_empty());
}

#[test]
fn unit_slot_reloading_guard_detects_interrupted_reload_state() {
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "guardian",
        "mag_probe",
        r#"{"initial":"reloading","states":{"reloading":{}},"transitions":[{"from":"reloading","on":"on_slot_pre_update","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"not","guard":{"kind":"slot_reloading"}}]},"actions":[{"kind":"set_counter","value":99},{"kind":"begin_slot_reload","slot":"main"}],"to":"reloading"},{"from":"reloading","on":"on_slot_pre_update","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"slot_reloading"}]},"actions":[{"kind":"add_counter","by":-1}],"to":"reloading"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["mag_probe"])
        .blue("guardian", 0, -40)
        .red("sniper", 0, -200)
        .sim(&catalog);
    let id = unit_on(&sim, 0);

    // Initially `Idle` (`!slot_reloading`): restarts counter to 99 and enters `Reloading`.
    assert!(
        sim.on_behaviors_slot_pre_update(id, SkillSlot::Main, 0)
            .unwrap()
    );
    assert_eq!(sim.actors[&id].skills.main.state, SkillState::Reloading);
    assert_eq!(sim.behaviors.instances[&id][0].counter, 99);

    // While `Reloading` (`slot_reloading`): decrements counter without re-triggering restart.
    assert!(
        !sim.on_behaviors_slot_pre_update(id, SkillSlot::Main, 0)
            .unwrap()
    );
    assert_eq!(sim.behaviors.instances[&id][0].counter, 98);
}

#[test]
fn reborn_equipment_behavior_withdraws_preserved_death_stats_without_doubling_or_leaking() {
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            rules
                .units
                .get_mut("guardian")
                .unwrap()
                .skill_slots
                .insert(
                    "aux_pod".to_owned(),
                    mechcore_modpack::testing::decode_rule(
                        r#"{"order":1,"unlock":{"tech":"aux_pod"},"scheduling":"independent","mounts":[0],"targets":"ground","range":100,"attack_half_angle":360,"timing":{"interval":2.0},"delivery":{"type":"projectile","speed":200},"damage":500}"#,
                    )
                    .unwrap(),
                );
            rules.equipments.get_mut("vital_core").unwrap().effects = vec![
                mechcore_modpack::testing::decode_rule(
                    r#"{"type":"behavior","initial":"anchored","emp_policy":"explicit","states":{"anchored":{"overlays":[{"type":"stat_modifiers","max_life_rate":1.0,"damage_rate":0.5},{"type":"team_anchor"}]},"collapsed":{"overlays":[{"type":"stat_modifiers","max_life_rate":1.0,"damage_rate":0.5}]}},"transitions":[{"from":"anchored","on":"on_death","to":"collapsed"}]}"#,
                )
                .unwrap(),
            ];
            rules.equipments.get_mut("range_optic").unwrap().effects = vec![
                mechcore_modpack::testing::decode_rule(
                    r#"{"type":"behavior","initial":"waiting","emp_policy":"explicit","states":{"waiting":{},"collapsed":{"overlays":[{"type":"stat_modifiers","damage_rate":0.5}]}},"transitions":[{"from":"waiting","on":"on_death","to":"collapsed"}]}"#,
                )
                .unwrap(),
            ];
        })
        .tech("guardian", "aux_pod", Vec::new());
    let catalog = draft.compile();
    let stats_of = |s: &crate::fight::Simulation, id: u64| {
        let src = crate::data::OverlaySource::Behavior {
            unit_id: id,
            instance_index: 0,
        };
        let extra_cnt = s.extra_skills[&id][0]
            .skill_corrections
            .iter()
            .filter(|e| e.source == src)
            .count();
        (
            s.actors[&id].stats.max_life(),
            s.actors[&id]
                .stats
                .attack_damage_against(UnitDomain::Ground),
            extra_cnt,
        )
    };

    // 1. Stats on both `anchored` and `collapsed` must not double-apply on rebirth.
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["aux_pod"])
        .blue_opts("guardian", 0, -40, "equipments: [vital_core]")
        .red("sniper", 0, -200)
        .sim(&catalog);
    let id = unit_on(&sim, 0);
    assert_eq!(stats_of(&sim, id), (50_000, 3_750, 1));
    sim.actors.get_mut(&id).unwrap().life = 0;
    sim.on_behaviors_unit_dead(id).unwrap();
    assert_eq!(stats_of(&sim, id), (50_000, 3_750, 1));
    sim.actors.get_mut(&id).unwrap().life = sim.actors[&id].stats.max_life();
    sim.on_behaviors_unit_reborn(id).unwrap();
    assert_eq!(stats_of(&sim, id), (50_000, 3_750, 1));
    assert_eq!(sim.actors[&id].life, 50_000);

    // 2. Empty `initial` state must withdraw preserved death-state stats on rebirth (no leak).
    let mut leak_sim = LayoutDraft::new()
        .blue_tech("guardian", &["aux_pod"])
        .blue_opts("guardian", 0, -40, "equipments: [range_optic]")
        .red("sniper", 0, -200)
        .sim(&catalog);
    let lid = unit_on(&leak_sim, 0);
    assert_eq!(stats_of(&leak_sim, lid), (25_000, 2_500, 0));
    leak_sim.actors.get_mut(&lid).unwrap().life = 0;
    leak_sim.on_behaviors_unit_dead(lid).unwrap();
    assert_eq!(stats_of(&leak_sim, lid), (25_000, 3_750, 1));
    leak_sim.actors.get_mut(&lid).unwrap().life = 25_000;
    leak_sim.on_behaviors_unit_reborn(lid).unwrap();
    assert_eq!(stats_of(&leak_sim, lid), (25_000, 2_500, 0));
}

#[test]
fn named_locals_have_independent_storage_saturate_and_preview_without_advancing() {
    use mechcore_modpack::behaviors::{Arithmetic, LocalType, Operand};
    for width in [3, 7] {
        let mut locals = super::Locals::new(width);
        let last = width - 1;
        locals.assign(last, &Operand::Constant(i64::from(i32::MAX)));
        let add = Operand::Binary(
            Arithmetic::Add,
            LocalType::Integer,
            Box::new(Operand::Slot(last)),
            Box::new(Operand::Constant(1)),
        );
        assert_eq!(locals.eval(&add), i64::from(i32::MAX));
        assert_eq!(
            locals.eval(&Operand::Next(0)),
            super::NATIVE_LOGIC_DELTA_Q32
        );
        assert_eq!(locals.get(0), 0);
        locals.assign(0, &Operand::Next(0));
        assert_eq!(locals.get(0), super::NATIVE_LOGIC_DELTA_Q32);
        locals.clear();
        assert_eq!((locals.get(0), locals.get(last)), (0, 0));
    }
}
