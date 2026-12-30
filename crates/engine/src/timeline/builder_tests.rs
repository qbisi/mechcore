use super::*;
use mechcore_frame::{
    DurableContext, GaugeI32, QPlanar, Rational, SkillState, TeamSettlement, TickFrame,
    UnitDeathReason,
    annotations::{
        BehaviorStateAnnotation, DeathDetonationAnnotation, LocomotionEndReason,
        PreemptionAnnotation, SkillSlotBinding, SkillSlotRoleTag,
    },
};

fn test_catalog() -> std::sync::Arc<CompiledCatalog> {
    std::sync::Arc::new(
        CompiledCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
            .expect("sandbox pack compiles"),
    )
}

fn simple_layout(catalog: &std::sync::Arc<CompiledCatalog>) -> Layout {
    catalog
        .parse_layout_yaml(
            b"kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\n",
        )
        .expect("parse test layout")
}

fn header_for(catalog: &CompiledCatalog) -> FrameHeader {
    FrameHeader {
        producer: Producer::Simulator,
        game_build: catalog.build.clone(),
        pack_fingerprint: Some(catalog.fingerprint.clone()),
        context: DurableContext {
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            time_units_per_second: 2_000,
            combat_round: 1,
            match_seed: 1,
        },
    }
}

fn live_unit(unit_id: u64, unit_type_id: u32, slots: u16) -> LiveUnitState {
    LiveUnitState {
        unit_id,
        unit_type_id,
        team_id: 0,
        original_team_id: 0,
        formation_id: None,
        collision_radius: 5 << 32,
        position: QVec3 { x: 0, y: 0, z: 0 },
        velocity: QPlanar { x: 0, z: 0 },
        body_rotation: 0,
        turret_rotation: None,
        life: GaugeI32 {
            current: 1000,
            maximum: 1000,
        },
        personal_shield: PersonalShieldState {
            energy: GaugeI32 {
                current: 0,
                maximum: 0,
            },
            active: false,
            enabled: false,
        },
        motion_state: MotionState::Idle,
        move_speed: 0,
        domain: Domain::Ground,
        visibility: Visibility::Normal,
        active: true,
        targetable: true,
        rebirth_count: 0,
        mech_lock_target: None,
        skills: (0..slots)
            .map(|skill_slot| SkillState {
                skill_slot,
                enabled: None,
            })
            .collect(),
        buffs: Vec::new(),
        production_lines: Vec::new(),
        siege_elapsed: None,
        control: None,
    }
}

fn slot_binding(slot: u16, id: &str) -> SkillSlotBinding {
    SkillSlotBinding {
        slot,
        slot_id: id.to_owned(),
        subslot_index: 0,
        role: if slot == 0 {
            SkillSlotRoleTag::Main
        } else {
            SkillSlotRoleTag::Extra
        },
        emp_immune: false,
        weapon_indices: vec![i32::from(slot)],
    }
}

fn settlement_with_scores(blue_score: i32, red_score: i32) -> Settlement {
    Settlement {
        teams: vec![
            TeamSettlement {
                team_id: 0,
                score: blue_score,
                retained_contraptions: Vec::new(),
            },
            TeamSettlement {
                team_id: 1,
                score: red_score,
                retained_contraptions: Vec::new(),
            },
        ],
        formations: Vec::new(),
    }
}

fn unit_identities(unit_id: u64, unit_type_id: u32) -> Identities {
    Identities {
        units: vec![UnitIdentity {
            unit_id,
            unit_type_id,
            original_team_id: 0,
            level: 1,
            origin: UnitOrigin::Deployed { formation_id: 0 },
            initial_max_life: Some(1000),
        }],
        ..Identities::default()
    }
}

fn sample_annotated_ticks(sniper_id: u32) -> Vec<(TickFrame, TickAnnotations)> {
    let mut s0 = WorldSnapshot::default();
    s0.live_units.push(live_unit(1, sniper_id, 0));
    let f0 = TickFrame {
        tick: 0,
        state: s0,
        events: TransitionEvents { events: Vec::new() },
    };
    let a0 = TickAnnotations {
        unit_skills: vec![UnitSkillBinding {
            unit_id: 1,
            slots: vec![slot_binding(0, "main")],
        }],
        behavior_states: vec![BehaviorStateAnnotation {
            unit_id: 1,
            machine: "siege_mode".to_owned(),
            state: "entrenched".to_owned(),
            timer_ticks: None,
        }],
        ..TickAnnotations::default()
    };

    let mut s1 = WorldSnapshot::default();
    s1.live_units.push(live_unit(1, sniper_id, 0));
    let f1 = TickFrame {
        tick: 1,
        state: s1,
        events: TransitionEvents { events: Vec::new() },
    };
    let a1 = TickAnnotations {
        locomotion: vec![
            LocomotionAnnotation::Started {
                unit_id: 1,
                kind: LocomotionKind::Enter,
                duration_ticks: 20,
            },
            LocomotionAnnotation::DurationUpdated {
                unit_id: 1,
                duration_ticks: 10,
            },
        ],
        behavior_states: vec![BehaviorStateAnnotation {
            unit_id: 1,
            machine: "siege_mode".to_owned(),
            state: "unpacking".to_owned(),
            timer_ticks: Some(5),
        }],
        ..TickAnnotations::default()
    };

    let f2 = TickFrame {
        tick: 2,
        state: WorldSnapshot::default(),
        events: TransitionEvents {
            events: vec![Event {
                subject: Some(ObjectRef::new(ObjectKind::Unit, 1)),
                source: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                target: None,
                source_team_id: Some(1),
                payload: EventPayload::UnitDied {
                    position: QVec3 { x: 0, y: 0, z: 0 },
                    reason: UnitDeathReason::Combat,
                },
            }],
        },
    };
    let a2 = TickAnnotations {
        locomotion: vec![LocomotionAnnotation::Ended {
            unit_id: 1,
            reason: LocomotionEndReason::Completed,
        }],
        death_detonations: vec![DeathDetonationAnnotation {
            unit_id: 1,
            radius_cm: 2_500,
        }],
        ..TickAnnotations::default()
    };
    vec![(f0, a0), (f1, a1), (f2, a2)]
}

#[test]
fn builder_projects_locomotion_behavior_states_and_death_detonation_annotations() {
    let catalog = test_catalog();
    let sniper_id = catalog.ids.unit_id("sniper").unwrap();

    let mut builder = TimelineBuilder::new(&catalog, simple_layout(&catalog));
    builder.on_start(&header_for(&catalog)).unwrap();
    for (frame, annotations) in sample_annotated_ticks(sniper_id) {
        assert!(
            builder
                .on_tick(AnnotatedTick {
                    frame: &frame,
                    annotations: &annotations,
                })
                .unwrap()
                .is_continue()
        );
    }

    let tl = builder
        .on_finish(
            &unit_identities(1, sniper_id),
            &settlement_with_scores(0, 200),
        )
        .unwrap();
    assert_eq!(tl.schema_version, SCHEMA_VERSION);
    assert_eq!(tl.cores[0].damage, 200);
    assert_eq!(tl.cores[1].damage, 0);

    let u = &tl.units[0];
    assert_eq!(
        u.locomotion.as_ref().unwrap().transitions,
        vec![LocomotionTransition {
            kind: LocomotionTransitionKind::Enter,
            from: 1,
            to: 2,
            duration: 10,
        }]
    );
    assert_eq!(
        u.custom_states,
        vec![
            CustomStateSpan {
                machine: "siege_mode".to_owned(),
                state: "entrenched".to_owned(),
                from: 0,
                to: 0,
                duration: None,
            },
            CustomStateSpan {
                machine: "siege_mode".to_owned(),
                state: "unpacking".to_owned(),
                from: 1,
                to: 1,
                duration: Some(5),
            },
        ]
    );
    assert!(matches!(
        tl.events[0].payload,
        TimelineEventPayload::UnitDied {
            explosion_radius: Some(2_500),
            ..
        }
    ));
}

#[test]
fn builder_rejects_mismatched_header_and_out_of_range_slot() {
    let catalog = test_catalog();
    let sniper_id = catalog.ids.unit_id("sniper").unwrap();

    let mut bad_round = header_for(&catalog);
    bad_round.context.combat_round = 2;
    assert!(
        TimelineBuilder::new(&catalog, simple_layout(&catalog))
            .on_start(&bad_round)
            .is_err()
    );

    let mut bad_fp = header_for(&catalog);
    bad_fp.pack_fingerprint = Some("blake3:deadbeef".to_owned());
    assert!(
        TimelineBuilder::new(&catalog, simple_layout(&catalog))
            .on_start(&bad_fp)
            .is_err()
    );

    let mut builder = TimelineBuilder::new(&catalog, simple_layout(&catalog));
    builder.on_start(&header_for(&catalog)).unwrap();
    let mut s0 = WorldSnapshot::default();
    s0.live_units.push(live_unit(1, sniper_id, 2));
    let f0 = TickFrame {
        tick: 0,
        state: s0,
        events: TransitionEvents { events: Vec::new() },
    };
    let a0 = TickAnnotations {
        unit_skills: vec![UnitSkillBinding {
            unit_id: 1,
            slots: vec![slot_binding(0, "main")],
        }],
        ..TickAnnotations::default()
    };
    assert!(
        builder
            .on_tick(AnnotatedTick {
                frame: &f0,
                annotations: &a0,
            })
            .is_err()
    );
}

#[test]
fn builder_requires_terminal_identity_for_pending_skill_binding() {
    let catalog = test_catalog();
    let mut builder = TimelineBuilder::new(&catalog, simple_layout(&catalog));
    builder.on_start(&header_for(&catalog)).unwrap();

    let empty = TickFrame {
        tick: 0,
        state: WorldSnapshot::default(),
        events: TransitionEvents { events: Vec::new() },
    };
    assert!(
        builder
            .on_tick(AnnotatedTick {
                frame: &empty,
                annotations: &TickAnnotations::default(),
            })
            .unwrap()
            .is_continue()
    );

    let t1 = TickFrame {
        tick: 1,
        state: WorldSnapshot::default(),
        events: TransitionEvents { events: Vec::new() },
    };
    let a1 = TickAnnotations {
        unit_skills: vec![UnitSkillBinding {
            unit_id: 99,
            slots: vec![slot_binding(0, "main")],
        }],
        ..TickAnnotations::default()
    };
    assert!(
        builder
            .on_tick(AnnotatedTick {
                frame: &t1,
                annotations: &a1,
            })
            .unwrap()
            .is_continue()
    );

    assert!(
        builder
            .on_finish(&Identities::default(), &settlement_with_scores(0, 0))
            .is_err()
    );
}

#[test]
fn builder_remaps_deferred_slots_and_ignores_same_tick_dead_preemption() {
    let catalog = test_catalog();
    let sniper_id = catalog.ids.unit_id("sniper").unwrap();

    let mut builder = TimelineBuilder::new(&catalog, simple_layout(&catalog));
    builder.on_start(&header_for(&catalog)).unwrap();

    let mut s0 = WorldSnapshot::default();
    s0.live_units.push(live_unit(1, sniper_id, 2));
    assert!(
        builder
            .on_tick(AnnotatedTick {
                frame: &TickFrame {
                    tick: 0,
                    state: s0,
                    events: TransitionEvents { events: Vec::new() },
                },
                annotations: &TickAnnotations {
                    unit_skills: vec![UnitSkillBinding {
                        unit_id: 1,
                        slots: vec![slot_binding(0, "main"), slot_binding(1, "dual")],
                    }],
                    ..TickAnnotations::default()
                },
            })
            .unwrap()
            .is_continue()
    );

    // Deferred slot `melee` inserts at slot 1, shifting `dual` from slot 1 to slot 2.
    let mut s1 = WorldSnapshot::default();
    s1.live_units.push(live_unit(1, sniper_id, 3));
    assert!(
        builder
            .on_tick(AnnotatedTick {
                frame: &TickFrame {
                    tick: 1,
                    state: s1,
                    events: TransitionEvents { events: Vec::new() },
                },
                annotations: &TickAnnotations {
                    unit_skills: vec![UnitSkillBinding {
                        unit_id: 1,
                        slots: vec![
                            slot_binding(0, "main"),
                            slot_binding(1, "melee"),
                            slot_binding(2, "dual"),
                        ],
                    }],
                    ..TickAnnotations::default()
                },
            })
            .unwrap()
            .is_continue()
    );

    // Unit 1 is absent from tick 2's live snapshot; same-tick preemption must not emit a span.
    assert!(
        builder
            .on_tick(AnnotatedTick {
                frame: &TickFrame {
                    tick: 2,
                    state: WorldSnapshot::default(),
                    events: TransitionEvents { events: Vec::new() },
                },
                annotations: &TickAnnotations {
                    preemptions: vec![PreemptionAnnotation {
                        unit_id: 1,
                        slot: 1,
                        duration_ticks: 5,
                    }],
                    ..TickAnnotations::default()
                },
            })
            .unwrap()
            .is_continue()
    );

    let tl = builder
        .on_finish(
            &unit_identities(1, sniper_id),
            &settlement_with_scores(0, 0),
        )
        .unwrap();
    let u = &tl.units[0];
    assert_eq!(u.skills[1].slot_id, "melee");
    assert_eq!(u.skills[2].slot_id, "dual");
    assert!(
        u.skill_states
            .iter()
            .any(|s| s.slot == 2 && s.from == 0 && s.to == 1)
    );
    assert!(
        u.skill_states
            .iter()
            .any(|s| s.slot == 1 && s.from == 1 && s.to == 1)
    );
    assert_eq!(u.preemptive, Vec::new());
}

#[test]
fn builder_rejects_omitted_rebinding_slot_and_out_of_range_preemption() {
    let catalog = test_catalog();
    let sniper_id = catalog.ids.unit_id("sniper").unwrap();

    // 1. Rebinding that drops a previously bound slot fails closed.
    let mut b_drop = TimelineBuilder::new(&catalog, simple_layout(&catalog));
    b_drop.on_start(&header_for(&catalog)).unwrap();
    let mut s0 = WorldSnapshot::default();
    s0.live_units.push(live_unit(1, sniper_id, 3));
    assert!(
        b_drop
            .on_tick(AnnotatedTick {
                frame: &TickFrame {
                    tick: 0,
                    state: s0,
                    events: TransitionEvents { events: Vec::new() },
                },
                annotations: &TickAnnotations {
                    unit_skills: vec![UnitSkillBinding {
                        unit_id: 1,
                        slots: vec![
                            slot_binding(0, "main"),
                            slot_binding(1, "extra_a"),
                            slot_binding(2, "extra_b"),
                        ],
                    }],
                    ..TickAnnotations::default()
                },
            })
            .unwrap()
            .is_continue()
    );
    let mut s1 = WorldSnapshot::default();
    s1.live_units.push(live_unit(1, sniper_id, 2));
    assert!(
        b_drop
            .on_tick(AnnotatedTick {
                frame: &TickFrame {
                    tick: 1,
                    state: s1,
                    events: TransitionEvents { events: Vec::new() },
                },
                annotations: &TickAnnotations {
                    unit_skills: vec![UnitSkillBinding {
                        unit_id: 1,
                        slots: vec![slot_binding(0, "main"), slot_binding(1, "extra_b")],
                    }],
                    ..TickAnnotations::default()
                },
            })
            .is_err()
    );

    // 2. Preemption referencing an out-of-range slot on an authoritatively bound unit fails closed.
    let mut b_pre = TimelineBuilder::new(&catalog, simple_layout(&catalog));
    b_pre.on_start(&header_for(&catalog)).unwrap();
    let mut s0 = WorldSnapshot::default();
    s0.live_units.push(live_unit(1, sniper_id, 1));
    assert!(
        b_pre
            .on_tick(AnnotatedTick {
                frame: &TickFrame {
                    tick: 0,
                    state: s0,
                    events: TransitionEvents { events: Vec::new() },
                },
                annotations: &TickAnnotations {
                    unit_skills: vec![UnitSkillBinding {
                        unit_id: 1,
                        slots: vec![slot_binding(0, "main")],
                    }],
                    preemptions: vec![PreemptionAnnotation {
                        unit_id: 1,
                        slot: 1,
                        duration_ticks: 0,
                    }],
                    ..TickAnnotations::default()
                },
            })
            .is_err()
    );
}

#[test]
fn builder_normalizes_layout_so_standing_skills_precede_release_ordinals() {
    use mechcore_document::layout::{BattleSkillEntry, BattleSkillRelease, Position, Standing};

    let catalog = test_catalog();
    let mut layout = simple_layout(&catalog);
    layout.blue_mut().unwrap().tactics = vec![
        BattleSkillEntry::Release(BattleSkillRelease {
            type_name: "orbital_strike".to_owned(),
            positions: vec![Position { x: 0, y: -50 }],
        }),
        BattleSkillEntry::Standing(mechcore_document::StandingBattleSkill {
            type_name: "shield_drop".to_owned(),
            standing: Standing::Shield {
                position: Position { x: 5, y: -50 },
            },
        }),
    ];

    let builder = TimelineBuilder::new(&catalog, layout);
    let stored = builder.layout.as_ref().expect("layout stored");
    let stored_blue = stored.blue().unwrap();
    assert!(matches!(
        stored_blue.tactics[0],
        BattleSkillEntry::Standing(_)
    ));
    assert!(matches!(
        stored_blue.tactics[1],
        BattleSkillEntry::Release(_)
    ));
}
