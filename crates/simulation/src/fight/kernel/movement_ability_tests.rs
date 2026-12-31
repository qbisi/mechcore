use std::collections::BTreeMap;

use mechcore_frame::{Event, EventPayload, MotionState, Visibility};
use mechcore_modpack::{
    ModPack,
    behaviors::{BehaviorEffect, BehaviorMachineSpec},
    pack_rules::LocomotionVisibility,
    testing::{TestMovementBuilder, TestPackBuilder, TestUnitBuilder},
};

use super::*;
use crate::{SimulationCatalog, layout::prepare};

const DUEL_YAML: &[u8] = b"kind: layout
round: 1
seed: 42
sides:
  south:
    team: blue
    units: [{name: melee, index: 0, position: {x: 0, y: -120}}]
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -120}}]
";

fn burrow_pack(enter: f64, exit: f64, exit_keep: f64, exit_range: f64) -> TestPackBuilder {
    TestPackBuilder::minimal().with_burrow_template().with_unit(
        "melee",
        TestUnitBuilder::melee()
            .range(60.0)
            .quick_switch_target(true)
            .timing(2.5, 0.0, 1.0, 1.5, 0.0)
            .locomotion(TestMovementBuilder::burrow_call(
                enter, exit, exit_keep, exit_range,
            ))
            .build(),
    )
}

fn duel_yaml_with_blue_techs(techs: &[&str]) -> Vec<u8> {
    if techs.is_empty() {
        return DUEL_YAML.to_vec();
    }
    let list = techs.join(", ");
    format!(
        "kind: layout\nround: 1\nseed: 42\nsides:\n  south:\n    team: blue\n    techs: {{melee: [{list}]}}\n    units: [{{name: melee, index: 0, position: {{x: 0, y: -120}}}}]\n  north:\n    team: red\n    units: [{{name: ranged, index: 0, position: {{x: 0, y: -120}}}}]\n"
    )
    .into_bytes()
}

fn build_sim(pack: &ModPack, yaml: &[u8]) -> Simulation {
    let catalog = SimulationCatalog::from_pack(pack).expect("pack compiles");
    let parsed =
        mechcore_document::parse_layout_yaml_with(&catalog.rules, yaml).expect("parse layout");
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

fn begin_tr(sim: &mut Simulation, id: u64, from: MotionState, to: MotionState) -> Vec<Event> {
    let mut events = Vec::new();
    sim.begin_transition(id, from, to, &mut events)
        .expect("begin_transition");
    events
}

fn update_tr(sim: &mut Simulation, id: u64) -> (Flow, Vec<Event>) {
    let mut events = Vec::new();
    let flow = sim
        .update_transition(id, &mut events)
        .expect("update_transition");
    (flow, events)
}

fn enter_active(sim: &mut Simulation, id: u64, enter_ticks: usize) {
    begin_tr(sim, id, MotionState::Idle, MotionState::Moving);
    for _ in 0..enter_ticks {
        update_tr(sim, id);
    }
    assert!(sim.actors[&id].movement_ability_is_active());
}

fn scale_tech_json(event: &str, action: &str, rate: f64) -> String {
    format!(
        r#"{{"supply":100,"effects":[{{"type":"behavior","initial":"ready","states":{{"ready":{{}}}},"transitions":[{{"from":"ready","on":{{"machine":"movement","event":"{event}"}},"actions":[{{"kind":"machine_action","machine":"movement","action":"{action}","params":{{"rate":{rate}}}}}],"to":"ready"}}]}}]}}"#
    )
}

fn compile_inline_behavior(json: &str) -> crate::modifier::BoundBehavior {
    let spec: BehaviorMachineSpec =
        mechcore_modpack::testing::decode_rule(json).expect("valid behavior JSON");
    let machine = BehaviorEffect::Inline(spec)
        .compile("test_observer", &BTreeMap::new())
        .expect("compile behavior");
    crate::modifier::BoundBehavior {
        source_kind: crate::modifier::RuleSourceKind::Technology,
        source_id: 9001,
        emp_immune: false,
        level: 1,
        template: None,
        machine: machine.into(),
    }
}

// ============================================================================
// 1. Lifecycle, Timers, Milestones, Reveal & Asymmetric Topologies
// ============================================================================

#[test]
fn burrow_lifecycle_timers_visibility_and_distance_thresholds() {
    let pack = burrow_pack(1.0, 1.5, 1.0, 30.0).build();
    let mut sim = build_sim(&pack, DUEL_YAML);
    let id = first_team_unit(&sim, 0);
    let radius = sim.actors[&id].rules.collision_radius();

    // Policy queries: 10x touch radius in Idle vs 2x in Moving/Attacking, hidden reach, waypoint exit.
    assert_eq!(
        sim.actors[&id].touch_range_q32(MotionState::Idle),
        space_to_q32(radius) * 10
    );
    assert_eq!(
        sim.actors[&id].touch_range_q32(MotionState::Moving),
        space_to_q32(radius) * 2
    );
    assert!(sim.actors[&id].movement_reaches_hidden_non_stealth());
    assert!(sim.actors[&id].movement_checks_waypoint_exit_reach());
    assert_eq!(
        sim.actors[&id].movement_active_exit_reached(space_to_q32(25_000), 0),
        None
    );

    // Enter (1.0 s = 20 ticks): locks agent, suspends skills, still Normal until completion.
    begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
    assert!(sim.actors[&id].agent_locked());
    assert!(!sim.actors[&id].skills_active);
    assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
    for _ in 0..19 {
        update_tr(&mut sim, id);
        assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
    }
    update_tr(&mut sim, id);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Moving);
    assert!(sim.actors[&id].movement_ability_is_active());
    assert!(sim.actors[&id].skills_active);
    assert!(!sim.actors[&id].agent_locked());
    assert_eq!(sim.actors[&id].visibility, Visibility::Hide);
    assert_eq!(sim.actors[&id].agent_override().main_layer, Some(0));
    assert_eq!(
        sim.actors[&id].movement_active_exit_reached(space_to_q32(30_000), 0),
        Some(true)
    );
    assert_eq!(
        sim.actors[&id].movement_active_exit_reached(space_to_q32(30_001), 0),
        Some(false)
    );

    // Exit (1.5 s = 30 ticks, milestone at 1.0 s = 20 ticks): stays Hide + layer 0 until tick 20.
    begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
    assert!(sim.actors[&id].agent_locked());
    assert_eq!(sim.actors[&id].visibility, Visibility::Hide);
    assert_eq!(sim.actors[&id].agent_override().main_layer, Some(0));
    for _ in 0..19 {
        update_tr(&mut sim, id);
        assert_eq!(sim.actors[&id].visibility, Visibility::Hide);
    }
    update_tr(&mut sim, id);
    assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&id].agent_override().main_layer, Some(0));
    for _ in 0..9 {
        update_tr(&mut sim, id);
        assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
    }
    update_tr(&mut sim, id);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Attacking);
    assert!(!sim.actors[&id].agent_locked());
    assert!(sim.actors[&id].skills_active);
    assert_eq!(sim.actors[&id].agent_override().main_layer, None);
}

#[test]
fn zero_delay_and_scaled_to_zero_visibility_reveal() {
    // (a) Explicit `exit_reveal_at = 0.0` releases Hide immediately on begin_transition.
    let loco0 = TestMovementBuilder::timed(0.25, 0.5)
        .visibility(LocomotionVisibility::Hide)
        .exit_reveal_at(0.0)
        .build();
    let pack0 = TestPackBuilder::minimal()
        .with_unit("melee", TestUnitBuilder::melee().locomotion(loco0).build())
        .build();
    let mut sim0 = build_sim(&pack0, DUEL_YAML);
    let u0 = first_team_unit(&sim0, 0);
    enter_active(&mut sim0, u0, 5);
    assert_eq!(sim0.actors[&u0].visibility, Visibility::Hide);
    begin_tr(&mut sim0, u0, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim0.actors[&u0].visibility, Visibility::Normal);
    assert!(sim0.actors[&u0].movement_active_visibility().is_none());

    // (b) `exit_reveal_at = 0.5` scaled by `-1.0` during `exit_start` also reveals immediately.
    let mut mb = TestMovementBuilder::timed(0.25, 1.0)
        .visibility(LocomotionVisibility::Hide)
        .exit_reveal_at(0.5);
    mb.scale_exit_action = Some("scale_exit");
    let pack_s = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json(
                    "instant_exit",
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
                .build(),
        )
        .build();
    let mut sim_s = build_sim(&pack_s, &duel_yaml_with_blue_techs(&["instant_exit"]));
    let us = first_team_unit(&sim_s, 0);
    enter_active(&mut sim_s, us, 5);
    begin_tr(&mut sim_s, us, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim_s.actors[&us].visibility, Visibility::Normal);
    assert!(sim_s.actors[&us].movement_active_visibility().is_none());
}

#[test]
fn hidden_active_without_milestone_restores_visibility_on_exit_start() {
    let loco = TestMovementBuilder::timed(0.25, 0.5)
        .visibility(LocomotionVisibility::Hide)
        .build();
    let pack = TestPackBuilder::minimal()
        .with_unit("melee", TestUnitBuilder::melee().locomotion(loco).build())
        .build();
    let mut sim = build_sim(&pack, DUEL_YAML);
    let id = first_team_unit(&sim, 0);
    enter_active(&mut sim, id, 5);
    assert_eq!(sim.actors[&id].visibility, Visibility::Hide);

    begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
    for _ in 0..10 {
        update_tr(&mut sim, id);
    }
    assert_eq!(sim.actors[&id].motion.state, MotionState::Attacking);
    assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
}

#[test]
fn asymmetric_enter_only_fsm_exits_immediately_and_preserves_hold_fire() {
    let mut mb = TestMovementBuilder::enter_only(0.5)
        .isolated_channel("dash_lane")
        .visibility(LocomotionVisibility::Stealth);
    mb.enter_start = Some("charge_start");
    mb.exit_finish = Some("dash_end");
    mb.scale_enter_action = Some("scale_charge");

    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json(
                    "turbo_dash",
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
                .build(),
        )
        .build();
    let mut sim = build_sim(&pack, &duel_yaml_with_blue_techs(&["turbo_dash"]));
    let id = first_team_unit(&sim, 0);
    let base_dmg = sim.actors[&id]
        .stats
        .attack_damage_against(UnitDomain::Ground);

    // Enter scales 0.5 s -> 0.25 s (5 ticks).
    enter_active(&mut sim, id, 5);
    assert_eq!(sim.actors[&id].visibility, Visibility::Stealth);
    assert_eq!(
        sim.actors[&id].agent_override().main_layer,
        Some(crate::rules::FIRST_ISOLATED_RVO_LAYER)
    );

    // Immediate LeaveMoving commits Attacking in 0 ticks, preserves hold-fire, and emits `dash_end`.
    sim.actors.get_mut(&id).unwrap().motion.attack_hold_fire = true;
    begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Attacking);
    assert!(sim.actors[&id].motion.attack_hold_fire);
    assert!(!sim.actors[&id].movement_ability_is_active());
    assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&id].agent_override().main_layer, None);
    assert!(
        sim.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            > base_dmg
    );

    // IdleToAttack PassThrough matches ONLY from MotionState::Idle.
    let pt_pack = burrow_pack(0.5, 0.5, 0.25, 30.0).build();
    let pt_sim = build_sim(&pt_pack, DUEL_YAML);
    let pt_id = first_team_unit(&pt_sim, 0);
    assert!(pt_sim.transits(pt_id, MotionState::Idle, MotionState::Attacking));
    assert!(!pt_sim.transits(pt_id, MotionState::Stopped, MotionState::Attacking));
    assert!(!pt_sim.transits(pt_id, MotionState::Attacking, MotionState::Attacking));
}

// ============================================================================
// 2. Death, Rebirth, Fight Exit & Motion Overrides
// ============================================================================

#[test]
fn death_during_enter_exit_and_active_cleans_overlays_for_rebirth() {
    let pack = burrow_pack(0.5, 1.0, 0.5, 30.0)
        .with_unit_mut("melee", |u| {
            u.technologies.insert(
                "emerge_terrain".to_owned(),
                mechcore_modpack::testing::decode_rule(
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "emerge_finish"},
                                "actions": [{"kind": "spawn_terrain", "terrain": "sandstorm", "radius": 30, "life_time": 5}],
                                "to": "ready"
                            }]
                        }]
                    }"#,
                )
                .unwrap(),
            );
        })
        .build();
    let yaml = duel_yaml_with_blue_techs(&["emerge_terrain"]);

    // 1. Death during Enter: no Hide, no layer 0, no emerge_finish terrain.
    let mut sim = build_sim(&pack, &yaml);
    let id = first_team_unit(&sim, 0);
    begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
    sim.actors.get_mut(&id).unwrap().life = 0;
    let mut evs = Vec::new();
    sim.exit_transition(id, &mut evs).unwrap();
    sim.flush_terrain_events(&mut evs);
    assert!(
        !evs.iter()
            .any(|e| matches!(e.payload, EventPayload::TerrainCreated { .. }))
    );
    assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
    assert_eq!(sim.actors[&id].agent_override().main_layer, None);

    // 2. Death during Exit before reveal: emits emerge_finish once, clears Hide & layer, rebirth resets cleanly.
    let mut sim2 = build_sim(&pack, &yaml);
    let id2 = first_team_unit(&sim2, 0);
    enter_active(&mut sim2, id2, 10);
    begin_tr(&mut sim2, id2, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim2.actors[&id2].visibility, Visibility::Hide);
    sim2.actors.get_mut(&id2).unwrap().life = 0;
    let mut evs2 = Vec::new();
    sim2.exit_transition(id2, &mut evs2).unwrap();
    sim2.flush_terrain_events(&mut evs2);
    let terrain_count = evs2
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::TerrainCreated { .. }))
        .count();
    assert_eq!(terrain_count, 1);
    sim2.actors
        .get_mut(&id2)
        .unwrap()
        .reset_movement_ability_on_death();
    assert_eq!(sim2.actors[&id2].visibility, Visibility::Normal);
    assert_eq!(sim2.actors[&id2].agent_override().main_layer, None);
    assert!(!sim2.actors[&id2].agent_locked());

    // 3. Death while Active (`Disappear` + isolated layer) resets cleanly for rebirth.
    let loco = TestMovementBuilder::timed(0.25, 0.5)
        .isolated_channel("cloak_lane")
        .visibility(LocomotionVisibility::Disappear)
        .build();
    let pack3 = TestPackBuilder::minimal()
        .with_unit("melee", TestUnitBuilder::melee().locomotion(loco).build())
        .build();
    let mut sim3 = build_sim(&pack3, DUEL_YAML);
    let id3 = first_team_unit(&sim3, 0);
    enter_active(&mut sim3, id3, 5);
    assert_eq!(sim3.actors[&id3].visibility, Visibility::Disappear);
    sim3.actors
        .get_mut(&id3)
        .unwrap()
        .reset_movement_ability_on_death();
    assert_eq!(sim3.actors[&id3].visibility, Visibility::Normal);
    assert_eq!(sim3.actors[&id3].agent_override().main_layer, None);
}

#[test]
fn fight_exit_lock_retention_and_drain_policies() {
    // 1. Burrow `fight_exit`: Active retains lock (`keep_agent_locked`); Enter/Exit unlock cleanly.
    let b_pack = burrow_pack(0.5, 0.5, 0.25, 30.0).build();
    for stage in ["active", "enter", "exit"] {
        let mut sim = build_sim(&b_pack, DUEL_YAML);
        let id = first_team_unit(&sim, 0);
        match stage {
            "active" => enter_active(&mut sim, id, 10),
            "enter" => {
                begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
            }
            _ => {
                enter_active(&mut sim, id, 10);
                begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
            }
        }
        sim.actors.get_mut(&id).unwrap().exit_fight();
        assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
        assert_eq!(sim.actors[&id].agent_override().main_layer, None);
        assert_eq!(
            sim.actors[&id].agent_locked(),
            stage != "exit",
            "stage={stage}"
        );
    }

    // 2. Visible custom-layer variant without `keep_locked_on_fight_exit` unlocks on fight exit,
    //    and `defer_fight_end_drain: false` releases layer during post-decision drain.
    let loco = TestMovementBuilder::timed(0.25, 0.25)
        .isolated_channel("cruise")
        .build();
    let v_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee().locomotion(loco.clone()).build(),
        )
        .build();
    let mut sim = build_sim(&v_pack, DUEL_YAML);
    let id = first_team_unit(&sim, 0);
    let tgt = first_team_unit(&sim, 1);
    enter_active(&mut sim, id, 5);
    assert!(!sim.actors[&id].movement_defers_fight_end_drain());
    sim.actors.get_mut(&id).unwrap().skills.main.lock_target = Some(FightActorRef::Unit(tgt));
    sim.ending.stop_step = Some(10);
    let _ = sim
        .exit_fight_when_over(crate::fight::SkillRef::main(FightActorRef::Unit(id)))
        .unwrap();
    assert_eq!(sim.actors[&id].motion.state, MotionState::Idle);
    assert_eq!(sim.actors[&id].agent_override().main_layer, None);
    assert!(!sim.actors[&id].agent_locked());

    // 3. Self-searching (`mech_search: true`) active unit keeps Moving across `exit_fight_when_over`.
    let mech_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .mech_search(true)
                .range(60.0)
                .group_topology(1, true, true)
                .locomotion(loco)
                .build(),
        )
        .build();
    let mut m_sim = build_sim(&mech_pack, DUEL_YAML);
    let mid = first_team_unit(&m_sim, 0);
    let mtgt = first_team_unit(&m_sim, 1);
    enter_active(&mut m_sim, mid, 5);
    m_sim.actors.get_mut(&mid).unwrap().skills.main.lock_target = Some(FightActorRef::Unit(mtgt));
    m_sim.ending.stop_step = Some(10);
    let _ = m_sim
        .exit_fight_when_over(crate::fight::SkillRef::main(FightActorRef::Unit(mid)))
        .unwrap();
    assert_eq!(m_sim.actors[&mid].motion.state, MotionState::Moving);
    assert!(m_sim.actors[&mid].movement_ability_is_active());
}

#[test]
fn idle_to_attack_passthrough_and_motion_overrides() {
    let pack = burrow_pack(0.5, 0.5, 0.25, 30.0).build();
    let mut sim = build_sim(&pack, DUEL_YAML);
    let id = first_team_unit(&sim, 0);

    // 1. Idle -> Attacking pass-through commits Attacking next tick even if lock drops.
    begin_tr(&mut sim, id, MotionState::Idle, MotionState::Attacking);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
    assert!(!sim.actors[&id].agent_locked());
    assert!(sim.actors[&id].skills_active);
    sim.actors.get_mut(&id).unwrap().skills.main.lock_target = None;
    update_tr(&mut sim, id);
    assert_eq!(sim.actors[&id].motion.state, MotionState::Attacking);

    // 2. MotionStop during Entering cancels timed transition cleanly.
    sim.actors.get_mut(&id).unwrap().motion.state = MotionState::Idle;
    begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
    assert!(sim.actors[&id].has_active_timed_movement_transition());
    sim.cancel_movement_ability_for_motion_override(id);
    sim.actors.get_mut(&id).unwrap().motion.state = MotionState::Stopped;
    assert!(!sim.actors[&id].has_active_timed_movement_transition());
    assert!(sim.actors[&id].skills_active);

    // 3. `lose_target_motion` while Active is intercepted at `step_motion` into `LeaveMoving`
    //    (and never silently strips Active overlays).
    let mut sim2 = build_sim(&pack, DUEL_YAML);
    let id2 = first_team_unit(&sim2, 0);
    enter_active(&mut sim2, id2, 10);
    sim2.actors
        .get_mut(&id2)
        .unwrap()
        .lose_target_motion(true, false);
    assert_eq!(sim2.actors[&id2].motion.state, MotionState::Idle);
    let mut evs = Vec::new();
    let (x, z) = (sim2.actors[&id2].x_q32, sim2.actors[&id2].z_q32);
    sim2.step_motion(id2, 1, &mut evs, None, MotionState::Moving, (x, z, x, z))
        .unwrap();
    assert_eq!(sim2.actors[&id2].motion.state, MotionState::Transitioning);
    assert_eq!(
        sim2.actors[&id2].motion.transition_to,
        Some(MotionState::Idle)
    );

    // 4. `suspend_skills: false` timed transition is not overwritten by `lose_target_motion`.
    let mut mb = TestMovementBuilder::timed(0.5, 0.5);
    mb.suspend_skills = false;
    let keep_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee().locomotion(mb.build()).build(),
        )
        .build();
    let mut sim3 = build_sim(&keep_pack, DUEL_YAML);
    let id3 = first_team_unit(&sim3, 0);
    begin_tr(&mut sim3, id3, MotionState::Idle, MotionState::Moving);
    sim3.actors
        .get_mut(&id3)
        .unwrap()
        .lose_target_motion(true, false);
    assert_eq!(sim3.actors[&id3].motion.state, MotionState::Transitioning);
    assert_eq!(
        sim3.actors[&id3].motion.transition_to,
        Some(MotionState::Moving)
    );
}

#[test]
fn finish_callback_motion_stop_and_extra_skill_override_safety() {
    // 1. `enter_finish` / `exit_finish` applying `motion_stop` must not panic or get overwritten.
    for (event, enter_phase) in [("enter_done", true), ("exit_done", false)] {
        let mut mb = TestMovementBuilder::timed(0.25, 0.25);
        mb.enter_finish = Some("enter_done");
        mb.exit_finish = Some("exit_done");
        let pack = TestPackBuilder::minimal()
            .with_unit(
                "melee",
                TestUnitBuilder::melee()
                    .locomotion(mb.build())
                    .with_tech_json(
                        "stop_on_fin",
                        &format!(
                            r#"{{
                                "supply": 100,
                                "effects": [{{
                                    "type": "behavior",
                                    "initial": "ready",
                                    "states": {{"ready": {{}}, "stopped": {{"overlays": [{{"type": "motion_stop"}}]}}}},
                                    "transitions": [{{"from": "ready", "on": {{"machine": "movement", "event": "{event}"}}, "to": "stopped"}}]
                                }}]
                            }}"#
                        ),
                    )
                    .build(),
            )
            .build();
        let mut sim = build_sim(&pack, &duel_yaml_with_blue_techs(&["stop_on_fin"]));
        let id = first_team_unit(&sim, 0);
        if enter_phase {
            begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
        } else {
            enter_active(&mut sim, id, 5);
            begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
        }
        for _ in 0..5 {
            update_tr(&mut sim, id);
        }
        assert_eq!(sim.actors[&id].motion.state, MotionState::Stopped);
        assert!(sim.actors[&id].motion.transition_to.is_none());
    }

    // 2. Cancelling a timed transition from an extra skill (`MotionStop` or `EnterMotionIdle`)
    //    must not leave `step_motion` reverting the unit into `Transitioning` with `transition_to: None`.
    for override_state in [MotionState::Idle, MotionState::Stopped] {
        let mut mb = TestMovementBuilder::timed(0.5, 0.5);
        mb.suspend_skills = false;
        let pack = TestPackBuilder::minimal()
            .with_unit(
                "melee",
                TestUnitBuilder::melee().locomotion(mb.build()).build(),
            )
            .build();
        let mut sim = build_sim(&pack, DUEL_YAML);
        let id = first_team_unit(&sim, 0);
        begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
        sim.cancel_movement_ability_for_motion_override(id);
        sim.actors.get_mut(&id).unwrap().motion.state = override_state;
        assert!(sim.actors[&id].motion.behavior_motion_override);
        assert!(sim.actors[&id].motion.transition_to.is_none());
        assert_eq!(sim.actors[&id].motion.state, override_state);
    }
}

// ============================================================================
// 3. Visibility Composition & Isolated RVO Channels
// ============================================================================

#[test]
fn visibility_composition_between_movement_and_behavior_cloak() {
    let loco = TestMovementBuilder::timed(0.25, 0.5)
        .visibility(LocomotionVisibility::Hide)
        .exit_reveal_at(0.25)
        .build();
    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(loco)
                .with_tech_json(
                    "cloak",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "cloaked",
                            "states": {
                                "cloaked": {"overlays": [{"type": "visibility", "visibility": "stealth"}]},
                                "visible": {}
                            },
                            "transitions": []
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let mut sim = build_sim(&pack, &duel_yaml_with_blue_techs(&["cloak"]));
    let id = first_team_unit(&sim, 0);

    // Resting + cloak Stealth -> Stealth.
    assert_eq!(sim.actors[&id].visibility, Visibility::Stealth);
    // Active Hide + cloak Stealth -> Hide (higher precedence).
    enter_active(&mut sim, id, 5);
    assert_eq!(sim.actors[&id].visibility, Visibility::Hide);
    // Exit milestone drops movement Hide -> falls back to cloak Stealth (not Normal!).
    begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
    for _ in 0..5 {
        update_tr(&mut sim, id);
    }
    assert_eq!(sim.actors[&id].visibility, Visibility::Stealth);
    for _ in 0..5 {
        update_tr(&mut sim, id);
    }
    assert_eq!(sim.actors[&id].visibility, Visibility::Stealth);
}

#[test]
fn visible_isolated_rvo_channel_retention_and_enter_scaling() {
    // Variant A: isolated channel `lane_a`, retained through exit, exports `cruising` & `cruise_layer_held`.
    let mut ma = TestMovementBuilder::timed(0.5, 1.0)
        .isolated_channel("lane_a")
        .exit_range(20.0);
    ma.retain_through_exit = true;
    ma.active_state = Some("cruising");
    ma.layer_held_state = Some("cruise_layer_held");
    ma.scale_exit_action = Some("scale_exit");

    // Variant B: isolated channel `lane_b`, active-only retention, scales enter windup by -50%.
    let mut mb = TestMovementBuilder::timed(1.0, 0.5).isolated_channel("lane_b");
    mb.retain_through_exit = false;
    mb.scale_enter_action = Some("scale_enter");

    let pack = TestPackBuilder::minimal()
        .with_unit(
            "cruiser_a",
            TestUnitBuilder::melee()
                .range(60.0)
                .locomotion(ma.build())
                .with_tech_json(
                    "fast_exit",
                    &scale_tech_json("exit_start", "scale_exit", -0.5),
                )
                .build(),
        )
        .with_unit(
            "cruiser_b",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json(
                    "fast_enter",
                    &scale_tech_json("enter_start", "scale_enter", -0.5),
                )
                .build(),
        )
        .build();
    let yaml = b"kind: layout
round: 1
seed: 42
sides:
  south:
    team: blue
    techs: {cruiser_a: [fast_exit], cruiser_b: [fast_enter]}
    units:
    - {name: cruiser_a, index: 0, position: {x: -30, y: -120}}
    - {name: cruiser_b, index: 1, position: {x: 30, y: -120}}
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -120}}]
";
    let mut sim = build_sim(&pack, yaml);
    let a_id = sim
        .actors
        .values()
        .find(|a| a.rules.type_name == "cruiser_a")
        .unwrap()
        .placement
        .unit_id;
    let b_id = sim
        .actors
        .values()
        .find(|a| a.rules.type_name == "cruiser_b")
        .unwrap()
        .placement
        .unit_id;

    // Distinct isolated channels receive distinct RVO layers >= FIRST_ISOLATED_RVO_LAYER.
    enter_active(&mut sim, a_id, 10);
    enter_active(&mut sim, b_id, 10); // 1.0 s scaled -50% -> 10 ticks!
    let layer_a = sim.actors[&a_id].agent_override().main_layer.unwrap();
    let layer_b = sim.actors[&b_id].agent_override().main_layer.unwrap();
    assert!(layer_a >= crate::rules::FIRST_ISOLATED_RVO_LAYER);
    assert!(layer_b >= crate::rules::FIRST_ISOLATED_RVO_LAYER);
    assert_ne!(layer_a, layer_b);
    assert_eq!(sim.actors[&a_id].visibility, Visibility::Normal);

    // Cruiser A retains layer through scaled 10-tick exit; `cruising` clears while `cruise_layer_held` stays true.
    let exports_a = sim.actors[&a_id]
        .rules
        .movement_ability
        .as_deref()
        .unwrap()
        .exports
        .clone();
    let st_cruising = exports_a.resolve_state("cruising").unwrap();
    let st_held = exports_a.resolve_state("cruise_layer_held").unwrap();
    assert!(sim.actors[&a_id].eval_movement_state(st_cruising));
    assert!(sim.actors[&a_id].eval_movement_state(st_held));

    begin_tr(&mut sim, a_id, MotionState::Moving, MotionState::Attacking);
    assert!(!sim.actors[&a_id].eval_movement_state(st_cruising));
    assert!(sim.actors[&a_id].eval_movement_state(st_held));
    assert_eq!(sim.actors[&a_id].agent_override().main_layer, Some(layer_a));
    for _ in 0..10 {
        update_tr(&mut sim, a_id);
    }
    assert_eq!(sim.actors[&a_id].motion.state, MotionState::Attacking);
    assert_eq!(sim.actors[&a_id].agent_override().main_layer, None);

    // Cruiser B drops layer immediately when exit begins (active-only retention).
    begin_tr(&mut sim, b_id, MotionState::Moving, MotionState::Attacking);
    assert_eq!(sim.actors[&b_id].agent_override().main_layer, None);
}

// ============================================================================
// 4. Host-Time Binding, Fail-Closed Validation & Cross-Machine Collaboration
// ============================================================================

#[test]
fn host_binding_rejects_invalid_event_state_action_and_param_contracts() {
    // 1. Ordinary unit without locomotion rejects movement event, state, and production trigger.
    let bad_yaml = duel_yaml_with_blue_techs(&["bad"]);
    for bad_tech in [
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"in_state","machine":"movement","state":"underground"},"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"production","trigger":{"machine":"movement","event":"emerge_start"},"spec":{"unit":"ranged","level":1,"max_batch":1,"max_alive":10,"per_time":1,"appear":"immediate","produce_time":1,"offsets":[{"x":0,"z":10}]}}]}"#,
    ] {
        let pack = TestPackBuilder::minimal()
            .with_unit(
                "melee",
                TestUnitBuilder::melee()
                    .with_tech_json("bad", bad_tech)
                    .build(),
            )
            .build();
        let catalog = SimulationCatalog::from_pack(&pack).unwrap();
        let parsed = mechcore_document::parse_layout_yaml_with(&catalog.rules, &bad_yaml).unwrap();
        assert!(
            prepare(parsed, &catalog).is_err(),
            "ordinary unit must reject: {bad_tech}"
        );
    }

    // 2. Burrowing unit rejects unknown event/state/action, wrong event timing, and bad params.
    for bad_tech in [
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"no_such_event"},"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"in_state","machine":"movement","state":"no_such_state"},"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"no_such_action"}],"to":"a"}]}]}"#,
        // Wrong event window (`burrow_start` instead of `emerge_start`).
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"burrow_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5}}],"to":"a"}]}]}"#,
        // Missing param, extra param, bool type, out-of-range rate.
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time"}],"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5,"extra":1}}],"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":true}}],"to":"a"}]}]}"#,
        r#"{"supply":100,"effects":[{"type":"behavior","initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":0.5}}],"to":"a"}]}]}"#,
    ] {
        let pack = burrow_pack(1.0, 1.5, 1.0, 30.0)
            .with_unit_mut("melee", |u| {
                u.technologies.insert(
                    "bad".to_owned(),
                    mechcore_modpack::testing::decode_rule(bad_tech).unwrap(),
                );
            })
            .build();
        let catalog = SimulationCatalog::from_pack(&pack).unwrap();
        let parsed = mechcore_document::parse_layout_yaml_with(&catalog.rules, &bad_yaml).unwrap();
        assert!(
            prepare(parsed, &catalog).is_err(),
            "burrow unit must reject: {bad_tech}"
        );
    }

    // 3. Equipment referencing movement state fails closed when equipped on an ordinary unit.
    let equip_pack = TestPackBuilder::minimal()
        .with_equipment_json(
            "burrow_badge",
            r#"{
                "effects": [{
                    "type": "behavior",
                    "initial": "a",
                    "states": {"a": {}},
                    "transitions": [{"from": "a", "on": "on_pre_step", "guard": {"kind": "in_state", "machine": "movement", "state": "underground"}, "to": "a"}]
                }]
            }"#,
        )
        .build();
    let catalog = SimulationCatalog::from_pack(&equip_pack).unwrap();
    let bad_layout = b"kind: layout
round: 1
seed: 42
sides:
  south:
    team: blue
    units: [{name: melee, index: 0, position: {x: 0, y: -120}, equipments: [burrow_badge]}]
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -120}}]
";
    let parsed = mechcore_document::parse_layout_yaml_with(&catalog.rules, bad_layout).unwrap();
    assert!(prepare(parsed, &catalog).is_err());
}

#[test]
fn catalog_enforces_locomotion_validation_and_range_bounds() {
    for bad_loco in [
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"check_lock_under_waypoint":true}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":1}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":101}}"#,
    ] {
        let mut pack = TestPackBuilder::minimal().build();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("melee")
            .unwrap()
            .locomotion = Some(mechcore_modpack::testing::decode_rule(bad_loco).unwrap());
        assert!(SimulationCatalog::from_pack(&pack).is_err(), "{bad_loco}");
    }

    // exit_range <= positive min_range and unreachable self-searching band fail closed.
    for bad_exit in [10.0, 15.0] {
        let loco = TestMovementBuilder::timed(0.5, 0.5)
            .exit_range(bad_exit)
            .build();
        let res = TestPackBuilder::minimal()
            .with_unit(
                "melee",
                TestUnitBuilder::melee()
                    .min_range(15.0)
                    .range(40.0)
                    .locomotion(loco)
                    .build(),
            )
            .try_build();
        assert!(
            res.is_err(),
            "exit_range={bad_exit} <= min_range=15 must fail"
        );
    }

    for (range, min_range) in [(20.0, 19.5), (1.0, 0.0)] {
        let loco = TestMovementBuilder::timed(0.25, 0.25).build();
        let res = TestPackBuilder::minimal()
            .with_unit(
                "melee",
                TestUnitBuilder::melee()
                    .mech_search(true)
                    .group_topology(1, true, true)
                    .range(range)
                    .min_range(min_range)
                    .locomotion(loco)
                    .build(),
            )
            .try_build();
        assert!(
            res.is_err(),
            "mech_search range={range}, min={min_range} must fail"
        );
    }
}

#[test]
fn strike_scaling_non_accumulation_and_movement_event_dispatch() {
    let pack = burrow_pack(0.5, 1.5, 1.0, 30.0)
        .with_unit_mut("melee", |u| {
            u.technologies.insert(
                "strike_and_heal".to_owned(),
                mechcore_modpack::testing::decode_rule(
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}},
                            "transitions": [
                                {
                                    "from": "ready",
                                    "on": {"machine": "movement", "event": "emerge_start"},
                                    "actions": [
                                        {"kind": "machine_action", "machine": "movement", "action": "scale_transition_time", "params": {"rate": -0.5}},
                                        {"kind": "heal_self", "life_rate": 0.1}
                                    ],
                                    "to": "ready"
                                },
                                {
                                    "from": "ready",
                                    "on": {"machine": "movement", "event": "emerge_finish"},
                                    "actions": [{"kind": "spawn_terrain", "terrain": "sandstorm", "radius": 30, "life_time": 5}],
                                    "to": "ready"
                                }
                            ]
                        }]
                    }"#,
                )
                .unwrap(),
            );
        })
        .build();
    let mut sim = build_sim(&pack, &duel_yaml_with_blue_techs(&["strike_and_heal"]));
    let id = first_team_unit(&sim, 0);

    // Run two full cycles: each exit must take exactly 15 ticks (1.5s * 0.5), never accumulating to 7.5!
    for cycle in 0..2 {
        sim.actors.get_mut(&id).unwrap().motion.state = MotionState::Idle;
        enter_active(&mut sim, id, 10);
        sim.actors.get_mut(&id).unwrap().life = 10_000;
        let start_evs = begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
        assert!(
            start_evs
                .iter()
                .any(|e| matches!(e.payload, EventPayload::Healing { .. })),
            "cycle {cycle}: emerge_start must emit Healing event"
        );
        // Milestone scales 1.0s -> 0.5s (10 ticks); total scales 1.5s -> 0.75s (15 ticks).
        for _ in 0..9 {
            update_tr(&mut sim, id);
            assert_eq!(sim.actors[&id].visibility, Visibility::Hide);
        }
        update_tr(&mut sim, id);
        assert_eq!(sim.actors[&id].visibility, Visibility::Normal);
        for _ in 0..4 {
            update_tr(&mut sim, id);
            assert_eq!(sim.actors[&id].motion.state, MotionState::Transitioning);
        }
        let (_, mut fin_evs) = update_tr(&mut sim, id);
        sim.flush_terrain_events(&mut fin_evs);
        assert_eq!(sim.actors[&id].motion.state, MotionState::Attacking);
        assert!(
            fin_evs
                .iter()
                .any(|e| matches!(e.payload, EventPayload::TerrainCreated { .. })),
            "cycle {cycle}: emerge_finish must emit TerrainCreated event"
        );
    }
}

#[test]
fn movement_event_production_multiple_slots_rebirth_and_dead_buff_guard() {
    let pack = burrow_pack(0.5, 1.0, 0.5, 30.0)
        .with_unit_mut("melee", |u| {
            u.technologies.insert(
                "dual_prod_and_buff".to_owned(),
                mechcore_modpack::testing::decode_rule(
                    r#"{
                        "supply": 100,
                        "effects": [
                            {
                                "type": "production",
                                "trigger": "periodic",
                                "spec": {"unit": "ranged", "level": 1, "max_batch": 1, "max_alive": 10, "per_time": 1, "appear": "immediate", "interval": 5, "offsets": [{"x": 10, "z": 0}]}
                            },
                            {
                                "type": "production",
                                "trigger": {"machine": "movement", "event": "emerge_start"},
                                "spec": {"unit": "air", "level": 1, "max_batch": 1, "max_alive": 10, "per_time": 1, "appear": "immediate", "produce_time": 1, "offsets": [{"x": 0, "z": 20}]}
                            },
                            {
                                "type": "behavior",
                                "initial": "ready",
                                "states": {"ready": {}},
                                "transitions": [{
                                    "from": "ready",
                                    "on": {"machine": "movement", "event": "emerge_finish"},
                                    "actions": [{"kind": "apply_self_buff", "buff": {"slug": "test_haste", "duration": 5, "move_speed_rate": 0.2}}],
                                    "to": "ready"
                                }]
                            }
                        ]
                    }"#,
                )
                .unwrap(),
            );
        })
        .build();
    let yaml = duel_yaml_with_blue_techs(&["dual_prod_and_buff"]);

    // 1. Multiple `Effect::Production` entries inside one tech keep distinct `declaration_index` keys.
    let catalog = SimulationCatalog::from_pack(&pack).unwrap();
    let parsed = mechcore_document::parse_layout_yaml_with(&catalog.rules, &yaml).unwrap();
    let (_, compiled, _) = prepare(parsed, &catalog).unwrap();
    let tech_id = catalog
        .rules
        .ids
        .technology_id("melee", "dual_prod_and_buff")
        .unwrap();
    let p0 = compiled
        .production_profiles
        .get(&(1, tech_id, 0, 1))
        .unwrap()
        .as_ref()
        .unwrap();
    let p1 = compiled
        .production_profiles
        .get(&(1, tech_id, 1, 1))
        .unwrap()
        .as_ref()
        .unwrap();
    assert_eq!(p0.child.rules.type_name, "ranged");
    assert_eq!(p1.child.rules.type_name, "air");

    // 2. EMP disables event production; `reactivate_reborn_unit` restores it.
    let mut sim = build_sim(&pack, &yaml);
    let id = first_team_unit(&sim, 0);
    let emerge_start = sim.actors[&id]
        .rules
        .movement_ability
        .as_deref()
        .unwrap()
        .exports
        .resolve_event("emerge_start")
        .unwrap();
    sim.switch_movement_event_productions(id, true);
    sim.trigger_movement_event_productions(id, emerge_start);
    assert!(!sim.spawner.has_active_summons());
    sim.reactivate_reborn_unit(id).unwrap();
    sim.trigger_movement_event_productions(id, emerge_start);
    assert!(sim.spawner.has_active_summons());

    // 3. Death-interrupted `emerge_finish` must NOT apply self buff to dead actor.
    let mut sim_d = build_sim(&pack, &yaml);
    let id_d = first_team_unit(&sim_d, 0);
    let speed_before = sim_d.actors[&id_d].stats.move_speed_q32();
    enter_active(&mut sim_d, id_d, 10);
    begin_tr(
        &mut sim_d,
        id_d,
        MotionState::Moving,
        MotionState::Attacking,
    );
    sim_d.actors.get_mut(&id_d).unwrap().life = 0;
    let mut evs = Vec::new();
    sim_d.exit_transition(id_d, &mut evs).unwrap();
    assert_eq!(sim_d.actors[&id_d].stats.move_speed_q32(), speed_before);

    // 4. `Not(Always)` guard on `OnSlotStartCheck` must evaluate false (never falsely claim slot).
    assert!(!super::behavior::guard_may_match_slot(
        &mechcore_modpack::CompiledGuard::Not(Box::new(mechcore_modpack::CompiledGuard::Always)),
        |slot| slot == "main",
    ));
}

#[test]
fn bind_and_activate_movement_behavior_isolates_travellers_and_domain_state() {
    // 1. Binding an observer on a travelling unit must not activate unrelated deferred tech behaviors.
    let travel_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .with_tech_json(
                    "deferred_speed",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "active",
                            "states": {"active": {"overlays": [{"type": "stat_modifiers", "move_speed_add": 5}]}}
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let travel_yaml = b"kind: layout
round: 2
seed: 42
sides:
  south:
    team: blue
    techs: {melee: [deferred_speed]}
    units: [{name: melee, index: 0, position: {x: -330, y: 40}, travelling: true}]
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -120}}]
";
    let mut travel_sim = build_sim(&travel_pack, travel_yaml);
    let traveller = first_team_unit(&travel_sim, 0);
    let speed_before = travel_sim.actors[&traveller].stats.move_speed_q32();
    let observer = compile_inline_behavior(r#"{"initial": "idle", "states": {"idle": {}}}"#);
    travel_sim
        .bind_and_activate_movement_behavior(traveller, &observer, &[])
        .unwrap();
    assert_eq!(
        travel_sim.actors[&traveller].stats.move_speed_q32(),
        speed_before
    );

    // 2. Dynamically bound domain-changing behavior initializes and preserves `domain_state`.
    let mut mb = TestMovementBuilder::timed(0.25, 0.25);
    mb.enter_start = Some("go_air");
    mb.exit_start = Some("go_ground");
    let dom_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee().locomotion(mb.build()).build(),
        )
        .build();
    let mut sim = build_sim(&dom_pack, DUEL_YAML);
    let id = first_team_unit(&sim, 0);
    let base_dmg = sim.actors[&id]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    let air_bonus = crate::data::Entry {
        index: crate::data::Index::AttackDamage,
        source: crate::data::OverlaySource::Module("TestAirSpec"),
        correction: crate::data::Correction::Value(250),
    };
    let corrections = vec![(UnitDomain::Air, crate::data::Channel::Skill, air_bonus)];
    let enter_air = compile_inline_behavior(
        r#"{"initial":"g","states":{"g":{},"a":{}},"transitions":[{"from":"g","on":{"machine":"movement","event":"go_air"},"actions":[{"kind":"set_modifier_domain","domain":"opposite"}],"to":"a"}]}"#,
    );
    let exit_ground = compile_inline_behavior(
        r#"{"initial":"r","states":{"r":{},"l":{}},"transitions":[{"from":"r","on":{"machine":"movement","event":"go_ground"},"actions":[{"kind":"set_modifier_domain","domain":"base"}],"to":"l"}]}"#,
    );
    sim.bind_and_activate_movement_behavior(id, &enter_air, &corrections)
        .unwrap();
    sim.bind_and_activate_movement_behavior(id, &exit_ground, &[])
        .unwrap();

    begin_tr(&mut sim, id, MotionState::Idle, MotionState::Moving);
    assert_eq!(
        sim.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        base_dmg + 250
    );
    for _ in 0..5 {
        update_tr(&mut sim, id);
    }
    begin_tr(&mut sim, id, MotionState::Moving, MotionState::Attacking);
    assert_eq!(
        sim.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        base_dmg
    );
}

// ============================================================================
// 5. Standalone Slots, Arrival, exit_range, min_range & Self-Searching Reach
// ============================================================================

#[test]
fn standalone_main_skill_enforces_suppress_main_attack_start() {
    let mut mb = TestMovementBuilder::timed(0.25, 0.25)
        .isolated_channel("cruise")
        .exit_range(20.0);
    mb.suspend_skills = false;

    let mut unit = TestUnitBuilder::ranged()
        .range(110.0)
        .timing(2.0, 0.2, 0.0, 0.0, 0.0)
        .locomotion(mb.build())
        .build();
    let main_slot = unit.skill_slots.get_mut("main").unwrap();
    main_slot.topology.layout = mechcore_modpack::skills::WeaponLayout::Standalone;
    main_slot.topology.indices = vec![0, 1];
    main_slot.topology.per_skill = Some(1);
    main_slot.skill.as_mut().unwrap().attack_half_angle = 180.0;

    let pack = TestPackBuilder::minimal().with_unit("melee", unit).build();
    let mut sim = build_sim(&pack, DUEL_YAML);
    let id = first_team_unit(&sim, 0);
    let tgt = first_team_unit(&sim, 1);
    let (cx, cz) = (sim.actors[&id].x_q32, sim.actors[&id].z_q32);
    sim.actors
        .get_mut(&tgt)
        .unwrap()
        .set_position(cx, cz + space_to_q32(90_000));
    enter_active(&mut sim, id, 5);

    sim.step(1).unwrap();
    assert_eq!(
        sim.actors[&id].skills.main.attack_target(),
        Some(FightActorRef::Unit(tgt))
    );
    assert_eq!(
        sim.actors[&id].skills.main.phase(),
        super::skill::FightSkillPhase::Idle
    );
    assert_eq!(
        sim.actors[&id].skills.main.sibling(1).phase(),
        super::skill::FightSkillPhase::Idle
    );

    // Ongoing Attack phase still completes firing.
    let main = &mut sim.actors.get_mut(&id).unwrap().skills.main;
    main.lock_target = Some(FightActorRef::Unit(tgt));
    main.idle = false;
    main.next_attack_step = 0;
    main.set_phase(super::skill::FightSkillPhase::Attack);
    sim.start_standalone_core(id, 2, false, false).unwrap();
    assert!(sim.actors[&id].skills.main.pending().is_some());
}

#[test]
fn custom_exit_range_and_waypoint_exit_without_livelock() {
    // 1. `exit_range (20m) > melee weapon range (1m)` must wait for melee reach and attack once.
    let loco = TestMovementBuilder::timed(0.5, 0.5)
        .exit_range(20.0)
        .build();
    let pack = TestPackBuilder::minimal()
        .with_unit("melee", TestUnitBuilder::melee().locomotion(loco).build())
        .with_unit("ranged", TestUnitBuilder::ranged().speed(0.0).build())
        .build();
    let yaml = b"kind: layout
round: 1
seed: 7
sides:
  south:
    team: blue
    units: [{name: melee, index: 0, position: {x: 0, y: -70}}]
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -60}}]
";
    let mut sim = build_sim(&pack, yaml);
    let b_id = first_team_unit(&sim, 0);
    let r_id = first_team_unit(&sim, 1);
    let init_r_life = sim.actors[&r_id].life;
    let mut transitions = 0_u32;
    let mut prev = sim.actors[&b_id].motion.state;
    for step in 1..=260 {
        sim.step(step).unwrap();
        let cur = sim.actors[&b_id].motion.state;
        if cur == MotionState::Transitioning && prev != MotionState::Transitioning {
            transitions += 1;
        }
        prev = cur;
        if sim.actors[&r_id].life < init_r_life {
            break;
        }
    }
    assert!(sim.actors[&r_id].life < init_r_life);
    assert!(
        transitions <= 2,
        "must not livelock, got {transitions} transitions"
    );

    // 2. Waypoint command with `check_lock_under_waypoint` exits cleanly upon reaching lock.
    let wp_pack = burrow_pack(0.25, 0.25, 0.1, 30.0)
        .with_waypoint_power("beacon")
        .with_unit("ranged", TestUnitBuilder::melee().speed(0.0).build())
        .build();
    let wp_yaml = b"kind: layout
round: 1
seed: 7
sides:
  south:
    team: blue
    units: [{name: melee, index: 0, position: {x: 0, y: -70}}]
    tactics: [{name: beacon, positions: [{x: 0, y: -70}, {x: 0, y: -40}, {x: 0, y: 40}]}]
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -60}}]
";
    let mut wp_sim = build_sim(&wp_pack, wp_yaml);
    let wb = first_team_unit(&wp_sim, 0);
    let wr = first_team_unit(&wp_sim, 1);
    let init_wr = wp_sim.actors[&wr].life;
    for step in 1..=260 {
        wp_sim.step(step).unwrap();
        if wp_sim.actors[&wr].life < init_wr {
            break;
        }
    }
    assert!(
        wp_sim.actors[&wr].life < init_wr,
        "waypoint burrower must surface and attack"
    );
    assert_ne!(wp_sim.actors[&wb].motion.state, MotionState::Transitioning);
}

#[test]
fn positive_min_range_narrow_band_and_runtime_modifier_fallback() {
    // 1. Narrow `[min_range = 20.0, exit_range = 20.4]` band exits and deals damage cleanly.
    let loco = TestMovementBuilder::timed(0.25, 0.25)
        .isolated_channel("narrow")
        .exit_range(20.4)
        .build();
    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::ranged()
                .life(50_000)
                .min_range(20.0)
                .range(60.0)
                .speed(12.0)
                .locomotion(loco)
                .build(),
        )
        .with_unit("ranged", TestUnitBuilder::melee().speed(0.0).build())
        .build();
    let yaml = b"kind: layout
round: 1
seed: 19
sides:
  south:
    team: blue
    units: [{name: melee, index: 0, position: {x: 0, y: -90}}]
  north:
    team: red
    units: [{name: ranged, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&pack, yaml);
    let r_id = first_team_unit(&sim, 1);
    let init_life = sim.actors[&r_id].life;
    for step in 1..=260 {
        sim.step(step).unwrap();
        if sim.actors[&r_id].life < init_life {
            break;
        }
    }
    assert!(sim.actors[&r_id].life < init_life);

    // 2. Runtime modifier pushing `min_range` above `exit_range` falls back to weapon reach band.
    let loco2 = TestMovementBuilder::timed(0.25, 0.25)
        .isolated_channel("siege_lane")
        .exit_range(25.0)
        .build();
    let mod_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::ranged()
                .life(50_000)
                .min_range(10.0)
                .range(60.0)
                .speed(12.0)
                .locomotion(loco2)
                .with_tech_json(
                    "raise_min",
                    r#"{"supply":100,"effects":[{"type":"stat_modifiers","min_attack_range_add":20,"attack_range_add":20}]}"#,
                )
                .build(),
        )
        .with_unit("ranged", TestUnitBuilder::melee().speed(0.0).build())
        .build();
    let mut m_sim = build_sim(&mod_pack, &duel_yaml_with_blue_techs(&["raise_min"]));
    let mb = first_team_unit(&m_sim, 0);
    let mr = first_team_unit(&m_sim, 1);
    assert!(m_sim.main_min_range(mb) >= 30_000);
    enter_active(&mut m_sim, mb, 5);
    let (rx, rz) = (m_sim.actors[&mr].x_q32, m_sim.actors[&mr].z_q32);
    let br = m_sim.actors[&mb].rules.collision_radius();
    let rr = m_sim.actors[&mr].rules.collision_radius();
    m_sim
        .actors
        .get_mut(&mb)
        .unwrap()
        .set_position(rx, rz - space_to_q32(br + rr + 5_000));
    let init_mr = m_sim.actors[&mr].life;
    for step in 10..=320 {
        m_sim.step(step).unwrap();
        if m_sim.actors[&mr].life < init_mr {
            break;
        }
    }
    assert!(
        m_sim.actors[&mr].life < init_mr,
        "modifier-invalidated exit_range must retreat into effective weapon reach and fire"
    );
}

#[test]
fn self_searching_retreat_from_min_range_and_near_coincident_fallback() {
    // Covers: explicit exit_range, default arrival (unsuppressed), 1 mm narrow band,
    // and near-coincident 1 ULP displacement where `native_q32_magnitude(-1, 0) == 0`.
    let cases = [
        ("explicit_exit", Some(25.0), 30.0, true, 5_000_i64, false),
        ("default_unsuppressed", None, 30.0, false, 5_000_i64, false),
        ("one_mm_band", None, 16.001, true, 5_000_i64, false),
        ("near_coincident_1ulp", Some(25.0), 30.0, true, 0_i64, true),
    ];
    for (label, exit_range, range, suppress, start_edge_mm, one_ulp) in cases {
        let mut mb = TestMovementBuilder::timed(0.25, 0.25).isolated_channel("mech_lane");
        mb.exit_range = exit_range;
        mb.suppress_main_attack = suppress;
        let pack = TestPackBuilder::minimal()
            .with_unit(
                "melee",
                TestUnitBuilder::ranged()
                    .life(50_000)
                    .mech_search(true)
                    .group_topology(1, true, true)
                    .min_range(15.0)
                    .range(range)
                    .speed(12.0)
                    .locomotion(mb.build())
                    .build(),
            )
            .with_unit("ranged", TestUnitBuilder::melee().speed(0.0).build())
            .build();
        let mut sim = build_sim(&pack, DUEL_YAML);
        let b_id = first_team_unit(&sim, 0);
        let r_id = first_team_unit(&sim, 1);
        let (rx, rz) = (sim.actors[&r_id].x_q32, sim.actors[&r_id].z_q32);
        let br = sim.actors[&b_id].rules.collision_radius();
        let rr = sim.actors[&r_id].rules.collision_radius();
        enter_active(&mut sim, b_id, 5);
        if one_ulp {
            assert_eq!(native_q32_magnitude(-1, 0), 0);
            sim.actors.get_mut(&b_id).unwrap().set_position(rx + 1, rz);
        } else {
            sim.actors
                .get_mut(&b_id)
                .unwrap()
                .set_position(rx, rz - space_to_q32(br + rr + start_edge_mm));
        }
        let init_r = sim.actors[&r_id].life;
        let mut exited_inside = false;
        for step in 10..=300 {
            sim.step(step).unwrap();
            let a = &sim.actors[&b_id];
            if a.motion.state == MotionState::Transitioning {
                let d = native_q32_magnitude(rx - a.x_q32, rz - a.z_q32)
                    .saturating_sub(space_to_q32(br + rr))
                    .max(0);
                if d < space_to_q32(15_000) {
                    exited_inside = true;
                }
            }
            if sim.actors[&r_id].life < init_r {
                break;
            }
        }
        assert!(!exited_inside, "{label}: must not exit inside min_range");
        assert!(
            sim.actors[&r_id].life < init_r,
            "{label}: must retreat, exit, and deal damage"
        );
    }
}

#[test]
fn idle_lock_fallback_walks_to_touch_range_instead_of_stalling() {
    let loco = TestMovementBuilder::timed(0.25, 0.25)
        .isolated_channel("idle_lock_touch")
        .visibility(LocomotionVisibility::Hide)
        .exit_range(25.0)
        .build();
    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::ranged()
                .targets(false, true) // air-only attacker facing ground enemy -> idle fallback lock
                .min_range(15.0)
                .range(60.0)
                .speed(12.0)
                .locomotion(loco)
                .build(),
        )
        .with_unit("ranged", TestUnitBuilder::ranged().speed(0.0).build())
        .build();
    let mut sim = build_sim(&pack, DUEL_YAML);
    let b_id = first_team_unit(&sim, 0);
    let r_id = first_team_unit(&sim, 1);
    let (rx, rz) = (sim.actors[&r_id].x_q32, sim.actors[&r_id].z_q32);
    let br = sim.actors[&b_id].rules.collision_radius();
    let rr = sim.actors[&r_id].rules.collision_radius();
    enter_active(&mut sim, b_id, 5);
    sim.actors
        .get_mut(&b_id)
        .unwrap()
        .set_position(rx, rz - space_to_q32(br + rr + 40_000));

    let mut reached_idle = false;
    for step in 10..=260 {
        sim.step(step).unwrap();
        if sim.actors[&b_id].motion.state == MotionState::Idle {
            reached_idle = true;
            break;
        }
    }
    assert!(
        reached_idle,
        "idle fallback lock mover must walk into touch_range -> Idle instead of stalling"
    );
}
