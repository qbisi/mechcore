use std::{path::Path, sync::OnceLock};

use mechcore_mcfr::Recording;
use mechcore_modpack::{
    ModPack,
    behaviors::{
        BehaviorActionSpec, BehaviorEffect, BehaviorEmpPolicy, BehaviorGuardSpec, BehaviorHook,
        BehaviorMachineSpec, BehaviorOverlaySpec, BehaviorStatOverlaySpec, BehaviorStateSpec,
        BehaviorTransitionSpec, CompareOp, TransitionFrom,
    },
    pack_rules,
};

use crate::{
    Record, SimulationCatalog, SimulationOptions,
    fight::{Simulation, math::space_to_q32},
    layout::prepare,
    rules::UnitDomain,
};

fn reference_pack() -> &'static ModPack {
    static PACK: OnceLock<ModPack> = OnceLock::new();
    PACK.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        ModPack::load(dir).expect("load reference pack")
    })
}

fn reference_catalog() -> &'static SimulationCatalog {
    static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        SimulationCatalog::from_pack(reference_pack()).expect("compile reference catalog")
    })
}

fn build_sim(catalog: &SimulationCatalog, yaml: &[u8]) -> Simulation {
    let parsed = catalog
        .document
        .parse_layout_yaml(yaml)
        .expect("parse layout");
    let (seed, compiled, _) = prepare(parsed, catalog).expect("compile layout");
    let mut sim = Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
        .expect("init sim");
    sim.prepare_and_enter_fight().expect("enter fight");
    sim
}

#[test]
fn dynamic_rvo_spacing_behavior_widens_advancing_squad_and_skips_travelling() {
    let sim = reference_catalog();
    let x_spread = |with_tech: bool, travelling: bool, sample_tick: u32| {
        let tech_line = if with_tech {
            "  techs: {trooper: [wide_formation]}\n"
        } else {
            ""
        };
        let pos = if travelling {
            "position: {x: -330, y: 45}, travelling: true"
        } else {
            "position: {x: 5, y: -110}"
        };
        let yaml = format!(
            "kind: layout\nround: 2\nseed: 42\nblue:\n{tech_line}  units: [{{name: trooper, index: 0, {pos}}}]\nred:\n  units: [{{name: brawler, index: 0, position: {{x: 5, y: -115}}}}]\n"
        );
        let rec = crate::simulate(
            sim,
            &sim.document.parse_layout_yaml(yaml.as_bytes()).unwrap(),
            Record::Memory,
            &SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap();
        let state = rec.state(sample_tick.min(rec.terminal_tick())).unwrap();
        let xs: Vec<i64> = state
            .live_units
            .iter()
            .filter(|u| u.team_id == 0)
            .map(|u| u.position.x)
            .collect();
        *xs.iter().max().unwrap() - *xs.iter().min().unwrap()
    };

    let base_spread = x_spread(false, false, 60);
    let wide_spread = x_spread(true, false, 60);
    assert!(
        wide_spread > base_spread,
        "expected dynamic_rvo_spacing behavior to widen advancing squad ({wide_spread} vs {base_spread})"
    );
    // Travelling squad does not join RvoTeamGroup -> identical spread to baseline.
    assert_eq!(x_spread(true, true, 200), x_spread(false, true, 200));
}

#[test]
fn reversible_stat_modifiers_overlay_applies_and_restores_bit_identical_stats() {
    let sim_cat = reference_catalog();
    // Blue brawler starts far from red guardian (> 25m), then approaches within 25m
    // where `close_quarters_stance` applies (+50% damage, +4 m/s speed); once the
    // target dies or fight ends, stats retract bit-identically.
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [close_quarters_stance]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -85}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
";
    let mut sim = build_sim(sim_cat, yaml);
    let brawler_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let base_speed = sim.actors[&brawler_id].stats.move_speed_q32();
    let base_damage = sim.actors[&brawler_id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    let base_max_life = sim.actors[&brawler_id].stats.max_life();

    let mut observed_boosted = false;
    for tick in 1..=300 {
        let _ = sim.step(tick).unwrap();
        if sim.actors[&brawler_id].alive()
            && sim.actors[&brawler_id].stats.move_speed_q32() == base_speed + (4_i64 << 32)
        {
            assert!(
                sim.actors[&brawler_id]
                    .stats
                    .attack_damage_against(UnitDomain::Ground)
                    > base_damage
            );
            observed_boosted = true;
            break;
        }
    }
    assert!(observed_boosted, "brawler never entered engaged stance");

    // Retract via fight-ending + fight-end hooks and assert bit-exact stat restoration.
    sim.on_behaviors_fight_ending().unwrap();
    sim.on_behaviors_fight_end().unwrap();
    assert_eq!(sim.actors[&brawler_id].stats.move_speed_q32(), base_speed);
    assert_eq!(
        sim.actors[&brawler_id]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        base_damage
    );
    assert_eq!(sim.actors[&brawler_id].stats.max_life(), base_max_life);
}

fn make_emp_policy_tech(policy: BehaviorEmpPolicy) -> pack_rules::TechSpec {
    let mut states = std::collections::BTreeMap::new();
    for (name, speed_add) in [("idle", 1.0), ("active", 5.0), ("emp_fallback", 9.0)] {
        states.insert(
            name.to_owned(),
            BehaviorStateSpec {
                overlays: vec![BehaviorOverlaySpec::StatModifiers(Box::new(
                    BehaviorStatOverlaySpec {
                        move_speed_add: Some(speed_add.into()),
                        ..BehaviorStatOverlaySpec::default()
                    },
                ))],
                on_enter: Vec::new(),
            },
        );
    }
    let mut transitions = vec![BehaviorTransitionSpec {
        from: TransitionFrom::Single("idle".to_owned()),
        on: BehaviorHook::OnPreStep.into(),
        guard: Some(BehaviorGuardSpec::HasLockTarget {}),
        actions: Vec::new(),
        to: "active".to_owned(),
    }];
    if policy == BehaviorEmpPolicy::Explicit {
        transitions.push(BehaviorTransitionSpec {
            from: TransitionFrom::Single("*".to_owned()),
            on: BehaviorHook::OnEmpDisabled.into(),
            guard: Some(BehaviorGuardSpec::EmpDisabled {}),
            actions: Vec::new(),
            to: "emp_fallback".to_owned(),
        });
        transitions.push(BehaviorTransitionSpec {
            from: TransitionFrom::Single("emp_fallback".to_owned()),
            on: BehaviorHook::OnEmpEnabled.into(),
            guard: None,
            actions: Vec::new(),
            to: "active".to_owned(),
        });
    }
    pack_rules::TechSpec {
        supply: 100,
        emp_immune: false,
        deferred: false,
        init_order: None,
        effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
            BehaviorMachineSpec {
                initial: "idle".to_owned(),
                emp_policy: policy,
                start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                states,
                transitions,
            },
        ))],
    }
}

#[test]
fn emp_policies_suspend_reset_and_explicit_behave_deterministically() {
    let mut pack = reference_pack().clone();
    let sniper_techs = &mut std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("sniper")
        .unwrap()
        .technologies;
    sniper_techs.insert(
        "emp_suspend".to_owned(),
        make_emp_policy_tech(BehaviorEmpPolicy::Suspend),
    );
    sniper_techs.insert(
        "emp_reset".to_owned(),
        make_emp_policy_tech(BehaviorEmpPolicy::Reset),
    );
    sniper_techs.insert(
        "emp_explicit".to_owned(),
        make_emp_policy_tech(BehaviorEmpPolicy::Explicit),
    );

    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let base_speed = space_to_q32(catalog.config.units.get("sniper").unwrap().move_speed());

    let run_case = |tech: &str| {
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 42\nblue:\n  techs: {{sniper: [{tech}]}}\n  units: [{{name: sniper, index: 0, position: {{x: 0, y: -50}}}}]\nred:\n  units: [{{name: guardian, index: 0, position: {{x: 0, y: -50}}}}]\n"
        );
        let mut sim = build_sim(&catalog, yaml.as_bytes());
        let id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        assert_eq!(
            sim.actors[&id].stats.move_speed_q32(),
            base_speed + (1_i64 << 32)
        );
        let _ = sim.step(1).unwrap();
        assert_eq!(
            sim.actors[&id].stats.move_speed_q32(),
            base_speed + (5_i64 << 32)
        );
        (sim, id)
    };

    // 1. Suspend: retracts overlays (+0), preserves `active` state, restores +5 m/s on release.
    let (mut sim, id) = run_case("emp_suspend");
    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(
        sim.actors[&id].stats.move_speed_q32(),
        base_speed + (5_i64 << 32)
    );

    // 2. Reset: retracts overlays (+0), resets to `idle` (`counter = 0`, `timer_q32 = 0`),
    //    re-applies `idle` (+1 m/s) immediately upon release before next tick.
    let (mut sim, id) = run_case("emp_reset");
    {
        let inst = &mut sim.behaviors.instances.get_mut(&id).unwrap()[0];
        inst.counter = 7;
        inst.timer_q32 = 1234;
    }
    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
    assert_eq!(sim.behaviors.instances[&id][0].counter, 0);
    assert_eq!(sim.behaviors.instances[&id][0].timer_q32, 0);
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(
        sim.actors[&id].stats.move_speed_q32(),
        base_speed + (1_i64 << 32)
    );

    // 3. Explicit: transitions immediately to `emp_fallback` (+9 m/s) on OnEmpDisabled,
    //    then back to `active` (+5 m/s) on OnEmpEnabled.
    let (mut sim, id) = run_case("emp_explicit");
    sim.set_tech_disabled(id, true).unwrap();
    assert_eq!(
        sim.actors[&id].stats.move_speed_q32(),
        base_speed + (9_i64 << 32)
    );
    sim.set_tech_disabled(id, false).unwrap();
    assert_eq!(
        sim.actors[&id].stats.move_speed_q32(),
        base_speed + (5_i64 << 32)
    );

    // 4. Death hook deactivates instance and retracts active overlays cleanly.
    sim.on_behaviors_unit_dead(id).unwrap();
    assert_eq!(sim.actors[&id].stats.move_speed_q32(), base_speed);
    assert!(!sim.behaviors.instances[&id][0].is_active());
}

#[test]
fn conflicting_simultaneous_rvo_team_radius_overlays_fail_closed() {
    let mut pack = reference_pack().clone();
    let make_rvo_tech = |radius: f64| pack_rules::TechSpec {
        supply: 100,
        emp_immune: false,
        deferred: false,
        init_order: None,
        effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
            BehaviorMachineSpec {
                initial: "spread".to_owned(),
                emp_policy: BehaviorEmpPolicy::Suspend,
                start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                states: std::collections::BTreeMap::from([(
                    "spread".to_owned(),
                    BehaviorStateSpec {
                        overlays: vec![BehaviorOverlaySpec::RvoTeamRadius {
                            radius: radius.into(),
                        }],
                        on_enter: Vec::new(),
                    },
                )]),
                transitions: vec![BehaviorTransitionSpec {
                    from: TransitionFrom::Single("spread".to_owned()),
                    on: BehaviorHook::OnPostMove.into(),
                    guard: Some(BehaviorGuardSpec::LockTargetEdgeDistance {
                        op: CompareOp::Lt,
                        value: 0.0.into(),
                    }),
                    actions: Vec::new(),
                    to: "spread".to_owned(),
                }],
            },
        ))],
    };
    let techs = &mut std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("trooper")
        .unwrap()
        .technologies;
    techs.insert("rvo_a".to_owned(), make_rvo_tech(4.0));
    techs.insert("rvo_b".to_owned(), make_rvo_tech(5.0));

    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {trooper: [rvo_a, rvo_b]}
  units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]
red:
  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]
";
    let layout = catalog.document.parse_layout_yaml(yaml).unwrap();
    let err = crate::simulate(
        &catalog,
        &layout,
        Record::Hash,
        &SimulationOptions::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("conflicting simultaneous rvo_team_radius"),
        "{err}"
    );
}

#[test]
fn dynamic_max_life_overflow_fails_closed_without_panic() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "overflow_life".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    BehaviorMachineSpec {
                        initial: "idle".to_owned(),
                        emp_policy: BehaviorEmpPolicy::Suspend,
                        start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                        states: std::collections::BTreeMap::from([
                            ("idle".to_owned(), BehaviorStateSpec::default()),
                            (
                                "giant".to_owned(),
                                BehaviorStateSpec {
                                    overlays: vec![BehaviorOverlaySpec::StatModifiers(Box::new(
                                        BehaviorStatOverlaySpec {
                                            max_life_rate: Some(1_000_000.0.into()),
                                            ..BehaviorStatOverlaySpec::default()
                                        },
                                    ))],
                                    on_enter: Vec::new(),
                                },
                            ),
                        ]),
                        transitions: vec![BehaviorTransitionSpec {
                            from: TransitionFrom::Single("idle".to_owned()),
                            on: BehaviorHook::OnPreStep.into(),
                            guard: Some(BehaviorGuardSpec::Always {}),
                            actions: Vec::new(),
                            to: "giant".to_owned(),
                        }],
                    },
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [overflow_life]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let layout = catalog.document.parse_layout_yaml(yaml).unwrap();
    let err = crate::simulate(
        &catalog,
        &layout,
        Record::Memory,
        &SimulationOptions::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("outside i32 range"), "{err}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn state_transition_preserves_exact_hp_and_guards_track_held_lock_target() {
    let mut pack = reference_pack().clone();
    let make_stance = |speed: f64| BehaviorStateSpec {
        overlays: vec![BehaviorOverlaySpec::StatModifiers(Box::new(
            BehaviorStatOverlaySpec {
                max_life_rate: Some(0.5.into()),
                move_speed_add: Some(speed.into()),
                ..BehaviorStatOverlaySpec::default()
            },
        ))],
        on_enter: Vec::new(),
    };
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("trooper")
        .unwrap()
        .technologies
        .insert(
            "same_hp_swap".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    BehaviorMachineSpec {
                        initial: "stance_a".to_owned(),
                        emp_policy: BehaviorEmpPolicy::Suspend,
                        start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                        states: std::collections::BTreeMap::from([
                            ("stance_a".to_owned(), make_stance(1.0)),
                            ("stance_b".to_owned(), make_stance(2.0)),
                        ]),
                        transitions: vec![BehaviorTransitionSpec {
                            from: TransitionFrom::Single("stance_a".to_owned()),
                            on: BehaviorHook::OnPreStep.into(),
                            guard: Some(BehaviorGuardSpec::Always {}),
                            actions: Vec::new(),
                            to: "stance_b".to_owned(),
                        }],
                    },
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {trooper: [same_hp_swap]}
  units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    // Trooper base max_life = 200; stance_a applies +50% => max_life = 300.
    // Set damaged HP = 149; atomic swap stance_a -> stance_b must keep 149 (not 148).
    assert_eq!(sim.actors[&blue_id].stats.max_life(), 300);
    sim.actors.get_mut(&blue_id).unwrap().life = 149;
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(sim.actors[&blue_id].stats.max_life(), 300);
    assert_eq!(sim.actors[&blue_id].life, 149);

    // Guards evaluate against the currently held `mech_lock()` (including same-tick
    // dead targets before lock clear, matching `life-rates-multiply-in-turn.yaml`),
    // and evaluate false once the lock is cleared.
    let dist_guard = mechcore_modpack::CompiledGuard::LockTargetEdgeDistance {
        op: CompareOp::Ge,
        value_q32: 0,
    };
    sim.actors.get_mut(&red_id).unwrap().life = 0;
    let inst = sim.behaviors.instances[&blue_id][0].clone();
    assert!(sim.eval_behavior_guard(
        blue_id,
        &inst,
        super::BehaviorHookContext::None,
        &mechcore_modpack::CompiledGuard::HasLockTarget
    ));
    assert!(sim.eval_behavior_guard(
        blue_id,
        &inst,
        super::BehaviorHookContext::None,
        &dist_guard
    ));

    sim.actors
        .get_mut(&blue_id)
        .unwrap()
        .skills
        .main
        .drop_lock();
    assert!(!sim.eval_behavior_guard(
        blue_id,
        &inst,
        super::BehaviorHookContext::None,
        &mechcore_modpack::CompiledGuard::HasLockTarget
    ));
    assert!(!sim.eval_behavior_guard(
        blue_id,
        &inst,
        super::BehaviorHookContext::None,
        &dist_guard
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn charged_damage_reduction_fsm_depletes_same_tick_and_emp_preserves_charges() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "reactive_plates".to_owned(),
            pack_rules::TechSpec {
                supply: 150,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    BehaviorMachineSpec {
                        initial: "charged".to_owned(),
                        emp_policy: BehaviorEmpPolicy::Suspend,
                        start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                        states: std::collections::BTreeMap::from([
                            (
                                "charged".to_owned(),
                                BehaviorStateSpec {
                                    overlays: vec![BehaviorOverlaySpec::StatModifiers(Box::new(
                                        BehaviorStatOverlaySpec {
                                            amplify_damage_rate: Some((-0.8).into()),
                                            ..BehaviorStatOverlaySpec::default()
                                        },
                                    ))],
                                    on_enter: vec![BehaviorActionSpec::SetCounter {
                                        value: 2.into(),
                                    }],
                                },
                            ),
                            ("depleted".to_owned(), BehaviorStateSpec::default()),
                        ]),
                        transitions: vec![
                            BehaviorTransitionSpec {
                                from: TransitionFrom::Single("charged".to_owned()),
                                on: BehaviorHook::OnDamaged.into(),
                                guard: Some(BehaviorGuardSpec::Counter {
                                    op: CompareOp::Le,
                                    value: 1.into(),
                                }),
                                actions: vec![BehaviorActionSpec::SetCounter { value: 0.into() }],
                                to: "depleted".to_owned(),
                            },
                            BehaviorTransitionSpec {
                                from: TransitionFrom::Single("charged".to_owned()),
                                on: BehaviorHook::OnDamaged.into(),
                                guard: Some(BehaviorGuardSpec::Counter {
                                    op: CompareOp::Gt,
                                    value: 1.into(),
                                }),
                                actions: vec![BehaviorActionSpec::AddCounter { by: (-1).into() }],
                                to: "charged".to_owned(),
                            },
                        ],
                    },
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [reactive_plates]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    // Active -0.8 damage-taken rate gives 0.2x damage (1000 -> ~200 under Q32 truncation).
    let reduced = sim.actors[&blue_id]
        .stats
        .apply_damage_taken_rate(1_000, false)
        .unwrap()
        .1;
    assert!((199..=200).contains(&reduced), "got {reduced}");

    // First hit consumes 1 charge (2 -> 1), remains in `charged`.
    sim.on_behaviors_unit_damaged(blue_id).unwrap();
    assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 1);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1_000, false)
            .unwrap()
            .1,
        reduced
    );

    // EMP suspends overlay while preserving counter == 1, then restores overlay.
    sim.set_tech_disabled(blue_id, true).unwrap();
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1_000, false)
            .unwrap()
            .1,
        1_000
    );
    assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 1);
    sim.set_tech_disabled(blue_id, false).unwrap();
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1_000, false)
            .unwrap()
            .1,
        reduced
    );

    // Second hit consumes last charge (1 -> 0) and IMMEDIATELY drops -0.8 overlay.
    sim.on_behaviors_unit_damaged(blue_id).unwrap();
    assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 0);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1_000, false)
            .unwrap()
            .1,
        1_000
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn hit_counter_spawn_shield_fsm_spawns_temporary_shield_on_linear_schedule() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "accum_dome".to_owned(),
            pack_rules::TechSpec {
                supply: 250,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    BehaviorMachineSpec {
                        initial: "charging".to_owned(),
                        emp_policy: BehaviorEmpPolicy::Suspend,
                        start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                        states: std::collections::BTreeMap::from([
                            (
                                "charging".to_owned(),
                                BehaviorStateSpec {
                                    overlays: Vec::new(),
                                    on_enter: vec![BehaviorActionSpec::SetCounter {
                                        value: 2.into(),
                                    }],
                                },
                            ),
                            ("exhausted".to_owned(), BehaviorStateSpec::default()),
                        ]),
                        transitions: vec![
                            BehaviorTransitionSpec {
                                from: TransitionFrom::Single("charging".to_owned()),
                                on: BehaviorHook::OnPrimaryHit.into(),
                                guard: Some(BehaviorGuardSpec::All {
                                    guards: vec![
                                        BehaviorGuardSpec::Counter {
                                            op: CompareOp::Le,
                                            value: 1.into(),
                                        },
                                        BehaviorGuardSpec::Cycles {
                                            op: CompareOp::Lt,
                                            value: 2.into(),
                                        },
                                    ],
                                }),
                                actions: vec![
                                    BehaviorActionSpec::SpawnTemporaryShield {
                                        radius: 40.0.into(),
                                        energy: pack_rules::ScalarOrByLevel::ByLevel(vec![
                                            1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000, 8_000,
                                            9_000,
                                        ])
                                        .into(),
                                    },
                                    BehaviorActionSpec::AddCycles { by: 1.into() },
                                    BehaviorActionSpec::SetCounterLinear {
                                        base: 2.into(),
                                        step: 3.into(),
                                    },
                                ],
                                to: "charging".to_owned(),
                            },
                            BehaviorTransitionSpec {
                                from: TransitionFrom::Single("charging".to_owned()),
                                on: BehaviorHook::OnPrimaryHit.into(),
                                guard: Some(BehaviorGuardSpec::All {
                                    guards: vec![
                                        BehaviorGuardSpec::Counter {
                                            op: CompareOp::Gt,
                                            value: 1.into(),
                                        },
                                        BehaviorGuardSpec::Cycles {
                                            op: CompareOp::Lt,
                                            value: 2.into(),
                                        },
                                    ],
                                }),
                                actions: vec![BehaviorActionSpec::AddCounter { by: (-1).into() }],
                                to: "charging".to_owned(),
                            },
                            BehaviorTransitionSpec {
                                from: TransitionFrom::Single("charging".to_owned()),
                                on: BehaviorHook::OnPrimaryHit.into(),
                                guard: Some(BehaviorGuardSpec::Cycles {
                                    op: CompareOp::Ge,
                                    value: 2.into(),
                                }),
                                actions: Vec::new(),
                                to: "exhausted".to_owned(),
                            },
                        ],
                    },
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [accum_dome]}
  units: [{name: guardian, index: 0, level: 2, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    assert_eq!(sim.shields.snapshots().as_slice(), []);

    // Hit 1: counter 2 -> 1, no spawn.
    sim.on_behaviors_primary_hit(blue_id).unwrap();
    assert_eq!(sim.shields.snapshots().as_slice(), []);

    // Hit 2: spawns shield #1 (level 2 -> energy 2000), reloads counter = 2 + 1*3 = 5.
    sim.on_behaviors_primary_hit(blue_id).unwrap();
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 1);
    assert_eq!(
        snaps[0].source_kind,
        mechcore_mcfr::ShieldSourceKind::SpawnedTemporary
    );
    assert_eq!(
        snaps[0].round_policy,
        mechcore_mcfr::ShieldRoundPolicy::DestroyAtRoundEnd
    );
    assert_eq!(snaps[0].energy.maximum, 2_000);
    assert_eq!(snaps[0].radius, 40_i64 << 32);
    assert_eq!(snaps[0].owner, None);
    assert_eq!(sim.behaviors.instances[&blue_id][0].counter, 5);

    // Hits 3..6 decrement 5->4->3->2->1 (no spawn); hit 7 spawns shield #2 and exhausts.
    for _ in 0..4 {
        sim.on_behaviors_primary_hit(blue_id).unwrap();
    }
    assert_eq!(sim.shields.snapshots().len(), 1);
    sim.on_behaviors_primary_hit(blue_id).unwrap();
    assert_eq!(sim.shields.snapshots().len(), 2);

    // Further hits after exhaustion do not spawn past max_spawns = 2.
    for _ in 0..10 {
        sim.on_behaviors_primary_hit(blue_id).unwrap();
    }
    assert_eq!(sim.shields.snapshots().len(), 2);
}

#[test]
#[allow(clippy::too_many_lines)]
fn behavior_spawn_shield_on_initial_enter_and_on_fight_ending_flushes_cleanly() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "lifecycle_shields".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    BehaviorMachineSpec {
                        initial: "opening".to_owned(),
                        emp_policy: BehaviorEmpPolicy::Suspend,
                        start_phase: mechcore_modpack::BehaviorStartPhase::default(),
                        states: std::collections::BTreeMap::from([
                            (
                                "opening".to_owned(),
                                BehaviorStateSpec {
                                    overlays: Vec::new(),
                                    on_enter: vec![BehaviorActionSpec::SpawnTemporaryShield {
                                        radius: 30.0.into(),
                                        energy: pack_rules::ScalarOrByLevel::Scalar(1_000).into(),
                                    }],
                                },
                            ),
                            (
                                "closing".to_owned(),
                                BehaviorStateSpec {
                                    overlays: Vec::new(),
                                    on_enter: vec![BehaviorActionSpec::SpawnTemporaryShield {
                                        radius: 25.0.into(),
                                        energy: pack_rules::ScalarOrByLevel::Scalar(500).into(),
                                    }],
                                },
                            ),
                        ]),
                        transitions: vec![BehaviorTransitionSpec {
                            from: TransitionFrom::Single("opening".to_owned()),
                            on: BehaviorHook::OnFightEnding.into(),
                            guard: None,
                            actions: Vec::new(),
                            to: "closing".to_owned(),
                        }],
                    },
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [lifecycle_shields]}
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -80}}]
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
";
    // Deployment contraption shield (id=1) finalizes before initial behavior on_enter
    // spawns temporary shield (id=2); no panic and both manifest entries are distinct.
    let mut sim = build_sim(&catalog, yaml);
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0].shield_id, 1);
    assert_eq!(
        snaps[0].source_kind,
        mechcore_mcfr::ShieldSourceKind::Contraption
    );
    assert_eq!(snaps[1].shield_id, 2);
    assert_eq!(
        snaps[1].source_kind,
        mechcore_mcfr::ShieldSourceKind::SpawnedTemporary
    );
    assert_eq!(sim.manifest.shields.len(), 2);

    // Kill the red sniper so the next step hits `ready_to_finish()` and fires
    // `on_fight_ending`, flushing the closing `ShieldCreated` event on that tick.
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    sim.actors.get_mut(&red_id).unwrap().life = 0;
    sim.on_actor_dead(red_id);

    let mut closing_event_emitted = false;
    for step in 0..40_u64 {
        let events = sim.step(step).unwrap();
        if events.events.iter().any(|ev| {
            ev.subject
                == Some(mechcore_mcfr::ObjectRef::new(
                    mechcore_mcfr::ObjectKind::Shield,
                    3,
                ))
                && matches!(
                    ev.payload,
                    mechcore_mcfr::EventPayload::ShieldCreated {
                        source_kind: mechcore_mcfr::ShieldSourceKind::SpawnedTemporary,
                        ..
                    }
                )
        }) {
            closing_event_emitted = true;
            break;
        }
    }
    assert!(
        closing_event_emitted,
        "expected on_fight_ending ShieldCreated event to be flushed on terminal tick"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_timer_recovery_and_area_healing_respect_exact_and_fpoint_intervals() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    // Self-recovery: warmup delay -1.0s -> 0.0s (20 ticks), then heal 10% every 0.1s (2 ticks).
    rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "self_repair".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "warmup",
                                "emp_policy": "suspend",
                                "states": {
                                    "warmup": {
                                        "on_enter": [
                                            {"kind": "set_timer", "slot": "delay", "value": -1.0},
                                            {"kind": "set_timer", "slot": "primary", "value": 0.0}
                                        ]
                                    },
                                    "ready": {}
                                },
                                "transitions": [
                                    {
                                        "from": "warmup",
                                        "on": "on_post_deployment_tick",
                                        "guard": {
                                            "kind": "all",
                                            "guards": [
                                                {"kind": "life_below_max"},
                                                {"kind": "timer", "slot": "delay", "op": "ge", "value": 0.0, "after_step": true}
                                            ]
                                        },
                                        "actions": [
                                            {"kind": "advance_timer", "slot": "delay"},
                                            {"kind": "advance_timer", "slot": "primary"}
                                        ],
                                        "to": "ready"
                                    },
                                    {
                                        "from": "warmup",
                                        "on": "on_post_deployment_tick",
                                        "guard": {"kind": "life_below_max"},
                                        "actions": [{"kind": "advance_timer", "slot": "delay"}],
                                        "to": "warmup"
                                    },
                                    {
                                        "from": "ready",
                                        "on": "on_post_deployment_tick",
                                        "guard": {
                                            "kind": "all",
                                            "guards": [
                                                {"kind": "life_below_max"},
                                                {"kind": "timer", "slot": "primary", "op": "ge", "value": 0.1, "after_step": true}
                                            ]
                                        },
                                        "actions": [
                                            {"kind": "set_timer", "slot": "primary", "value": 0.0},
                                            {"kind": "heal_self", "life_rate": 0.1}
                                        ],
                                        "to": "ready"
                                    },
                                    {
                                        "from": "ready",
                                        "on": "on_post_deployment_tick",
                                        "guard": {"kind": "life_below_max"},
                                        "actions": [{"kind": "advance_timer", "slot": "primary"}],
                                        "to": "ready"
                                    }
                                ]
                            }"#,
                        )
                        .expect("parse self_repair machine"),
                    ))],
                },
            );
    // Area healing: exact 3.0s (61 ticks), flat 250 within 100m.
    rules
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "repair_pulse".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "active",
                                "emp_policy": "reset",
                                "states": {
                                    "active": {
                                        "on_enter": [{"kind": "set_timer", "slot": "primary", "value": 0.0}]
                                    }
                                },
                                "transitions": [
                                    {
                                        "from": "active",
                                        "on": "on_late_healing_tick",
                                        "guard": {"kind": "timer", "slot": "primary", "op": "ge", "value": 3.0, "exact": true, "after_step": true},
                                        "actions": [
                                            {"kind": "set_timer", "slot": "primary", "value": 0.0},
                                            {"kind": "heal_area", "range": 100.0, "flat_heal": 250, "max_life_rate": 0.0, "units_only": true, "include_air": true, "include_enemies": false}
                                        ],
                                        "to": "active"
                                    },
                                    {
                                        "from": "active",
                                        "on": "on_late_healing_tick",
                                        "actions": [{"kind": "advance_timer", "slot": "primary"}],
                                        "to": "active"
                                    }
                                ]
                            }"#,
                        )
                        .expect("parse repair_pulse machine"),
                    ))],
                },
            );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [self_repair], sniper: [repair_pulse]}
  units:
    - {name: guardian, index: 0, position: {x: 0, y: -100}}
    - {name: sniper, index: 1, position: {x: 40, y: -100}}
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -300}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let guardian_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0 && a.placement.type_name == "guardian")
        .unwrap()
        .placement
        .unit_id;
    let max_life = sim.actors[&guardian_id].stats.max_life();
    sim.actors.get_mut(&guardian_id).unwrap().life = max_life - 1000;

    // First 20 ticks warm up delay (-1.0 -> 0.0) without healing; tick 21 heals 10%.
    let mut events = Vec::new();
    for _ in 0..20 {
        sim.step_post_deployment_behaviors(&mut events).unwrap();
    }
    assert_eq!(events.as_slice(), []);
    sim.step_post_deployment_behaviors(&mut events).unwrap();
    assert_eq!(events.len(), 1);
    assert!(sim.actors[&guardian_id].life > max_life - 1000);

    // Area healing exact 3.0s threshold: 60 ticks produce nothing, 61st tick heals +250.
    sim.actors.get_mut(&guardian_id).unwrap().life = max_life - 500;
    let mut late_events = Vec::new();
    for _ in 0..60 {
        sim.step_late_healing_behaviors(&mut late_events).unwrap();
    }
    assert_eq!(late_events.as_slice(), []);
    sim.step_late_healing_behaviors(&mut late_events).unwrap();
    assert_eq!(late_events.len(), 1);
    assert_eq!(sim.actors[&guardian_id].life, max_life - 250);
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_visibility_stealth_nested_emp_and_exact_duration_timer_work() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "cloak_trigger".to_owned(),
                pack_rules::TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "pending",
                                "emp_policy": "explicit",
                                "states": {
                                    "pending": {},
                                    "suppressed": {},
                                    "active": {
                                        "overlays": [{"type": "visibility", "visibility": "stealth"}],
                                        "on_enter": [{"kind": "set_timer", "slot": "primary", "value": 0.0}]
                                    },
                                    "spent": {}
                                },
                                "transitions": [
                                    {"from": "pending", "on": "on_damaged", "guard": {"kind": "life_ratio", "op": "le", "value": 0.5}, "to": "active"},
                                    {"from": "pending", "on": "on_emp_disabled", "actions": [{"kind": "set_counter", "value": 1}], "to": "suppressed"},
                                    {"from": "suppressed", "on": "on_emp_enabled", "guard": {"kind": "all", "guards": [{"kind": "counter", "op": "le", "value": 1}, {"kind": "life_ratio", "op": "le", "value": 0.5}]}, "actions": [{"kind": "set_counter", "value": 0}], "to": "active"},
                                    {"from": "suppressed", "on": "on_emp_enabled", "guard": {"kind": "counter", "op": "le", "value": 1}, "actions": [{"kind": "set_counter", "value": 0}], "to": "pending"},
                                    {"from": "active", "on": "on_emp_disabled", "to": "spent"},
                                    {"from": "active", "on": "on_before_repair", "guard": {"kind": "timer", "slot": "primary", "op": "gt", "value": 4.0, "exact": true}, "to": "spent"},
                                    {"from": "active", "on": "on_before_repair", "actions": [{"kind": "advance_timer", "slot": "primary"}], "to": "active"}
                                ]
                            }"#,
                        )
                        .expect("parse cloak machine"),
                    ))],
                },
            );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [cloak_trigger]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -100}}]
red:
  units: [{name: sniper, index: 0, position: {x: 0, y: -300}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let gid = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let max_life = sim.actors[&gid].stats.max_life();

    // EMP suppresses trigger while below half life; clearing EMP activates stealth immediately.
    sim.set_tech_disabled(gid, true).unwrap();
    sim.actors.get_mut(&gid).unwrap().life = max_life / 2;
    sim.on_behaviors_unit_damaged(gid).unwrap();
    assert_eq!(
        sim.actors[&gid].visibility,
        mechcore_mcfr::Visibility::Normal
    );

    sim.set_tech_disabled(gid, false).unwrap();
    assert_eq!(
        sim.actors[&gid].visibility,
        mechcore_mcfr::Visibility::Stealth
    );

    // 81 updates stay in stealth (80*delta <= 4.0s); 82nd update exits to Normal.
    for _ in 0..81 {
        sim.step_before_repair_behaviors().unwrap();
        assert_eq!(
            sim.actors[&gid].visibility,
            mechcore_mcfr::Visibility::Stealth
        );
    }
    sim.step_before_repair_behaviors().unwrap();
    assert_eq!(
        sim.actors[&gid].visibility,
        mechcore_mcfr::Visibility::Normal
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_kill_scaling_wreckage_recycling_detonation_and_team_anchor_collapse_work() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    // Specialist: kill_count_damage_scaling (+10% per kill, retracts on fight end).
    rules.specialists.insert(
            "kill_scaler".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: Some(pack_rules::UnitFilter {
                    units: vec!["brawler".to_owned()],
                    ..pack_rules::UnitFilter::default()
                }),
                deferred: false,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "active",
                            "emp_policy": "explicit",
                            "states": {
                                "active": {
                                    "overlays": [{"type": "scaled_stat_modifiers", "damage_rate_per_counter": 0.1}]
                                }
                            },
                            "transitions": [{
                                "from": "active",
                                "on": "on_hit_target_killed",
                                "actions": [{"kind": "add_counter", "by": 1}],
                                "to": "active"
                            }]
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
    // Tech: wreckage_recycling (split heal within 2s & 50m).
    rules
            .units
            .get_mut("brawler")
            .unwrap()
            .technologies
            .insert(
                "salvage".to_owned(),
                pack_rules::TechSpec {
                    supply: 150,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "tracking",
                                "states": {"tracking": {}},
                                "transitions": [{
                                    "from": "tracking",
                                    "on": "on_hit_target_died",
                                    "guard": {
                                        "kind": "all",
                                        "guards": [
                                            {"kind": "life_below_max"},
                                            {"kind": "hit_context", "max_window": 2.0, "max_distance": 100.0}
                                        ]
                                    },
                                    "actions": [{"kind": "recycle_wreckage_heal"}],
                                    "to": "tracking"
                                }]
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
    // Equipment: team_collapse_on_loss (+100% life, collapses team when last anchor dies or converts).
    rules.equipments.insert(
            "core_anchor".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "anchored",
                            "emp_policy": "explicit",
                            "states": {
                                "anchored": {
                                    "overlays": [
                                        {"type": "stat_modifiers", "max_life_rate": 1.0},
                                        {"type": "team_anchor"}
                                    ]
                                },
                                "detached": {}
                            },
                            "transitions": [
                                {"from": "anchored", "on": "on_death", "actions": [{"kind": "collapse_team_if_last_anchor", "reason": "dominion_core"}], "to": "detached"},
                                {"from": "anchored", "on": "on_team_changed", "actions": [{"kind": "collapse_team_if_last_anchor", "reason": "dominion_core"}], "to": "detached"}
                            ]
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [kill_scaler]
  techs: {brawler: [salvage]}
  units:
    - {name: brawler, index: 0, position: {x: -15, y: -35}}
    - {name: brawler, index: 1, position: {x: 15, y: -35}}
red:
  units:
    - {name: guardian, index: 0, position: {x: 0, y: -40}, equipments: [core_anchor]}
    - {name: sniper, index: 1, position: {x: 0, y: -200}}
";
    let mut sim = build_sim(&catalog, yaml);
    let blues: Vec<u64> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| a.placement.unit_id)
        .collect();
    let red_anchor = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1 && a.placement.type_name == "guardian")
        .unwrap()
        .placement
        .unit_id;
    let red_mate = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1 && a.placement.type_name == "sniper")
        .unwrap()
        .placement
        .unit_id;

    let base_dmg = sim.actors[&blues[0]]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    let red_anchor_max = sim.actors[&red_anchor].stats.max_life();
    // Damage both blue brawlers so both can receive split salvage healing.
    for &b in &blues {
        let max_hp = sim.actors[&b].stats.max_life();
        sim.actors.get_mut(&b).unwrap().life = max_hp - 3000;
    }
    // Record hits from both brawlers onto red_anchor, then kill red_anchor via `land`.
    for &b in &blues {
        let dummy_hit = super::DamageHit::of_skill(
            &sim.actors[&b],
            0,
            (super::FightActorRef::Unit(red_anchor), UnitDomain::Ground),
            10,
        );
        sim.record_behavior_hit(&dummy_hit, super::FightActorRef::Unit(red_anchor));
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
    // Both brawlers immediately stepped up damage on kill (assist + killer).
    for &b in &blues {
        assert!(
            sim.actors[&b]
                .stats
                .attack_damage_against(UnitDomain::Ground)
                > base_dmg
        );
    }
    // Death cleanup triggers BOTH team collapse (killing red_mate with DominionCore)
    // and split wreckage recycling healing for both brawlers.
    sim.on_behaviors_unit_dead(red_anchor).unwrap();
    assert!(!sim.actors[&red_mate].alive());
    assert!(sim.fallen_buildings.iter().any(|ev| {
        ev.subject == Some(sim.actors[&red_mate].object_ref())
            && matches!(
                ev.payload,
                mechcore_mcfr::EventPayload::UnitDied {
                    reason: mechcore_mcfr::UnitDeathReason::DominionCore,
                    ..
                }
            )
    }));
    let follow = sim.behaviors.take_death_follow_events(red_anchor);
    assert_eq!(follow.len(), 2);
    let expected_share = i32::try_from((red_anchor_max / 2).min(3000)).unwrap();
    for ev in follow {
        assert_eq!(
            ev.payload,
            mechcore_mcfr::EventPayload::Healing {
                amount: expected_share
            }
        );
    }

    // Fight end retracts ScaledStatModifiers back to exact base damage.
    sim.on_behaviors_fight_ending().unwrap();
    sim.on_behaviors_fight_end().unwrap();
    for &b in &blues {
        assert_eq!(
            sim.actors[&b]
                .stats
                .attack_damage_against(UnitDomain::Ground),
            base_dmg
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_detonate_target_stops_on_first_survivor_respects_domain_and_does_not_chain() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("sniper")
        .unwrap()
        .technologies
        .insert(
            "lethal_blast".to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                                "initial": "armed",
                                "states": {"armed": {}},
                                "transitions": [{
                                    "from": "armed",
                                    "on": "on_lethal_hit",
                                    "guard": {
                                        "kind": "hit_context",
                                        "main_skill": true,
                                        "extra_skill": false,
                                        "allow_secondary": false
                                    },
                                    "actions": [{
                                        "kind": "detonate_target",
                                        "damage_base": 80,
                                        "range": 60.0,
                                        "include_allies": true,
                                        "scale_with_modifiers": false
                                    }],
                                    "to": "armed"
                                }]
                            }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [lethal_blast]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
red:
  units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
    - {name: gunship, index: 1, position: {x: 0, y: -85}}
";
    let mut sim = build_sim(&catalog, yaml);
    let sniper_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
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
    assert!(troopers.len() >= 2 && !flyers.is_empty());

    // Case 1: first struck target survives -> walk stops, dead second target does NOT detonate.
    let t0 = troopers[0];
    let t1 = troopers[1];
    sim.actors.get_mut(&t1).unwrap().life = 0;
    let hit = super::DamageHit::of_skill(
        &sim.actors[&sniper_id],
        0,
        (super::FightActorRef::Unit(t0), UnitDomain::Ground),
        10,
    );
    let mut struck = super::Struck {
        targets: vec![
            super::FightActorRef::Unit(t0),
            super::FightActorRef::Unit(t1),
        ],
        ..super::Struck::default()
    };
    let mut events = Vec::new();
    sim.on_behaviors_lethal_hit(&hit, &mut struck, &mut events)
        .unwrap();
    assert_eq!(
        events.as_slice(),
        [],
        "survivor first must halt lethal walk"
    );

    // Case 2: dead ground target first -> detonates ground neighbors only (flyers untouched);
    // a second primary-struck target (`t0`) killed mid-walk by `t1`'s 80-damage detonation
    // explodes in turn, while detonation-only victims outside `struck.targets` (`t2`, `t3`)
    // do NOT chain when `allow_secondary: false` (`t4` starts at 200 HP and ends at 40 HP
    // after exactly two 80-damage blasts).
    let flyer_life_before: Vec<i64> = flyers.iter().map(|id| sim.actors[id].life).collect();
    let (t2, t3, t4) = (troopers[2], troopers[3], troopers[4]);
    sim.actors.get_mut(&t0).unwrap().life = 50;
    sim.actors.get_mut(&t2).unwrap().life = 50;
    sim.actors.get_mut(&t3).unwrap().life = 100;
    sim.actors.get_mut(&t4).unwrap().life = 200;
    let mut struck2 = super::Struck {
        targets: vec![
            super::FightActorRef::Unit(t1),
            super::FightActorRef::Unit(t0),
        ],
        ..super::Struck::default()
    };
    sim.on_behaviors_lethal_hit(&hit, &mut struck2, &mut events)
        .unwrap();
    assert!(!sim.actors[&t0].alive(), "t0 killed by t1 blast");
    assert!(!sim.actors[&t2].alive(), "t2 killed by t1 blast");
    assert!(!sim.actors[&t3].alive(), "t3 killed by t0 follow-up blast");
    assert_eq!(
        sim.actors[&t4].life, 40,
        "t4 must take exactly 2 blasts (t1 + t0) with zero chaining from t2/t3"
    );
    let t4_hits = events
        .iter()
        .filter(|ev| {
            ev.target == Some(sim.actors[&t4].object_ref())
                && matches!(ev.payload, mechcore_mcfr::EventPayload::Damage { .. })
        })
        .count();
    assert_eq!(t4_hits, 2);
    for (id, before) in flyers.iter().zip(flyer_life_before) {
        assert_eq!(
            sim.actors[id].life, before,
            "ground detonation must not hit aerial unit {id}"
        );
    }
}

#[test]
fn hit_record_tracks_ages_per_bucket_so_secondary_hit_never_refreshes_primary() {
    let mut rec = super::HitRecord::default();
    rec.record(true, false); // primary main-skill hit at t=0
    let window_q32 = 2_i64 << 32; // 2.0s = 40 ticks

    // Advance 41 ticks so the primary main-skill hit expires past 2.0s.
    for _ in 0..41 {
        let _ = rec.advance_and_prune(super::NATIVE_LOGIC_DELTA_Q32, None);
    }
    assert!(!rec.matches(true, false, false, Some(window_q32)));

    // A fresh secondary hit arrives at age 0: must satisfy `allow_secondary: true`,
    // but must NOT refresh the expired primary-only bucket (`allow_secondary: false`).
    rec.record(true, true);
    assert!(rec.matches(true, false, true, Some(window_q32)));
    assert!(!rec.matches(true, false, false, Some(window_q32)));
    assert!(!rec.matches(false, true, true, Some(window_q32)));
}

#[test]
fn l3_detonate_target_uses_flat_damage_base_regardless_of_attacker_level() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("sniper")
        .unwrap()
        .technologies
        .insert(
            "flat_blast".to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                                "initial": "armed",
                                "states": {"armed": {}},
                                "transitions": [{
                                    "from": "armed",
                                    "on": "on_lethal_hit",
                                    "actions": [{
                                        "kind": "detonate_target",
                                        "damage_base": 115,
                                        "range": 60.0,
                                        "include_allies": true,
                                        "scale_with_modifiers": false
                                    }],
                                    "to": "armed"
                                }]
                            }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [flat_blast]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -150}, level: 6}]
red:
  units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let sniper_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let troopers: Vec<u64> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 1)
        .map(|a| a.placement.unit_id)
        .collect();
    let dead_t = troopers[0];
    let neighbor_t = troopers[1];
    sim.actors.get_mut(&dead_t).unwrap().life = 0;
    sim.actors.get_mut(&neighbor_t).unwrap().life = 500;
    let hit = super::DamageHit::of_skill(
        &sim.actors[&sniper_id],
        0,
        (super::FightActorRef::Unit(dead_t), UnitDomain::Ground),
        10,
    );
    let mut struck = super::Struck {
        targets: vec![super::FightActorRef::Unit(dead_t)],
        ..super::Struck::default()
    };
    let mut events = Vec::new();
    sim.on_behaviors_lethal_hit(&hit, &mut struck, &mut events)
        .unwrap();
    assert_eq!(
        sim.actors[&neighbor_t].life,
        500 - 115,
        "level-6 attacker must deal flat damage_base (115), not 6 * 115"
    );
}

#[test]
fn travelling_unit_activates_equipment_overlays_at_s0_while_deferring_tech_behaviors() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules.equipments.insert(
        "core_anchor".to_owned(),
        pack_rules::EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                            "initial": "anchored",
                            "emp_policy": "explicit",
                            "states": {
                                "anchored": {
                                    "overlays": [
                                        {"type": "stat_modifiers", "max_life_rate": 1.0},
                                        {"type": "team_anchor"}
                                    ]
                                },
                                "detached": {}
                            },
                            "transitions": []
                        }"#,
                )
                .unwrap(),
            ))],
        },
    );
    rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_armor".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "charged",
                                "states": {
                                    "charged": {
                                        "overlays": [{"type": "stat_modifiers", "amplify_damage_rate": -0.8}]
                                    }
                                },
                                "transitions": []
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs: {guardian: [tech_armor]}
  units: [{name: guardian, index: 0, position: {x: -330, y: 40}, equipments: [core_anchor], travelling: true}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let base_life = sim.actors[&blue_id].rules.max_life;
    // Equipment overlay applies at S(0) while travelling; technology behavior stays inactive.
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 2);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1000, false)
            .unwrap()
            .1,
        1000,
        "technology damage-reduction behavior must stay inactive while travelling"
    );
    // Arrival activates the deferred technology behavior without double-applying equipment overlays.
    sim.on_behaviors_unit_arrived(blue_id).unwrap();
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 2);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .apply_damage_taken_rate(1000, false)
            .unwrap()
            .1,
        200,
        "technology behavior must activate on arrival"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn review_7a_regressions_emp_transient_release_guard_match_preemptive_eligibility_and_around_buff()
{
    use mechcore_modpack::behaviors::{BehaviorEffect, CompareOp, CompiledGuard};

    // 1. P2 #2: Negated and guardless slot guards match extra slots without gating `main`.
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

    // 2. P1 + P2 #1 + P2 #3 on synthetic reference pack extensions.
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let brawler = rules.units.get_mut("brawler").unwrap();
    // (a) FSM-controlled transient extra slot with `emp_policy: "pause"`.
    brawler.skill_slots.insert(
        "fsm_punch".to_owned(),
        serde_json::from_str(
            r#"{
                "order": 10,
                "unlock": {"tech": "fsm_punch_tech"},
                "scheduling": {"kind": "fsm_controlled"},
                "topology": {"layout": "single", "indices": [0]},
                "skill": {
                    "targeting": {"targets": {"ground": true, "air": false}, "range": 60, "attack_half_angle": 360, "lock_target": true, "quick_switch_target": true, "melee": true},
                    "cadence": {"timing": {"interval": 1, "attack_point": 0.1}},
                    "delivery": {"type": "instant"},
                    "impact": {"splash_radius": 0},
                    "effects": {"on_hit": [{"type": "damage", "amount": {"kind": "flat", "value": 100}}]}
                }
            }"#,
        )
        .unwrap(),
    );
    // (b) Ordinary instant transient_preemptive slot (must respect `preemptive_may_start`).
    brawler.skill_slots.insert(
        "transient_shot".to_owned(),
        serde_json::from_str(
            r#"{
                "order": 11,
                "unlock": {"tech": "transient_shot_tech"},
                "scheduling": {"kind": "transient_preemptive", "preempts": "main"},
                "topology": {"layout": "single", "indices": [0]},
                "skill": {
                    "targeting": {"targets": {"ground": true, "air": false}, "range": 60, "attack_half_angle": 360, "lock_target": true, "quick_switch_target": true, "melee": true},
                    "cadence": {"timing": {"interval": 1, "attack_point": 0.1}},
                    "delivery": {"type": "instant"},
                    "impact": {"splash_radius": 0},
                    "effects": {"on_hit": [{"type": "damage", "amount": {"kind": "flat", "value": 50}}]}
                }
            }"#,
        )
        .unwrap(),
    );
    // (c) `around_enemy_count` slot carrying an `on_hit` `apply_buff`.
    brawler.skill_slots.insert(
        "around_chill".to_owned(),
        serde_json::from_str(
            r#"{
                "order": 12,
                "unlock": {"tech": "around_chill_tech"},
                "scheduling": {"kind": "transient_preemptive", "preempts": "main"},
                "topology": {"layout": "single", "indices": []},
                "skill": {
                    "targeting": {"targets": {"ground": true, "air": false}, "range": 60, "attack_half_angle": 360, "lock_target": true, "quick_switch_target": false, "melee": true},
                    "cadence": {
                        "timing": {"interval": 1.5, "attack_point": 0.2},
                        "gate": {"type": "around_enemy_count", "select_radius": 60, "target_count": 1}
                    },
                    "delivery": {"type": "instant"},
                    "impact": {"origin": "self", "splash_radius": 60},
                    "effects": {
                        "on_hit": [
                            {"type": "damage", "amount": {"kind": "flat", "value": 10}},
                            {"type": "apply_buff", "buff": {"slug": "around_slow", "duration": 2, "debuff": true, "move_speed_rate": -0.25}}
                        ]
                    }
                }
            }"#,
        )
        .unwrap(),
    );
    brawler.technologies.insert(
        "fsm_punch_tech".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "ready",
                        "emp_policy": "suspend",
                        "states": {"ready": {}},
                        "transitions": [
                            {
                                "from": "ready",
                                "on": "on_slot_leave_idle",
                                "guard": {"kind": "slot_is", "slot": "fsm_punch"},
                                "actions": [{"kind": "try_preempt", "slot": "fsm_punch", "mode": "transient"}],
                                "to": "ready"
                            },
                            {
                                "from": "ready",
                                "on": "on_slot_enter_idle",
                                "guard": {"kind": "slot_is", "slot": "fsm_punch"},
                                "actions": [{"kind": "release_preemption", "slot": "fsm_punch"}],
                                "to": "ready"
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );
    brawler.technologies.insert(
        "transient_shot_tech".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: Vec::new(),
        },
    );
    brawler.technologies.insert(
        "around_chill_tech".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: Vec::new(),
        },
    );

    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs: {brawler: [fsm_punch_tech, transient_shot_tech, around_chill_tech]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -25}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -30}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    let owner = super::FightActorRef::Unit(blue_id);
    let target = super::FightActorRef::Unit(red_id);

    // P1: Acquire transient lease via FSM, suspend FSM under EMP, return extra slot to idle.
    let fsm_slot = super::SkillSlot::Extra(0);
    let fsm_ref = super::SkillRef {
        owner,
        slot: fsm_slot,
    };
    let search_order = sim.target_search_order();
    sim.on_behaviors_slot_leave_idle(fsm_ref, &search_order)
        .unwrap();
    assert_eq!(
        sim.actors[&blue_id].skills.active_preemptive_extra(),
        Some(0)
    );
    assert_eq!(
        sim.actors[&blue_id].skills.main.state,
        crate::fight::skill::SkillState::Lock
    );

    // P2 #1: Ordinary transient_preemptive slot (Extra(1)) cannot start while Extra(0) holds lease.
    let shot_ref = super::SkillRef {
        owner,
        slot: super::SkillSlot::Extra(1),
    };
    sim.skill_mut(shot_ref).write_lock(Some(target));
    assert!(
        !sim.may_start_attack(shot_ref).unwrap(),
        "ordinary transient_preemptive slot must refuse start while lease is held"
    );

    // Suspend the FSM via EMP, then finish returning `fsm_punch` to idle: lease MUST release.
    sim.set_tech_disabled(blue_id, true).unwrap();
    sim.on_behaviors_slot_enter_idle(blue_id, fsm_slot).unwrap();
    assert!(
        sim.actors[&blue_id].skills.can_preempt(),
        "EMP-suspended FSM must not leak transient main-weapon lock when extra slot returns to idle"
    );
    assert!(matches!(
        sim.actors[&blue_id].skills.main.state,
        crate::fight::skill::SkillState::Idle { .. }
    ));

    // Once main is idle and lease is free, ordinary transient_preemptive slot can start.
    assert!(sim.may_start_attack(shot_ref).unwrap());

    // P2 #3: Around strike invokes `extra_hit_effect` and applies `around_slow` buff.
    let around_ref = super::SkillRef {
        owner,
        slot: super::SkillSlot::Extra(2),
    };
    let mut events = Vec::new();
    sim.around_effect(around_ref, target, &mut events).unwrap();
    assert!(
        !sim.actors[&red_id].buffs.is_empty(),
        "around_effect must deliver configured on_hit apply_buff"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_underground_emerge_scale_and_slot_attack_strike_lifecycle() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let brawler = rules.units.get_mut("brawler").unwrap();
    brawler.locomotion = Some(
        serde_json::from_str(
            r#"{
                "initial": "surface",
                "states": {
                    "surface": {},
                    "burrowing": {
                        "phase": "transitioning",
                        "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                        "on_enter": [
                            {"kind": "start_timer", "duration": 1.0},
                            {"kind": "emit_event", "event": "burrow_start"}
                        ]
                    },
                    "underground": {
                        "phase": "active",
                        "export_states": ["underground"],
                        "overlays": [
                            {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                            {"type": "visibility", "visibility": "hide"},
                            {"type": "suppress_main_attack"}
                        ]
                    },
                    "emerging_hidden": {
                        "phase": "transitioning",
                        "overlays": [
                            {"type": "lock_agent"},
                            {"type": "suspend_skills"},
                            {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                            {"type": "visibility", "visibility": "hide"}
                        ],
                        "on_enter": [
                            {"kind": "start_timer", "duration": 1.0, "milestone": 0.5},
                            {"kind": "emit_event", "event": "emerge_start"}
                        ]
                    },
                    "emerging_visible": {
                        "phase": "transitioning",
                        "overlays": [
                            {"type": "lock_agent"},
                            {"type": "suspend_skills"},
                            {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
                        ]
                    }
                },
                "transitions": [
                    {"from": "surface", "on": "enter_moving", "to": "burrowing"},
                    {"from": "burrowing", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "burrow_finish"}], "to": "underground"},
                    {"from": "underground", "on": "leave_moving", "to": "emerging_hidden"},
                    {"from": "emerging_hidden", "on": "timer_milestone", "to": "emerging_visible"},
                    {"from": ["emerging_hidden", "emerging_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                    {"from": ["emerging_hidden", "emerging_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                    {"from": "burrowing", "on": "death", "to": "surface"},
                    {"from": "underground", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "surface"},
                    {"from": "surface", "on": "idle_to_attack", "mode": "pass_through", "to": "surface"}
                ],
                "exposed_actions": {
                    "scale_transition_time": {"op": "scale_active_timer", "allowed_on_event": "emerge_start"}
                },
                "arrival": {"exit_range": 30.0, "check_lock_under_waypoint": true},
                "combat": {
                    "idle_touch_radius_multiplier": 10,
                    "reaches_hidden_non_stealth": true,
                    "waypoint_immediate_research": true,
                    "defer_fight_end_drain": true
                }
            }"#,
        )
        .unwrap(),
    );
    brawler.technologies.insert(
        "ambush_strike".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "inactive",
                        "emp_policy": "explicit",
                        "states": {
                            "inactive": {},
                            "ready": {},
                            "enhanced": {
                                "overlays": [{
                                    "type": "stat_modifiers",
                                    "damage_rate": 0.5,
                                    "splash_range_add": 10
                                }]
                            }
                        },
                        "transitions": [
                            {"from": "*", "on": {"machine": "movement", "event": "burrow_start"}, "actions": [{"kind": "set_counter", "value": 0}], "to": "inactive"},
                            {"from": "inactive", "on": {"machine": "movement", "event": "emerge_start"}, "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_transition_time", "params": {"rate": -0.5}}], "to": "inactive"},
                            {"from": "*", "on": {"machine": "movement", "event": "emerge_finish"}, "actions": [{"kind": "set_counter", "value": 0}], "to": "ready"},
                            {
                                "from": ["ready", "enhanced"],
                                "on": "on_slot_attack_started",
                                "guard": {"kind": "all", "guards": [
                                    {"kind": "slot_is", "slot": "main"},
                                    {"kind": "counter", "op": "ge", "value": 1}
                                ]},
                                "actions": [{"kind": "add_counter", "by": 1}],
                                "to": "inactive"
                            },
                            {
                                "from": "ready",
                                "on": "on_slot_attack_started",
                                "guard": {"kind": "slot_is", "slot": "main"},
                                "actions": [{"kind": "add_counter", "by": 1}],
                                "to": "enhanced"
                            },
                            {"from": "*", "on": "on_slot_reset", "guard": {"kind": "slot_is", "slot": "main"}, "to": "inactive"}
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [ambush_strike]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -105}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -100}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let base_damage = sim.actors[&blue_id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    let base_splash = sim.actors[&blue_id].stats.splash_radius();

    // Burrow -> emerge: first complete 1.0s burrow (20 ticks) into `Active`,
    // then `emerge_start` scales 1.0s exit time by (1 + -0.5) = 0.5s (10 ticks),
    // so stepping 10 transition ticks completes surfacing into `ready`.
    let mut events = Vec::new();
    sim.begin_transition(
        blue_id,
        crate::fight::MotionState::Idle,
        crate::fight::MotionState::Moving,
        &mut events,
    )
    .unwrap();
    for _ in 0..20 {
        sim.update_transition(blue_id, &mut events).unwrap();
    }
    assert_eq!(
        sim.actors[&blue_id].motion.state,
        crate::fight::MotionState::Moving
    );
    sim.begin_transition(
        blue_id,
        crate::fight::MotionState::Moving,
        crate::fight::MotionState::Attacking,
        &mut events,
    )
    .unwrap();
    for _ in 0..9 {
        sim.update_transition(blue_id, &mut events).unwrap();
        assert_eq!(
            sim.actors[&blue_id].motion.state,
            crate::fight::MotionState::Transitioning
        );
    }
    sim.update_transition(blue_id, &mut events).unwrap();
    assert_eq!(
        sim.actors[&blue_id].motion.state,
        crate::fight::MotionState::Attacking
    );

    // First main attack after surfacing enters `enhanced`.
    sim.on_behaviors_slot_attack_started(blue_id, crate::fight::SkillSlot::Main)
        .unwrap();
    assert!(
        sim.actors[&blue_id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            > base_damage
    );
    assert_eq!(
        sim.actors[&blue_id].stats.splash_radius(),
        base_splash + 10_000
    );

    // Second main attack exceeds trigger_count=1 -> returns to `inactive` and retracts overlays.
    sim.on_behaviors_slot_attack_started(blue_id, crate::fight::SkillSlot::Main)
        .unwrap();
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        base_damage
    );
    assert_eq!(sim.actors[&blue_id].stats.splash_radius(), base_splash);

    // Slot reset also retracts enhanced overlays cleanly after another burrow -> emerge.
    sim.begin_transition(
        blue_id,
        crate::fight::MotionState::Attacking,
        crate::fight::MotionState::Moving,
        &mut events,
    )
    .unwrap();
    for _ in 0..20 {
        sim.update_transition(blue_id, &mut events).unwrap();
    }
    sim.begin_transition(
        blue_id,
        crate::fight::MotionState::Moving,
        crate::fight::MotionState::Attacking,
        &mut events,
    )
    .unwrap();
    sim.exit_transition(blue_id, &mut events).unwrap();
    sim.on_behaviors_slot_attack_started(blue_id, crate::fight::SkillSlot::Main)
        .unwrap();
    assert!(sim.actors[&blue_id].stats.splash_radius() > base_splash);
    sim.on_behaviors_slot_reset(blue_id, crate::fight::SkillSlot::Main)
        .unwrap();
    assert_eq!(sim.actors[&blue_id].stats.splash_radius(), base_splash);
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_track8a_cloak_travel_arrival_domain_transition_and_melee_primitives() {
    use crate::data::{Channel, Correction, Entry, Index, OverlaySource};
    use crate::rules::UnitDomain;

    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);

    // 1. Cloak behavior testing `FromTravel` on `OnUnitJoined`, `Disappear` visibility,
    //    and `OnSlotBlowCommitted` reset.
    rules.units.get_mut("sniper").unwrap().technologies.insert(
        "test_cloak".to_owned(),
        pack_rules::TechSpec {
            supply: 200,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "uninit",
                        "emp_policy": "explicit",
                        "states": {
                            "uninit": {},
                            "none": {},
                            "entering": {},
                            "cloaked": {
                                "overlays": [{"type": "visibility", "visibility": "disappear"}]
                            }
                        },
                        "transitions": [
                            {
                                "from": "*",
                                "on": "on_unit_joined",
                                "guard": {"kind": "from_travel"},
                                "actions": [{"kind": "set_timer", "slot": "primary", "value": 2.5}],
                                "to": "none"
                            },
                            {
                                "from": "*",
                                "on": "on_unit_joined",
                                "actions": [{"kind": "set_timer", "slot": "primary", "value": 0}],
                                "to": "none"
                            },
                            {
                                "from": "none",
                                "on": "on_pre_step",
                                "to": "entering"
                            },
                            {
                                "from": "entering",
                                "on": "on_pre_step",
                                "guard": {"kind": "timer", "slot": "primary", "op": "ge", "value": 2.5, "after_step": true},
                                "to": "cloaked"
                            },
                            {
                                "from": "cloaked",
                                "on": "on_slot_blow_committed",
                                "to": "none"
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );

    // 2. Domain-transition + timer + body-toggle + restore-life + motion-stop behavior.
    let brawler_spec = rules.units.get_mut("brawler").unwrap();
    brawler_spec.has_body = true;
    brawler_spec.technologies.insert(
        "test_flight_and_stance".to_owned(),
        pack_rules::TechSpec {
            supply: 150,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "idle",
                        "start_phase": "early",
                        "emp_policy": "explicit",
                        "states": {
                            "idle": {},
                            "stopped_phase": {
                                "overlays": [{"type": "motion_stop"}]
                            },
                            "restored": {}
                        },
                        "transitions": [
                            {
                                "from": "idle",
                                "on": "on_fight_start",
                                "actions": [
                                    {"kind": "set_physical_domain", "domain": "opposite"},
                                    {"kind": "set_modifier_domain", "domain": "opposite"},
                                    {"kind": "schedule_timer", "delay": 0.1}
                                ],
                                "to": "stopped_phase"
                            },
                            {
                                "from": "stopped_phase",
                                "on": "on_timer_fired",
                                "guard": {"kind": "domain_is", "domain": "opposite"},
                                "actions": [
                                    {"kind": "set_body_enabled", "enabled": false},
                                    {"kind": "enter_motion_idle"}
                                ],
                                "to": "restored"
                            },
                            {
                                "from": "restored",
                                "on": "on_slot_cycle_completed",
                                "actions": [
                                    {"kind": "restore_life", "max_life_rate": 0.5, "ignore_disable": true}
                                ],
                                "to": "restored"
                            },
                            {
                                "from": "*",
                                "on": "on_fight_end",
                                "actions": [
                                    {"kind": "cancel_timers"},
                                    {"kind": "set_body_enabled", "enabled": true},
                                    {"kind": "set_physical_domain", "domain": "base"}
                                ],
                                "to": "idle"
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );

    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs:
    sniper: [test_cloak]
    brawler: [test_flight_and_stance]
  units:
    - {name: sniper, index: 0, position: {x: -320, y: 120}, travelling: true}
    - {name: brawler, index: 1, position: {x: 5, y: -145}}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -100}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let sniper_id = sim
        .actors
        .values()
        .find(|a| a.placement.type_name == "sniper")
        .unwrap()
        .placement
        .unit_id;
    let brawler_id = sim
        .actors
        .values()
        .find(|a| a.placement.type_name == "brawler")
        .unwrap()
        .placement
        .unit_id;

    // Early start phase switched brawler to Air and set Stopped before S(0).
    assert_eq!(sim.actors[&brawler_id].domain, UnitDomain::Air);
    assert!(sim.actors[&brawler_id].has_body());
    assert_eq!(
        sim.actors[&brawler_id].motion.state,
        crate::fight::MotionState::Stopped
    );

    // Inject a domain-conditional modifier correction and verify `set_modifier_domain` toggles it.
    let air_bonus = Entry {
        index: Index::AttackDamage,
        source: OverlaySource::Module("TestDomainSpec"),
        correction: Correction::Value(250),
    };
    sim.behaviors.domain_state.insert(
        brawler_id,
        (
            UnitDomain::Air,
            vec![(UnitDomain::Air, Channel::Skill, air_bonus)],
        ),
    );
    let actor = sim.actors.get_mut(&brawler_id).unwrap();
    actor
        .stats
        .overlays
        .channel(Channel::Skill)
        .write(air_bonus);
    actor.stats.refresh(&actor.rules).unwrap();
    let dmg_air = sim.actors[&brawler_id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    sim.set_behavior_modifier_domain(brawler_id, mechcore_modpack::BehaviorDomainRef::Base)
        .unwrap();
    let dmg_ground = sim.actors[&brawler_id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    assert!(dmg_air > dmg_ground);

    // Fire the 0.1s (2-tick) timer -> disables body rotation and exits Stopped to Idle.
    sim.step_now = 2;
    sim.update_timers(2, &mut Vec::new()).unwrap();
    assert!(!sim.actors[&brawler_id].has_body());
    assert_eq!(
        sim.actors[&brawler_id].motion.state,
        crate::fight::MotionState::Idle
    );

    // Reduce brawler life and complete a slot cycle -> restores 50% life via `restore_life`.
    let max_life = sim.actors[&brawler_id].stats.max_life();
    sim.actors.get_mut(&brawler_id).unwrap().life = 10;
    let main_ref = crate::fight::SkillRef::main(crate::fight::FightActorRef::Unit(brawler_id));
    sim.skill_mut(main_ref).perform_count = 1;
    let mut events = Vec::new();
    sim.notify_slot_cycle_completed(main_ref, 0, &mut events)
        .unwrap();
    assert_eq!(sim.actors[&brawler_id].life, 10 + max_life / 2);

    // Travelling sniper arrives via `finish_travel` -> receives `on_unit_joined` with `from_travel: true`
    // and preloads 2.5s timer, so two pre-steps (`none -> entering -> cloaked`) enter `Visibility::Disappear`.
    sim.finish_travel(0).unwrap();
    sim.step_pre_step_behaviors().unwrap();
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(
        sim.actors[&sniper_id].visibility,
        mechcore_mcfr::Visibility::Disappear
    );
    // Attack blow resets cloak back to `Normal`.
    sim.on_behaviors_slot_blow_committed(sniper_id, crate::fight::SkillSlot::Main)
        .unwrap();
    assert_eq!(
        sim.actors[&sniper_id].visibility,
        mechcore_mcfr::Visibility::Normal
    );

    // Fight end runs `OnFightEnd` and reverts brawler physical domain back to `Ground` and body enabled.
    sim.on_behaviors_fight_end().unwrap();
    assert_eq!(sim.actors[&brawler_id].domain, UnitDomain::Ground);
    assert!(sim.actors[&brawler_id].has_body());
}

#[test]
#[allow(clippy::too_many_lines)]
fn l3_track8a_review_regressions_emp_timers_arrival_motion_stop_and_domain_cancel() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);

    // 1. Suspend timer + MotionStop retraction on state exit & EMP suspend.
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "suspend_timer_and_stop".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                        "initial": "stopped",
                        "emp_policy": "suspend",
                        "states": {
                            "stopped": {"overlays": [{"type": "motion_stop"}]},
                            "released": {}
                        },
                        "transitions": [
                            {
                                "from": "stopped",
                                "on": "on_fight_start",
                                "actions": [{"kind": "schedule_timer", "delay": 0.1}],
                                "to": "stopped"
                            },
                            {
                                "from": "stopped",
                                "on": "on_timer_fired",
                                "to": "released"
                            }
                        ]
                    }"#,
                    )
                    .unwrap(),
                ))],
            },
        );

    // 2. Reset policy cancels pending timer on EMP disable.
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "reset_cancels_timer".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                        "initial": "arming",
                        "emp_policy": "reset",
                        "states": {
                            "arming": {},
                            "fired": {"overlays": [{"type": "visibility", "visibility": "stealth"}]}
                        },
                        "transitions": [
                            {
                                "from": "arming",
                                "on": "on_fight_start",
                                "actions": [{"kind": "schedule_timer", "delay": 0.1}],
                                "to": "arming"
                            },
                            {
                                "from": "arming",
                                "on": "on_timer_fired",
                                "to": "fired"
                            }
                        ]
                    }"#,
                    )
                    .unwrap(),
                ))],
            },
        );

    // 3. Domain transition cancels pending_base when EMP ends early.
    let domain_tpl: mechcore_modpack::BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {"landing_duration": "seconds"},
            "initial": "idle",
            "start_phase": "early",
            "emp_policy": "explicit",
            "states": {"idle": {}, "pending_base": {}, "pending_opposite": {}},
            "transitions": [
                {"from": "*", "on": "on_fight_start", "actions": [{"kind": "set_physical_domain", "domain": "opposite"}], "to": "idle"},
                {"from": "*", "on": "on_emp_disabled", "guard": {"kind": "domain_is", "domain": "opposite"}, "actions": [{"kind": "schedule_timer", "delay": {"param": "landing_duration"}, "allow_dead": true}], "to": "pending_base"},
                {"from": "pending_base", "on": "on_emp_enabled", "actions": [{"kind": "cancel_timers"}], "to": "idle"},
                {"from": "*", "on": "on_emp_enabled", "guard": {"kind": "domain_is", "domain": "base"}, "actions": [{"kind": "set_physical_domain", "domain": "opposite"}, {"kind": "schedule_timer", "delay": {"param": "landing_duration"}, "allow_dead": true}], "to": "pending_opposite"},
                {"from": "pending_base", "on": "on_timer_fired", "actions": [{"kind": "set_physical_domain", "domain": "base"}], "to": "idle"},
                {"from": "pending_opposite", "on": "on_timer_fired", "actions": [{"kind": "set_physical_domain", "domain": "opposite"}], "to": "idle"}
            ]
        }"#,
    )
    .expect("parse domain_transition template");
    rules
        .behaviors
        .insert("domain_transition".to_owned(), domain_tpl.into());
    rules.units.get_mut("brawler").unwrap().technologies.insert(
        "test_domain_toggle".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(
                serde_json::from_str(
                    r#"{"template": "domain_transition", "params": {"landing_duration": 0.5}}"#,
                )
                .unwrap(),
            )],
        },
    );

    // 4. Equipment (already active on travelling unit) receives OnUnitJoined { from_travel: true }.
    rules.equipments.insert(
        "travel_arrival_equip".to_owned(),
        pack_rules::EquipmentSpec {
            filter: None,
            card: None,
            deferred: false,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "waiting",
                        "states": {
                            "waiting": {},
                            "arrived": {"overlays": [{"type": "visibility", "visibility": "disappear"}]}
                        },
                        "transitions": [
                            {
                                "from": "waiting",
                                "on": "on_unit_joined",
                                "guard": {"kind": "from_travel"},
                                "to": "arrived"
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );

    // 5. Surviving air-dropped support unit still receives OnDamaged from landing self-damage.
    rules.units.get_mut("guardian").unwrap().technologies.insert(
        "airdrop_on_damaged".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "fresh",
                        "states": {
                            "fresh": {},
                            "triggered": {"overlays": [{"type": "visibility", "visibility": "stealth"}]}
                        },
                        "transitions": [
                            {"from": "fresh", "on": "on_damaged", "to": "triggered"}
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );
    rules.powers.insert(
        "test_airdrop".to_owned(),
        pack_rules::PowerSpec {
            cooldown: pack_rules::PowerCooldownSpec {
                initial: 0,
                spent: 2,
            },
            card: None,
            deployment: Some(pack_rules::BattleSkillDeploymentSpec {
                positions: 1,
                shape: pack_rules::BattleSkillShapeSpec::Circle { radius: 25 },
                map_rule: pack_rules::BattleSkillMapRuleSpec::Overlap,
                tower_exclusion_radius: None,
            }),
            effect: pack_rules::PowerEffectSpec::Support {
                unit: "guardian".to_owned(),
                max_count: 1,
                per_time: 1,
                appear: "airdrop".to_owned(),
                start_time: 0.2,
                move_speed: 0.0,
                move_time: 0.0,
                create_interval: 0.0,
            },
        },
    );

    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs:
    guardian: [suspend_timer_and_stop, reset_cancels_timer]
    brawler: [test_domain_toggle]
  units:
    - {name: guardian, index: 0, position: {x: -60, y: -150}}
    - {name: brawler, index: 1, position: {x: 5, y: -145}}
    - {name: sniper, index: 2, position: {x: -320, y: 120}, travelling: true, equipments: [travel_arrival_equip]}
red:
  units: [{name: trooper, index: 0, position: {x: 5, y: -100}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let guardian_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0 && a.placement.type_name == "guardian")
        .unwrap()
        .placement
        .unit_id;
    let brawler_id = sim
        .actors
        .values()
        .find(|a| a.placement.type_name == "brawler")
        .unwrap()
        .placement
        .unit_id;
    let sniper_id = sim
        .actors
        .values()
        .find(|a| a.placement.type_name == "sniper")
        .unwrap()
        .placement
        .unit_id;

    // Guardian starts stopped by MotionStop overlay.
    assert_eq!(
        sim.actors[&guardian_id].motion.state,
        crate::fight::MotionState::Stopped
    );
    // EMP disables guardian before timer (due step 2) expires:
    // - MotionStop retracts to Idle,
    // - Suspend timer stays pending across due step 2,
    // - Reset timer is cancelled.
    sim.set_tech_disabled(guardian_id, true).unwrap();
    assert_eq!(
        sim.actors[&guardian_id].motion.state,
        crate::fight::MotionState::Idle
    );
    sim.step_now = 2;
    sim.update_timers(2, &mut Vec::new()).unwrap();
    assert_eq!(
        sim.actors[&guardian_id].visibility,
        mechcore_mcfr::Visibility::Normal
    );
    // Lift EMP: Suspend overlay reapplies Stopped, then on next timer tick the preserved
    // timer fires and transitions `stopped -> released` (retracting MotionStop back to Idle).
    // Reset timer was cancelled so visibility stays Normal.
    sim.set_tech_disabled(guardian_id, false).unwrap();
    assert_eq!(
        sim.actors[&guardian_id].motion.state,
        crate::fight::MotionState::Stopped
    );
    sim.step_now = 3;
    sim.update_timers(3, &mut Vec::new()).unwrap();
    assert_eq!(
        sim.actors[&guardian_id].motion.state,
        crate::fight::MotionState::Idle
    );
    assert_eq!(
        sim.actors[&guardian_id].visibility,
        mechcore_mcfr::Visibility::Normal
    );

    // Brawler enters Air via domain_transition. EMP starts pending_base (0.5s = 10 ticks),
    // then EMP lifts early at step 5 -> pending_base timer is cancelled so step 20 stays Air!
    assert_eq!(sim.actors[&brawler_id].domain, UnitDomain::Air);
    sim.step_now = 3;
    sim.set_tech_disabled(brawler_id, true).unwrap();
    sim.step_now = 5;
    sim.set_tech_disabled(brawler_id, false).unwrap();
    sim.step_now = 20;
    sim.update_timers(20, &mut Vec::new()).unwrap();
    assert_eq!(sim.actors[&brawler_id].domain, UnitDomain::Air);

    // Travelling sniper with equipment behavior receives `on_unit_joined { from_travel: true }`.
    assert_eq!(
        sim.actors[&sniper_id].visibility,
        mechcore_mcfr::Visibility::Normal
    );
    sim.finish_travel(0).unwrap();
    assert_eq!(
        sim.actors[&sniper_id].visibility,
        mechcore_mcfr::Visibility::Disappear
    );

    // Air-dropped guardian lands directly on red troopers (blue (-5, 100) == red (5, -100)),
    // survives its own landing self-damage, and triggers `on_damaged` -> Stealth.
    let drop_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    guardian: [airdrop_on_damaged]
  battle_skills:
    - {name: test_airdrop, positions: [{x: -5, y: 100}]}
  units:
    - {name: sniper, index: 0, position: {x: -200, y: -150}}
red:
  units:
    - {name: trooper, index: 0, position: {x: 5, y: -100}}
";
    let parsed_drop = catalog.document.parse_layout_yaml(drop_yaml).unwrap();
    let rec = crate::simulate(
        &catalog,
        &parsed_drop,
        crate::Record::Memory,
        &crate::SimulationOptions::default().with_seed(Some(42)),
    )
    .unwrap()
    .recording
    .unwrap();
    let summon_id = {
        use mechcore_mcfr::Recording;
        rec.identities()
            .units
            .iter()
            .find(|u| matches!(u.origin, mechcore_mcfr::UnitOrigin::Summon { .. }))
            .expect("air-dropped guardian summon identity must exist")
            .unit_id
    };
    let first_tick_state = {
        use mechcore_mcfr::Recording;
        (0..=rec.terminal_tick())
            .find_map(|tick| {
                rec.state(tick).ok().and_then(|s| {
                    s.live_units
                        .iter()
                        .find(|u| u.unit_id == summon_id)
                        .cloned()
                })
            })
            .expect("air-dropped guardian must survive landing")
    };
    assert!(first_tick_state.life.current < first_tick_state.life.maximum);
    assert_eq!(
        first_tick_state.visibility,
        mechcore_mcfr::Visibility::Stealth
    );
}

#[test]
fn export_siege_elapsed_overlay_conflicts_fail_closed_across_machines() {
    let mut pack = reference_pack().clone();
    let exporter = BehaviorMachineSpec {
        initial: "entrenched".to_owned(),
        emp_policy: BehaviorEmpPolicy::Explicit,
        start_phase: mechcore_modpack::BehaviorStartPhase::default(),
        states: std::collections::BTreeMap::from([(
            "entrenched".to_owned(),
            BehaviorStateSpec {
                overlays: vec![BehaviorOverlaySpec::ExportSiegeElapsed {}],
                on_enter: Vec::new(),
            },
        )]),
        transitions: Vec::new(),
    };
    let techs = &mut std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies;
    for slug in ["siege_a", "siege_b"] {
        techs.insert(
            slug.to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    exporter.clone(),
                ))],
            },
        );
    }
    let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    guardian: [siege_a, siege_b]
  units:
    - {name: guardian, index: 0, position: {x: 0, y: -50}}
red:
  units:
    - {name: guardian, index: 0, position: {x: 0, y: -50}}
";
    let parsed = catalog.document.parse_layout_yaml(yaml).unwrap();
    let err = crate::simulate(
        &catalog,
        &parsed,
        crate::Record::Hash,
        &crate::SimulationOptions::default().with_seed(Some(42)),
    )
    .expect_err("two active export_siege_elapsed overlays on one unit must fail closed");
    assert!(err.to_string().contains("export_siege_elapsed"), "{err}");
}
