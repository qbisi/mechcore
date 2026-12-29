use std::{path::Path, sync::OnceLock};

use mechcore_mcfr::{Event, EventPayload, MotionState, QVec3, Visibility};
use mechcore_modpack::{ModPack, behaviors::BehaviorEffect, pack_rules};

use super::*;
use crate::{SimulationCatalog, layout::prepare};

fn reference_pack() -> &'static ModPack {
    static PACK: OnceLock<ModPack> = OnceLock::new();
    PACK.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        ModPack::load(dir).expect("load reference pack")
    })
}

#[allow(clippy::too_many_lines)]
fn configure_burrower(pack: &mut ModPack, enter: f64, exit: f64, exit_keep: f64, exit_range: f64) {
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules
        .behaviors
        .entry("burrow".to_owned())
        .or_insert_with(|| {
            serde_json::from_str(
                r#"{
                "kind": "movement",
                "params": {
                    "enter": "seconds",
                    "exit": "seconds",
                    "exit_keep": "seconds",
                    "attack_range": "meters"
                },
                "initial": "surface",
                "states": {
                    "surface": {},
                    "burrowing": {
                        "phase": "transitioning",
                        "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                        "on_enter": [
                            {"kind": "start_timer", "duration": {"param": "enter"}},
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
                            {"kind": "start_timer", "duration": {"param": "exit"}, "milestone": {"param": "exit_keep"}},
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
                "arrival": {"exit_range": {"param": "attack_range"}, "check_lock_under_waypoint": true},
                "combat": {
                    "idle_touch_radius_multiplier": 10,
                    "reaches_hidden_non_stealth": true,
                    "waypoint_immediate_research": true,
                    "defer_fight_end_drain": true
                }
            }"#,
            )
            .expect("burrow movement template")
        });
    let brawler = rules.units.get_mut("brawler").expect("brawler exists");
    brawler.has_body = true;
    brawler.locomotion = Some(
        serde_json::from_value(serde_json::json!({
            "template": "burrow",
            "params": {
                "enter": enter,
                "exit": exit,
                "exit_keep": exit_keep,
                "attack_range": exit_range
            }
        }))
        .expect("burrow template call"),
    );
    let main = brawler
        .skill_slots
        .get_mut("main")
        .and_then(|slot| slot.skill.as_mut())
        .expect("brawler main skill exists");
    main.targeting.range = 60.0;
    main.targeting.quick_switch_target = true;
    main.cadence.timing.interval = 2.5;
    main.cadence.timing.interval_offset = 0.0;
    main.cadence.timing.prepare = 0.0;
    main.cadence.timing.attack_point = 1.0;
    main.cadence.timing.backswing = 1.5;
    main.cadence.timing.cooling = 0.0;
}

fn build_sim(pack: &ModPack, yaml: &[u8]) -> Simulation {
    let catalog = SimulationCatalog::from_pack(pack).expect("pack compiles");
    let parsed = catalog
        .document
        .parse_layout_yaml(yaml)
        .expect("parse layout");
    let (seed, compiled, _) = prepare(parsed, &catalog).expect("compile layout");
    let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &catalog, seed.unwrap_or(42))
        .expect("init sim");
    sim.prepare_and_enter_fight().expect("enter fight");
    sim
}

fn first_team_unit(sim: &Simulation, team: u32) -> u64 {
    sim.actors
        .values()
        .find(|actor| actor.placement.team == team)
        .expect("team unit exists")
        .placement
        .unit_id
}

fn begin_tr(sim: &mut Simulation, unit_id: u64, from: MotionState, to: MotionState) {
    let mut events = Vec::new();
    sim.begin_transition(unit_id, from, to, &mut events)
        .unwrap();
}

fn update_tr(sim: &mut Simulation, unit_id: u64) -> Flow {
    let mut events = Vec::new();
    sim.update_transition(unit_id, &mut events).unwrap()
}

fn exit_tr(sim: &mut Simulation, unit_id: u64) {
    let mut events = Vec::new();
    sim.exit_transition(unit_id, &mut events).unwrap();
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_burrow_roundtrip_and_distance_thresholds() {
    let mut pack = reference_pack().clone();
    configure_burrower(&mut pack, 1.0, 1.5, 1.0, 30.0);

    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let worm_id = first_team_unit(&sim, 0);
    let guard_id = first_team_unit(&sim, 1);

    // Ground baseline checks + ordinary unit control.
    {
        let worm = &sim.actors[&worm_id];
        let guard = &sim.actors[&guard_id];
        assert_eq!(worm.domain, UnitDomain::Ground);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert_eq!(worm.agent_override().locked, None);
        assert!(!worm.agent_locked());
        assert!(worm.skills_active);
        assert_eq!(
            worm.touch_range_q32(MotionState::Idle),
            space_to_q32(worm.rules.collision_radius()) * 10
        );
        assert_eq!(
            worm.touch_range_q32(MotionState::Moving),
            space_to_q32(worm.rules.collision_radius()) * 2
        );
        assert_eq!(
            guard.touch_range_q32(MotionState::Idle),
            space_to_q32(guard.rules.collision_radius()) * 2
        );
        assert_eq!(guard.agent_override().main_layer, None);
        assert!(!sim.transits(guard_id, MotionState::Idle, MotionState::Moving));
        assert!(!sim.transits(guard_id, MotionState::Moving, MotionState::Attacking));
    }

    // Hidden target reachability distinguishes Hide/Disappear vs Stealth,
    // and only grants the exception to burrow-capable units.
    assert!(sim.reaches_hidden(FightActorRef::Unit(worm_id), Visibility::Normal));
    assert!(sim.reaches_hidden(FightActorRef::Unit(worm_id), Visibility::Hide));
    assert!(sim.reaches_hidden(FightActorRef::Unit(worm_id), Visibility::Disappear));
    assert!(!sim.reaches_hidden(FightActorRef::Unit(worm_id), Visibility::Stealth));
    assert!(sim.reaches_hidden(FightActorRef::Unit(guard_id), Visibility::Normal));
    assert!(!sim.reaches_hidden(FightActorRef::Unit(guard_id), Visibility::Hide));
    assert!(!sim.reaches_hidden(FightActorRef::Unit(guard_id), Visibility::Disappear));
    assert!(!sim.reaches_hidden(FightActorRef::Unit(guard_id), Visibility::Stealth));

    // Begin burrowing (1.0 s = 20 ticks).
    assert!(sim.transits(worm_id, MotionState::Idle, MotionState::Moving));
    begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Moving);
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Transitioning);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert_eq!(worm.agent_override().locked, Some((11, Q32_ONE)));
        assert!(worm.agent_locked());
        assert!(!worm.skills_active);
    }

    // 19 ticks in: one tick before burrow completes.
    for _ in 0..19 {
        assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
    }
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Transitioning);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert_eq!(worm.agent_override().locked, Some((11, Q32_ONE)));
        assert!(!worm.skills_active);
    }

    // Tick 20: burrow finishes -> underground Moving.
    assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.domain, UnitDomain::Ground);
        assert_eq!(worm.motion.state, MotionState::Moving);
        assert_eq!(worm.visibility, Visibility::Hide);
        assert_eq!(worm.agent_override().main_layer, Some(0));
        assert_eq!(worm.agent_override().locked, None);
        assert!(!worm.agent_locked());
        assert!(worm.skills_active);
    }

    // Distance threshold check while underground:
    // main attack range is 60 m, exit range is 30 m.
    let worm_r = sim.actors[&worm_id].rules.collision_radius();
    let guard_r = sim.actors[&guard_id].rules.collision_radius();
    let worm_x = sim.actors[&worm_id].x_q32;
    let worm_z = sim.actors[&worm_id].z_q32;
    let target_edge_q32 = space_to_q32(30_000);
    let radii_q32 = space_to_q32(worm_r).saturating_add(space_to_q32(guard_r));
    let mut exact_dz = space_to_q32(worm_r + guard_r + 30_000);
    while fpoint_greater_than(
        native_q32_magnitude(0, exact_dz).saturating_sub(radii_q32),
        target_edge_q32,
    ) {
        exact_dz -= 1 << 20;
    }
    let beyond_z = worm_z + exact_dz + space_to_q32(1_000);
    assert!(fpoint_greater_than(
        native_q32_magnitude(0, beyond_z - worm_z).saturating_sub(radii_q32),
        target_edge_q32,
    ));
    sim.actors
        .get_mut(&guard_id)
        .unwrap()
        .set_position(worm_x, beyond_z);
    {
        let main = &mut sim.actors.get_mut(&worm_id).unwrap().skills.main;
        main.lock_target = Some(FightActorRef::Unit(guard_id));
        main.idle = false;
    }

    let mut events = Vec::new();
    sim.update_motion(worm_id, 1, &mut events, SkillUpdate::default())
        .unwrap();
    assert_eq!(
        sim.actors[&worm_id].motion.state,
        MotionState::Moving,
        "edge distance beyond 30 m surfacing threshold must remain Moving"
    );

    // Move guardian to threshold edge distance <= 30.000 m -> begins surfacing.
    let exact_z = worm_z + exact_dz;
    assert!(!fpoint_greater_than(
        native_q32_magnitude(0, exact_z - worm_z).saturating_sub(radii_q32),
        target_edge_q32,
    ));
    sim.actors
        .get_mut(&guard_id)
        .unwrap()
        .set_position(worm_x, exact_z);
    sim.update_motion(worm_id, 2, &mut events, SkillUpdate::default())
        .unwrap();
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Transitioning);
        assert_eq!(worm.visibility, Visibility::Hide);
        assert_eq!(worm.agent_override().main_layer, Some(0));
        assert_eq!(worm.agent_override().locked, Some((11, Q32_ONE)));
        assert!(!worm.skills_active);
    }

    // Tick 19 of surfacing: 1 tick before reveal (1.0 s = 20 ticks).
    for _ in 0..19 {
        assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
    }
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Transitioning);
        assert_eq!(worm.visibility, Visibility::Hide);
        assert_eq!(worm.agent_override().main_layer, Some(0));
        assert_eq!(worm.agent_override().locked, Some((11, Q32_ONE)));
        assert!(!worm.skills_active);
    }

    // Tick 20 of surfacing: reveals to Normal while STILL occupying RVO layer 0.
    assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Transitioning);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, Some(0));
        assert_eq!(worm.agent_override().locked, Some((11, Q32_ONE)));
        assert!(!worm.skills_active);
    }

    // Tick 29 of surfacing: 1 tick before completion (1.5 s = 30 ticks).
    for _ in 0..9 {
        assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
    }
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Transitioning);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, Some(0));
        assert_eq!(worm.agent_override().locked, Some((11, Q32_ONE)));
        assert!(!worm.skills_active);
    }

    // Tick 30 of surfacing: completes into Attacking on ground layer, unlocked, skills active.
    assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
    {
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.domain, UnitDomain::Ground);
        assert_eq!(worm.motion.state, MotionState::Attacking);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert_eq!(worm.agent_override().locked, None);
        assert!(!worm.agent_locked());
        assert!(worm.skills_active);
        assert_eq!(worm.motion.next_target_x_q32, worm.x_q32);
        assert_eq!(worm.motion.next_target_z_q32, worm.z_q32);
        assert_eq!(worm.motion.next_speed_q32, 0);
        assert_eq!(worm.motion.next_max_speed_q32, worm.rvo_max_speed_q32);
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_interrupts_death_fight_exit_and_idle_to_attack_lock_loss() {
    let mut pack = reference_pack().clone();
    configure_burrower(&mut pack, 1.0, 1.5, 1.0, 30.0);
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let brawler = rules.units.get_mut("brawler").unwrap();
    brawler.technologies.insert(
        "test_emerge_counter".to_owned(),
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
                                "on": {"machine": "movement", "event": "emerge_finish"},
                                "actions": [{
                                    "kind": "spawn_terrain",
                                    "terrain": "sandstorm",
                                    "radius": 60,
                                    "life_time": 5
                                }],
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
        "test_burrow_heal".to_owned(),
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
                                "on": "on_post_deployment_tick",
                                "guard": {"kind": "all", "guards": [
                                    {"kind": "life_below_max"},
                                    {"kind": "in_state", "machine": "movement", "state": "underground"}
                                ]},
                                "actions": [{"kind": "heal_self", "life_rate": 0.1}],
                                "to": "ready"
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );

    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [test_emerge_counter, test_burrow_heal]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";

    // 1. Death during burrow (Enter) does not hide or move onto layer 0, and
    //    does not fire emerge_finish.
    {
        let mut sim = build_sim(&pack, yaml);
        let worm_id = first_team_unit(&sim, 0);
        begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Moving);
        sim.actors.get_mut(&worm_id).unwrap().life = 0;
        exit_tr(&mut sim, worm_id);
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert!(!worm.agent_locked());
        assert!(worm.skills_active);
        let mut events = Vec::new();
        sim.flush_terrain_events(&mut events);
        assert!(
            events.is_empty(),
            "burrow death must not emit emerge finish"
        );
    }

    // 2. Death during surfacing (Exit) fires emerge_finish exactly once before
    //    death teardown and does not re-fire on subsequent exit_fight.
    {
        let mut sim = build_sim(&pack, yaml);
        let worm_id = first_team_unit(&sim, 0);
        begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..20 {
            update_tr(&mut sim, worm_id);
        }
        begin_tr(
            &mut sim,
            worm_id,
            MotionState::Moving,
            MotionState::Attacking,
        );
        sim.actors.get_mut(&worm_id).unwrap().life = 1000;
        let mut heal_events = Vec::new();
        sim.step_post_deployment_behaviors(&mut heal_events)
            .unwrap();
        assert_eq!(
            sim.actors[&worm_id].life, 1000,
            "exiting on layer 0 must not satisfy underground moving guard"
        );
        assert_eq!(sim.actors[&worm_id].agent_override().main_layer, Some(0));

        sim.actors.get_mut(&worm_id).unwrap().life = 0;
        if sim.actors[&worm_id].motion.state == MotionState::Transitioning {
            exit_tr(&mut sim, worm_id);
        }
        sim.actors.get_mut(&worm_id).unwrap().exit_fight_on_death();
        sim.on_behaviors_unit_dead(worm_id).unwrap();
        sim.actors.get_mut(&worm_id).unwrap().exit_fight();

        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.agent_override().main_layer, None);
        assert!(!worm.agent_locked());
        assert!(worm.skills_active);
        let mut terrain_events = Vec::new();
        sim.flush_terrain_events(&mut terrain_events);
        assert_eq!(
            terrain_events.len(),
            1,
            "death-interrupted emerge must fire emerge_finish exactly once"
        );
    }

    // 3. Final exit_fight preserves distinct lock outcomes across Active, Enter, and Exit.
    {
        let mut sim = build_sim(&pack, yaml);
        let worm_id = first_team_unit(&sim, 0);
        begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..20 {
            update_tr(&mut sim, worm_id);
        }
        sim.actors.get_mut(&worm_id).unwrap().life = 1000;
        let mut heal_events = Vec::new();
        sim.step_post_deployment_behaviors(&mut heal_events)
            .unwrap();
        assert!(
            sim.actors[&worm_id].life > 1000,
            "active underground moving must satisfy underground guard"
        );

        sim.actors.get_mut(&worm_id).unwrap().exit_fight();
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Idle);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert!(
            worm.agent_locked(),
            "clearing active underground phase on fight exit retains agent lock"
        );

        let mut sim_enter = build_sim(&pack, yaml);
        let worm_enter = first_team_unit(&sim_enter, 0);
        begin_tr(
            &mut sim_enter,
            worm_enter,
            MotionState::Idle,
            MotionState::Moving,
        );
        sim_enter.actors.get_mut(&worm_enter).unwrap().exit_fight();
        let worm = &sim_enter.actors[&worm_enter];
        assert_eq!(worm.motion.state, MotionState::Idle);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert!(worm.agent_locked());

        let mut sim_exit = build_sim(&pack, yaml);
        let worm_exit = first_team_unit(&sim_exit, 0);
        begin_tr(
            &mut sim_exit,
            worm_exit,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..20 {
            update_tr(&mut sim_exit, worm_exit);
        }
        begin_tr(
            &mut sim_exit,
            worm_exit,
            MotionState::Moving,
            MotionState::Attacking,
        );
        sim_exit.actors.get_mut(&worm_exit).unwrap().exit_fight();
        let worm = &sim_exit.actors[&worm_exit];
        assert_eq!(worm.motion.state, MotionState::Idle);
        assert_eq!(worm.visibility, Visibility::Normal);
        assert_eq!(worm.agent_override().main_layer, None);
        assert!(!worm.agent_locked());
    }

    // 4. Idle -> Attacking pass-through preserves queued Attacking even if lock drops mid-tick.
    {
        let mut sim = build_sim(&pack, yaml);
        let worm_id = first_team_unit(&sim, 0);
        assert!(sim.transits(worm_id, MotionState::Idle, MotionState::Attacking));
        begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Attacking);
        {
            let worm = &sim.actors[&worm_id];
            assert_eq!(worm.motion.state, MotionState::Transitioning);
            assert!(worm.skills_active);
            assert!(!worm.agent_locked());
            assert_eq!(worm.agent_override().main_layer, None);
        }
        sim.actors
            .get_mut(&worm_id)
            .unwrap()
            .skills
            .main
            .drop_lock();
        sim.cool_motion(SkillRef::main(FightActorRef::Unit(worm_id)));
        assert_eq!(
            sim.actors[&worm_id].motion.state,
            MotionState::Transitioning
        );

        assert_eq!(update_tr(&mut sim, worm_id), Flow::Done);
        let worm = &sim.actors[&worm_id];
        assert_eq!(worm.motion.state, MotionState::Attacking);
        assert_eq!(worm.motion.next_speed_q32, 0);
        let mut terrain_events = Vec::new();
        sim.flush_terrain_events(&mut terrain_events);
        assert_eq!(terrain_events.len(), 0);
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_strike_no_accumulation_waypoint_and_replicate_sandstorm() {
    let mut pack = reference_pack().clone();
    configure_burrower(&mut pack, 1.0, 1.5, 1.0, 30.0);
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let brawler = rules.units.get_mut("brawler").unwrap();
    let strike_tech = |name: &str| {
        (
            name.to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "ready",
                            "emp_policy": "explicit",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "emerge_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_transition_time",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "ready"
                            }]
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        )
    };
    let (k1, v1) = strike_tech("strike_a");
    let (k2, v2) = strike_tech("strike_b");
    brawler.technologies.insert(k1, v1);
    brawler.technologies.insert(k2, v2);
    brawler.technologies.insert(
        "test_replicate".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Production(
                serde_json::from_str(
                    r#"{
                        "trigger": {"machine": "movement", "event": "emerge_start"},
                        "spec": {
                            "unit": "trooper",
                            "level": "parent",
                            "max_batch": 1,
                            "max_alive": 99,
                            "per_time": 1,
                            "appear": "underground_emerge",
                            "produce_time": 1,
                            "offsets": [{"x": 0, "z": 20}],
                            "summon_time": 2
                        }
                    }"#,
                )
                .unwrap(),
            )],
        },
    );
    brawler.technologies.insert(
        "test_sandstorm".to_owned(),
        pack_rules::TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                serde_json::from_str(
                    r#"{
                        "initial": "enabled",
                        "emp_policy": "suspend",
                        "states": {"enabled": {}},
                        "transitions": [{
                            "from": "enabled",
                            "on": {"machine": "movement", "event": "emerge_finish"},
                            "actions": [{
                                "kind": "spawn_terrain",
                                "terrain": "sandstorm",
                                "radius": 80,
                                "life_time": 5
                            }],
                            "to": "enabled"
                        }]
                    }"#,
                )
                .unwrap(),
            ))],
        },
    );

    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [strike_a, strike_b, test_replicate, test_sandstorm]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let worm_id = first_team_unit(&sim, 0);
    let guard_id = first_team_unit(&sim, 1);

    for cycle in 0..2 {
        begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..20 {
            update_tr(&mut sim, worm_id);
        }
        assert_eq!(sim.actors[&worm_id].motion.state, MotionState::Moving);
        assert_eq!(sim.actors[&worm_id].visibility, Visibility::Hide);

        let mut terrain_before = Vec::new();
        sim.flush_terrain_events(&mut terrain_before);
        assert_eq!(terrain_before.len(), 0);

        let creators_before = sim.spawner.has_active_summons();
        begin_tr(
            &mut sim,
            worm_id,
            MotionState::Moving,
            MotionState::Attacking,
        );
        assert!(
            sim.spawner.has_active_summons() && (cycle > 0 || !creators_before),
            "replicate must queue creator at emerge_start"
        );
        let mut terrain_at_start = Vec::new();
        sim.flush_terrain_events(&mut terrain_at_start);
        assert!(
            terrain_at_start.is_empty(),
            "sandstorm must not trigger at emerge_start"
        );

        let mut reveal_tick = None;
        let mut finish_tick = None;
        for tick in 1..=30 {
            update_tr(&mut sim, worm_id);
            if reveal_tick.is_none() && sim.actors[&worm_id].visibility == Visibility::Normal {
                reveal_tick = Some(tick);
            }
            if sim.actors[&worm_id].motion.state == MotionState::Attacking {
                finish_tick = Some(tick);
                break;
            }
        }
        assert_eq!(
            reveal_tick,
            Some(5),
            "cycle {cycle}: reveal must scale to 0.25s (5 ticks) without accumulating"
        );
        assert_eq!(
            finish_tick,
            Some(8),
            "cycle {cycle}: emerge must scale to 0.375s (8 ticks) without accumulating"
        );
        let mut terrain_at_finish = Vec::new();
        sim.flush_terrain_events(&mut terrain_at_finish);
        assert_eq!(
            terrain_at_finish.len(),
            1,
            "cycle {cycle}: sandstorm must spawn on emerge_finish"
        );
    }

    // Waypoint target-loss immediate re-search + lock exit-range check without attack target.
    let worm_x = sim.actors[&worm_id].x_q32;
    let worm_z = sim.actors[&worm_id].z_q32;
    sim.assign_waypoint_path(
        0,
        &[
            QVec3 {
                x: worm_x,
                y: 0,
                z: worm_z,
            },
            QVec3 {
                x: worm_x,
                y: 0,
                z: worm_z + space_to_q32(100_000),
            },
        ],
        space_to_q32(30_000),
    );
    assert!(sim.has_waypoint_command(worm_id));
    let target_search_order = sim.target_search_order();
    sim.enter_idle_clearing_targets(
        SkillRef::main(FightActorRef::Unit(worm_id)),
        &target_search_order,
    )
    .unwrap();
    assert!(
        sim.actors[&worm_id].skills.main.lock_target.is_some(),
        "waypoint target loss on burrower must immediately re-search a target"
    );
    assert_eq!(
        sim.actors[&worm_id].skills.main.search_target_time,
        SEARCH_TARGET_RESET_TICKS
    );

    begin_tr(&mut sim, worm_id, MotionState::Idle, MotionState::Moving);
    for _ in 0..20 {
        update_tr(&mut sim, worm_id);
    }
    let worm_r = sim.actors[&worm_id].rules.collision_radius();
    let guard_r = sim.actors[&guard_id].rules.collision_radius();
    sim.actors
        .get_mut(&guard_id)
        .unwrap()
        .set_position(worm_x, worm_z + space_to_q32(worm_r + guard_r + 25_000));
    {
        let main = &mut sim.actors.get_mut(&worm_id).unwrap().skills.main;
        main.lock_target = Some(FightActorRef::Unit(guard_id));
        main.idle = true;
    }
    let mut events = Vec::new();
    sim.update_motion(worm_id, 50, &mut events, SkillUpdate::default())
        .unwrap();
    assert_eq!(
        sim.actors[&worm_id].motion.state,
        MotionState::Transitioning,
        "burrowed unit under waypoint must still check lock exit range when attack target is None"
    );
}

#[allow(clippy::struct_excessive_bools)]
struct SimMovementBuilder {
    enter: f64,
    exit: f64,
    exit_reveal_at: Option<f64>,
    lock_agent: bool,
    suspend_skills: bool,
    suppress_main_attack: bool,
    rvo_channel: Option<pack_rules::LocomotionRvoChannel>,
    retain_through_exit: bool,
    visibility: Option<pack_rules::LocomotionVisibility>,
    exit_range: Option<f64>,
    check_lock_under_waypoint: bool,
    keep_locked_on_fight_exit: bool,
    idle_touch_mult: Option<i64>,
    enter_start: Option<&'static str>,
    enter_finish: Option<&'static str>,
    exit_start: Option<&'static str>,
    exit_finish: Option<&'static str>,
    notify_exit_finish_on_death: bool,
    active_state: Option<&'static str>,
    layer_held_state: Option<&'static str>,
    scale_enter_action: Option<&'static str>,
    scale_exit_action: Option<&'static str>,
}

impl SimMovementBuilder {
    fn new(enter: f64, exit: f64) -> Self {
        Self {
            enter,
            exit,
            exit_reveal_at: None,
            lock_agent: true,
            suspend_skills: true,
            suppress_main_attack: true,
            rvo_channel: None,
            retain_through_exit: false,
            visibility: None,
            exit_range: None,
            check_lock_under_waypoint: false,
            keep_locked_on_fight_exit: false,
            idle_touch_mult: None,
            enter_start: Some("enter_start"),
            enter_finish: Some("enter_finish"),
            exit_start: Some("exit_start"),
            exit_finish: Some("exit_finish"),
            notify_exit_finish_on_death: false,
            active_state: Some("active"),
            layer_held_state: None,
            scale_enter_action: None,
            scale_exit_action: None,
        }
    }

    fn iso(mut self, channel: &str) -> Self {
        self.rvo_channel = Some(pack_rules::LocomotionRvoChannel::Isolated {
            channel: channel.to_owned(),
        });
        self
    }

    #[allow(clippy::too_many_lines)]
    fn build_spec(self) -> pack_rules::UnitLocomotionSpec {
        use mechcore_modpack::{
            MovementActionSpec, MovementArrivalSpec, MovementCombatSpec, MovementExposedActionSpec,
            MovementExposedOp, MovementMachineSpec, MovementOverlaySpec, MovementStatePhase,
            MovementStateSpec, MovementTransitionMode, MovementTransitionSpec, MovementTrigger,
            ParamSlot, behaviors::TransitionFrom,
        };

        let mut states = BTreeMap::new();
        states.insert("idle".to_owned(), MovementStateSpec::default());

        let mut enter_overlays = Vec::new();
        if self.lock_agent {
            enter_overlays.push(MovementOverlaySpec::LockAgent {});
        }
        if self.suspend_skills {
            enter_overlays.push(MovementOverlaySpec::SuspendSkills {});
        }
        let mut enter_on_enter = vec![MovementActionSpec::StartTimer {
            duration: ParamSlot::lit(self.enter),
            milestone: None,
        }];
        if let Some(ev) = self.enter_start {
            enter_on_enter.push(MovementActionSpec::EmitEvent {
                event: ev.to_owned(),
            });
        }
        states.insert(
            "entering".to_owned(),
            MovementStateSpec {
                phase: MovementStatePhase::Transitioning,
                export_states: Vec::new(),
                overlays: enter_overlays,
                on_enter: enter_on_enter,
            },
        );

        let mut active_overlays = Vec::new();
        if let Some(ch) = &self.rvo_channel {
            active_overlays.push(MovementOverlaySpec::RvoChannel {
                channel: ch.clone(),
            });
        }
        if let Some(vis) = self.visibility {
            active_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
        }
        if self.suppress_main_attack {
            active_overlays.push(MovementOverlaySpec::SuppressMainAttack {});
        }
        let mut active_exports = Vec::new();
        if let Some(st) = self.active_state {
            active_exports.push(st.to_owned());
        }
        if let Some(lh) = self.layer_held_state {
            active_exports.push(lh.to_owned());
        }
        states.insert(
            "active".to_owned(),
            MovementStateSpec {
                phase: MovementStatePhase::Active,
                export_states: active_exports,
                overlays: active_overlays,
                on_enter: Vec::new(),
            },
        );

        let mut exit_base_overlays = Vec::new();
        if self.lock_agent {
            exit_base_overlays.push(MovementOverlaySpec::LockAgent {});
        }
        if self.suspend_skills {
            exit_base_overlays.push(MovementOverlaySpec::SuspendSkills {});
        }
        let mut exit_exports = Vec::new();
        if self.retain_through_exit {
            if let Some(ch) = &self.rvo_channel {
                exit_base_overlays.push(MovementOverlaySpec::RvoChannel {
                    channel: ch.clone(),
                });
            }
            if let Some(lh) = self.layer_held_state {
                exit_exports.push(lh.to_owned());
            }
        }

        let mut transitions = vec![
            MovementTransitionSpec {
                from: TransitionFrom::Single("idle".to_owned()),
                on: MovementTrigger::EnterMoving,
                mode: MovementTransitionMode::Normal,
                actions: Vec::new(),
                to: "entering".to_owned(),
            },
            MovementTransitionSpec {
                from: TransitionFrom::Single("entering".to_owned()),
                on: MovementTrigger::TimerComplete,
                mode: MovementTransitionMode::Normal,
                actions: self
                    .enter_finish
                    .into_iter()
                    .map(|ev| MovementActionSpec::EmitEvent {
                        event: ev.to_owned(),
                    })
                    .collect(),
                to: "active".to_owned(),
            },
        ];

        let exit_finish_actions: Vec<MovementActionSpec> = self
            .exit_finish
            .into_iter()
            .map(|ev| MovementActionSpec::EmitEvent {
                event: ev.to_owned(),
            })
            .collect();

        if let (Some(vis), Some(reveal)) = (self.visibility, self.exit_reveal_at) {
            let mut exit_hidden_overlays = exit_base_overlays.clone();
            exit_hidden_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
            let mut exit_on_enter = vec![MovementActionSpec::StartTimer {
                duration: ParamSlot::lit(self.exit),
                milestone: Some(ParamSlot::lit(reveal)),
            }];
            if let Some(ev) = self.exit_start {
                exit_on_enter.push(MovementActionSpec::EmitEvent {
                    event: ev.to_owned(),
                });
            }
            states.insert(
                "exiting_hidden".to_owned(),
                MovementStateSpec {
                    phase: MovementStatePhase::Transitioning,
                    export_states: exit_exports.clone(),
                    overlays: exit_hidden_overlays,
                    on_enter: exit_on_enter,
                },
            );
            states.insert(
                "exiting_visible".to_owned(),
                MovementStateSpec {
                    phase: MovementStatePhase::Transitioning,
                    export_states: exit_exports,
                    overlays: exit_base_overlays,
                    on_enter: Vec::new(),
                },
            );
            let exit_from = TransitionFrom::Many(vec![
                "exiting_hidden".to_owned(),
                "exiting_visible".to_owned(),
            ]);
            transitions.push(MovementTransitionSpec {
                from: TransitionFrom::Single("active".to_owned()),
                on: MovementTrigger::LeaveMoving,
                mode: MovementTransitionMode::Normal,
                actions: Vec::new(),
                to: "exiting_hidden".to_owned(),
            });
            transitions.push(MovementTransitionSpec {
                from: TransitionFrom::Single("exiting_hidden".to_owned()),
                on: MovementTrigger::TimerMilestone,
                mode: MovementTransitionMode::Normal,
                actions: Vec::new(),
                to: "exiting_visible".to_owned(),
            });
            transitions.push(MovementTransitionSpec {
                from: exit_from.clone(),
                on: MovementTrigger::TimerComplete,
                mode: MovementTransitionMode::Normal,
                actions: exit_finish_actions.clone(),
                to: "idle".to_owned(),
            });
            if self.notify_exit_finish_on_death {
                transitions.push(MovementTransitionSpec {
                    from: exit_from,
                    on: MovementTrigger::Death,
                    mode: MovementTransitionMode::Normal,
                    actions: exit_finish_actions,
                    to: "idle".to_owned(),
                });
            }
        } else {
            let mut exit_overlays = exit_base_overlays;
            if let Some(vis) = self.visibility {
                exit_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
            }
            let mut exit_on_enter = vec![MovementActionSpec::StartTimer {
                duration: ParamSlot::lit(self.exit),
                milestone: None,
            }];
            if let Some(ev) = self.exit_start {
                exit_on_enter.push(MovementActionSpec::EmitEvent {
                    event: ev.to_owned(),
                });
            }
            states.insert(
                "exiting".to_owned(),
                MovementStateSpec {
                    phase: MovementStatePhase::Transitioning,
                    export_states: exit_exports,
                    overlays: exit_overlays,
                    on_enter: exit_on_enter,
                },
            );
            transitions.push(MovementTransitionSpec {
                from: TransitionFrom::Single("active".to_owned()),
                on: MovementTrigger::LeaveMoving,
                mode: MovementTransitionMode::Normal,
                actions: Vec::new(),
                to: "exiting".to_owned(),
            });
            transitions.push(MovementTransitionSpec {
                from: TransitionFrom::Single("exiting".to_owned()),
                on: MovementTrigger::TimerComplete,
                mode: MovementTransitionMode::Normal,
                actions: exit_finish_actions.clone(),
                to: "idle".to_owned(),
            });
            if self.notify_exit_finish_on_death {
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Single("exiting".to_owned()),
                    on: MovementTrigger::Death,
                    mode: MovementTransitionMode::Normal,
                    actions: exit_finish_actions,
                    to: "idle".to_owned(),
                });
            }
        }

        if self.keep_locked_on_fight_exit {
            transitions.push(MovementTransitionSpec {
                from: TransitionFrom::Single("active".to_owned()),
                on: MovementTrigger::FightExit,
                mode: MovementTransitionMode::Normal,
                actions: vec![MovementActionSpec::KeepAgentLocked {}],
                to: "idle".to_owned(),
            });
        }

        let mut exposed_actions = BTreeMap::new();
        if let (Some(act), Some(ev)) = (self.scale_enter_action, self.enter_start) {
            exposed_actions.insert(
                act.to_owned(),
                MovementExposedActionSpec {
                    op: MovementExposedOp::ScaleActiveTimer,
                    allowed_on_event: ev.to_owned(),
                },
            );
        }
        if let (Some(act), Some(ev)) = (self.scale_exit_action, self.exit_start) {
            exposed_actions.insert(
                act.to_owned(),
                MovementExposedActionSpec {
                    op: MovementExposedOp::ScaleActiveTimer,
                    allowed_on_event: ev.to_owned(),
                },
            );
        }

        pack_rules::UnitLocomotionSpec::Inline(Box::new(MovementMachineSpec {
            initial: "idle".to_owned(),
            states,
            transitions,
            exposed_actions,
            arrival: MovementArrivalSpec {
                exit_range: self.exit_range.map(ParamSlot::lit),
                check_lock_under_waypoint: ParamSlot::lit(self.check_lock_under_waypoint),
            },
            combat: MovementCombatSpec {
                idle_touch_radius_multiplier: self.idle_touch_mult.map(ParamSlot::lit),
                reaches_hidden_non_stealth: ParamSlot::lit(false),
                waypoint_immediate_research: ParamSlot::lit(false),
                defer_fight_end_drain: ParamSlot::lit(false),
            },
        }))
    }

    fn build_def(self, iso_layer: i32) -> MovementAbilityDef {
        let iso_name = match &self.rvo_channel {
            Some(pack_rules::LocomotionRvoChannel::Isolated { channel }) => Some(channel.clone()),
            _ => None,
        };
        let spec = self.build_spec();
        let compiled = spec
            .resolve("test_unit", &BTreeMap::new())
            .expect("test movement spec compiles");
        let mut layers = BTreeMap::new();
        if let Some(ref ch) = iso_name {
            layers.insert(ch.as_str(), iso_layer);
        }
        MovementAbilityDef::from_compiled(&compiled, &layers).expect("sim movement def builds")
    }
}

fn active_rvo_layer(def: &MovementAbilityDef) -> Option<i32> {
    def.states
        .iter()
        .find(|st| st.phase == MovementStatePhase::Active)
        .and_then(|st| st.overlays.rvo_layer)
}

fn visible_cruise_ability_def(layer: i32, exit_range_space: i64) -> MovementAbilityDef {
    let mut b = SimMovementBuilder::new(0.5, 1.0).iso("cruise");
    b.retain_through_exit = true;
    #[allow(clippy::cast_precision_loss)]
    {
        b.exit_range = Some(exit_range_space as f64 / 1_000.0);
    }
    b.enter_start = Some("cruise_enter_start");
    b.enter_finish = None;
    b.exit_start = Some("cruise_exit_start");
    b.exit_finish = Some("cruise_exit_finish");
    b.notify_exit_finish_on_death = true;
    b.active_state = Some("cruising");
    b.layer_held_state = Some("cruise_layer_held");
    b.scale_exit_action = Some("scale_transition_time");
    b.build_def(layer)
}

fn compile_inline_bound_behavior(json: &str) -> crate::modifier::BoundBehavior {
    let spec: mechcore_modpack::behaviors::BehaviorMachineSpec =
        serde_json::from_str(json).expect("valid behavior JSON");
    let machine = BehaviorEffect::Inline(spec)
        .compile("test_observer", &BTreeMap::new())
        .expect("compile behavior");
    crate::modifier::BoundBehavior {
        source_kind: crate::modifier::RuleSourceKind::Technology,
        source_id: 9001,
        emp_immune: false,
        level: 1,
        template: None,
        machine,
    }
}

fn install_movement_ability(sim: &mut Simulation, unit_id: u64, def: MovementAbilityDef) {
    def.validate().expect("valid movement ability def");
    let actor = sim.actors.get_mut(&unit_id).expect("unit exists");
    actor.rules.movement_ability = Some(std::sync::Arc::new(def));
    actor.movement_ability = MovementAbilityState::of_unit(&actor.rules);
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_visible_custom_layer_variant_reuses_executor_and_provider_contract() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let brawler = rules.units.get_mut("brawler").unwrap();
    brawler.has_body = true;
    brawler
        .skill_slots
        .get_mut("main")
        .and_then(|s| s.skill.as_mut())
        .unwrap()
        .targeting
        .range = 60.0;

    // Spawn TWO instances of `brawler` (index 0 and index 1) to verify complete
    // per-instance isolation for timers, phase, subscriptions, and scaling.
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units:
  - {name: brawler, index: 0, position: {x: -45, y: -125}}
  - {name: brawler, index: 1, position: {x: 45, y: -125}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -120}}
";
    let mut sim = build_sim(&pack, yaml);
    let blue_units: Vec<u64> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| a.placement.unit_id)
        .collect();
    assert_eq!(blue_units.len(), 2);
    let cruiser_a = blue_units[0];
    let cruiser_b = blue_units[1];
    let guard_id = first_team_unit(&sim, 1);

    let cruise_def = visible_cruise_ability_def(3, 20_000);
    install_movement_ability(&mut sim, cruiser_a, cruise_def.clone());
    install_movement_ability(&mut sim, cruiser_b, cruise_def);

    // Attempting to bind burrow consumers onto the visible cruise provider MUST
    // fail closed at host-binding time (no silent misfire).
    let burrow_consumer = compile_inline_bound_behavior(
        r#"{
            "initial": "ready",
            "emp_policy": "explicit",
            "states": {"ready": {}},
            "transitions": [
                {
                    "from": "ready",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": -0.5}
                    }],
                    "to": "ready"
                },
                {
                    "from": "ready",
                    "on": {"machine": "movement", "event": "emerge_finish"},
                    "actions": [{"kind": "spawn_terrain", "terrain": "sandstorm", "radius": 50, "life_time": 4}],
                    "to": "ready"
                }
            ]
        }"#,
    );
    let err = sim
        .bind_and_activate_movement_behavior(cruiser_a, &burrow_consumer, &[])
        .expect_err("burrow event consumer must fail closed on non-burrow cruise provider")
        .to_string();
    assert!(err.contains("emerge_start"), "got: {err}");

    let burrow_heal = compile_inline_bound_behavior(
        r#"{
            "initial": "ready",
            "emp_policy": "suspend",
            "states": {"ready": {}},
            "transitions": [{
                "from": "ready",
                "on": "on_post_deployment_tick",
                "guard": {"kind": "all", "guards": [
                    {"kind": "life_below_max"},
                    {"kind": "in_state", "machine": "movement", "state": "underground"}
                ]},
                "actions": [{"kind": "heal_self", "life_rate": 0.1}],
                "to": "ready"
            }]
        }"#,
    );
    let state_err = sim
        .bind_and_activate_movement_behavior(cruiser_b, &burrow_heal, &[])
        .expect_err("burrow state consumer must fail closed on non-burrow cruise provider")
        .to_string();
    assert!(state_err.contains("underground"), "got: {state_err}");

    // Verify no burrow privileges leaked onto the visible custom-layer policy.
    {
        let a = &sim.actors[&cruiser_a];
        assert_eq!(a.visibility, Visibility::Normal);
        assert_eq!(
            a.touch_range_q32(MotionState::Idle),
            space_to_q32(a.rules.collision_radius()) * 2
        );
        assert!(!sim.reaches_hidden(FightActorRef::Unit(cruiser_a), Visibility::Hide));
        assert!(!sim.reaches_hidden(FightActorRef::Unit(cruiser_a), Visibility::Disappear));
        assert!(!a.movement_researches_on_waypoint_target_loss());
        assert!(!a.movement_checks_waypoint_exit_reach());
        assert!(!a.movement_defers_fight_end_drain());
        assert!(!sim.transits(cruiser_a, MotionState::Idle, MotionState::Attacking));
        assert!(sim.transits(cruiser_a, MotionState::Idle, MotionState::Moving));
    }

    // Attach a purely declarative cruise observer ONLY on `cruiser_a`, using
    // real `machine: "movement"` event/state/action syntax with zero Rust symbol maps:
    let observer = compile_inline_bound_behavior(
        r#"{
            "initial": "idle",
            "emp_policy": "explicit",
            "states": {
                "idle": {},
                "entered": {},
                "landed": {}
            },
            "transitions": [
                {"from": "*", "on": {"machine": "movement", "event": "cruise_enter_start"}, "to": "entered"},
                {
                    "from": "entered",
                    "on": "on_post_deployment_tick",
                    "guard": {"kind": "all", "guards": [
                        {"kind": "life_below_max"},
                        {"kind": "in_state", "machine": "movement", "state": "cruising"}
                    ]},
                    "actions": [{"kind": "heal_self", "life_rate": 0.1}],
                    "to": "entered"
                },
                {
                    "from": "entered",
                    "on": {"machine": "movement", "event": "cruise_exit_start"},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": -0.5}
                    }],
                    "to": "entered"
                },
                {
                    "from": "entered",
                    "on": {"machine": "movement", "event": "cruise_exit_finish"},
                    "actions": [{"kind": "spawn_temporary_shield", "radius": 25, "energy": 5000}],
                    "to": "landed"
                }
            ]
        }"#,
    );
    sim.bind_and_activate_movement_behavior(cruiser_a, &observer, &[])
        .unwrap();

    // 1. cruiser_a enters cruise (0.5 s = 10 ticks): stays Normal, locks agent, suspends skills.
    begin_tr(&mut sim, cruiser_a, MotionState::Idle, MotionState::Moving);
    assert_eq!(sim.actors[&cruiser_a].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&cruiser_a].agent_override().main_layer, None);
    assert!(sim.actors[&cruiser_a].agent_locked());
    assert!(!sim.actors[&cruiser_a].skills_active);
    assert_eq!(sim.actors[&cruiser_b].motion.state, MotionState::Idle);
    assert!(!sim.actors[&cruiser_b].agent_locked());

    for _ in 0..10 {
        update_tr(&mut sim, cruiser_a);
    }
    {
        let a = &sim.actors[&cruiser_a];
        assert_eq!(a.motion.state, MotionState::Moving);
        assert_eq!(
            a.visibility,
            Visibility::Normal,
            "visible variant never hides"
        );
        assert_eq!(a.agent_override().main_layer, Some(3));
        assert!(!a.agent_locked());
        assert!(a.skills_active);
        assert!(a.movement_suppresses_main_attack_start());
        assert!(
            a.eval_movement_state(MovementStateId(0)),
            "cruising is true in Active"
        );
        assert!(
            a.eval_movement_state(MovementStateId(1)),
            "cruise_layer_held is true in Active"
        );
    }

    // Confirm RVO agent build receives main_layer == 3 while cruiser_b stays on ground layer 1.
    sim.rvo.counter = 3;
    sim.step_rvo();
    let layer_of = |id: u64| {
        sim.rvo
            .agents
            .iter()
            .find(|agent| agent.key == RvoAgentKey::Unit(id))
            .map(|agent| agent.main_layer)
    };
    assert_eq!(layer_of(cruiser_a), Some(3));
    assert_eq!(layer_of(cruiser_b), Some(1));

    // While cruising: observer's `cruising` heal fires on cruiser_a, whereas
    // cruiser_b (without observer) stays untouched.
    begin_tr(&mut sim, cruiser_b, MotionState::Idle, MotionState::Moving);
    for _ in 0..10 {
        update_tr(&mut sim, cruiser_b);
    }
    assert_eq!(sim.actors[&cruiser_b].agent_override().main_layer, Some(3));
    sim.actors.get_mut(&cruiser_a).unwrap().life = 5_000;
    sim.actors.get_mut(&cruiser_b).unwrap().life = 5_000;
    let mut heal_events = Vec::new();
    sim.step_post_deployment_behaviors(&mut heal_events)
        .unwrap();
    assert!(
        sim.actors[&cruiser_a].life > 5_000,
        "cruise observer bound to `cruising` must heal while Active"
    );
    assert_eq!(sim.actors[&cruiser_b].life, 5_000);

    // 2. Arrival check on cruiser_a: exit_range is 20 m (main weapon range is 60 m).
    let a_r = sim.actors[&cruiser_a].rules.collision_radius();
    let g_r = sim.actors[&guard_id].rules.collision_radius();
    let a_x = sim.actors[&cruiser_a].x_q32;
    let a_z = sim.actors[&cruiser_a].z_q32;
    sim.actors
        .get_mut(&guard_id)
        .unwrap()
        .set_position(a_x, a_z + space_to_q32(a_r + g_r + 25_000));
    {
        let main = &mut sim.actors.get_mut(&cruiser_a).unwrap().skills.main;
        main.lock_target = Some(FightActorRef::Unit(guard_id));
        main.idle = false;
    }
    let mut motion_events = Vec::new();
    sim.update_motion(cruiser_a, 10, &mut motion_events, SkillUpdate::default())
        .unwrap();
    assert_eq!(
        sim.actors[&cruiser_a].motion.state,
        MotionState::Moving,
        "25 m exceeds 20 m cruise exit range even though within 60 m weapon range"
    );

    // Move within 20 m -> triggers exit transition, scaled by cruise observer to 10 ticks!
    sim.actors
        .get_mut(&guard_id)
        .unwrap()
        .set_position(a_x, a_z + space_to_q32(a_r + g_r + 18_000));
    sim.update_motion(cruiser_a, 11, &mut motion_events, SkillUpdate::default())
        .unwrap();
    {
        let a = &sim.actors[&cruiser_a];
        assert_eq!(a.motion.state, MotionState::Transitioning);
        assert_eq!(a.visibility, Visibility::Normal);
        assert_eq!(a.agent_override().main_layer, Some(3));
        assert!(a.agent_locked());
        assert!(!a.skills_active);
        let cruising_id = a
            .rules
            .movement_ability
            .as_deref()
            .unwrap()
            .exports
            .resolve_state("cruising")
            .unwrap();
        let layer_held_id = a
            .rules
            .movement_ability
            .as_deref()
            .unwrap()
            .exports
            .resolve_state("cruise_layer_held")
            .unwrap();
        assert!(!a.eval_movement_state(cruising_id));
        assert!(a.eval_movement_state(layer_held_id));
    }
    sim.actors.get_mut(&cruiser_a).unwrap().life = 4_000;
    sim.step_post_deployment_behaviors(&mut heal_events)
        .unwrap();
    assert_eq!(sim.actors[&cruiser_a].life, 4_000);

    for _ in 0..9 {
        update_tr(&mut sim, cruiser_a);
        assert_eq!(
            sim.actors[&cruiser_a].motion.state,
            MotionState::Transitioning
        );
        assert_eq!(sim.actors[&cruiser_a].visibility, Visibility::Normal);
    }
    update_tr(&mut sim, cruiser_a);
    {
        let a = &sim.actors[&cruiser_a];
        assert_eq!(a.motion.state, MotionState::Attacking);
        assert_eq!(a.visibility, Visibility::Normal);
        assert_eq!(a.agent_override().main_layer, None);
        assert!(!a.agent_locked());
        assert!(a.skills_active);
    }

    let mut shield_events = Vec::new();
    sim.flush_shield_events(&mut shield_events);
    assert_eq!(
        shield_events.len(),
        1,
        "cruise observer must receive cruise_exit_finish through production path"
    );

    // 3. cruiser_b exits WITHOUT the cruise observer -> takes full unscaled 20 ticks.
    begin_tr(&mut sim, cruiser_b, MotionState::Moving, MotionState::Idle);
    for _ in 0..19 {
        update_tr(&mut sim, cruiser_b);
        assert_eq!(
            sim.actors[&cruiser_b].motion.state,
            MotionState::Transitioning
        );
    }
    update_tr(&mut sim, cruiser_b);
    assert_eq!(sim.actors[&cruiser_b].motion.state, MotionState::Idle);
    assert_eq!(sim.actors[&cruiser_b].agent_override().main_layer, None);

    // 4. Active fight exit on visible variant restores layer without keeping agent locked.
    begin_tr(&mut sim, cruiser_b, MotionState::Idle, MotionState::Moving);
    for _ in 0..10 {
        update_tr(&mut sim, cruiser_b);
    }
    assert_eq!(sim.actors[&cruiser_b].agent_override().main_layer, Some(3));
    sim.actors.get_mut(&cruiser_b).unwrap().exit_fight();
    assert_eq!(sim.actors[&cruiser_b].agent_override().main_layer, None);
    assert!(!sim.actors[&cruiser_b].agent_locked());
    assert_eq!(sim.actors[&cruiser_b].visibility, Visibility::Normal);
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_enter_windup_scaling_and_active_only_layer_retention() {
    let pack = reference_pack().clone();
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let unit_id = first_team_unit(&sim, 0);

    let empty_def = {
        let mut b = SimMovementBuilder::new(0.5, 1.0).iso("empty_cruise");
        b.enter_start = None;
        b.enter_finish = None;
        b.exit_start = None;
        b.exit_finish = None;
        b.active_state = None;
        b.build_def(4)
    };
    empty_def
        .validate()
        .expect("empty exports validate cleanly");

    let windup_def = {
        let mut b = SimMovementBuilder::new(1.0, 0.5).iso("windup");
        b.lock_agent = false;
        b.suspend_skills = false;
        b.suppress_main_attack = false;
        b.retain_through_exit = false;
        b.enter_start = Some("windup_start");
        b.enter_finish = None;
        b.exit_start = None;
        b.exit_finish = None;
        b.active_state = None;
        b.scale_enter_action = Some("scale_windup");
        b.build_def(4)
    };
    install_movement_ability(&mut sim, unit_id, windup_def);

    // Pure declarative ModPack v2 JSON exercising EnterStart windup scaling!
    let machine = compile_inline_bound_behavior(
        r#"{
            "initial": "ready",
            "emp_policy": "explicit",
            "states": {"ready": {}},
            "transitions": [{
                "from": "*",
                "on": {"machine": "movement", "event": "windup_start"},
                "actions": [{
                    "kind": "machine_action",
                    "machine": "movement",
                    "action": "scale_windup",
                    "params": {"rate": -0.5}
                }],
                "to": "ready"
            }]
        }"#,
    );
    sim.bind_and_activate_movement_behavior(unit_id, &machine, &[])
        .unwrap();

    // Enter starts unlocked, keeps skills active, and scales 1.0 s -> 0.5 s (10 ticks).
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    assert!(!sim.actors[&unit_id].agent_locked());
    assert!(sim.actors[&unit_id].skills_active);
    for _ in 0..9 {
        update_tr(&mut sim, unit_id);
        assert_eq!(
            sim.actors[&unit_id].motion.state,
            MotionState::Transitioning
        );
    }
    update_tr(&mut sim, unit_id);
    assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Moving);
    assert_eq!(sim.actors[&unit_id].agent_override().main_layer, Some(4));
    assert!(!sim.actors[&unit_id].movement_suppresses_main_attack_start());
    assert_eq!(
        sim.actors[&unit_id].movement_active_exit_reached(0, 0),
        None,
        "ArrivalPolicy::Default delegates reach back to standard weapon checks"
    );

    // ActiveOnly releases layer 4 immediately upon starting Exit.
    begin_tr(
        &mut sim,
        unit_id,
        MotionState::Moving,
        MotionState::Attacking,
    );
    assert_eq!(
        sim.actors[&unit_id].agent_override().main_layer,
        None,
        "ActiveOnly releases special RVO layer immediately when exiting starts"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_review_regressions_visibility_release_enter_finish_and_unique_points() {
    // 1. Validation rejects duplicate exported event names.
    let duplicate_def = MovementAbilityDef {
        exports: crate::rules::MovementProviderExports {
            events: vec!["dup_event".to_owned(), "dup_event".to_owned()],
            states: Vec::new(),
            actions: Vec::new(),
        },
        ..visible_cruise_ability_def(3, 20_000)
    };
    assert!(
        duplicate_def.validate().is_err(),
        "duplicate exported event names must be rejected during validation"
    );

    // 2. Hidden active-phase policy with no reveal milestone still restores
    //    `Visibility::Normal` on normal exit completion; and a consumer bound to an
    //    enter-finish event dispatches cleanly.
    let pack = reference_pack().clone();
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let unit_id = first_team_unit(&sim, 0);

    let phase_def = {
        let mut b = SimMovementBuilder::new(0.5, 1.0).iso("phase_vis");
        b.retain_through_exit = true;
        b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
        b.exit_range = Some(20.0);
        b.enter_start = None;
        b.enter_finish = Some("entered_active");
        b.exit_start = None;
        b.exit_finish = None;
        b.active_state = None;
        b.build_def(3)
    };
    install_movement_ability(&mut sim, unit_id, phase_def);

    let enter_finish_observer = compile_inline_bound_behavior(
        r#"{
            "initial": "waiting",
            "emp_policy": "explicit",
            "states": {"waiting": {}, "active_observed": {}},
            "transitions": [{
                "from": "waiting",
                "on": {"machine": "movement", "event": "entered_active"},
                "actions": [{"kind": "spawn_temporary_shield", "radius": 20, "energy": 3000}],
                "to": "active_observed"
            }]
        }"#,
    );
    sim.bind_and_activate_movement_behavior(unit_id, &enter_finish_observer, &[])
        .unwrap();

    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    let mut shields = Vec::new();
    sim.flush_shield_events(&mut shields);
    assert_eq!(
        shields.len(),
        0,
        "EnterFinish observer must not fire on EnterStart"
    );
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }
    assert_eq!(sim.actors[&unit_id].visibility, Visibility::Hide);
    sim.flush_shield_events(&mut shields);
    assert_eq!(
        shields.len(),
        1,
        "consumer bound to EnterFinish export must fire when Enter completes"
    );

    begin_tr(
        &mut sim,
        unit_id,
        MotionState::Moving,
        MotionState::Attacking,
    );
    for _ in 0..19 {
        update_tr(&mut sim, unit_id);
        assert_eq!(sim.actors[&unit_id].visibility, Visibility::Hide);
    }
    update_tr(&mut sim, unit_id);
    assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Attacking);
    assert_eq!(
        sim.actors[&unit_id].visibility,
        Visibility::Normal,
        "exit completion must restore Visibility::Normal when no mid-exit reveal ran"
    );

    // 3. Standard drain entering Idle before final exit_fight must still release
    //    active movement phase and special RVO layer.
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }
    assert_eq!(sim.actors[&unit_id].agent_override().main_layer, Some(3));
    sim.actors
        .get_mut(&unit_id)
        .unwrap()
        .lose_target_motion(true, false);
    assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Idle);
    sim.actors.get_mut(&unit_id).unwrap().exit_fight();
    assert_eq!(
        sim.actors[&unit_id].agent_override().main_layer,
        None,
        "exit_fight must clear active movement layer even if drain already entered Idle"
    );
    assert_eq!(sim.actors[&unit_id].visibility, Visibility::Normal);

    // 4. KeepActive timed transition must not be overwritten by skill-driven lose_target_motion.
    let mut keep_active_def = visible_cruise_ability_def(5, 20_000);
    for st in &mut keep_active_def.states {
        st.overlays.suspend_skills = false;
    }
    install_movement_ability(&mut sim, unit_id, keep_active_def);
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    assert_eq!(
        sim.actors[&unit_id].motion.state,
        MotionState::Transitioning
    );
    assert!(sim.actors[&unit_id].skills_active);
    sim.actors
        .get_mut(&unit_id)
        .unwrap()
        .lose_target_motion(true, false);
    assert_eq!(
        sim.actors[&unit_id].motion.state,
        MotionState::Transitioning,
        "timed movement transition must not be clobbered to Idle by skill target loss"
    );
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }
    assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Moving);
    assert_eq!(sim.actors[&unit_id].agent_override().main_layer, Some(5));
    assert!(!sim.actors[&unit_id].agent_locked());

    // 5. ArrivalPolicy::Default + ActiveAttackGate::Suppress + KeepActive must begin
    //    the exit transition BEFORE attack_in_range can initiate an attack.
    let guard_id = first_team_unit(&sim, 1);
    let mut default_suppress_def = visible_cruise_ability_def(5, 20_000);
    default_suppress_def.arrival = ArrivalPolicy::Default;
    for st in &mut default_suppress_def.states {
        st.overlays.suspend_skills = false;
    }
    install_movement_ability(&mut sim, unit_id, default_suppress_def);
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }
    let u_x = sim.actors[&unit_id].x_q32;
    let u_z = sim.actors[&unit_id].z_q32;
    let u_r = sim.actors[&unit_id].rules.collision_radius();
    let g_r = sim.actors[&guard_id].rules.collision_radius();
    sim.actors
        .get_mut(&guard_id)
        .unwrap()
        .set_position(u_x, u_z + space_to_q32(u_r + g_r));
    {
        let main = &mut sim.actors.get_mut(&unit_id).unwrap().skills.main;
        main.lock_target = Some(FightActorRef::Unit(guard_id));
        main.idle = false;
        main.set_phase(super::skill::FightSkillPhase::Idle);
    }
    let mut motion_events = Vec::new();
    sim.update_motion(unit_id, 50, &mut motion_events, SkillUpdate::default())
        .unwrap();
    assert_eq!(
        sim.actors[&unit_id].motion.state,
        MotionState::Transitioning,
        "Default arrival with Suppress must enter Exit transition before attacking"
    );
    assert_eq!(
        sim.actors[&unit_id].skills.main.phase(),
        super::skill::FightSkillPhase::Idle,
        "attack_in_range must not start Prepare/Attack before exit begins"
    );
    assert!(sim.actors[&unit_id].skills.main.pending().is_none());

    // 6. bind_and_activate_movement_behavior must activate only the newly bound
    //    instance without prematurely activating deferred behaviors on a travelling unit.
    let mut travel_pack = reference_pack().clone();
    let travel_rules = std::sync::Arc::make_mut(&mut travel_pack.rules);
    travel_rules
        .units
        .get_mut("brawler")
        .unwrap()
        .technologies
        .insert(
            "deferred_stat_tech".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                    serde_json::from_str(
                        r#"{
                            "initial": "active",
                            "states": {
                                "active": {
                                    "overlays": [{"type": "stat_modifiers", "move_speed_add": 5}]
                                }
                            }
                        }"#,
                    )
                    .unwrap(),
                ))],
            },
        );
    let travel_yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs: {brawler: [deferred_stat_tech]}
  units: [{name: brawler, index: 0, position: {x: -335, y: 45}, travelling: true}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut travel_sim = build_sim(&travel_pack, travel_yaml);
    let traveller = first_team_unit(&travel_sim, 0);
    let speed_before = travel_sim.actors[&traveller].stats.move_speed_q32();
    let extra_observer =
        compile_inline_bound_behavior(r#"{"initial": "idle", "states": {"idle": {}}}"#);
    travel_sim
        .bind_and_activate_movement_behavior(traveller, &extra_observer, &[])
        .unwrap();
    assert_eq!(
        travel_sim.actors[&traveller].stats.move_speed_q32(),
        speed_before,
        "binding one observer must not activate unrelated deferred travelling tech behaviors"
    );

    // 7. Standalone main skills must enforce `ActiveAttackGate::Suppress` on idle
    //    attack initiation (slot 0 and sibling slots) while allowing ongoing `Attack`.
    let mut standalone_pack = reference_pack().clone();
    {
        let rules = std::sync::Arc::make_mut(&mut standalone_pack.rules);
        let guardian = rules.units.get_mut("guardian").expect("guardian exists");
        let main_slot = guardian
            .skill_slots
            .get_mut("main")
            .expect("guardian main slot exists");
        main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Standalone;
        main_slot.topology.indices = vec![0, 1];
        main_slot.topology.per_skill = Some(1);
        let main_skill = main_slot
            .skill
            .as_mut()
            .expect("guardian main skill exists");
        main_skill.targeting.range = 110.0;
        main_skill.targeting.attack_half_angle = 180.0;
        main_skill.cadence.timing.interval = 2.0;
        main_skill.cadence.timing.interval_offset = 0.0;
        main_skill.cadence.timing.prepare = 0.2;
        main_skill.cadence.timing.attack_point = 0.0;
    }
    let standalone_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut standalone_sim = build_sim(&standalone_pack, standalone_yaml);
    let cruiser = first_team_unit(&standalone_sim, 0);
    let target = first_team_unit(&standalone_sim, 1);
    assert!(standalone_sim.actors[&cruiser].skills.main.standalone());

    let mut standalone_suppress_def = visible_cruise_ability_def(5, 20_000);
    for st in &mut standalone_suppress_def.states {
        st.overlays.suspend_skills = false;
    }
    install_movement_ability(&mut standalone_sim, cruiser, standalone_suppress_def);

    let cx = standalone_sim.actors[&cruiser].x_q32;
    let cz = standalone_sim.actors[&cruiser].z_q32;
    standalone_sim
        .actors
        .get_mut(&target)
        .unwrap()
        .set_position(cx, cz + space_to_q32(90_000));
    begin_tr(
        &mut standalone_sim,
        cruiser,
        MotionState::Idle,
        MotionState::Moving,
    );
    for _ in 0..10 {
        update_tr(&mut standalone_sim, cruiser);
    }
    assert!(standalone_sim.actors[&cruiser].movement_suppresses_main_attack_start());

    standalone_sim.step(1).unwrap();
    assert!(standalone_sim.actors[&cruiser].movement_suppresses_main_attack_start());
    assert_eq!(
        standalone_sim.actors[&cruiser].skills.main.attack_target(),
        Some(FightActorRef::Unit(target)),
        "standalone slot 0 must have acquired the enemy in range"
    );
    assert_eq!(
        standalone_sim.actors[&cruiser].skills.main.phase(),
        super::skill::FightSkillPhase::Idle,
        "standalone slot 0 must not initiate Prepare/Attack while movement suppresses attack start"
    );
    assert_eq!(
        standalone_sim.actors[&cruiser]
            .skills
            .main
            .sibling(1)
            .phase(),
        super::skill::FightSkillPhase::Idle,
        "standalone sibling slot must not initiate Prepare/Attack while movement suppresses attack start"
    );
    assert!(
        standalone_sim.actors[&cruiser]
            .skills
            .main
            .pending()
            .is_none()
    );

    {
        let main = &mut standalone_sim.actors.get_mut(&cruiser).unwrap().skills.main;
        main.lock_target = Some(FightActorRef::Unit(target));
        main.idle = false;
        main.next_attack_step = 0;
        main.set_phase(super::skill::FightSkillPhase::Attack);
    }
    standalone_sim
        .start_standalone_core(cruiser, 2, false, false)
        .unwrap();
    assert!(
        standalone_sim.actors[&cruiser]
            .skills
            .main
            .pending()
            .is_some(),
        "ongoing Attack phase on standalone core must continue firing"
    );

    // 8. bind_and_activate_movement_behavior must initialize `domain_state` for
    //    domain-changing behaviors (with corrections) before activation and
    //    preserve any existing `domain_state` entry on subsequent bindings.
    let mut domain_sim = build_sim(reference_pack(), yaml);
    let flyer = first_team_unit(&domain_sim, 0);
    install_movement_ability(
        &mut domain_sim,
        flyer,
        visible_cruise_ability_def(5, 20_000),
    );
    let air_bonus = crate::data::Entry {
        index: crate::data::Index::AttackDamage,
        source: crate::data::OverlaySource::Module("TestCruiseAirSpec"),
        correction: crate::data::Correction::Value(250),
    };
    let domain_corrections = vec![(
        crate::rules::UnitDomain::Air,
        crate::data::Channel::Skill,
        air_bonus,
    )];
    let base_damage = domain_sim.actors[&flyer]
        .stats
        .attack_damage_against(crate::rules::UnitDomain::Ground);
    let enter_air_behavior = compile_inline_bound_behavior(
        r#"{
            "initial": "grounded",
            "states": {"grounded": {}, "airborne": {}},
            "transitions": [{
                "from": "grounded",
                "on": {"machine": "movement", "event": "cruise_enter_start"},
                "actions": [{"kind": "set_modifier_domain", "domain": "opposite"}],
                "to": "airborne"
            }]
        }"#,
    );
    domain_sim
        .bind_and_activate_movement_behavior(flyer, &enter_air_behavior, &domain_corrections)
        .unwrap();
    begin_tr(
        &mut domain_sim,
        flyer,
        MotionState::Idle,
        MotionState::Moving,
    );
    let airborne_damage = domain_sim.actors[&flyer]
        .stats
        .attack_damage_against(crate::rules::UnitDomain::Ground);
    assert_eq!(
        airborne_damage,
        base_damage + 250,
        "dynamically bound domain-changing behavior must initialize domain_state and apply corrections"
    );

    let exit_ground_behavior = compile_inline_bound_behavior(
        r#"{
            "initial": "ready",
            "states": {"ready": {}, "landed": {}},
            "transitions": [{
                "from": "ready",
                "on": {"machine": "movement", "event": "cruise_exit_start"},
                "actions": [{"kind": "set_modifier_domain", "domain": "base"}],
                "to": "landed"
            }]
        }"#,
    );
    domain_sim
        .bind_and_activate_movement_behavior(flyer, &exit_ground_behavior, &[])
        .unwrap();
    for _ in 0..10 {
        update_tr(&mut domain_sim, flyer);
    }
    begin_tr(
        &mut domain_sim,
        flyer,
        MotionState::Moving,
        MotionState::Attacking,
    );
    assert_eq!(
        domain_sim.actors[&flyer]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground),
        base_damage,
        "preserving existing domain_state must cleanly retract the Air correction on return to Base"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_round2_host_binding_validation_events_and_custom_production() {
    // 1. Fail-closed host-time binding across unit techs, equipments, templates,
    //    timing windows, parameter signatures, and movement-event productions.
    let base_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [bad_tech]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let check_tech_rejected = |with_burrow: bool, effect_json: &str, expected_substr: &str| {
        let mut pack = reference_pack().clone();
        if with_burrow {
            configure_burrower(&mut pack, 1.0, 1.5, 1.0, 30.0);
        }
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.units.get_mut("brawler").unwrap().technologies.insert(
            "bad_tech".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![serde_json::from_str(effect_json).unwrap()],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("catalog compiles");
        let parsed = catalog.document.parse_layout_yaml(base_yaml).unwrap();
        let err = prepare(parsed, &catalog)
            .expect_err("invalid movement binding must fail closed")
            .to_string();
        assert!(
            err.contains(expected_substr),
            "expected error containing {expected_substr:?}, got: {err}"
        );
    };

    // 1a. Missing movement provider on ordinary unit (behavior event & state & production).
    check_tech_rejected(
        false,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"to":"a"}]}"#,
        "no movement ability",
    );
    check_tech_rejected(
        false,
        r#"{"type":"production","trigger":{"machine":"movement","event":"emerge_start"},"spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","produce_time":1}}"#,
        "no movement ability",
    );
    // 1b. Unknown movement event, state, action, and production event on burrowing unit.
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"jump_land"},"to":"a"}]}"#,
        "unknown movement event",
    );
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"in_state","machine":"movement","state":"airborne"},"to":"a"}]}"#,
        "unknown movement state",
    );
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"teleport"}],"to":"a"}]}"#,
        "unknown movement action",
    );
    check_tech_rejected(
        true,
        r#"{"type":"production","trigger":{"machine":"movement","event":"jump_land"},"spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","produce_time":1}}"#,
        "unknown movement event",
    );
    // 1c. Illegal action timing: scale_transition_time on burrow_start (allowed only on ExitStart).
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"burrow_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5}}],"to":"a"}]}"#,
        "not allowed during movement event",
    );
    // 1d. Invalid action params: missing rate, extra param, bool type, out-of-range rate.
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time"}],"to":"a"}]}"#,
        "requires exactly one parameter",
    );
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5,"extra":1}}],"to":"a"}]}"#,
        "requires exactly one parameter",
    );
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":true}}],"to":"a"}]}"#,
        "expected rate, got boolean",
    );
    check_tech_rejected(
        true,
        r#"{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":0.25}}],"to":"a"}]}"#,
        "must be in [-1, 0]",
    );

    // 1e. Template dimension mismatch (passing a `meters` template param to `rate`).
    {
        let mut pack = reference_pack().clone();
        configure_burrower(&mut pack, 1.0, 1.5, 1.0, 30.0);
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.behaviors.insert(
            "bad_dim_tpl".to_owned(),
            serde_json::from_str(
                r#"{
                    "params": {"dist": "meters"},
                    "initial": "a",
                    "states": {"a": {}},
                    "transitions": [{
                        "from": "a",
                        "on": {"machine": "movement", "event": "emerge_start"},
                        "actions": [{
                            "kind": "machine_action",
                            "machine": "movement",
                            "action": "scale_transition_time",
                            "params": {"rate": {"param": "dist"}}
                        }],
                        "to": "a"
                    }]
                }"#,
            )
            .unwrap(),
        );
        rules.units.get_mut("brawler").unwrap().technologies.insert(
            "bad_tech".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_str(
                        r#"{"type":"behavior","template":"bad_dim_tpl","params":{"dist":-0.5}}"#,
                    )
                    .unwrap(),
                ],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("catalog compiles");
        let parsed = catalog.document.parse_layout_yaml(base_yaml).unwrap();
        let err = prepare(parsed, &catalog)
            .expect_err("meters param passed to rate must fail closed")
            .to_string();
        assert!(
            err.contains("dimension meters, expected rate"),
            "got: {err}"
        );
    }

    // 1f. Equipment referencing movement state fails closed on an ordinary unit
    //     at layout compile time (when host unit becomes known), while succeeding
    //     on a burrowing host unit!
    {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.equipments.insert(
            "burrow_only_relic".to_owned(),
            serde_json::from_str(
                r#"{
                    "effects": [{
                        "type": "behavior",
                        "initial": "a",
                        "states": {"a": {}},
                        "transitions": [{
                            "from": "a",
                            "on": "on_post_deployment_tick",
                            "guard": {"kind": "in_state", "machine": "movement", "state": "underground"},
                            "actions": [{"kind": "heal_self", "life_rate": 0.1}],
                            "to": "a"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let equip_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}, equipments: [burrow_only_relic]}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let catalog = SimulationCatalog::from_pack(&pack).expect("catalog compiles");
        let parsed = catalog.document.parse_layout_yaml(equip_yaml).unwrap();
        let err = prepare(parsed, &catalog)
            .expect_err("equipment referencing movement state on ordinary unit must fail closed")
            .to_string();
        assert!(err.contains("no movement ability"), "got: {err}");

        configure_burrower(&mut pack, 1.0, 1.5, 1.0, 30.0);
        let burrow_catalog = SimulationCatalog::from_pack(&pack).expect("catalog compiles");
        let parsed_ok = burrow_catalog
            .document
            .parse_layout_yaml(equip_yaml)
            .unwrap();
        prepare(parsed_ok, &burrow_catalog)
            .expect("equipment referencing movement state binds cleanly on burrowing host");
    }

    // 2. Full `events: &mut Vec<Event>` dispatch on movement events:
    //    `apply_self_buff` on EnterStart + `heal_self` on ExitFinish emit real MCFR events!
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(reference_pack(), yaml);
    let unit_id = first_team_unit(&sim, 0);
    install_movement_ability(&mut sim, unit_id, visible_cruise_ability_def(3, 20_000));

    let event_actions_observer = compile_inline_bound_behavior(
        r#"{
            "initial": "ready",
            "emp_policy": "explicit",
            "states": {"ready": {}},
            "transitions": [
                {
                    "from": "ready",
                    "on": {"machine": "movement", "event": "cruise_enter_start"},
                    "actions": [{
                        "kind": "apply_self_buff",
                        "buff": {
                            "slug": "missile_slow",
                            "duration": 5.0,
                            "move_speed_rate": 0.5
                        }
                    }],
                    "to": "ready"
                },
                {
                    "from": "ready",
                    "on": {"machine": "movement", "event": "cruise_exit_finish"},
                    "actions": [{"kind": "heal_self", "life_rate": 0.2}],
                    "to": "ready"
                }
            ]
        }"#,
    );
    sim.bind_and_activate_movement_behavior(unit_id, &event_actions_observer, &[])
        .unwrap();

    let speed_before = sim.actors[&unit_id].stats.move_speed_q32();
    let mut enter_events: Vec<Event> = Vec::new();
    sim.begin_transition(
        unit_id,
        MotionState::Idle,
        MotionState::Moving,
        &mut enter_events,
    )
    .unwrap();
    assert!(
        sim.actors[&unit_id].stats.move_speed_q32() > speed_before,
        "apply_self_buff on cruise_enter_start must boost unit move speed"
    );
    assert!(
        enter_events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::BuffApplied { .. })),
        "apply_self_buff on movement event must emit BuffApplied into events sink"
    );
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }

    // Damage unit, then exit cruise -> cruise_exit_finish heals and emits Healing event.
    sim.actors.get_mut(&unit_id).unwrap().life = 1_000;
    let mut exit_events: Vec<Event> = Vec::new();
    sim.begin_transition(
        unit_id,
        MotionState::Moving,
        MotionState::Attacking,
        &mut exit_events,
    )
    .unwrap();
    for _ in 0..20 {
        sim.update_transition(unit_id, &mut exit_events).unwrap();
    }
    assert!(
        sim.actors[&unit_id].life > 1_000,
        "heal_self on cruise_exit_finish must restore HP"
    );
    assert!(
        exit_events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::Healing { .. })),
        "heal_self on movement event must emit Healing into events sink"
    );

    // 3. Generic movement-event production on a non-burrow visible cruise provider:
    //    bind a production line to `cruise_exit_start` (`MovementEventId(1)`),
    //    verify it does NOT fire on `cruise_enter_start`, DOES queue a temporary
    //    creator on `cruise_exit_start`, and respects EMP disable/enable.
    let mut prod_pack = reference_pack().clone();
    configure_burrower(&mut prod_pack, 1.0, 1.5, 1.0, 30.0);
    std::sync::Arc::make_mut(&mut prod_pack.rules)
        .units
        .get_mut("brawler")
        .unwrap()
        .technologies
        .insert(
            "sample_prod".to_owned(),
            pack_rules::TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::Production(
                    serde_json::from_str(
                        r#"{
                            "trigger": {"machine": "movement", "event": "emerge_start"},
                            "spec": {
                                "unit": "trooper",
                                "level": "parent",
                                "max_batch": 1,
                                "max_alive": 99,
                                "per_time": 1,
                                "appear": "immediate",
                                "produce_time": 1
                            }
                        }"#,
                    )
                    .unwrap(),
                )],
            },
        );
    let prod_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [sample_prod]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let prod_catalog = SimulationCatalog::from_pack(&prod_pack).unwrap();
    let prod_parsed = prod_catalog.document.parse_layout_yaml(prod_yaml).unwrap();
    let (_, prod_compiled, _) = prepare(prod_parsed, &prod_catalog).unwrap();
    let (_, compiled_prod) = prod_compiled.event_productions.values().next().unwrap()[0].clone();

    let cruise_exit_start = visible_cruise_ability_def(4, 20_000)
        .exports
        .resolve_event("cruise_exit_start")
        .expect("cruise_exit_start exported");
    sim.register_movement_event_production(unit_id, cruise_exit_start, compiled_prod);
    assert!(!sim.spawner.has_active_summons());

    // EnterStart does NOT fire a production bound to cruise_exit_start.
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    assert!(!sim.spawner.has_active_summons());
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }

    // EMP-disabled event production does NOT fire on cruise_exit_start.
    sim.switch_movement_event_productions(unit_id, true);
    begin_tr(&mut sim, unit_id, MotionState::Moving, MotionState::Idle);
    assert!(
        !sim.spawner.has_active_summons(),
        "EMP-disabled movement-event production must not queue creators"
    );
    for _ in 0..20 {
        update_tr(&mut sim, unit_id);
    }

    // Re-enabling EMP lets cruise_exit_start queue the temporary creator cleanly.
    sim.switch_movement_event_productions(unit_id, false);
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    for _ in 0..10 {
        update_tr(&mut sim, unit_id);
    }
    begin_tr(
        &mut sim,
        unit_id,
        MotionState::Moving,
        MotionState::Attacking,
    );
    assert!(
        sim.spawner.has_active_summons(),
        "non-burrow movement event must trigger bound SpawnerSystem production"
    );

    // 4. Regressions for independent Round 2 review findings:
    // 4a. Death-interrupted `emerge_finish` must NOT execute `apply_self_buff`
    //     (including EMP `disable_technology` buffs) or `heal_area` from a corpse.
    {
        let mut death_pack = reference_pack().clone();
        configure_burrower(&mut death_pack, 1.0, 1.5, 1.0, 30.0);
        std::sync::Arc::make_mut(&mut death_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap()
            .technologies
            .insert(
                "emerge_emp_and_heal".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![pack_rules::Effect::Behavior(BehaviorEffect::Inline(
                        serde_json::from_str(
                            r#"{
                                "initial": "ready",
                                "emp_policy": "explicit",
                                "states": {"ready": {}},
                                "transitions": [{
                                    "from": "ready",
                                    "on": {"machine": "movement", "event": "emerge_finish"},
                                    "actions": [
                                        {
                                            "kind": "apply_self_buff",
                                            "buff": {
                                                "slug": "missile_slow",
                                                "duration": 5.0,
                                                "disable_technology": true
                                            }
                                        },
                                        {
                                            "kind": "heal_area",
                                            "range": 100,
                                            "flat_heal": 500,
                                            "max_life_rate": 0.0,
                                            "units_only": true,
                                            "include_air": true,
                                            "include_enemies": false
                                        }
                                    ],
                                    "to": "ready"
                                }]
                            }"#,
                        )
                        .unwrap(),
                    ))],
                },
            );
        let death_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [emerge_emp_and_heal]}
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -125}}
  - {name: guardian, index: 1, position: {x: 50, y: -120}}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut death_sim = build_sim(&death_pack, death_yaml);
        let worm_id = death_sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.rules.type_name == "brawler")
            .unwrap()
            .placement
            .unit_id;
        let ally_id = death_sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.rules.type_name == "guardian")
            .unwrap()
            .placement
            .unit_id;
        begin_tr(
            &mut death_sim,
            worm_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..20 {
            update_tr(&mut death_sim, worm_id);
        }
        begin_tr(
            &mut death_sim,
            worm_id,
            MotionState::Moving,
            MotionState::Attacking,
        );
        death_sim.actors.get_mut(&ally_id).unwrap().life = 1_000;
        death_sim.actors.get_mut(&worm_id).unwrap().life = 0;
        let mut death_events = Vec::new();
        death_sim
            .exit_transition(worm_id, &mut death_events)
            .unwrap();
        assert_eq!(
            death_events.len(),
            0,
            "death-interrupted emerge_finish must not emit BuffApplied or Healing from a corpse"
        );
        assert_eq!(
            death_sim.actors[&ally_id].life, 1_000,
            "corpse must not AoE-heal allies during death-interrupted emerge_finish"
        );
        assert!(
            !death_sim.is_tech_disabled(worm_id),
            "corpse must not receive an EMP buff during death-interrupted emerge_finish"
        );
    }

    // 4b. Multiple `Effect::Production` entries inside one technology must keep
    //     distinct `ProductionProfiles` keys (team conversion) and offset cursors.
    {
        let mut multi_pack = reference_pack().clone();
        configure_burrower(&mut multi_pack, 1.0, 1.5, 1.0, 30.0);
        std::sync::Arc::make_mut(&mut multi_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap()
            .technologies
            .insert(
                "dual_prod".to_owned(),
                pack_rules::TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![
                        pack_rules::Effect::Production(
                            serde_json::from_str(
                                r#"{
                                    "trigger": "periodic",
                                    "spec": {
                                        "unit": "trooper",
                                        "level": 1,
                                        "max_batch": 1,
                                        "max_alive": 99,
                                        "per_time": 1,
                                        "appear": "immediate",
                                        "interval": 5,
                                        "offsets": [{"x": 10, "z": 0}, {"x": -10, "z": 0}]
                                    }
                                }"#,
                            )
                            .unwrap(),
                        ),
                        pack_rules::Effect::Production(
                            serde_json::from_str(
                                r#"{
                                    "trigger": {"machine": "movement", "event": "emerge_start"},
                                    "spec": {
                                        "unit": "sniper",
                                        "level": 1,
                                        "max_batch": 1,
                                        "max_alive": 99,
                                        "per_time": 1,
                                        "appear": "immediate",
                                        "produce_time": 1,
                                        "offsets": [{"x": 0, "z": 20}, {"x": 0, "z": -20}]
                                    }
                                }"#,
                            )
                            .unwrap(),
                        ),
                    ],
                },
            );
        let multi_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [dual_prod]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let multi_catalog = SimulationCatalog::from_pack(&multi_pack).unwrap();
        let multi_parsed = multi_catalog
            .document
            .parse_layout_yaml(multi_yaml)
            .unwrap();
        let (_, multi_compiled, _) = prepare(multi_parsed, &multi_catalog).unwrap();
        let tech_id = multi_catalog
            .document
            .ids
            .technology_id("brawler", "dual_prod")
            .unwrap();
        let prof_periodic = multi_compiled
            .production_profiles
            .get(&(1, tech_id, 0, 1))
            .expect("periodic profile keyed by declaration_index=0")
            .as_ref()
            .unwrap();
        let prof_event = multi_compiled
            .production_profiles
            .get(&(1, tech_id, 1, 1))
            .expect("movement-event profile keyed by declaration_index=1")
            .as_ref()
            .unwrap();
        assert_eq!(prof_periodic.child.rules.type_name, "trooper");
        assert_eq!(prof_event.child.rules.type_name, "sniper");
    }

    // 4c. `reactivate_reborn_unit` must re-enable EMP-disabled movement-event
    //     production lines after rebirth.
    {
        let mut reborn_sim = build_sim(&prod_pack, prod_yaml);
        let worm_id = first_team_unit(&reborn_sim, 0);
        let emerge_start = reborn_sim.actors[&worm_id]
            .rules
            .movement_ability
            .as_deref()
            .unwrap()
            .exports
            .resolve_event("emerge_start")
            .unwrap();
        reborn_sim.switch_movement_event_productions(worm_id, true);
        reborn_sim.trigger_movement_event_productions(worm_id, emerge_start);
        assert!(
            !reborn_sim.spawner.has_active_summons(),
            "EMP-disabled event production must stay suppressed before rebirth"
        );
        reborn_sim.reactivate_reborn_unit(worm_id).unwrap();
        reborn_sim.trigger_movement_event_productions(worm_id, emerge_start);
        assert!(
            reborn_sim.spawner.has_active_summons(),
            "reactivate_reborn_unit must restore movement-event production eligibility"
        );
    }

    // 4d. `Not(Always)` guard on `OnSlotStartCheck` must not falsely claim every slot.
    assert!(
        !super::behavior::guard_may_match_slot(
            &mechcore_modpack::CompiledGuard::Not(Box::new(
                mechcore_modpack::CompiledGuard::Always
            )),
            |slot| slot == "main",
        ),
        "const-false guard must evaluate to DefFalse in guard_may_match_slot"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_round3_declarative_modpack_locomotion_and_rvo_channels() {
    // End-to-end pure-JSON ModPack v2 proof: ZERO `install_movement_ability`
    // test hooks — locomotion, semantic RVO channels, derived exports,
    // enter-windup scaling, movement-event buff/heal/state/production ALL
    // compile straight through `SimulationCatalog::from_pack` and `prepare`.
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);

    // brawler + guardian share isolated channel "high_jump" (lexicographically
    // first -> main_layer 3); sniper uses isolated channel "phase_walk" (-> 4);
    // trooper uses semantic "air" (-> 2); walker uses no RVO channel (-> None).
    let brawler = rules.units.get_mut("brawler").unwrap();
    brawler.has_body = true;
    let mut brawler_jump = SimMovementBuilder::new(1.0, 0.5).iso("high_jump");
    brawler_jump.retain_through_exit = true;
    brawler_jump.exit_range = Some(20.0);
    brawler_jump.enter_start = Some("jump_start");
    brawler_jump.enter_finish = Some("jump_airborne");
    brawler_jump.exit_start = Some("land_start");
    brawler_jump.exit_finish = Some("land_finish");
    brawler_jump.active_state = Some("airborne");
    brawler_jump.layer_held_state = Some("jump_layer");
    brawler_jump.scale_enter_action = Some("scale_windup");
    brawler_jump.scale_exit_action = Some("scale_landing");
    brawler.locomotion = Some(brawler_jump.build_spec());
    brawler.technologies.insert(
        "quick_jump".to_owned(),
        serde_json::from_str(
            r#"{
                "supply": 100,
                "effects": [
                    {
                        "type": "behavior",
                        "initial": "ready",
                        "states": {"ready": {}},
                        "transitions": [
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "jump_start"},
                                "actions": [
                                    {
                                        "kind": "machine_action",
                                        "machine": "movement",
                                        "action": "scale_windup",
                                        "params": {"rate": -0.5}
                                    },
                                    {
                                        "kind": "apply_self_buff",
                                        "buff": {
                                            "slug": "missile_slow",
                                            "duration": 2.0,
                                            "move_speed_rate": 0.1
                                        }
                                    }
                                ],
                                "to": "ready"
                            },
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "land_finish"},
                                "actions": [{"kind": "heal_self", "life_rate": 0.25}],
                                "to": "ready"
                            }
                        ]
                    },
                    {
                        "type": "production",
                        "trigger": {"machine": "movement", "event": "land_start"},
                        "spec": {
                            "unit": "trooper",
                            "level": 1,
                            "max_batch": 1,
                            "max_alive": 4,
                            "per_time": 1,
                            "appear": "immediate",
                            "produce_time": 0.1
                        }
                    }
                ]
            }"#,
        )
        .unwrap(),
    );

    rules.units.get_mut("guardian").unwrap().locomotion = Some(
        SimMovementBuilder::new(0.5, 0.5)
            .iso("high_jump")
            .build_spec(),
    );
    rules.units.get_mut("sniper").unwrap().locomotion = Some(
        SimMovementBuilder::new(0.5, 0.5)
            .iso("phase_walk")
            .build_spec(),
    );
    let mut trooper_air = SimMovementBuilder::new(0.5, 0.5);
    trooper_air.rvo_channel = Some(pack_rules::LocomotionRvoChannel::Air {});
    rules.units.get_mut("trooper").unwrap().locomotion = Some(trooper_air.build_spec());
    let no_channel_unit = rules.units.get_mut("tank").unwrap();
    no_channel_unit.locomotion = Some(SimMovementBuilder::new(0.5, 0.5).build_spec());

    let catalog = SimulationCatalog::from_pack(&pack).expect("declarative locomotion compiles");
    assert_eq!(
        active_rvo_layer(
            catalog
                .config
                .units
                .get("brawler")
                .unwrap()
                .movement_ability
                .as_deref()
                .unwrap()
        ),
        Some(3)
    );
    assert_eq!(
        active_rvo_layer(
            catalog
                .config
                .units
                .get("guardian")
                .unwrap()
                .movement_ability
                .as_deref()
                .unwrap()
        ),
        Some(3)
    );
    assert_eq!(
        active_rvo_layer(
            catalog
                .config
                .units
                .get("sniper")
                .unwrap()
                .movement_ability
                .as_deref()
                .unwrap()
        ),
        Some(4)
    );
    assert_eq!(
        active_rvo_layer(
            catalog
                .config
                .units
                .get("trooper")
                .unwrap()
                .movement_ability
                .as_deref()
                .unwrap()
        ),
        Some(2)
    );
    assert_eq!(
        active_rvo_layer(
            catalog
                .config
                .units
                .get("tank")
                .unwrap()
                .movement_ability
                .as_deref()
                .unwrap()
        ),
        None
    );

    // Run pure-JSON compiled jumper through Enter -> Active -> Exit -> Idle.
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [quick_jump]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let jumper_id = first_team_unit(&sim, 0);

    let (airborne_id, jump_layer_id) = {
        let exports = &sim.actors[&jumper_id]
            .rules
            .movement_ability
            .as_deref()
            .unwrap()
            .exports;
        (
            exports.resolve_state("airborne").unwrap(),
            exports.resolve_state("jump_layer").unwrap(),
        )
    };

    // Enter transition: 1.0 s scaled -50% by `scale_windup` -> 10 ticks,
    // emits `BuffApplied` on `jump_start`, keeps visibility Normal throughout.
    let mut events = Vec::new();
    sim.begin_transition(
        jumper_id,
        MotionState::Idle,
        MotionState::Moving,
        &mut events,
    )
    .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::BuffApplied { .. })),
        "jump_start must emit BuffApplied event from pure-JSON behavior"
    );
    assert_eq!(sim.actors[&jumper_id].visibility, Visibility::Normal);
    assert!(!sim.actors[&jumper_id].eval_movement_state(airborne_id));
    assert!(!sim.actors[&jumper_id].eval_movement_state(jump_layer_id));

    for _ in 0..9 {
        update_tr(&mut sim, jumper_id);
        assert_eq!(
            sim.actors[&jumper_id].motion.state,
            MotionState::Transitioning
        );
    }
    update_tr(&mut sim, jumper_id);
    assert_eq!(sim.actors[&jumper_id].motion.state, MotionState::Moving);
    assert_eq!(sim.actors[&jumper_id].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&jumper_id].agent_override().main_layer, Some(3));
    assert!(sim.actors[&jumper_id].eval_movement_state(airborne_id));
    assert!(sim.actors[&jumper_id].eval_movement_state(jump_layer_id));

    // Damage unit so landing heal produces a measurable LifeHealed event.
    sim.actors.get_mut(&jumper_id).unwrap().life = 100;

    // Exit transition: `land_start` queues trooper production; `airborne` becomes
    // false immediately while `jump_layer` stays held through exit (ThroughExit).
    assert!(!sim.spawner.has_active_summons());
    begin_tr(&mut sim, jumper_id, MotionState::Moving, MotionState::Idle);
    assert!(
        sim.spawner.has_active_summons(),
        "land_start must trigger pure-JSON movement-event production"
    );
    assert!(!sim.actors[&jumper_id].eval_movement_state(airborne_id));
    assert!(sim.actors[&jumper_id].eval_movement_state(jump_layer_id));
    assert_eq!(sim.actors[&jumper_id].agent_override().main_layer, Some(3));

    events.clear();
    for _ in 0..10 {
        sim.update_transition(jumper_id, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&jumper_id].motion.state, MotionState::Idle);
    assert_eq!(sim.actors[&jumper_id].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&jumper_id].agent_override().main_layer, None);
    assert!(!sim.actors[&jumper_id].eval_movement_state(jump_layer_id));
    assert!(
        events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::Healing { .. })),
        "land_finish must emit Healing event from pure-JSON behavior"
    );
    assert!(sim.actors[&jumper_id].life > 100);
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_round3_review_regressions_rebirth_motion_override_and_visibility_sync() {
    // 1. Death in MovementPhase::Active AND mid-Exit (before reveal) must clean up
    //    MovementAbilityState and Actor.visibility so Rebirth starts cleanly Inactive/Normal.
    {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        let mut phase_rb = SimMovementBuilder::new(0.25, 0.5).iso("phase");
        phase_rb.visibility = Some(pack_rules::LocomotionVisibility::Disappear);
        phase_rb.exit_reveal_at = Some(0.4);
        phase_rb.retain_through_exit = true;
        brawler.locomotion = Some(phase_rb.build_spec());
        brawler.technologies.insert(
            "self_rebirth".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "rebirth",
                        "unit": "brawler",
                        "unit_count": 1,
                        "count": 2,
                        "cost_time": 0.1,
                        "rebirthing_time": 0.05
                    }]
                }"#,
            )
            .unwrap(),
        );
        let rebirth_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [self_rebirth]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut sim = build_sim(&pack, rebirth_yaml);
        let unit_id = first_team_unit(&sim, 0);

        // 1a. Enter Active (`Disappear`, layer 3), die while Active, exit_fight_on_death + rebirth.
        begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut sim, unit_id);
        }
        assert_eq!(sim.actors[&unit_id].visibility, Visibility::Disappear);
        assert!(sim.actors[&unit_id].movement_ability_is_active());
        assert!(sim.actors[&unit_id].movement_suppresses_main_attack_start());
        assert_eq!(sim.actors[&unit_id].agent_override().main_layer, Some(3));

        sim.actors.get_mut(&unit_id).unwrap().life = 0;
        sim.actors.get_mut(&unit_id).unwrap().exit_fight_on_death();
        sim.step_rebirths(&[unit_id]).unwrap();
        for _ in 0..2 {
            sim.step_rebirths(&[]).unwrap();
        }
        assert!(sim.actors[&unit_id].alive());
        assert_eq!(sim.actors[&unit_id].visibility, Visibility::Normal);
        assert!(!sim.actors[&unit_id].movement_ability_is_active());
        assert!(!sim.actors[&unit_id].movement_suppresses_main_attack_start());
        assert_eq!(sim.actors[&unit_id].agent_override().main_layer, None);
        assert!(sim.actors[&unit_id].skills_active);
        assert!(sim.transits(unit_id, MotionState::Idle, MotionState::Moving));

        // 1b. Re-enter Active, begin Exit, die before exit_reveal_at -> exit_transition +
        //     exit_fight_on_death + rebirth must restore Visibility::Normal cleanly.
        begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut sim, unit_id);
        }
        begin_tr(&mut sim, unit_id, MotionState::Moving, MotionState::Idle);
        update_tr(&mut sim, unit_id);
        assert_eq!(sim.actors[&unit_id].visibility, Visibility::Disappear);
        sim.actors.get_mut(&unit_id).unwrap().life = 0;
        let mut events = Vec::new();
        sim.exit_transition(unit_id, &mut events).unwrap();
        sim.actors.get_mut(&unit_id).unwrap().exit_fight_on_death();
        assert!(sim.actors[&unit_id].skills_active);
        assert!(!sim.actors[&unit_id].agent_locked());
        assert_eq!(sim.actors[&unit_id].agent_override().main_layer, None);
        sim.step_rebirths(&[unit_id]).unwrap();
        for _ in 0..2 {
            sim.step_rebirths(&[]).unwrap();
        }
        assert!(sim.actors[&unit_id].alive());
        assert_eq!(sim.actors[&unit_id].visibility, Visibility::Normal);
        assert!(!sim.actors[&unit_id].movement_ability_is_active());
    }

    // 2. MotionStop / EnterMotionIdle / lose_target_motion / follow_command safety.
    {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(SimMovementBuilder::new(0.5, 0.5).iso("glide").build_spec());
        brawler.technologies.insert(
            "root_on_enter".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "mobile",
                        "emp_policy": "suspend",
                        "states": {
                            "mobile": {},
                            "rooted": {"overlays": [{"type": "motion_stop"}]}
                        },
                        "transitions": [{
                            "from": "mobile",
                            "on": {"machine": "movement", "event": "enter_start"},
                            "to": "rooted"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let motion_stop_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [root_on_enter]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut sim = build_sim(&pack, motion_stop_yaml);
        let unit_id = first_team_unit(&sim, 0);

        // 2a. MotionStop overlay applied during Entering must cancel the timed
        //     transition and restore skills_active & clear movement agent_locked
        //     so releasing MotionStop never permanently deadlocks the unit.
        begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Stopped);
        assert!(
            sim.actors[&unit_id].skills_active,
            "MotionStop interrupting Entering must restore skills_active"
        );
        assert_eq!(sim.actors[&unit_id].motion.transition_to, None);
        // Releasing MotionStop via EMP leaves the unit cleanly unlocked & Idle.
        sim.set_tech_disabled(unit_id, true).unwrap();
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Idle);
        assert!(!sim.actors[&unit_id].agent_locked());
        assert!(sim.actors[&unit_id].skills_active);

        // 2b. Skill target-loss (`lose_target_motion`) while Active is intercepted at
        //     the end of `step_motion` (AFTER `update_transition`), so `Exit` runs its
        //     full 10 ticks with zero same-tick double-step!
        begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..10 {
            update_tr(&mut sim, unit_id);
        }
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Moving);
        assert!(sim.actors[&unit_id].movement_ability_is_active());
        let target_before = {
            let m = &sim.actors[&unit_id].motion;
            (
                m.next_target_x_q32,
                m.next_target_z_q32,
                m.next_speed_q32,
                m.next_max_speed_q32,
            )
        };
        sim.actors
            .get_mut(&unit_id)
            .unwrap()
            .lose_target_motion(true, false);
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Idle);
        let mut events = Vec::new();
        sim.step_motion(
            unit_id,
            1,
            &mut events,
            None,
            MotionState::Moving,
            target_before,
        )
        .unwrap();
        assert_eq!(
            sim.actors[&unit_id].motion.state,
            MotionState::Transitioning,
            "step_motion must route Active Moving->Idle target loss through begin_transition"
        );
        // Must take all 10 full ticks (no same-tick update_transition double-step).
        for _ in 0..9 {
            update_tr(&mut sim, unit_id);
            assert_eq!(
                sim.actors[&unit_id].motion.state,
                MotionState::Transitioning
            );
        }
        update_tr(&mut sim, unit_id);
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Idle);
        assert!(!sim.actors[&unit_id].movement_ability_is_active());

        // 2c. lose_target_motion under waypoint keeps Attacking (no silent Attacking->Moving bypass),
        //     and follow_command enters Transitioning even if state is Moving while Inactive.
        sim.actors.get_mut(&unit_id).unwrap().motion.state = MotionState::Attacking;
        sim.actors
            .get_mut(&unit_id)
            .unwrap()
            .lose_target_motion(true, true);
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Attacking);
        sim.actors.get_mut(&unit_id).unwrap().motion.state = MotionState::Moving;
        sim.follow_command(unit_id, &mut events).unwrap();
        assert_eq!(
            sim.actors[&unit_id].motion.state,
            MotionState::Transitioning,
            "follow_command must run Enter when phase is Inactive even if motion is Moving"
        );
    }

    // 3. Visibility composition between BehaviorSystem cloak (Stealth) and LocomotionVisibility:
    //    precedence Hide > Stealth > Disappear > Normal, no cross-subsystem clobbering.
    {
        let cloak_tech_json = r#"{
            "supply": 100,
            "effects": [{
                "type": "behavior",
                "initial": "cloaked",
                "emp_policy": "suspend",
                "states": {
                    "cloaked": {
                        "overlays": [{"type": "visibility", "visibility": "stealth"}]
                    }
                },
                "transitions": []
            }]
        }"#;
        let cloak_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [cloak_tech]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        let mut dis_b = SimMovementBuilder::new(0.25, 0.5);
        dis_b.visibility = Some(pack_rules::LocomotionVisibility::Disappear);
        dis_b.exit_reveal_at = Some(0.25);
        brawler.locomotion = Some(dis_b.build_spec());
        brawler.technologies.insert(
            "cloak_tech".to_owned(),
            serde_json::from_str(cloak_tech_json).unwrap(),
        );
        let mut sim = build_sim(&pack, cloak_yaml);
        let unit_id = first_team_unit(&sim, 0);
        assert_eq!(sim.actors[&unit_id].visibility, Visibility::Stealth);

        // Active Stealth cloak overlay: Disappear locomotion must NOT downgrade it,
        // and reveal/ExitFinish must NOT clobber Stealth back to Normal.
        begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut sim, unit_id);
        }
        assert_eq!(
            sim.actors[&unit_id].visibility,
            Visibility::Stealth,
            "Disappear locomotion must not downgrade active Stealth cloak"
        );
        begin_tr(&mut sim, unit_id, MotionState::Moving, MotionState::Idle);
        for _ in 0..10 {
            update_tr(&mut sim, unit_id);
        }
        assert_eq!(
            sim.actors[&unit_id].visibility,
            Visibility::Stealth,
            "locomotion reveal/exit must preserve active Stealth cloak"
        );

        // Hide locomotion + Stealth cloak: Hide wins while Active; EMP suspending cloak
        // while Active keeps Hide; lifting EMP then exiting locomotion restores Stealth.
        let mut hide_pack = reference_pack().clone();
        let hide_rules = std::sync::Arc::make_mut(&mut hide_pack.rules);
        let hide_brawler = hide_rules.units.get_mut("brawler").unwrap();
        let mut hide_b = SimMovementBuilder::new(0.25, 0.25);
        hide_b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
        hide_brawler.locomotion = Some(hide_b.build_spec());
        hide_brawler.technologies.insert(
            "cloak_tech".to_owned(),
            serde_json::from_str(cloak_tech_json).unwrap(),
        );
        let mut hide_sim = build_sim(&hide_pack, cloak_yaml);
        let hide_id = first_team_unit(&hide_sim, 0);
        assert_eq!(hide_sim.actors[&hide_id].visibility, Visibility::Stealth);
        begin_tr(
            &mut hide_sim,
            hide_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..5 {
            update_tr(&mut hide_sim, hide_id);
        }
        assert_eq!(hide_sim.actors[&hide_id].visibility, Visibility::Hide);
        // EMP retracts cloak overlay while Hide locomotion is Active -> stays Hide!
        hide_sim.set_tech_disabled(hide_id, true).unwrap();
        assert_eq!(
            hide_sim.actors[&hide_id].visibility,
            Visibility::Hide,
            "retracting cloak while Hide locomotion is active must not expose unit"
        );
        // EMP lifts -> cloak re-applies; then exiting locomotion restores Stealth!
        hide_sim.set_tech_disabled(hide_id, false).unwrap();
        assert_eq!(hide_sim.actors[&hide_id].visibility, Visibility::Hide);
        begin_tr(
            &mut hide_sim,
            hide_id,
            MotionState::Moving,
            MotionState::Idle,
        );
        for _ in 0..5 {
            update_tr(&mut hide_sim, hide_id);
        }
        assert_eq!(hide_sim.actors[&hide_id].visibility, Visibility::Stealth);
    }

    // 4. Motion overrides (`MotionStop`) dispatched inside `enter_finish` and
    //    `exit_finish` callbacks must NOT panic in `end_transition` and must NOT
    //    be silently overwritten by the queued transition destination.
    {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(
            SimMovementBuilder::new(0.25, 0.25)
                .iso("glide")
                .build_spec(),
        );
        brawler.technologies.insert(
            "root_on_enter_finish".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "mobile",
                        "emp_policy": "suspend",
                        "states": {
                            "mobile": {},
                            "rooted": {"overlays": [{"type": "motion_stop"}]}
                        },
                        "transitions": [{
                            "from": "mobile",
                            "on": {"machine": "movement", "event": "enter_finish"},
                            "to": "rooted"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "root_on_exit_finish".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "mobile",
                        "emp_policy": "suspend",
                        "states": {
                            "mobile": {},
                            "rooted": {"overlays": [{"type": "motion_stop"}]}
                        },
                        "transitions": [{
                            "from": "mobile",
                            "on": {"machine": "movement", "event": "exit_finish"},
                            "to": "rooted"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );

        // 4a. `enter_finish` -> `MotionStop` must NOT panic in `end_transition` and
        //     must leave the unit `Stopped` and `Inactive`.
        let enter_finish_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [root_on_enter_finish]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut enter_sim = build_sim(&pack, enter_finish_yaml);
        let enter_id = first_team_unit(&enter_sim, 0);
        begin_tr(
            &mut enter_sim,
            enter_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..5 {
            update_tr(&mut enter_sim, enter_id);
        }
        assert_eq!(
            enter_sim.actors[&enter_id].motion.state,
            MotionState::Stopped,
            "enter_finish MotionStop override must be honored without panicking"
        );
        assert!(!enter_sim.actors[&enter_id].movement_ability_is_active());
        assert_eq!(
            enter_sim.actors[&enter_id].agent_override().main_layer,
            None
        );

        // 4b. `exit_finish` -> `MotionStop` must NOT be overwritten by `Attacking`.
        let exit_finish_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [root_on_exit_finish]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut exit_sim = build_sim(&pack, exit_finish_yaml);
        let exit_id = first_team_unit(&exit_sim, 0);
        begin_tr(
            &mut exit_sim,
            exit_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..5 {
            update_tr(&mut exit_sim, exit_id);
        }
        begin_tr(
            &mut exit_sim,
            exit_id,
            MotionState::Moving,
            MotionState::Attacking,
        );
        for _ in 0..5 {
            update_tr(&mut exit_sim, exit_id);
        }
        assert_eq!(
            exit_sim.actors[&exit_id].motion.state,
            MotionState::Stopped,
            "exit_finish MotionStop override must not be overwritten by queued Attacking"
        );
    }

    // 5. `exit_fight_when_over` on an Active moving unit with
    //    `keep_locked_on_fight_exit: true` and `defer_fight_end_drain: false`
    //    must honor `KeepLocked` (not clear agent_locked via generic cancel).
    {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let mut fe_b = SimMovementBuilder::new(0.25, 0.25).iso("glide");
        fe_b.keep_locked_on_fight_exit = true;
        rules.units.get_mut("brawler").unwrap().locomotion = Some(fe_b.build_spec());
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut sim = build_sim(&pack, yaml);
        let unit_id = first_team_unit(&sim, 0);
        let target_id = first_team_unit(&sim, 1);
        begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut sim, unit_id);
        }
        assert!(sim.actors[&unit_id].movement_ability_is_active());
        assert!(!sim.actors[&unit_id].movement_defers_fight_end_drain());
        sim.actors
            .get_mut(&unit_id)
            .unwrap()
            .skills
            .main
            .lock_target = Some(FightActorRef::Unit(target_id));
        sim.ending.stop_step = Some(10);
        let _ = sim
            .exit_fight_when_over(crate::fight::SkillRef::main(FightActorRef::Unit(unit_id)))
            .unwrap();
        assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Idle);
        assert!(
            sim.actors[&unit_id].agent_locked(),
            "exit_fight_when_over must honor keep_locked_on_fight_exit policy"
        );
        assert_eq!(sim.actors[&unit_id].agent_override().main_layer, None);

        // 5b. A self-searching (`mech_search: true`) active locomotion unit whose
        //     `lose_target_motion` ignores skill target loss must NOT lose its
        //     active locomotion phase/layer/visibility during `exit_fight_when_over`.
        let mut mech_pack = pack.clone();
        {
            let brawler = std::sync::Arc::make_mut(&mut mech_pack.rules)
                .units
                .get_mut("brawler")
                .unwrap();
            brawler.mech_search = true;
            let main_slot = brawler.skill_slots.get_mut("main").unwrap();
            main_slot.skill.as_mut().unwrap().targeting.range = 60.0;
            let topo = &mut main_slot.topology;
            topo.layout = mechcore_modpack::skills::WeaponLayout::Group;
            topo.per_skill = Some(1);
            topo.fusillade = Some(true);
            topo.allow_same_target = Some(true);
        }
        let mut mech_sim = build_sim(&mech_pack, yaml);
        let mech_id = first_team_unit(&mech_sim, 0);
        let mech_target = first_team_unit(&mech_sim, 1);
        assert!(
            mech_sim.actors[&mech_id].skills.main.mech_searches(),
            "test setup must produce an active mech_search main skill"
        );
        begin_tr(
            &mut mech_sim,
            mech_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..5 {
            update_tr(&mut mech_sim, mech_id);
        }
        mech_sim
            .actors
            .get_mut(&mech_id)
            .unwrap()
            .skills
            .main
            .lock_target = Some(FightActorRef::Unit(mech_target));
        mech_sim.ending.stop_step = Some(10);
        let _ = mech_sim
            .exit_fight_when_over(crate::fight::SkillRef::main(FightActorRef::Unit(mech_id)))
            .unwrap();
        assert_eq!(mech_sim.actors[&mech_id].motion.state, MotionState::Moving);
        assert!(
            mech_sim.actors[&mech_id].movement_ability_is_active(),
            "self-searching unit ignoring lose_target_motion must preserve active locomotion"
        );
        assert_eq!(
            mech_sim.actors[&mech_id].agent_override().main_layer,
            Some(3)
        );
    }

    // 6. `SimulationCatalog::from_pack` enforces full `UnitLocomotionSpec::validate`
    //    even on in-memory modified packs (e.g. `check_lock_under_waypoint` without
    //    `exit_range`, `idle_touch_radius_multiplier > 100`, or `exit_range < min_range`).
    for bad_loco in [
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"check_lock_under_waypoint":true}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":1}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":101}}"#,
    ] {
        let mut bad_pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut bad_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap()
            .locomotion = Some(serde_json::from_str(bad_loco).unwrap());
        assert!(
            SimulationCatalog::from_pack(&bad_pack).is_err(),
            "SimulationCatalog::from_pack must reject invalid locomotion {bad_loco}"
        );
    }
    {
        let mut min_range_pack = reference_pack().clone();
        let brawler = std::sync::Arc::make_mut(&mut min_range_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap();
        brawler
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .targeting
            .min_range = 15.0;
        for bad_exit in [10.0, 15.0] {
            let mut bad_b = SimMovementBuilder::new(0.5, 0.5);
            bad_b.exit_range = Some(bad_exit);
            std::sync::Arc::make_mut(&mut min_range_pack.rules)
                .units
                .get_mut("brawler")
                .unwrap()
                .locomotion = Some(bad_b.build_spec());
            assert!(
                SimulationCatalog::from_pack(&min_range_pack).is_err(),
                "SimulationCatalog::from_pack must reject exit_range ({bad_exit}) <= positive min_range (15.0)"
            );
        }
    }

    // 7. Custom `exit_range` larger than effective weapon reach (`exit_range = 20 m`
    //    on melee `brawler` with `range = 1 m` and default `lock_agent = true`)
    //    must NOT livelock in an enter/exit loop: `reach_or_surface` waits until
    //    effective weapon reach is also satisfied, then exits cleanly and deals damage.
    {
        let mut wide_exit_pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut wide_exit_pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.has_body = true;
        let mut wide_b = SimMovementBuilder::new(0.5, 0.5);
        wide_b.exit_range = Some(20.0);
        brawler.locomotion = Some(wide_b.build_spec());
        // Make red guardian stationary so blue brawler must advance all the way
        // past `exit_range = 20 m` down to melee `range = 1 m` to attack.
        rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
        let duel_yaml = br"kind: layout
round: 1
seed: 7
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -65}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -60}}]
";
        let mut duel_sim = build_sim(&wide_exit_pack, duel_yaml);
        let blue_id = first_team_unit(&duel_sim, 0);
        let red_id = first_team_unit(&duel_sim, 1);
        let initial_red_life = duel_sim.actors[&red_id].life;
        let mut saw_attacking = false;
        let mut transition_starts = 0_u32;
        let mut prev_state = duel_sim.actors[&blue_id].motion.state;
        for step in 1..=260 {
            duel_sim.step(step).unwrap();
            let cur_state = duel_sim.actors[&blue_id].motion.state;
            if cur_state == MotionState::Transitioning && prev_state != MotionState::Transitioning {
                transition_starts += 1;
            }
            if cur_state == MotionState::Attacking {
                saw_attacking = true;
            }
            prev_state = cur_state;
            if duel_sim.actors[&red_id].life < initial_red_life {
                break;
            }
        }
        assert!(
            saw_attacking,
            "brawler with exit_range (20 m) > weapon range (1 m) must advance to melee reach and attack"
        );
        assert!(
            duel_sim.actors[&red_id].life < initial_red_life,
            "brawler must deal damage instead of stalling in enter/exit transitions"
        );
        assert!(
            transition_starts <= 2,
            "expected a single Enter + Exit cycle (<= 2 transitions), got {transition_starts}"
        );
    }

    // 8. Zero-delay visibility release on Exit start:
    //    (a) Explicit `exit_reveal_at: 0` releases movement visibility immediately
    //        before `ExitStart` callbacks run (without waiting for the next
    //        `update_transition`), while preserving a concurrent behavior `Stealth`.
    //    (b) `exit_reveal_at: 1.0` scaled by `-1.0` during `ExitStart` also releases
    //        movement visibility immediately before the first `update_transition`.
    {
        let mut reveal0_pack = reference_pack().clone();
        let brawler = std::sync::Arc::make_mut(&mut reveal0_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap();
        let mut rev0_b = SimMovementBuilder::new(0.25, 0.5);
        rev0_b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
        rev0_b.exit_reveal_at = Some(0.0);
        brawler.locomotion = Some(rev0_b.build_spec());
        let reveal0_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut sim0 = build_sim(&reveal0_pack, reveal0_yaml);
        let u0 = first_team_unit(&sim0, 0);
        begin_tr(&mut sim0, u0, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut sim0, u0);
        }
        assert_eq!(sim0.actors[&u0].visibility, Visibility::Hide);
        begin_tr(&mut sim0, u0, MotionState::Moving, MotionState::Attacking);
        assert_eq!(
            sim0.actors[&u0].visibility,
            Visibility::Normal,
            "exit_reveal_at: 0 must release movement Hide immediately on exit start"
        );
        assert!(
            sim0.actors[&u0].movement_active_visibility().is_none(),
            "movement_active_visibility must already be None on exit start"
        );

        let mut scaled0_pack = reference_pack().clone();
        let brawler = std::sync::Arc::make_mut(&mut scaled0_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap();
        let mut inst_b = SimMovementBuilder::new(0.25, 1.0);
        inst_b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
        inst_b.exit_reveal_at = Some(0.5);
        inst_b.scale_exit_action = Some("scale_exit");
        brawler.locomotion = Some(inst_b.build_spec());
        brawler.technologies.insert(
            "instant_exit".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "ready",
                        "states": {"ready": {}},
                        "transitions": [{
                            "from": "ready",
                            "on": {"machine": "movement", "event": "exit_start"},
                            "actions": [{
                                "kind": "machine_action",
                                "machine": "movement",
                                "action": "scale_exit",
                                "params": {"rate": -1.0}
                            }],
                            "to": "ready"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let scaled_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [instant_exit]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut sim_scaled = build_sim(&scaled0_pack, scaled_yaml);
        let u_s = first_team_unit(&sim_scaled, 0);
        begin_tr(&mut sim_scaled, u_s, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut sim_scaled, u_s);
        }
        assert_eq!(sim_scaled.actors[&u_s].visibility, Visibility::Hide);
        begin_tr(
            &mut sim_scaled,
            u_s,
            MotionState::Moving,
            MotionState::Attacking,
        );
        assert_eq!(
            sim_scaled.actors[&u_s].visibility,
            Visibility::Normal,
            "scaling exit_reveal_at to 0 during ExitStart must release visibility immediately"
        );
        assert!(
            sim_scaled.actors[&u_s]
                .movement_active_visibility()
                .is_none()
        );
    }

    // 9. Non-self-searching standalone weapon unit under a waypoint command with
    //    `check_lock_under_waypoint: true` and `exit_range` must still exit on
    //    its retained motion-slot lock when `group_attack_target` is None (and
    //    stay Moving when the lock is beyond the slot's effective weapon range).
    {
        let mut standalone_pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut standalone_pack.rules);
        let tank = rules.units.get_mut("tank").unwrap();
        tank.formation.members = 1;
        tank.formation.footprint.width = 10.0;
        tank.formation.footprint.depth = 20.0;
        let mut wp_b = SimMovementBuilder::new(0.25, 0.5);
        wp_b.exit_range = Some(40.0);
        wp_b.check_lock_under_waypoint = true;
        tank.locomotion = Some(wp_b.build_spec());
        let main_slot = tank.skill_slots.get_mut("main").unwrap();
        main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Standalone;
        main_slot.topology.per_skill = Some(1);
        main_slot.skill.as_mut().unwrap().targeting.range = 30.0;

        let wp_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: tank, index: 0, position: {x: 5, y: -120}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut wp_sim = build_sim(&standalone_pack, wp_yaml);
        let tank_id = first_team_unit(&wp_sim, 0);
        let guard_id = first_team_unit(&wp_sim, 1);
        assert!(wp_sim.actors[&tank_id].skills.main.standalone());
        assert!(!wp_sim.actors[&tank_id].skills.main.mech_searches());
        assert!(wp_sim.actors[&tank_id].movement_checks_waypoint_exit_reach());

        let tx = wp_sim.actors[&tank_id].x_q32;
        let tz = wp_sim.actors[&tank_id].z_q32;
        wp_sim.assign_waypoint_path(
            0,
            &[
                QVec3 { x: tx, y: 0, z: tz },
                QVec3 {
                    x: tx,
                    y: 0,
                    z: tz + space_to_q32(100_000),
                },
            ],
            space_to_q32(30_000),
        );
        begin_tr(&mut wp_sim, tank_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut wp_sim, tank_id);
        }
        let tank_r = wp_sim.actors[&tank_id].rules.collision_radius();
        let guard_r = wp_sim.actors[&guard_id].rules.collision_radius();

        // At 35 m (within exit_range 40 m, but outside weapon range 30 m): must NOT exit.
        wp_sim
            .actors
            .get_mut(&guard_id)
            .unwrap()
            .set_position(tx, tz + space_to_q32(tank_r + guard_r + 35_000));
        {
            let main = &mut wp_sim.actors.get_mut(&tank_id).unwrap().skills.main;
            main.lock_target = Some(FightActorRef::Unit(guard_id));
            main.idle = true;
        }
        assert!(
            wp_sim.actors[&tank_id]
                .skills
                .main
                .group_attack_target(0)
                .is_none()
        );
        let mut events = Vec::new();
        wp_sim
            .update_motion(tank_id, 20, &mut events, SkillUpdate::default())
            .unwrap();
        assert_eq!(
            wp_sim.actors[&tank_id].motion.state,
            MotionState::Moving,
            "standalone unit under waypoint must not exit when lock is outside weapon range"
        );

        // At 25 m (within both exit_range 40 m and weapon range 30 m, attack_target still None):
        // MUST exit via retained slot lock!
        wp_sim
            .actors
            .get_mut(&guard_id)
            .unwrap()
            .set_position(tx, tz + space_to_q32(tank_r + guard_r + 25_000));
        wp_sim
            .update_motion(tank_id, 21, &mut events, SkillUpdate::default())
            .unwrap();
        assert_eq!(
            wp_sim.actors[&tank_id].motion.state,
            MotionState::Transitioning,
            "standalone unit under waypoint must exit on retained slot lock when within weapon and exit range"
        );
    }

    // 10. Narrow positive `[min_range = 20.0, exit_range = 20.4]` arrival band
    //     on a fast unit (`move_speed = 16 m/s = 0.8 m/tick > band width 0.4 m`)
    //     must decelerate/stop inside `[20.0, 20.4]` instead of overshooting
    //     past `min_range` into an unattackable dead zone.
    {
        let mut narrow_pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut narrow_pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.has_body = true;
        brawler.move_speed = 16.0;
        let main = brawler
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap();
        main.targeting.min_range = 20.0;
        main.targeting.range = 80.0;
        let mut narrow_b = SimMovementBuilder::new(0.25, 0.25);
        narrow_b.exit_range = Some(20.4);
        brawler.locomotion = Some(narrow_b.build_spec());
        rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
        let narrow_yaml = br"kind: layout
round: 1
seed: 11
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -75}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -70}}]
";
        let mut narrow_sim = build_sim(&narrow_pack, narrow_yaml);
        let blue_id = first_team_unit(&narrow_sim, 0);
        let red_id = first_team_unit(&narrow_sim, 1);
        let initial_red_life = narrow_sim.actors[&red_id].life;
        let mut saw_attacking = false;
        for step in 1..=260 {
            narrow_sim.step(step).unwrap();
            if narrow_sim.actors[&blue_id].motion.state == MotionState::Attacking {
                saw_attacking = true;
            }
            if narrow_sim.actors[&red_id].life < initial_red_life {
                break;
            }
        }
        assert!(
            saw_attacking && narrow_sim.actors[&red_id].life < initial_red_life,
            "fast unit with narrow [min_range=20.0, exit_range=20.4] band must stop inside the band and attack without overshooting"
        );
    }

    // 11. Self-searching (`mech_search: true`) reach margin (`< range - 1 m`) and
    //     coincident-center retreat in `movement_exit_band_target`:
    //     (a) `mech_search` unit with `min_range = 18.5`, `range = 20.0`,
    //         `exit_range = 20.0` must target `< 19.0 m` (not midpoint `19.25 m`)
    //         so it exits cleanly and attacks a stationary target.
    //     (b) Unit on an isolated RVO channel starting at exact coincident center
    //         with a stationary target retreats deterministically into
    //         `[min_range = 15.0, exit_range = 20.0]` and exits into Attacking.
    {
        let mut mech_band_pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut mech_band_pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.has_body = true;
        brawler.mech_search = true;
        brawler.move_speed = 16.0;
        let main_slot = brawler.skill_slots.get_mut("main").unwrap();
        main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Group;
        main_slot.topology.per_skill = Some(1);
        main_slot.topology.fusillade = Some(true);
        main_slot.topology.allow_same_target = Some(true);
        let main = main_slot.skill.as_mut().unwrap();
        main.targeting.min_range = 18.5;
        main.targeting.range = 20.0;
        let mut mech_b = SimMovementBuilder::new(0.25, 0.25);
        mech_b.exit_range = Some(20.0);
        brawler.locomotion = Some(mech_b.build_spec());
        rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
        let mech_yaml = br"kind: layout
round: 1
seed: 13
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -75}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -70}}]
";
        let mut mech_sim = build_sim(&mech_band_pack, mech_yaml);
        let blue_id = first_team_unit(&mech_sim, 0);
        let red_id = first_team_unit(&mech_sim, 1);
        assert!(mech_sim.actors[&blue_id].skills.main.mech_searches());
        let initial_red_life = mech_sim.actors[&red_id].life;
        let mut saw_attacking = false;
        for step in 1..=260 {
            mech_sim.step(step).unwrap();
            if mech_sim.actors[&blue_id].motion.state == MotionState::Attacking {
                saw_attacking = true;
            }
            if mech_sim.actors[&red_id].life < initial_red_life {
                break;
            }
        }
        assert!(
            saw_attacking && mech_sim.actors[&red_id].life < initial_red_life,
            "self-searching unit with min_range=18.5, range=20, exit_range=20 must target < 19.0 m and attack"
        );

        // 11b. Coincident centers on isolated RVO channel retreat deterministically.
        let mut overlap_pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut overlap_pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.has_body = true;
        brawler.move_speed = 16.0;
        let main = brawler
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap();
        main.targeting.min_range = 15.0;
        main.targeting.range = 60.0;
        let mut ov_b = SimMovementBuilder::new(0.25, 0.25).iso("phase_retreat");
        ov_b.exit_range = Some(20.0);
        brawler.locomotion = Some(ov_b.build_spec());
        rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
        let mut overlap_sim = build_sim(&overlap_pack, mech_yaml);
        let ob_id = first_team_unit(&overlap_sim, 0);
        let or_id = first_team_unit(&overlap_sim, 1);
        let (rx, rz) = (
            overlap_sim.actors[&or_id].x_q32,
            overlap_sim.actors[&or_id].z_q32,
        );
        begin_tr(
            &mut overlap_sim,
            ob_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..5 {
            update_tr(&mut overlap_sim, ob_id);
        }
        overlap_sim
            .actors
            .get_mut(&ob_id)
            .unwrap()
            .set_position(rx, rz);
        overlap_sim
            .actors
            .get_mut(&ob_id)
            .unwrap()
            .skills
            .main
            .lock_target = Some(FightActorRef::Unit(or_id));
        let mut exited_to_attack = false;
        for step in 10..=260 {
            overlap_sim.step(step).unwrap();
            if overlap_sim.actors[&ob_id].motion.state == MotionState::Attacking {
                exited_to_attack = true;
                break;
            }
        }
        assert!(
            exited_to_attack,
            "coincident-center unit on isolated RVO channel must retreat into [min_range, exit_range] and attack"
        );

        // 11c. Self-searching unit whose `min_range >= range - 1.0` (e.g. range=20,
        //      min_range=19.5, exit_range=20) has zero overlap with `< range - 1 m`
        //      self-search reach and must be rejected fail-closed at catalog compile.
        let mut unreachable_mech = mech_band_pack.clone();
        std::sync::Arc::make_mut(&mut unreachable_mech.rules)
            .units
            .get_mut("brawler")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .targeting
            .min_range = 19.5;
        assert!(
            SimulationCatalog::from_pack(&unreachable_mech).is_err(),
            "self-searching unit with min_range=19.5 >= range-1=19.0 must be rejected"
        );

        // 11d. Zero-width self-searching reach with `min_range = 0, range = 1.0`
        //      and custom `exit_range` must also be rejected fail-closed.
        let mut zero_width_mech = mech_band_pack.clone();
        let zw_targeting = &mut std::sync::Arc::make_mut(&mut zero_width_mech.rules)
            .units
            .get_mut("brawler")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .targeting;
        zw_targeting.range = 1.0;
        zw_targeting.min_range = 0.0;
        assert!(
            SimulationCatalog::from_pack(&zero_width_mech).is_err(),
            "self-searching unit with min_range=0, range=1.0, exit_range=20 must be rejected"
        );

        // 11e. Self-searching unit with positive `min_range = 15.0` placed inside
        //      `min_range` (at 5 m edge distance) must NOT exit into the dead zone
        //      on `reach_or_surface`; it must stay Moving, retreat into
        //      `[15.0, range - 1 m)`, then exit and deal damage.
        let mut mech_retreat_pack = mech_band_pack.clone();
        let mr_brawler = std::sync::Arc::make_mut(&mut mech_retreat_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap();
        let mr_targeting = &mut mr_brawler
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .targeting;
        mr_targeting.min_range = 15.0;
        mr_targeting.range = 30.0;
        let mut mr_b = SimMovementBuilder::new(0.25, 0.25).iso("mech_retreat");
        mr_b.exit_range = Some(25.0);
        mr_brawler.locomotion = Some(mr_b.build_spec());
        let mut mr_sim = build_sim(&mech_retreat_pack, mech_yaml);
        let mb_id = first_team_unit(&mr_sim, 0);
        let mr_id = first_team_unit(&mr_sim, 1);
        let (rx, rz) = (mr_sim.actors[&mr_id].x_q32, mr_sim.actors[&mr_id].z_q32);
        let br = mr_sim.actors[&mb_id].rules.collision_radius();
        let rr = mr_sim.actors[&mr_id].rules.collision_radius();
        begin_tr(&mut mr_sim, mb_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut mr_sim, mb_id);
        }
        mr_sim
            .actors
            .get_mut(&mb_id)
            .unwrap()
            .set_position(rx, rz - space_to_q32(br + rr + 5_000));
        let init_mr_life = mr_sim.actors[&mr_id].life;
        let mut exited_inside_min_range = false;
        let mut dealt_damage = false;
        for step in 10..=260 {
            mr_sim.step(step).unwrap();
            let a = &mr_sim.actors[&mb_id];
            if a.motion.state == MotionState::Transitioning {
                let d = native_q32_magnitude(rx - a.x_q32, rz - a.z_q32)
                    .saturating_sub(space_to_q32(br + rr))
                    .max(0);
                if d < space_to_q32(15_000) {
                    exited_inside_min_range = true;
                }
            }
            if mr_sim.actors[&mr_id].life < init_mr_life {
                dealt_damage = true;
                break;
            }
        }
        assert!(
            !exited_inside_min_range,
            "self-searching unit must not exit while inside main min_range"
        );
        assert!(
            dealt_damage,
            "self-searching unit starting inside min_range must retreat into valid band and attack"
        );

        // 11f. Self-searching unit with `exit_range` omitted (`ArrivalPolicy::Default`)
        //      and `range = 16.3, min_range = 15.3` must fail closed at catalog compile,
        //      while a valid `ArrivalPolicy::Default` self-searching unit with positive
        //      `min_range = 15.0, range = 30.0` starting inside `min_range` must retreat
        //      out of the dead zone, exit, and attack.
        let mut default_bad = mech_retreat_pack.clone();
        {
            let b = std::sync::Arc::make_mut(&mut default_bad.rules)
                .units
                .get_mut("brawler")
                .unwrap();
            b.locomotion = Some(SimMovementBuilder::new(0.25, 0.25).build_spec());
            let t = &mut b
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap()
                .targeting;
            t.range = 16.3;
            t.min_range = 15.3;
        }
        assert!(
            SimulationCatalog::from_pack(&default_bad).is_err(),
            "default-arrival self-searching unit with range=16.3, min_range=15.3 must be rejected"
        );

        let mut default_retreat_pack = mech_retreat_pack.clone();
        std::sync::Arc::make_mut(&mut default_retreat_pack.rules)
            .units
            .get_mut("brawler")
            .unwrap()
            .locomotion = Some(
            SimMovementBuilder::new(0.25, 0.25)
                .iso("mech_default_retreat")
                .build_spec(),
        );
        let mut dr_sim = build_sim(&default_retreat_pack, mech_yaml);
        let db_id = first_team_unit(&dr_sim, 0);
        let dr_id = first_team_unit(&dr_sim, 1);
        let (drx, drz) = (dr_sim.actors[&dr_id].x_q32, dr_sim.actors[&dr_id].z_q32);
        let dbr = dr_sim.actors[&db_id].rules.collision_radius();
        let drr = dr_sim.actors[&dr_id].rules.collision_radius();
        begin_tr(&mut dr_sim, db_id, MotionState::Idle, MotionState::Moving);
        for _ in 0..5 {
            update_tr(&mut dr_sim, db_id);
        }
        dr_sim
            .actors
            .get_mut(&db_id)
            .unwrap()
            .set_position(drx, drz - space_to_q32(dbr + drr + 5_000));
        let init_dr_life = dr_sim.actors[&dr_id].life;
        let mut default_exited_inside = false;
        let mut default_dealt_damage = false;
        for step in 10..=260 {
            dr_sim.step(step).unwrap();
            let a = &dr_sim.actors[&db_id];
            if a.motion.state == MotionState::Transitioning {
                let d = native_q32_magnitude(drx - a.x_q32, drz - a.z_q32)
                    .saturating_sub(space_to_q32(dbr + drr))
                    .max(0);
                if d < space_to_q32(15_000) {
                    default_exited_inside = true;
                }
            }
            if dr_sim.actors[&dr_id].life < init_dr_life {
                default_dealt_damage = true;
                break;
            }
        }
        assert!(
            !default_exited_inside,
            "default-arrival self-searching unit must not exit inside main min_range"
        );
        assert!(
            default_dealt_damage,
            "default-arrival self-searching unit inside min_range must retreat and attack"
        );

        // 11g. Positive `min_range` active locomotion unit behind an obstructing
        //      fortification wall (`target == wall != walked_on == enemy behind wall`)
        //      must measure BOTH `exit_range` and `min_range` against the active
        //      range obstacle (the wall) instead of deadlocking on disjoint
        //      wall/lock intervals, cleanly exiting and damaging the wall.
        let mut wall_pack = reference_pack().clone();
        {
            let b = std::sync::Arc::make_mut(&mut wall_pack.rules)
                .units
                .get_mut("brawler")
                .unwrap();
            b.formation.members = 1;
            let mut w_b = SimMovementBuilder::new(0.25, 0.25);
            w_b.exit_range = Some(25.0);
            b.locomotion = Some(w_b.build_spec());
            let t = &mut b
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap()
                .targeting;
            t.melee = false;
            t.range = 40.0;
            t.min_range = 20.0;
        }
        let wall_yaml = b"kind: layout
round: 1
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]
red:
  constructions: [{name: defensive_wall, index: 0, position: {x: 0, y: -35}}]
  units: [{name: sniper, index: 0, position: {x: 0, y: -120}}]
";
        let mut wall_sim = build_sim(&wall_pack, wall_yaml);
        let wall_hp = |sim: &Simulation| -> i32 {
            sim.buildings
                .iter()
                .filter(|b| b.team_id == 1 && !sim.is_tower(FightActorRef::Building(b.building_id)))
                .map(|b| b.life.current)
                .sum()
        };
        let initial_wall_hp = wall_hp(&wall_sim);
        assert!(initial_wall_hp > 0, "red defensive_wall must be present");
        let mut damaged_wall = false;
        for step in 1..=260 {
            wall_sim.step(step).unwrap();
            if wall_hp(&wall_sim) < initial_wall_hp {
                damaged_wall = true;
                break;
            }
        }
        assert!(
            damaged_wall,
            "min_range > 0 active locomotion unit behind an obstructing wall must exit cleanly and damage the wall instead of deadlocking"
        );

        // 11h. 1 mm narrow exit band (`min_range = 15.0, range = 16.001` on a
        //      self-searching unit) retreating from 12 m center distance (where
        //      `q32_div(Q32_ONE, 12)` truncates) must target the Q32 midpoint
        //      and exit/attack cleanly without stalling 1 ULP below `min_range`.
        let mut narrow_pack = mech_retreat_pack.clone();
        {
            let b = std::sync::Arc::make_mut(&mut narrow_pack.rules)
                .units
                .get_mut("brawler")
                .unwrap();
            let t = &mut b
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap()
                .targeting;
            t.min_range = 15.0;
            t.range = 16.001;
            b.locomotion = Some(
                SimMovementBuilder::new(0.25, 0.25)
                    .iso("narrow_1mm")
                    .build_spec(),
            );
        }
        let mut narrow_sim = build_sim(&narrow_pack, mech_yaml);
        let nb_id = first_team_unit(&narrow_sim, 0);
        let nr_id = first_team_unit(&narrow_sim, 1);
        let (nrx, nrz) = (
            narrow_sim.actors[&nr_id].x_q32,
            narrow_sim.actors[&nr_id].z_q32,
        );
        begin_tr(
            &mut narrow_sim,
            nb_id,
            MotionState::Idle,
            MotionState::Moving,
        );
        for _ in 0..5 {
            update_tr(&mut narrow_sim, nb_id);
        }
        // Start at exactly 12 m center distance (`q32_div(Q32_ONE, 12)` truncates).
        narrow_sim
            .actors
            .get_mut(&nb_id)
            .unwrap()
            .set_position(nrx, nrz - space_to_q32(12_000));
        let init_nr_life = narrow_sim.actors[&nr_id].life;
        let mut narrow_dealt_damage = false;
        for step in 10..=260 {
            narrow_sim.step(step).unwrap();
            if narrow_sim.actors[&nr_id].life < init_nr_life {
                narrow_dealt_damage = true;
                break;
            }
        }
        assert!(
            narrow_dealt_damage,
            "1 mm narrow self-searching exit band retreating from 12 m must not stall 1 ULP below min_range"
        );

        // 11i. A unit bound to a movement state-machine template with an isolated
        //      RVO channel allocates a deterministic isolated RVO layer (`>= 3`)
        //      identically to an inline transition declaration.
        let mut tpl_iso_pack = reference_pack().clone();
        {
            let rules = std::sync::Arc::make_mut(&mut tpl_iso_pack.rules);
            rules.behaviors.insert(
                "phase_dash".to_owned(),
                serde_json::from_str(
                    r#"{
                        "kind": "movement",
                        "params": {"enter": "seconds", "exit": "seconds"},
                        "initial": "ready",
                        "states": {
                            "ready": {},
                            "entering": {
                                "phase": "transitioning",
                                "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                                "on_enter": [{"kind": "start_timer", "duration": {"param": "enter"}}]
                            },
                            "phased": {
                                "phase": "active",
                                "overlays": [
                                    {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "phase_dash_channel"}},
                                    {"type": "suppress_main_attack"}
                                ]
                            },
                            "exiting": {
                                "phase": "transitioning",
                                "overlays": [
                                    {"type": "lock_agent"},
                                    {"type": "suspend_skills"},
                                    {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "phase_dash_channel"}}
                                ],
                                "on_enter": [{"kind": "start_timer", "duration": {"param": "exit"}}]
                            }
                        },
                        "transitions": [
                            {"from": "ready", "on": "enter_moving", "to": "entering"},
                            {"from": "entering", "on": "timer_complete", "to": "phased"},
                            {"from": "phased", "on": "leave_moving", "to": "exiting"},
                            {"from": "exiting", "on": "timer_complete", "to": "ready"}
                        ]
                    }"#,
                )
                .unwrap(),
            );
            rules.units.get_mut("brawler").unwrap().locomotion = Some(
                serde_json::from_str(
                    r#"{"template":"phase_dash","params":{"enter":0.25,"exit":0.25}}"#,
                )
                .unwrap(),
            );
        }
        let tpl_iso_catalog = SimulationCatalog::from_pack(&tpl_iso_pack)
            .expect("isolated-channel movement template compiles");
        assert_eq!(
            active_rvo_layer(
                tpl_iso_catalog
                    .config
                    .units
                    .get("brawler")
                    .unwrap()
                    .movement_ability
                    .as_deref()
                    .unwrap()
            ),
            Some(crate::rules::FIRST_ISOLATED_RVO_LAYER)
        );

        // 11j. Runtime attack-range modifiers (e.g. a Siege Mode tech raising
        //      effective `min_range` to or above `exit_range`, collapsing
        //      `[min_range, exit_range]`) must NOT deadlock an active mover:
        //      far approach (`min=75m > exit=30m`), close start re-targeting
        //      (`mech_search`, `min=75m > exit=30m`), and the `min == exit`
        //      boundary (`min=30m == exit=30m`) must all fall back to
        //      `[min_range, effective_reach]`, exit only inside the valid band
        //      of their locked target, and deal damage.
        for (
            mech_search,
            min_range_add,
            attack_range_add,
            start_offset_mm,
            expect_guardian_damage,
            label,
        ) in [
            (
                false,
                75.0_f64,
                75.0_f64,
                210_000_i64,
                true,
                "far approach (min > exit)",
            ),
            (
                true,
                75.0_f64,
                20.0_f64,
                20_000_i64,
                false,
                "close start retarget (mech_search, min > exit)",
            ),
            (
                false,
                30.0_f64,
                40.0_f64,
                160_000_i64,
                true,
                "boundary (min == exit)",
            ),
        ] {
            let mut mod_pack = reference_pack().clone();
            {
                let rules = std::sync::Arc::make_mut(&mut mod_pack.rules);
                let sniper = rules.units.get_mut("sniper").unwrap();
                sniper.has_body = true;
                sniper.mech_search = mech_search;
                sniper.move_speed = 12.0;
                let main_slot = sniper.skill_slots.get_mut("main").unwrap();
                if mech_search {
                    main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Group;
                    main_slot.topology.per_skill = Some(1);
                    main_slot.topology.fusillade = Some(true);
                    main_slot.topology.allow_same_target = Some(true);
                }
                let main = main_slot.skill.as_mut().unwrap();
                main.targeting.range = 100.0;
                main.targeting.min_range = 0.0;
                let mut mod_b = SimMovementBuilder::new(0.25, 0.25).iso("mod_min_range");
                mod_b.exit_range = Some(30.0);
                mod_b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
                sniper.locomotion = Some(mod_b.build_spec());
                sniper.technologies.insert(
                    "siege_optics".to_owned(),
                    serde_json::from_str(&format!(
                        r#"{{
                            "supply": 300,
                            "effects": [{{
                                "type": "stat_modifiers",
                                "min_attack_range_add": {min_range_add},
                                "attack_range_add": {attack_range_add}
                            }}]
                        }}"#
                    ))
                    .unwrap(),
                );
                // Keep the red target stationary so distance bounds are unambiguous.
                rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
            }
            let mod_yaml = br"
kind: layout
seed: 29
round: 1
blue:
  techs:
    sniper: [siege_optics]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -60}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -60}}
";
            let mut mod_sim = build_sim(&mod_pack, mod_yaml);
            let s_id = first_team_unit(&mod_sim, 0);
            let g_id = first_team_unit(&mod_sim, 1);
            let (gx, gz) = (mod_sim.actors[&g_id].x_q32, mod_sim.actors[&g_id].z_q32);
            let sr = mod_sim.actors[&s_id].rules.collision_radius();
            let gr = mod_sim.actors[&g_id].rules.collision_radius();
            let min_range_mm = mod_sim.main_min_range(s_id);
            let max_range_mm = mod_sim.main_attack_range(s_id);
            assert!(
                min_range_mm >= 30_000 && max_range_mm > min_range_mm,
                "{label}: expected modified min_range >= 30m and max_range > min_range, got [{min_range_mm}, {max_range_mm}]"
            );
            begin_tr(&mut mod_sim, s_id, MotionState::Idle, MotionState::Moving);
            for _ in 0..5 {
                update_tr(&mut mod_sim, s_id);
            }
            assert!(
                mod_sim.actors[&s_id].movement_ability_is_active(),
                "{label}: unit must enter active locomotion phase"
            );
            mod_sim
                .actors
                .get_mut(&s_id)
                .unwrap()
                .set_position(gx, gz - space_to_q32(sr + gr + start_offset_mm));
            let init_g_life = mod_sim.actors[&g_id].life;
            let mut exited_outside_band: Option<(u64, i64, Option<FightActorRef>, MotionState)> =
                None;
            let mut dealt_damage = false;
            for step in 10..=400 {
                mod_sim.step(step).unwrap();
                let a = &mod_sim.actors[&s_id];
                if a.motion.state == MotionState::Transitioning && exited_outside_band.is_none() {
                    let lock = a.skills.main.unit_lock().or(a.skills.main.lock_target);
                    let (tx, tz, tr) = lock
                        .and_then(|target| mod_sim.fight_actor(target))
                        .map_or((gx, gz, gr), |view| (view.x_q32, view.z_q32, view.radius));
                    let edge_d = native_q32_magnitude(tx - a.x_q32, tz - a.z_q32)
                        .saturating_sub(space_to_q32(sr + tr))
                        .max(0);
                    if edge_d < space_to_q32(min_range_mm) || edge_d > space_to_q32(max_range_mm) {
                        exited_outside_band = Some((
                            step,
                            edge_d / (Q32_ONE / 1_000),
                            lock,
                            a.motion.transition_to.unwrap_or(MotionState::Idle),
                        ));
                    }
                }
                let red_damaged = if expect_guardian_damage {
                    mod_sim.actors[&g_id].life < init_g_life
                } else {
                    mod_sim.actors[&g_id].life < init_g_life
                        || mod_sim
                            .buildings
                            .iter()
                            .any(|b| b.life.current < b.life.maximum)
                };
                if red_damaged {
                    dealt_damage = true;
                    break;
                }
            }
            assert!(
                exited_outside_band.is_none(),
                "{label}: unit must only begin exit inside effective weapon reach [{min_range_mm}, {max_range_mm}], saw {exited_outside_band:?}"
            );
            assert!(
                dealt_damage,
                "{label}: active mover with modifier-invalidated exit_range must exit and deal damage without deadlocking"
            );
        }

        // 11k. Near-coincident displacement whose Q32 magnitude truncates to 0
        //      (e.g. `delta_x = -1, delta_z = 0`, 1 ULP offset on an isolated
        //      RVO channel inside positive `min_range`) must use the
        //      deterministic retreat fallback instead of producing `(0, 0)`
        //      velocity and stalling indefinitely.
        {
            let mut near_pack = reference_pack().clone();
            {
                let rules = std::sync::Arc::make_mut(&mut near_pack.rules);
                let brawler = rules.units.get_mut("brawler").unwrap();
                brawler.has_body = true;
                brawler.mech_search = true;
                brawler.move_speed = 12.0;
                let main_slot = brawler.skill_slots.get_mut("main").unwrap();
                main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Group;
                main_slot.topology.per_skill = Some(1);
                main_slot.topology.fusillade = Some(true);
                main_slot.topology.allow_same_target = Some(true);
                let main = main_slot.skill.as_mut().unwrap();
                main.targeting.min_range = 15.0;
                main.targeting.range = 30.0;
                let mut near_b = SimMovementBuilder::new(0.25, 0.25).iso("near_coincident");
                near_b.exit_range = Some(25.0);
                brawler.locomotion = Some(near_b.build_spec());
                rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
            }
            let mut near_sim = build_sim(&near_pack, mech_yaml);
            let nb_id = first_team_unit(&near_sim, 0);
            let nr_id = first_team_unit(&near_sim, 1);
            let (rx, rz) = (near_sim.actors[&nr_id].x_q32, near_sim.actors[&nr_id].z_q32);
            begin_tr(&mut near_sim, nb_id, MotionState::Idle, MotionState::Moving);
            for _ in 0..5 {
                update_tr(&mut near_sim, nb_id);
            }
            // Place 1 Q32 ULP off-center (`delta_x = -1, delta_z = 0`):
            // nonzero displacement, yet `native_q32_magnitude(-1, 0) == 0`.
            assert_eq!(native_q32_magnitude(-1, 0), 0);
            near_sim
                .actors
                .get_mut(&nb_id)
                .unwrap()
                .set_position(rx + 1, rz);
            let init_nr_life = near_sim.actors[&nr_id].life;
            let mut retreated_and_damaged = false;
            for step in 10..=260 {
                near_sim.step(step).unwrap();
                if near_sim.actors[&nr_id].life < init_nr_life {
                    retreated_and_damaged = true;
                    break;
                }
            }
            assert!(
                retreated_and_damaged,
                "near-coincident (1 ULP) mover inside positive min_range must retreat via center_distance == 0 fallback and deal damage"
            );
        }

        // 11l. Idle-lock fallback movement (`walk_on_idle_lock`, e.g. air-only
        //      active mover with positive `min_range` advancing toward ground
        //      targets it cannot attack) completes at `touch_range_q32`, NOT
        //      weapon reach. It must bypass attack-band steering and walk all
        //      the way into `touch_range_q32` -> `MotionState::Idle` instead of
        //      stalling at the weapon-band midpoint outside `touch_range_q32`.
        {
            let mut idle_lock_pack = reference_pack().clone();
            {
                let rules = std::sync::Arc::make_mut(&mut idle_lock_pack.rules);
                let brawler = rules.units.get_mut("brawler").unwrap();
                brawler.has_body = true;
                brawler.move_speed = 12.0;
                let main = brawler
                    .skill_slots
                    .get_mut("main")
                    .unwrap()
                    .skill
                    .as_mut()
                    .unwrap();
                // Air-only attacker facing only ground enemies (ground guardian +
                // ground towers): main skill enters `idle` with fallback lock on
                // `guardian`, driven exclusively by `walk_on_idle_lock`.
                main.targeting.targets.ground = false;
                main.targeting.targets.air = true;
                main.targeting.min_range = 15.0;
                main.targeting.range = 60.0;
                let mut il_b = SimMovementBuilder::new(0.25, 0.25).iso("idle_lock_touch");
                il_b.exit_range = Some(25.0);
                il_b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
                brawler.locomotion = Some(il_b.build_spec());
                rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
            }
            let idle_yaml = br"
kind: layout
seed: 31
round: 1
blue:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -65}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -60}}
";
            let mut idle_sim = build_sim(&idle_lock_pack, idle_yaml);
            let ib_id = first_team_unit(&idle_sim, 0);
            let ig_id = first_team_unit(&idle_sim, 1);
            let (gx, gz) = (idle_sim.actors[&ig_id].x_q32, idle_sim.actors[&ig_id].z_q32);
            let br = idle_sim.actors[&ib_id].rules.collision_radius();
            let gr = idle_sim.actors[&ig_id].rules.collision_radius();
            begin_tr(&mut idle_sim, ib_id, MotionState::Idle, MotionState::Moving);
            for _ in 0..5 {
                update_tr(&mut idle_sim, ib_id);
            }
            // Place 40 m away (well outside weapon band `[15, 25]` and `touch_range`).
            idle_sim
                .actors
                .get_mut(&ib_id)
                .unwrap()
                .set_position(gx, gz - space_to_q32(br + gr + 40_000));
            let mut reached_idle = false;
            for step in 10..=260 {
                idle_sim.step(step).unwrap();
                if idle_sim.actors[&ib_id].motion.state == MotionState::Idle {
                    reached_idle = true;
                    break;
                }
            }
            assert!(
                reached_idle,
                "active mover walking on an idle fallback lock must reach touch_range -> Idle instead of stalling at weapon-band midpoint"
            );
        }

        // 11m. With `suspend_skills: false` and an extra skill owning motion
        //      (`motion_attacker = Extra(0)`), cancelling a running timed
        //      transition during skill callbacks (`MotionStop` or
        //      `EnterMotionIdle`) must NOT be reverted back to
        //      `MotionState::Transitioning` by `step_motion` (which would leave
        //      the unit stuck in `Transitioning` with `transition_to == None`).
        for (override_state, label) in [
            (MotionState::Idle, "EnterMotionIdle during Transitioning"),
            (MotionState::Stopped, "MotionStop during Transitioning"),
        ] {
            let mut extra_pack = reference_pack().clone();
            {
                let rules = std::sync::Arc::make_mut(&mut extra_pack.rules);
                let brawler = rules.units.get_mut("brawler").unwrap();
                brawler.has_body = true;
                let mut ec_b = SimMovementBuilder::new(1.0, 1.0).iso("extra_cancel");
                ec_b.suspend_skills = false;
                brawler.locomotion = Some(ec_b.build_spec());
                // Add a tech-unlocked extra skill slot so `SkillSlot::Extra(0)` exists.
                let extra_slot = brawler.skill_slots["main"].clone();
                brawler.skill_slots.insert(
                    "side_arm".to_owned(),
                    mechcore_modpack::skills::SkillSlotSpec {
                        order: 1,
                        unlock: mechcore_modpack::skills::SlotUnlock::Tech {
                            tech: "side_arm_tech".to_owned(),
                        },
                        scheduling: mechcore_modpack::skills::SlotScheduling::Independent,
                        ..extra_slot
                    },
                );
                brawler.technologies.insert(
                    "side_arm_tech".to_owned(),
                    serde_json::from_str(r#"{"supply": 100, "effects": []}"#).unwrap(),
                );
            }
            let extra_yaml = br"
kind: layout
seed: 37
round: 1
blue:
  techs:
    brawler: [side_arm_tech]
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -65}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -60}}
";
            let mut extra_sim = build_sim(&extra_pack, extra_yaml);
            let eb_id = first_team_unit(&extra_sim, 0);
            extra_sim
                .actors
                .get_mut(&eb_id)
                .unwrap()
                .skills
                .motion_attacker = SkillSlot::Extra(0);
            begin_tr(
                &mut extra_sim,
                eb_id,
                MotionState::Idle,
                MotionState::Moving,
            );
            assert_eq!(
                extra_sim.actors[&eb_id].motion.state,
                MotionState::Transitioning
            );
            let target_before = {
                let m = &extra_sim.actors[&eb_id].motion;
                (
                    m.next_target_x_q32,
                    m.next_target_z_q32,
                    m.next_speed_q32,
                    m.next_max_speed_q32,
                )
            };
            // Simulate a slot callback cancelling the movement ability mid-transition
            // into `Idle` (`EnterMotionIdle`) or `Stopped` (`MotionStop`), then invoke
            // `step_motion` with `motion_before = Transitioning`.
            extra_sim.cancel_movement_ability_for_motion_override(eb_id);
            extra_sim.actors.get_mut(&eb_id).unwrap().motion.state = override_state;
            let mut events = Vec::new();
            extra_sim
                .step_motion(
                    eb_id,
                    2,
                    &mut events,
                    None,
                    MotionState::Transitioning,
                    target_before,
                )
                .unwrap();
            assert_ne!(
                extra_sim.actors[&eb_id].motion.state,
                MotionState::Transitioning,
                "{label}: step_motion must never resurrect a cancelled Transitioning state"
            );
            if override_state == MotionState::Stopped {
                assert_eq!(
                    extra_sim.actors[&eb_id].motion.state,
                    MotionState::Stopped,
                    "{label}: MotionStop must remain Stopped"
                );
            }
        }
        // Also verify cancelling an *active* movement phase (`motion_before == Moving`)
        // via `EnterMotionIdle` while `motion_attacker = Extra(0)` holds a live
        // out-of-range lock: `step_motion` must NOT restore `Moving` without its
        // movement ability; `follow_extra_attacker` must instead start a fresh
        // `Enter` transition (`Transitioning -> Moving`).
        {
            let mut active_extra_pack = reference_pack().clone();
            {
                let rules = std::sync::Arc::make_mut(&mut active_extra_pack.rules);
                let brawler = rules.units.get_mut("brawler").unwrap();
                brawler.has_body = true;
                let mut aec_b = SimMovementBuilder::new(0.5, 0.5).iso("active_extra_cancel");
                aec_b.suspend_skills = false;
                aec_b.visibility = Some(pack_rules::LocomotionVisibility::Hide);
                brawler.locomotion = Some(aec_b.build_spec());
                let extra_slot = brawler.skill_slots["main"].clone();
                brawler.skill_slots.insert(
                    "side_arm".to_owned(),
                    mechcore_modpack::skills::SkillSlotSpec {
                        order: 1,
                        unlock: mechcore_modpack::skills::SlotUnlock::Tech {
                            tech: "side_arm_tech".to_owned(),
                        },
                        scheduling: mechcore_modpack::skills::SlotScheduling::Independent,
                        ..extra_slot
                    },
                );
                brawler.technologies.insert(
                    "side_arm_tech".to_owned(),
                    serde_json::from_str(r#"{"supply": 100, "effects": []}"#).unwrap(),
                );
            }
            let active_extra_yaml = br"
kind: layout
seed: 37
round: 1
blue:
  techs:
    brawler: [side_arm_tech]
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -125}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -120}}
";
            let mut sim = build_sim(&active_extra_pack, active_extra_yaml);
            let eb_id = first_team_unit(&sim, 0);
            let eg_id = first_team_unit(&sim, 1);
            begin_tr(&mut sim, eb_id, MotionState::Idle, MotionState::Moving);
            for _ in 0..10 {
                update_tr(&mut sim, eb_id);
            }
            assert_eq!(sim.actors[&eb_id].motion.state, MotionState::Moving);
            assert!(sim.actors[&eb_id].movement_ability_is_active());
            {
                let a = sim.actors.get_mut(&eb_id).unwrap();
                a.skills.motion_attacker = SkillSlot::Extra(0);
                a.skills.extras[0].lock_target = Some(FightActorRef::Unit(eg_id));
            }
            let target_before = {
                let m = &sim.actors[&eb_id].motion;
                (
                    m.next_target_x_q32,
                    m.next_target_z_q32,
                    m.next_speed_q32,
                    m.next_max_speed_q32,
                )
            };
            // Slot callback cancels active movement phase into `Idle`.
            sim.cancel_movement_ability_for_motion_override(eb_id);
            sim.actors.get_mut(&eb_id).unwrap().motion.state = MotionState::Idle;
            assert!(!sim.actors[&eb_id].movement_ability_is_active());
            let mut events = Vec::new();
            sim.step_motion(
                eb_id,
                20,
                &mut events,
                None,
                MotionState::Moving,
                target_before,
            )
            .unwrap();
            assert_eq!(
                sim.actors[&eb_id].motion.state,
                MotionState::Transitioning,
                "after active movement cancellation, follow_extra_attacker must start a fresh Enter transition instead of resuming Moving without the ability"
            );
            assert_eq!(
                sim.actors[&eb_id].motion.transition_to,
                Some(MotionState::Moving)
            );
        }

        // 11n. Self-searching locomotion unit with `exit_range` omitted
        //      (`ArrivalPolicy::Default`) AND `suppress_main_attack: false`
        //      must still enforce positive `min_range` on exit and retreat out
        //      of the dead zone instead of exiting inside `min_range`.
        {
            let mut unsuppressed_pack = reference_pack().clone();
            {
                let rules = std::sync::Arc::make_mut(&mut unsuppressed_pack.rules);
                let brawler = rules.units.get_mut("brawler").unwrap();
                brawler.has_body = true;
                brawler.mech_search = true;
                brawler.move_speed = 12.0;
                let main_slot = brawler.skill_slots.get_mut("main").unwrap();
                main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Group;
                main_slot.topology.per_skill = Some(1);
                main_slot.topology.fusillade = Some(true);
                main_slot.topology.allow_same_target = Some(true);
                let main = main_slot.skill.as_mut().unwrap();
                main.targeting.min_range = 15.0;
                main.targeting.range = 30.0;
                let mut unsup_b = SimMovementBuilder::new(0.25, 0.25).iso("unsuppressed_min_range");
                unsup_b.suppress_main_attack = false;
                brawler.locomotion = Some(unsup_b.build_spec());
                rules.units.get_mut("guardian").unwrap().move_speed = 0.0;
            }
            let mut unsup_sim = build_sim(&unsuppressed_pack, mech_yaml);
            let ub_id = first_team_unit(&unsup_sim, 0);
            let ur_id = first_team_unit(&unsup_sim, 1);
            let (rx, rz) = (
                unsup_sim.actors[&ur_id].x_q32,
                unsup_sim.actors[&ur_id].z_q32,
            );
            let br = unsup_sim.actors[&ub_id].rules.collision_radius();
            let rr = unsup_sim.actors[&ur_id].rules.collision_radius();
            begin_tr(
                &mut unsup_sim,
                ub_id,
                MotionState::Idle,
                MotionState::Moving,
            );
            for _ in 0..5 {
                update_tr(&mut unsup_sim, ub_id);
            }
            unsup_sim
                .actors
                .get_mut(&ub_id)
                .unwrap()
                .set_position(rx, rz - space_to_q32(br + rr + 5_000));
            let init_ur_life = unsup_sim.actors[&ur_id].life;
            let mut exited_inside_min_range = false;
            let mut dealt_damage = false;
            for step in 10..=260 {
                unsup_sim.step(step).unwrap();
                let a = &unsup_sim.actors[&ub_id];
                if a.motion.state == MotionState::Transitioning {
                    let d = native_q32_magnitude(rx - a.x_q32, rz - a.z_q32)
                        .saturating_sub(space_to_q32(br + rr))
                        .max(0);
                    if d < space_to_q32(15_000) {
                        exited_inside_min_range = true;
                    }
                }
                if unsup_sim.actors[&ur_id].life < init_ur_life {
                    dealt_damage = true;
                    break;
                }
            }
            assert!(
                !exited_inside_min_range,
                "unsuppressed default-arrival self-searching unit must not exit inside min_range"
            );
            assert!(
                dealt_damage,
                "unsuppressed default-arrival self-searching unit must retreat out of min_range, exit, and deal damage"
            );
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn movement_ability_asymmetric_enter_only_fsm_exits_immediately_and_emits_events() {
    // End-to-end verification of a non-4-state asymmetric declarative movement FSM:
    // `ready --[enter_moving]--> charging (0.5s, scaled -50% to 0.25s = 5 ticks)
    //  --[timer_complete]--> dashing (active, isolated RVO layer, stealth)
    //  --[leave_moving]--> ready` (immediate exit with 0 frozen ticks, emitting `dash_end`).
    let mut pack = reference_pack().clone();
    {
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(
            serde_json::from_str(
                r#"{
                    "initial": "ready",
                    "states": {
                        "ready": {},
                        "charging": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 0.5},
                                {"kind": "emit_event", "event": "charge_start"}
                            ]
                        },
                        "dashing": {
                            "phase": "active",
                            "export_states": ["dashing"],
                            "overlays": [
                                {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "dash_lane"}},
                                {"type": "visibility", "visibility": "stealth"},
                                {"type": "suppress_main_attack"}
                            ]
                        }
                    },
                    "transitions": [
                        {"from": "ready", "on": "enter_moving", "to": "charging"},
                        {"from": "charging", "on": "timer_complete", "to": "dashing"},
                        {"from": "dashing", "on": "leave_moving", "actions": [{"kind": "emit_event", "event": "dash_end"}], "to": "ready"}
                    ],
                    "exposed_actions": {
                        "scale_charge": {"op": "scale_active_timer", "allowed_on_event": "charge_start"}
                    }
                }"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "turbo_dash".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "idle",
                        "states": {
                            "idle": {},
                            "ended": {"overlays": [{"type": "stat_modifiers", "damage_rate": 0.5}]}
                        },
                        "transitions": [
                            {
                                "from": "idle",
                                "on": {"machine": "movement", "event": "charge_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_charge",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "idle"
                            },
                            {
                                "from": "idle",
                                "on": {"machine": "movement", "event": "dash_end"},
                                "to": "ended"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
    }

    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [turbo_dash]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let unit_id = first_team_unit(&sim, 0);
    let base_damage = sim.actors[&unit_id]
        .stats
        .attack_damage_against(UnitDomain::Ground);

    // Enter scales 0.5 s -> 0.25 s (5 ticks).
    begin_tr(&mut sim, unit_id, MotionState::Idle, MotionState::Moving);
    assert_eq!(
        sim.actors[&unit_id].motion.state,
        MotionState::Transitioning
    );
    assert!(sim.actors[&unit_id].agent_locked());
    for _ in 0..4 {
        update_tr(&mut sim, unit_id);
        assert_eq!(
            sim.actors[&unit_id].motion.state,
            MotionState::Transitioning
        );
    }
    update_tr(&mut sim, unit_id);
    assert_eq!(sim.actors[&unit_id].motion.state, MotionState::Moving);
    assert!(sim.actors[&unit_id].movement_ability_is_active());
    assert_eq!(sim.actors[&unit_id].visibility, Visibility::Stealth);
    assert_eq!(
        sim.actors[&unit_id].agent_override().main_layer,
        Some(crate::rules::FIRST_ISOLATED_RVO_LAYER)
    );
    assert_eq!(
        sim.actors[&unit_id]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        base_damage
    );

    // LeaveMoving transitions immediately to `ready` and commits `Attacking`
    // with zero frozen transition ticks, retracting overlays, preserving
    // `attack_hold_fire`, and emitting `dash_end`.
    assert!(sim.transits(unit_id, MotionState::Moving, MotionState::Attacking));
    sim.actors
        .get_mut(&unit_id)
        .unwrap()
        .motion
        .attack_hold_fire = true;
    begin_tr(
        &mut sim,
        unit_id,
        MotionState::Moving,
        MotionState::Attacking,
    );
    assert_eq!(
        sim.actors[&unit_id].motion.state,
        MotionState::Attacking,
        "immediate leave_moving must commit Attacking without entering Transitioning"
    );
    assert!(
        sim.actors[&unit_id].motion.attack_hold_fire,
        "immediate leave_moving must preserve attack_hold_fire"
    );
    assert!(!sim.actors[&unit_id].movement_ability_is_active());
    assert_eq!(sim.actors[&unit_id].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&unit_id].agent_override().main_layer, None);
    assert!(
        sim.actors[&unit_id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            > base_damage,
        "dash_end emitted by immediate leave_moving must trigger bound skill behavior"
    );

    // IdleToAttack PassThrough must ONLY fire from `MotionState::Idle` (not `Stopped` or `Attacking`).
    let mut passthrough_pack = reference_pack().clone();
    configure_burrower(&mut passthrough_pack, 0.5, 0.5, 0.25, 30.0);
    let plain_yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
    let pt_sim = build_sim(&passthrough_pack, plain_yaml);
    let pt_id = first_team_unit(&pt_sim, 0);
    assert!(
        pt_sim.transits(pt_id, MotionState::Idle, MotionState::Attacking),
        "Idle -> Attacking must match IdleToAttack PassThrough"
    );
    assert!(
        !pt_sim.transits(pt_id, MotionState::Stopped, MotionState::Attacking),
        "Stopped -> Attacking must NOT match IdleToAttack PassThrough"
    );
    assert!(
        !pt_sim.transits(pt_id, MotionState::Attacking, MotionState::Attacking),
        "Attacking -> Attacking must NOT match IdleToAttack PassThrough"
    );
}
