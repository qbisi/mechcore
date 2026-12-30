use std::sync::{Arc, atomic::AtomicBool};

use mechcore_document::{CompiledCatalog, Layout};
use mechcore_mcfr::{ObjectKind, ObjectRef};
use mechcore_modpack::{
    ModPack,
    pack_rules::LocomotionVisibility,
    testing::{TestMovementBuilder, TestPackBuilder, TestUnitBuilder},
};

use super::*;
use crate::timeline::TimelineBuilder;
use crate::{MechEngine, SimulationOptions};

fn make_span(from: u32, motion: &[i64], visibility: Option<&[i64]>) -> UnitSpan {
    let mut m_track = Track::default();
    for &v in motion {
        m_track.push(v);
    }
    let vis_track = visibility.map(|vals| {
        let mut t = Track::default();
        for &v in vals {
            t.push(v);
        }
        t
    });
    UnitSpan {
        from,
        to: from + u32::try_from(motion.len()).unwrap_or(0).saturating_sub(1),
        rebirth_count: 0,
        x: Track::default(),
        y: Track::default(),
        z: Track::default(),
        vx: Track::default(),
        vz: Track::default(),
        body: Track::default(),
        turret: None,
        weapon_rotations: Vec::new(),
        life: Track::default(),
        max_life: Track::default(),
        personal_shield: None,
        motion: m_track,
        move_speed: Track::default(),
        domain: None,
        visibility: vis_track,
        active: None,
        targetable: None,
        siege_elapsed: None,
    }
}

fn catalog_from(pack: ModPack) -> Arc<CompiledCatalog> {
    Arc::new(CompiledCatalog::from_rules(pack.rules, None).expect("catalog builds"))
}

fn duel_layout(catalog: &Arc<CompiledCatalog>, unit: &str, blue_techs: &[&str]) -> Layout {
    let tech_block = if blue_techs.is_empty() {
        String::new()
    } else {
        format!("  techs: {{{unit}: [{}]}}\n", blue_techs.join(", "))
    };
    let yaml = format!(
        "kind: layout\nround: 1\nblue:\n{tech_block}  units: [{{name: {unit}, index: 0, position: {{x: 0, y: -120}}}}]\nred:\n  units: [{{name: ranged, index: 0, position: {{x: 0, y: -120}}}}]\n"
    );
    catalog
        .parse_layout_yaml(yaml.as_bytes())
        .expect("parse duel layout")
}

fn scale_tech(event: &str, action: &str, rate: f64) -> String {
    format!(
        r#"{{"supply":100,"effects":[{{"type":"behavior","initial":"ready","states":{{"ready":{{}}}},"transitions":[{{"from":"ready","on":{{"machine":"movement","event":"{event}"}},"actions":[{{"kind":"machine_action","machine":"movement","action":"{action}","params":{{"rate":{rate}}}}}],"to":"ready"}}]}}]}}"#
    )
}

fn project_durations(
    catalog: &Arc<CompiledCatalog>,
    motion: &[i64],
    from: u32,
    emp: &[TickSpan],
    equips: &[i32],
    layout: &Layout,
) -> Vec<u32> {
    let (res, _) = locomotion_for_unit(
        catalog,
        "melee",
        0,
        &[make_span(from, motion, None)],
        emp,
        equips,
        &[],
        Some(layout),
    );
    res.expect("projected")
        .transitions
        .into_iter()
        .map(|t| t.duration)
        .collect()
}

fn emp_buff_applied(
    tick: u32,
    ordinal: u32,
    target_id: u64,
    source: Option<ObjectRef>,
    buff_id: u32,
) -> TimelineEvent {
    TimelineEvent {
        tick,
        ordinal,
        subject: None,
        source,
        source_team: Some(1),
        target: Some(ObjectRef::new(ObjectKind::Unit, target_id)),
        payload: TimelineEventPayload::BuffApplied {
            buff_key: Some("test_emp".to_owned()),
            buff_id,
            duration: 100,
        },
    }
}

// ============================================================================
// 1. Low-Level Motion-Track Classification & Truncation
// ============================================================================

#[test]
fn classify_burrow_visible_passthrough_truncation_and_cancellation() {
    // Burrow cycle: Idle -> 20-tick Enter -> Moving(Hide) -> 30-tick Exit -> Attacking,
    // plus 1-tick Idle->Attacking pass-through (ignored) and fight-end truncation.
    let mut motion = vec![0_i64; 90];
    let mut vis = vec![0_i64; 90];
    motion[5..25].fill(4); // Enter [5, 25)
    motion[25..40].fill(1); // Moving [25, 40)
    vis[25..60].fill(3); // Hide during Moving + first 20 ticks of Exit
    motion[40..70].fill(4); // Exit [40, 70)
    motion[70..80].fill(2); // Attacking
    motion[81] = 4; // 1-tick Idle->Attacking pass-through -> filtered out!
    motion[82..85].fill(2);
    motion[86..89].fill(4); // Truncated Enter at fight end (`[4, 4, 4, 0]`)
    motion[89] = 0;

    let trs = classify_locomotion_transitions(&motion, Some(&vis), 0, 20, 30, Some(3), true);
    assert_eq!(
        trs,
        vec![
            LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 5,
                to: 25,
                duration: 20,
            },
            LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: 40,
                to: 70,
                duration: 30,
            },
            LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 86,
                to: 89,
                duration: 20,
            },
        ]
    );

    // Cloaked Stealth (2) unit starting at tick 0 with 1-tick Idle->Attacking pass-through
    // must NOT be misclassified as an Exit.
    let stealth_trs =
        classify_locomotion_transitions(&[4, 2, 2], Some(&[2, 2, 2]), 10, 20, 30, Some(2), true);
    assert_eq!(stealth_trs, []);

    // Interrupted 1-tick Enter starting from Attacking (2) must NOT be discarded as Idle->Attacking.
    let atk_trs = classify_locomotion_transitions(&[2, 4, 3, 3], None, 0, 20, 30, None, true);
    assert_eq!(
        atk_trs,
        vec![LocomotionTransition {
            kind: LocomotionTransitionKind::Enter,
            from: 1,
            to: 2,
            duration: 20,
        }]
    );
}

// ============================================================================
// 2. Multiplicative Scaling, Grid Rounding & End-to-End Timeline Projection
// ============================================================================

#[test]
fn transition_time_factors_multiply_across_behaviors_techs_and_grid_rounding() {
    let mut mb = TestMovementBuilder::timed(0.11, 1.5)
        .visibility(LocomotionVisibility::Hide)
        .exit_reveal_at(1.0);
    mb.scale_exit_action = Some("scale_exit");
    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json("t1", &scale_tech("exit_start", "scale_exit", -0.5))
                .with_tech_json("t2", &scale_tech("exit_start", "scale_exit", -0.2))
                .build(),
        )
        .build();
    let catalog = catalog_from(pack);
    let layout = duel_layout(&catalog, "melee", &["t1", "t2"]);

    // Enter 0.11s interrupted at 2 ticks (`Stopped = 3`) projects 3 ticks (`0.15s >= 0.11s`),
    // NOT nearest-tick 2 (`0.10s < 0.11s`).
    // Exit 1.5s * 0.5 * 0.8 = 0.6s = 12 ticks (truncated run of 4 ticks projects 12).
    let span = make_span(0, &[0, 4, 4, 3, 1, 4, 4, 4, 4], None);
    let (loco, _) =
        locomotion_for_unit(&catalog, "melee", 0, &[span], &[], &[], &[], Some(&layout));
    let trs = loco.expect("projected").transitions;
    assert_eq!(trs.len(), 2);
    assert_eq!(trs[0].duration, 3);
    assert_eq!(trs[1].duration, 12);
}

#[test]
fn timeline_projects_visible_declarative_locomotion_and_burrow_end_to_end() {
    let mut mb = TestMovementBuilder::timed(1.0, 0.5)
        .isolated_channel("glide")
        .exit_range(20.0);
    mb.scale_enter_action = Some("scale_glide");

    let pack = TestPackBuilder::minimal()
        .with_burrow_template()
        .with_unit(
            "glider",
            TestUnitBuilder::melee()
                .range(60.0)
                .locomotion(mb.build())
                .with_tech_json(
                    "swift_glide",
                    &scale_tech("enter_start", "scale_glide", -0.5),
                )
                .build(),
        )
        .with_unit(
            "burrower",
            TestUnitBuilder::melee()
                .range(60.0)
                .locomotion(TestMovementBuilder::burrow_call(0.5, 0.5, 0.25, 30.0))
                .build(),
        )
        .build();
    let manifest_json = serde_json::to_string(&pack.manifest).unwrap();
    let rules_json = serde_json::to_string(&*pack.rules).unwrap();
    let engine =
        MechEngine::from_pack_json(Some(&manifest_json), &rules_json, None).expect("engine builds");

    let layout = engine
        .parse_layout(
            b"kind: layout
seed: 7
round: 1
blue:
  techs: {glider: [swift_glide]}
  units: [{name: glider, index: 0, position: {x: 0, y: -120}}]
red:
  units: [{name: burrower, index: 0, position: {x: 0, y: -120}}]
",
        )
        .unwrap();
    let mut warnings = Vec::new();
    let cancel = AtomicBool::new(false);
    let timeline = mechcore_simulation::simulate_into_pipelined(
        engine.simulation_catalog(),
        &layout,
        &SimulationOptions::default().with_cancel(&cancel),
        TimelineBuilder::new(engine.catalog(), layout.clone().normalized())
            .with_warnings(&mut warnings),
    )
    .unwrap()
    .output
    .expect("timeline built");

    let glider = timeline.units.iter().find(|u| u.kind == "glider").unwrap();
    assert!(glider.underground.is_none());
    assert!(glider.spans[0].visibility.is_none());
    let g_loco = glider.locomotion.as_ref().unwrap();
    assert!(
        g_loco
            .transitions
            .iter()
            .any(|t| t.kind == LocomotionTransitionKind::Enter && t.duration == 10)
    );
    assert!(
        g_loco
            .transitions
            .iter()
            .any(|t| t.kind == LocomotionTransitionKind::Exit && t.duration == 10)
    );

    let burrower = timeline
        .units
        .iter()
        .find(|u| u.kind == "burrower")
        .unwrap();
    let b_loco = burrower.locomotion.as_ref().unwrap();
    let b_ug = burrower.underground.as_ref().unwrap();
    assert_eq!(b_loco.transitions.len(), b_ug.transitions.len());
    assert!(
        b_ug.transitions
            .iter()
            .any(|t| t.kind == UndergroundTransitionKind::Burrow)
    );
    assert!(
        b_ug.transitions
            .iter()
            .any(|t| t.kind == UndergroundTransitionKind::Emerge)
    );
}

// ============================================================================
// 3. Reveal Disambiguation, Deterministic Scale State & EMP Boundaries
// ============================================================================

#[test]
fn reveal_offset_disambiguates_interrupted_scaled_vs_unscaled_exit() {
    let pack = TestPackBuilder::minimal()
        .with_burrow_template()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(TestMovementBuilder::burrow_call(1.0, 1.5, 1.0, 30.0))
                .with_tech_json(
                    "cond_strike",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "emerge_start"},
                                "guard": {"kind": "has_lock_target"},
                                "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_transition_time", "params": {"rate": -0.5}}],
                                "to": "ready"
                            }]
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let catalog = catalog_from(pack);
    let layout = duel_layout(&catalog, "melee", &["cond_strike"]);

    // 1. Interrupted at 12 ticks after revealing at tick 10 (scaled reveal = 10 -> duration 15, NOT 30).
    let mut m1 = vec![1_i64];
    m1.extend(std::iter::repeat_n(4, 12));
    let mut v1 = vec![3_i64; 11]; // Hide at 0..=10, Normal at 11..=12 -> reveal_offset = 10
    v1.extend([0, 0]);
    let (r1, _) = locomotion_for_unit(
        &catalog,
        "melee",
        0,
        &[make_span(0, &m1, Some(&v1))],
        &[],
        &[],
        &[],
        Some(&layout),
    );
    assert_eq!(r1.unwrap().transitions[0].duration, 15);

    // 2. Interrupted at 24 ticks after revealing at tick 20 (unscaled reveal = 20 -> duration 30).
    let mut m2 = vec![1_i64];
    m2.extend(std::iter::repeat_n(4, 24));
    let mut v2 = vec![3_i64; 21];
    v2.extend([0, 0, 0, 0]);
    let (r2, _) = locomotion_for_unit(
        &catalog,
        "melee",
        0,
        &[make_span(0, &m2, Some(&v2))],
        &[],
        &[],
        &[],
        Some(&layout),
    );
    assert_eq!(r2.unwrap().transitions[0].duration, 30);

    // 3. Hidden interrupted Exit at 12 ticks with NO reveal excludes scaled outcome (reveal 10 < 12) -> 30.
    let v3 = vec![3_i64; 13];
    let (r3, _) = locomotion_for_unit(
        &catalog,
        "melee",
        0,
        &[make_span(0, &m1, Some(&v3))],
        &[],
        &[],
        &[],
        Some(&layout),
    );
    assert_eq!(r3.unwrap().transitions[0].duration, 30);
}

#[test]
fn deterministic_scale_state_counter_emp_and_finish_override_tracking() {
    let mut mb = TestMovementBuilder::timed(1.0, 1.0).isolated_channel("lane");
    mb.retain_through_exit = true;
    mb.enter_start = Some("w_start");
    mb.enter_finish = Some("w_finish");
    mb.exit_start = Some("l_start");
    mb.exit_finish = Some("l_finish");
    mb.layer_held_state = Some("held");
    mb.scale_enter_action = Some("scale_w");
    mb.scale_exit_action = Some("scale_l");

    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json(
                    "oneshot_state",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}, "spent": {}},
                            "transitions": [
                                {"from": "ready", "on": {"machine": "movement", "event": "w_start"}, "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_w", "params": {"rate": -0.5}}], "to": "spent"},
                                {"from": "spent", "on": {"machine": "movement", "event": "w_finish"}, "to": "ready"}
                            ]
                        }]
                    }"#,
                )
                .with_tech_json(
                    "in_state_exit",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "l_start"},
                                "guard": {"kind": "in_state", "machine": "movement", "state": "held"},
                                "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_l", "params": {"rate": -0.5}}],
                                "to": "ready"
                            }]
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let catalog = catalog_from(pack);

    // 1. Two interrupted 5-tick Enters: 1st consumes ready->spent (10), 2nd stays spent (20).
    let layout_os = duel_layout(&catalog, "melee", &["oneshot_state"]);
    let two_interrupted = [0_i64, 4, 4, 4, 4, 4, 3, 3, 0, 4, 4, 4, 4, 4, 3, 3];
    assert_eq!(
        project_durations(&catalog, &two_interrupted, 0, &[], &[], &layout_os),
        vec![10, 20]
    );

    // 2. EMP suspends 1st Enter (20, stays `ready`), 2nd Enter after EMP consumes `ready->spent` (10).
    assert_eq!(
        project_durations(
            &catalog,
            &two_interrupted,
            0,
            &[TickSpan { from: 0, to: 7 }],
            &[],
            &layout_os
        ),
        vec![20, 10]
    );

    // 3. Full 10-tick Enter followed by Stopped (3) replays `w_finish` (`spent->ready`) -> next Enter is 10.
    let mut full_stop = vec![0_i64];
    full_stop.extend(std::iter::repeat_n(4, 10));
    full_stop.extend([3, 3, 0, 4, 4, 4, 4, 4, 3, 3]);
    assert_eq!(
        project_durations(&catalog, &full_stop, 0, &[], &[], &layout_os),
        vec![10, 10]
    );

    // 4. `in_state(held)` evaluates true during `l_start` because `retain_through_exit` holds the layer.
    let layout_in_state = duel_layout(&catalog, "melee", &["in_state_exit"]);
    assert_eq!(
        project_durations(&catalog, &[1, 4, 4, 4, 4], 0, &[], &[], &layout_in_state),
        vec![10]
    );
}

#[test]
fn specialist_duplicate_equipment_and_pre_motion_emp_boundaries() {
    let mut mb = TestMovementBuilder::timed(2.0, 2.0);
    mb.scale_enter_action = Some("scale_e");
    mb.scale_exit_action = Some("scale_x");

    let scale_x_eff = r#"{"effects":[{"type":"behavior","initial":"r","states":{"r":{}},"transitions":[{"from":"r","on":{"machine":"movement","event":"exit_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_x","params":{"rate":-0.5}}],"to":"r"}]}]}"#;
    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json("tech_scale", &scale_tech("exit_start", "scale_x", -0.5))
                .build(),
        )
        .with_equipment_json("boots", scale_x_eff)
        .with_specialist_json("swift_spec", scale_x_eff)
        .with_unit_mut("ranged", |u| {
            u.technologies.insert(
                "emp_ammo".to_owned(),
                serde_json::from_str(
                    r#"{"supply":100,"effects":[{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"test_emp","duration":5,"debuff":true,"disable_technology":true}}]}"#,
                )
                .unwrap(),
            );
        })
        .build();
    let catalog = catalog_from(pack);
    let boots_id = *catalog.ids.equipments.get("boots").unwrap();
    let spec_id = *catalog.ids.specialists.get("swift_spec").unwrap();
    let emp_buff = catalog.ids.buff_id("test_emp").unwrap();

    // 1. Specialist scaling (EMP-immune): 40 * 0.5 = 20 ticks even under EMP.
    let mut layout = duel_layout(&catalog, "melee", &[]);
    layout.blue.officers = vec![spec_id];
    assert_eq!(
        project_durations(
            &catalog,
            &[1, 4, 4, 4, 4],
            0,
            &[TickSpan { from: 0, to: 10 }],
            &[],
            &layout
        ),
        vec![20]
    );

    // 2. Duplicate worn equipment stacks multiplicatively: 40 * 0.5 * 0.5 = 10 ticks.
    layout.blue.officers.clear();
    assert_eq!(
        project_durations(
            &catalog,
            &[1, 4, 4, 4, 4],
            0,
            &[],
            &[boots_id, boots_id],
            &layout
        ),
        vec![10]
    );

    // 3. Pre-motion EMP reconciliation on tick 5:
    //    Projectile EMP arrives AFTER Stage-4 motion -> tech still active at tick 5 (40 ticks);
    //    Terrain EMP runs BEFORE Stage-4 motion -> tech disabled at tick 5 (80 ticks).
    let layout_tech = duel_layout(&catalog, "melee", &["tech_scale"]);
    let emp_span = [TickSpan { from: 5, to: 9 }];
    let run_with_events = |events: &[TimelineEvent]| {
        locomotion_for_unit_with_events(
            &catalog,
            1,
            "melee",
            0,
            &[make_span(0, &[1, 1, 1, 1, 1, 4, 4, 4], None)],
            &emp_span,
            &[],
            &[],
            events,
            Some(&layout_tech),
        )
        .0
        .unwrap()
        .transitions[0]
            .duration
    };
    let proj_ev = [
        TimelineEvent {
            tick: 5,
            ordinal: 0,
            subject: Some(ObjectRef::new(ObjectKind::Projectile, 10)),
            source: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            source_team: Some(1),
            target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
            payload: TimelineEventPayload::Damage {
                amount: 10,
                skill_slot: Some(0),
                splash: None,
            },
        },
        emp_buff_applied(5, 1, 1, Some(ObjectRef::new(ObjectKind::Unit, 2)), emp_buff),
    ];
    let terr_ev = [emp_buff_applied(
        5,
        0,
        1,
        Some(ObjectRef::new(ObjectKind::Terrain, 20)),
        emp_buff,
    )];
    assert_eq!(run_with_events(&proj_ev), 20);
    assert_eq!(run_with_events(&terr_ev), 40);
}

#[test]
fn one_tick_passthrough_and_counter_linear_reset_policy_tracking() {
    let mut mb = TestMovementBuilder::timed(1.0, 1.0);
    mb.idle_to_attack_passthrough = true;
    mb.enter_start = Some("dash_start");
    mb.enter_finish = Some("dash_finish");
    mb.scale_enter_action = Some("scale_dash");

    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json("instant_dash", &scale_tech("dash_start", "scale_dash", -0.95))
                .with_tech_json(
                    "pin_on_finish",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}, "pinned": {"overlays": [{"type": "motion_stop"}]}},
                            "transitions": [{"from": "ready", "on": {"machine": "movement", "event": "dash_finish"}, "to": "pinned"}]
                        }]
                    }"#,
                )
                .with_tech_json(
                    "reset_cycles",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "ready",
                            "emp_policy": "reset",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "guard": {"kind": "counter", "op": "lt", "value": 1},
                                "actions": [
                                    {"kind": "machine_action", "machine": "movement", "action": "scale_dash", "params": {"rate": -0.5}},
                                    {"kind": "add_cycles", "by": 1},
                                    {"kind": "set_counter_linear", "base": 0, "step": 1}
                                ],
                                "to": "ready"
                            }]
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let catalog = catalog_from(pack);

    // 1. Genuine Idle->Attacking pass-through `[0, 4, 2, 2]` is ignored, while 1-tick Enter
    //    ending in Stopped `[0, 4, 3, 3]` (via `pin_on_finish`) is preserved when NOT EMP'd.
    let layout_pt = duel_layout(&catalog, "melee", &["instant_dash", "pin_on_finish"]);
    let (r_pt, _) = locomotion_for_unit(
        &catalog,
        "melee",
        0,
        &[make_span(0, &[0, 4, 2, 2, 0, 4, 3, 3], None)],
        &[],
        &[],
        &[],
        Some(&layout_pt),
    );
    let pt_trs = r_pt.unwrap().transitions;
    assert_eq!(pt_trs.len(), 1);
    assert_eq!((pt_trs[0].from, pt_trs[0].duration), (5, 1));

    // 2. Under EMP at `tr_to = 2`, EMP-sensitive `pin_on_finish` cannot fire -> filtered out.
    let (r_emp, _) = locomotion_for_unit(
        &catalog,
        "melee",
        0,
        &[make_span(0, &[0, 4, 3, 3], None)],
        &[TickSpan { from: 0, to: 4 }],
        &[],
        &[],
        Some(&layout_pt),
    );
    assert_eq!(r_emp.unwrap().transitions, []);

    // 3. `SetCounterLinear` + `AddCycles` + `emp_policy: "reset"`:
    //    1st Enter scales (10) -> counter becomes 1; EMP resets counter/cycles to 0 -> 2nd Enter scales (10) again!
    let layout_rst = duel_layout(&catalog, "melee", &["reset_cycles"]);
    let (r_rst, _) = locomotion_for_unit(
        &catalog,
        "melee",
        0,
        &[make_span(0, &[0, 4, 4, 4, 3, 0, 0, 0, 4, 4, 4], None)],
        &[TickSpan { from: 5, to: 6 }],
        &[],
        &[],
        Some(&layout_rst),
    );
    let rst_trs = r_rst.unwrap().transitions;
    assert_eq!((rst_trs[0].duration, rst_trs[1].duration), (10, 10));
}

#[test]
fn activation_hooks_and_odd_tick_scaling() {
    let mut mb = TestMovementBuilder::timed(1.0, 1.0);
    mb.enter_start = Some("dash_start");
    mb.scale_enter_action = Some("scale_dash");

    let pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(mb.build())
                .with_tech_json(
                    "fight_start_scale",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "init",
                            "states": {"init": {}, "armed": {}},
                            "transitions": [
                                {"from": "init", "on": "on_fight_start", "to": "armed"},
                                {"from": "armed", "on": {"machine": "movement", "event": "dash_start"}, "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_dash", "params": {"rate": -0.5}}], "to": "armed"}
                            ]
                        }]
                    }"#,
                )
                .with_tech_json(
                    "odd_tick_scale",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "r",
                            "states": {"r": {}},
                            "transitions": [{
                                "from": "r",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "guard": {"kind": "odd_tick"},
                                "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_dash", "params": {"rate": -0.5}}],
                                "to": "r"
                            }]
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let catalog = catalog_from(pack);

    // 1. `on_fight_start` fires for deployed unit (`from == 0`, 10 ticks) but NOT mid-battle spawn (`from == 10`, 20 ticks).
    let layout_fs = duel_layout(&catalog, "melee", &["fight_start_scale"]);
    assert_eq!(
        project_durations(&catalog, &[0, 4, 4, 4], 0, &[], &[], &layout_fs),
        vec![10]
    );
    assert_eq!(
        project_durations(&catalog, &[0, 4, 4, 4], 10, &[], &[], &layout_fs),
        vec![20]
    );

    // 2. `odd_tick` scales odd start tick 1 (10) and leaves even start tick 2 unscaled (20).
    let layout_odd = duel_layout(&catalog, "melee", &["odd_tick_scale"]);
    assert_eq!(
        project_durations(&catalog, &[0, 4, 4, 4], 0, &[], &[], &layout_odd),
        vec![10]
    );
    assert_eq!(
        project_durations(&catalog, &[0, 0, 4, 4, 4], 0, &[], &[], &layout_odd),
        vec![20]
    );
}

#[test]
fn asymmetric_immediate_exit_falls_back_to_static() {
    let mut asym = TestMovementBuilder::enter_only(1.0);
    asym.enter_start = Some("charge_start");
    asym.exit_finish = Some("dash_end");
    asym.scale_enter_action = Some("scale_charge");
    let asym_pack = TestPackBuilder::minimal()
        .with_unit(
            "melee",
            TestUnitBuilder::melee()
                .locomotion(asym.build())
                .with_tech_json(
                    "after_dash_unboost",
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "behavior",
                            "initial": "armed",
                            "states": {"armed": {}, "idle": {}},
                            "transitions": [
                                {"from": "armed", "on": {"machine": "movement", "event": "charge_start"}, "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_charge", "params": {"rate": -0.5}}], "to": "armed"},
                                {"from": "armed", "on": {"machine": "movement", "event": "dash_end"}, "to": "idle"}
                            ]
                        }]
                    }"#,
                )
                .build(),
        )
        .build();
    let asym_cat = catalog_from(asym_pack);
    let asym_layout = duel_layout(&asym_cat, "melee", &["after_dash_unboost"]);
    let mut m = vec![0_i64];
    m.extend(std::iter::repeat_n(4, 10));
    m.extend([1, 1, 2, 0]);
    m.extend(std::iter::repeat_n(4, 12));
    assert_eq!(
        project_durations(&asym_cat, &m, 0, &[], &[], &asym_layout),
        vec![10, 20]
    );
}
