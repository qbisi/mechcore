use std::{
    ops::ControlFlow,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use mechcore_document::Layout;
use mechcore_frame::{
    AbortReason, AnnotatedFrameSink, AnnotatedTeeSink, AnnotatedTick, FrameHeader, FrameSink,
    Identities, IgnoreAnnotations, Settlement, TeeSink, TickAnnotations, TickFrame,
    annotations::{LocomotionAnnotation, LocomotionEndReason, LocomotionKind},
    validate_settlement_formations, validate_tick_frame,
};
use mechcore_modpack::{
    pack_rules::SweepHitCap,
    skills::SkillDelivery,
    testing::{TestMovementBuilder, TestPackBuilder, TestUnitBuilder},
};
use mechcore_simulation::{
    SimulationCatalog, SimulationOptions, simulate_annotated_into,
    simulate_annotated_into_pipelined, simulate_into, simulate_into_pipelined,
};

fn ref_catalog() -> &'static Arc<SimulationCatalog> {
    static CATALOG: OnceLock<Arc<SimulationCatalog>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        Arc::new(
            SimulationCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
                .expect("sandbox simulation catalog builds"),
        )
    })
}

fn ref_layout() -> Layout {
    mechcore_document::parse_layout_yaml_with(
        &ref_catalog().rules,
        br"kind: layout
seed: 101
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -120}}
",
    )
    .unwrap()
}

struct DigestSink {
    expected: u32,
    last_formations: Vec<mechcore_frame::FormationState>,
    hasher: blake3::Hasher,
}

impl DigestSink {
    fn new() -> Self {
        Self {
            expected: 0,
            last_formations: Vec::new(),
            hasher: blake3::Hasher::new(),
        }
    }
}

impl FrameSink for DigestSink {
    type Output = [u8; 32];

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        header.validate()
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        validate_tick_frame(frame, self.expected)?;
        self.expected = self.expected.saturating_add(1);
        self.last_formations.clone_from(&frame.state.formations);
        self.hasher.update(&frame.tick.to_le_bytes());
        self.hasher
            .update(&serde_json::to_vec(&frame.state).unwrap());
        self.hasher
            .update(&serde_json::to_vec(&frame.events).unwrap());
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        mut self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<[u8; 32]> {
        validate_settlement_formations(&self.last_formations, settlement)?;
        self.hasher.update(&serde_json::to_vec(identities).unwrap());
        self.hasher.update(&serde_json::to_vec(settlement).unwrap());
        Ok(*self.hasher.finalize().as_bytes())
    }
}

struct EarlyStopSink {
    stop_at: u32,
    seen_ticks: Arc<Mutex<Vec<u32>>>,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

impl FrameSink for EarlyStopSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        self.seen_ticks.lock().unwrap().push(frame.tick);
        if frame.tick >= self.stop_at {
            Ok(ControlFlow::Break(()))
        } else {
            Ok(ControlFlow::Continue(()))
        }
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_frame::Result<()> {
        panic!("early-stopping sink must not be finished");
    }

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[test]
fn simulate_into_inline_and_pipelined_match_frame_digests() {
    let catalog = ref_catalog();
    let layout = ref_layout();
    let options = SimulationOptions::default();

    let inline = simulate_into(catalog, &layout, &options, DigestSink::new()).unwrap();
    let pipelined = simulate_into_pipelined(catalog, &layout, &options, DigestSink::new()).unwrap();
    let tee = simulate_into_pipelined(
        catalog,
        &layout,
        &options,
        TeeSink::new(DigestSink::new(), DigestSink::new()),
    )
    .unwrap();

    assert_eq!(inline.steps, pipelined.steps);
    let inline_digest = inline.output.unwrap();
    assert_eq!(pipelined.output.unwrap(), inline_digest);
    assert_eq!(tee.output.unwrap(), (inline_digest, inline_digest));
}

#[test]
fn simulate_into_honors_early_stop_and_cancellation() {
    let catalog = ref_catalog();
    let layout = ref_layout();

    let seen_ticks = Arc::new(Mutex::new(Vec::new()));
    let aborted = Arc::new(Mutex::new(None));
    let sink = EarlyStopSink {
        stop_at: 3,
        seen_ticks: Arc::clone(&seen_ticks),
        aborted: Arc::clone(&aborted),
    };
    let result =
        simulate_into_pipelined(catalog, &layout, &SimulationOptions::default(), sink).unwrap();
    assert!(result.output.is_none());
    assert_eq!(result.steps, 3);
    assert_eq!(*seen_ticks.lock().unwrap(), vec![0, 1, 2, 3]);
    assert_eq!(*aborted.lock().unwrap(), Some(AbortReason::EarlyStop));

    // Pre-cancelled simulation aborts the sink with AbortReason::Cancelled.
    let cancel = AtomicBool::new(true);
    let cancel_aborted = Arc::new(Mutex::new(None));
    let sink = EarlyStopSink {
        stop_at: 100,
        seen_ticks: Arc::new(Mutex::new(Vec::new())),
        aborted: Arc::clone(&cancel_aborted),
    };
    let err = simulate_into(
        catalog,
        &layout,
        &SimulationOptions::default().with_cancel(&cancel),
        sink,
    )
    .unwrap_err();
    assert!(err.is_cancelled());
    assert!(cancel.load(Ordering::Relaxed));
    assert_eq!(
        *cancel_aborted.lock().unwrap(),
        Some(AbortReason::Cancelled)
    );
}

#[test]
fn pipelined_early_stop_matches_inline_summary_and_costs() {
    struct SlowEarlyStop {
        stop_at: u32,
        delay: std::time::Duration,
    }
    impl FrameSink for SlowEarlyStop {
        type Output = ();
        fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
            Ok(())
        }
        fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            if frame.tick >= self.stop_at {
                Ok(ControlFlow::Break(()))
            } else {
                Ok(ControlFlow::Continue(()))
            }
        }
        fn on_finish(
            self,
            _identities: &Identities,
            _settlement: &Settlement,
        ) -> mechcore_frame::Result<()> {
            panic!("early-stopping sink must not finish");
        }
    }

    let catalog = ref_catalog();
    let layout = ref_layout();
    let opts = SimulationOptions::default();
    let inline = simulate_into(
        catalog,
        &layout,
        &opts,
        SlowEarlyStop {
            stop_at: 3,
            delay: std::time::Duration::ZERO,
        },
    )
    .unwrap();
    let pipelined = simulate_into_pipelined(
        catalog,
        &layout,
        &opts,
        SlowEarlyStop {
            stop_at: 3,
            delay: std::time::Duration::from_millis(2),
        },
    )
    .unwrap();

    assert_eq!(inline.end_reason, "early_stop");
    assert_eq!(pipelined.end_reason, "early_stop");
    assert_eq!(inline.steps, 3);
    assert_eq!(pipelined.steps, 3);
    assert_eq!(inline.winner, None);
    assert_eq!(pipelined.winner, None);
    assert!(!inline.draw);
    assert!(!pipelined.draw);
    assert!(inline.teams.is_empty());
    assert!(pipelined.teams.is_empty());
    assert_eq!(inline.profiling.unit_ticks, pipelined.profiling.unit_ticks);
    assert_eq!(
        inline.profiling.peak_live_units,
        pipelined.profiling.peak_live_units
    );
}

struct CancelOnTickSink {
    cancel_at: u32,
    cancel: Arc<AtomicBool>,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

impl FrameSink for CancelOnTickSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        if frame.tick == self.cancel_at {
            self.cancel.store(true, Ordering::Relaxed);
        }
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_frame::Result<()> {
        panic!("cancelled simulation must not invoke on_finish");
    }

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[test]
fn simulate_into_aborts_before_on_finish_when_cancelled_on_terminal_tick() {
    let catalog = ref_catalog();
    let layout = ref_layout();
    let baseline = simulate_into(
        catalog,
        &layout,
        &SimulationOptions::default(),
        DigestSink::new(),
    )
    .unwrap();
    let terminal_tick = u32::try_from(baseline.steps).unwrap();

    // Inline path: cancel flipped on the final tick prevents on_finish.
    let cancel_inline = Arc::new(AtomicBool::new(false));
    let aborted_inline = Arc::new(Mutex::new(None));
    let err = simulate_into(
        catalog,
        &layout,
        &SimulationOptions::default().with_cancel(&cancel_inline),
        CancelOnTickSink {
            cancel_at: terminal_tick,
            cancel: Arc::clone(&cancel_inline),
            aborted: Arc::clone(&aborted_inline),
        },
    )
    .unwrap_err();
    assert!(err.is_cancelled());
    assert_eq!(
        *aborted_inline.lock().unwrap(),
        Some(AbortReason::Cancelled)
    );

    // Pipelined path: cancel flipped on the final tick aborts cleanly with Cancelled.
    let cancel_pipe = Arc::new(AtomicBool::new(false));
    let aborted_pipe = Arc::new(Mutex::new(None));
    let err = simulate_into_pipelined(
        catalog,
        &layout,
        &SimulationOptions::default().with_cancel(&cancel_pipe),
        CancelOnTickSink {
            cancel_at: terminal_tick,
            cancel: Arc::clone(&cancel_pipe),
            aborted: Arc::clone(&aborted_pipe),
        },
    )
    .unwrap_err();
    assert!(err.is_cancelled());
    assert_eq!(*aborted_pipe.lock().unwrap(), Some(AbortReason::Cancelled));
}

struct CollectAnnotationsSink {
    collected: Vec<(u32, TickAnnotations)>,
}

impl CollectAnnotationsSink {
    fn new() -> Self {
        Self {
            collected: Vec::new(),
        }
    }
}

impl AnnotatedFrameSink for CollectAnnotationsSink {
    type Output = Vec<(u32, TickAnnotations)>;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        header.validate()
    }

    fn on_tick(&mut self, tick: AnnotatedTick<'_>) -> mechcore_frame::Result<ControlFlow<()>> {
        if !tick.annotations.is_empty() {
            self.collected
                .push((tick.frame.tick, tick.annotations.clone()));
        }
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_frame::Result<Self::Output> {
        Ok(self.collected)
    }
}

fn build_sweeper_spec() -> mechcore_modpack::pack_rules::UnitSpec {
    let mut sweeper_spec = TestUnitBuilder::ranged()
        .life(8_000)
        .range(120.0)
        .damage(350)
        .timing(1.5, 0.0, 0.2, 0.1, 0.1)
        .with_slot_json(
            "overdrive",
            r#"{
                "order": 1,
                "scheduling": "fsm_controlled",
                "initially_locked": true,
                "unlock": { "tech": "overdrive_tech" },
                "mounts": [1],
                "targets": "ground",
                "range": 120,
                "attack_half_angle": 45,
                "timing": { "interval": 1.0, "prepare": 0.1, "attack_point": 0.1, "cooling": 0.1 },
                "delivery": "instant",
                "damage": 900
            }"#,
        )
        .with_tech_json(
            "overdrive_tech",
            r#"{
                "supply": 100,
                "effects": [
                    {
                        "type": "behavior",
                        "initial": "dormant",
                        "states": {
                            "dormant": {},
                            "transitioning": {
                                "on_enter": [{ "kind": "schedule_timer", "delay": 0.5 }]
                            },
                            "active": {}
                        },
                        "transitions": [
                            {
                                "from": "dormant",
                                "on": "on_preemptive_check",
                                "guard": {
                                    "kind": "all",
                                    "guards": [
                                        { "kind": "alive" },
                                        { "kind": "not", "guard": { "kind": "has_permanent_preemption" } },
                                        { "kind": "life_ratio", "op": "le", "value": 0.99 }
                                    ]
                                },
                                "actions": [
                                    { "kind": "try_preempt", "slot": "overdrive", "mode": "permanent" },
                                    { "kind": "set_motion_driver", "slot": "overdrive" },
                                    { "kind": "lock_slot", "slot": "overdrive" }
                                ],
                                "to": "transitioning"
                            },
                            {
                                "from": "transitioning",
                                "on": "on_timer_fired",
                                "actions": [
                                    { "kind": "unlock_slot", "slot": "overdrive" }
                                ],
                                "to": "active"
                            }
                        ]
                    },
                    {
                        "type": "behavior",
                        "initial": "idle",
                        "states": { "idle": {}, "seen": {} },
                        "transitions": []
                    }
                ]
            }"#,
        )
        .build();
    sweeper_spec
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap()
        .delivery = SkillDelivery::Sweep {
        sweeps: 1,
        perpendicular: false,
        length: 20,
        width: 10,
        damage_times: 4,
        damage_interval: 0.025,
        damage_delay: 0.0,
        hit_caps: vec![SweepHitCap {
            radius: 20.0,
            hits: 2,
        }],
    };
    sweeper_spec
}

fn build_worm_spec() -> mechcore_modpack::pack_rules::UnitSpec {
    TestUnitBuilder::melee()
        .life(3_000)
        .speed(18.0)
        .range(15.0)
        .damage(900)
        .quick_switch_target(true)
        .timing(1.2, 0.0, 0.2, 0.1, 0.1)
        .locomotion(TestMovementBuilder::burrow_call(0.6, 1.0, 0.4, 25.0))
        .with_tech_json(
            "fast_emerge",
            r#"{
                "supply": 100,
                "effects": [{
                    "type": "behavior",
                    "initial": "ready",
                    "states": { "ready": {} },
                    "transitions": [{
                        "from": "ready",
                        "on": { "machine": "movement", "event": "emerge_start" },
                        "actions": [{
                            "kind": "machine_action",
                            "machine": "movement",
                            "action": "scale_transition_time",
                            "params": { "rate": -0.5 }
                        }],
                        "to": "ready"
                    }]
                }]
            }"#,
        )
        .with_tech_json(
            "volatile_death",
            r#"{
                "supply": 100,
                "effects": [{
                    "type": "behavior",
                    "initial": "armed",
                    "states": { "armed": {} },
                    "transitions": [{
                        "from": "armed",
                        "on": "on_deferred_death",
                        "actions": [{
                            "kind": "detonate_self",
                            "damage_basis": "max_life",
                            "multiplier": 0.5,
                            "radius": 20,
                            "include_allies": false
                        }],
                        "to": "armed"
                    }]
                }]
            }"#,
        )
        .build()
}

fn build_annotated_test_catalog() -> SimulationCatalog {
    let pack = TestPackBuilder::minimal()
        .with_burrow_template()
        .with_unit("worm", build_worm_spec())
        .with_unit("sweeper", build_sweeper_spec())
        .build();
    SimulationCatalog::from_pack(&pack).expect("pack compiles")
}

#[test]
fn annotated_stream_is_transparent_and_emits_all_authoritative_annotations() {
    let catalog = build_annotated_test_catalog();
    let layout = mechcore_document::parse_layout_yaml_with(
        &catalog.rules,
        br"kind: layout
seed: 77
round: 1
sides:
  south:
    team: blue
    techs: {worm: [fast_emerge, volatile_death]}
    units:
    - {name: worm, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
    techs: {sweeper: [overdrive_tech]}
    units:
    - {name: sweeper, index: 0, position: {x: 0, y: -120}}
",
    )
    .unwrap();

    let options = SimulationOptions::default();
    let plain_inline = simulate_into(&catalog, &layout, &options, DigestSink::new()).unwrap();
    let plain_pipe =
        simulate_into_pipelined(&catalog, &layout, &options, DigestSink::new()).unwrap();
    let ann_inline = simulate_annotated_into(
        &catalog,
        &layout,
        &options,
        AnnotatedTeeSink::new(
            IgnoreAnnotations(DigestSink::new()),
            CollectAnnotationsSink::new(),
        ),
    )
    .unwrap();
    let ann_pipe = simulate_annotated_into_pipelined(
        &catalog,
        &layout,
        &options,
        AnnotatedTeeSink::new(
            IgnoreAnnotations(DigestSink::new()),
            CollectAnnotationsSink::new(),
        ),
    )
    .unwrap();

    // Transparency invariant: enabling TickAnnotations has zero effect on
    // canonical TickFrame stream, Identities, Settlement, or step count.
    let expected_digest = plain_inline.output.unwrap();
    assert_eq!(plain_pipe.output.unwrap(), expected_digest);
    let (inline_digest, inline_annotations) = ann_inline.output.unwrap();
    assert_eq!(inline_digest, expected_digest);
    let (ann_pipe_digest, annotations) = ann_pipe.output.unwrap();
    assert_eq!(ann_pipe_digest, expected_digest);
    assert_eq!(plain_inline.steps, ann_pipe.steps);

    assert_eq!(inline_annotations, annotations);
    let terminal_ticks: Vec<_> = annotations
        .iter()
        .filter(|(_, ann)| ann.terminal)
        .map(|(tick, _)| u64::from(*tick))
        .collect();
    assert_eq!(terminal_ticks, [ann_pipe.steps]);
    assert_all_annotations_present(&annotations);
}

fn assert_all_annotations_present(annotations: &[(u32, TickAnnotations)]) {
    // 1. S(0) unit skill bindings cover both deployed units (including extra overdrive slot).
    let s0 = &annotations
        .iter()
        .find(|(tick, _)| *tick == 0)
        .expect("S(0) annotations emitted")
        .1;
    assert_eq!(s0.unit_skills.len(), 2);
    assert!(
        s0.unit_skills
            .iter()
            .any(|b| b.slots.iter().any(|s| s.slot_id == "overdrive"))
    );

    // 2. Locomotion emits Started (Enter & Exit), DurationUpdated (from scale_exit), and Ended.
    let loco: Vec<_> = annotations
        .iter()
        .flat_map(|(_, ann)| ann.locomotion.iter().copied())
        .collect();
    assert!(loco.iter().any(|e| matches!(
        e,
        LocomotionAnnotation::Started {
            kind: LocomotionKind::Enter,
            ..
        }
    )));
    assert!(loco.iter().any(|e| matches!(
        e,
        LocomotionAnnotation::Started {
            kind: LocomotionKind::Exit,
            ..
        }
    )));
    assert!(loco.iter().any(|e| matches!(
        e,
        LocomotionAnnotation::DurationUpdated {
            duration_ticks: 10,
            ..
        }
    )));
    assert!(loco.iter().any(|e| matches!(
        e,
        LocomotionAnnotation::Ended {
            reason: LocomotionEndReason::Completed,
            ..
        }
    )));

    // 3. Stateful behavior FSM disambiguates colliding slugs and emits S(0) dormant + transitioning (timer_ticks=10) + active.
    let behs: Vec<_> = annotations
        .iter()
        .flat_map(|(_, ann)| ann.behavior_states.iter())
        .collect();
    assert!(
        behs.iter()
            .any(|b| b.machine == "overdrive_tech#0" && b.state == "dormant")
    );
    assert!(
        behs.iter()
            .any(|b| b.machine == "overdrive_tech#1" && b.state == "idle")
    );
    assert!(behs.iter().any(|b| b.machine == "overdrive_tech#0"
        && b.state == "transitioning"
        && b.timer_ticks == Some(10)));
    assert!(
        behs.iter()
            .any(|b| b.machine == "overdrive_tech#0" && b.state == "active")
    );

    // 4. Sweeps clamp sub-tick cadence to >= 1 before multiplying by segment count (4 segments -> 4 ticks).
    let sweeps: Vec<_> = annotations
        .iter()
        .flat_map(|(_, ann)| ann.sweeps.iter().copied())
        .collect();
    assert_ne!(sweeps.len(), 0);
    assert!(
        sweeps
            .iter()
            .all(|s| s.width == 1_000 && s.duration_ticks == 4 && s.start != s.end)
    );

    // 5. Permanent preemption derives duration_ticks=10 from destination `on_enter` timer.
    let preempts: Vec<_> = annotations
        .iter()
        .flat_map(|(_, ann)| ann.preemptions.iter().copied())
        .collect();
    assert!(
        preempts
            .iter()
            .any(|p| p.slot == 1 && p.duration_ticks == 10)
    );

    // 6. On-death self-detonation emits authoritative splash radius in centimetres.
    let dets: Vec<_> = annotations
        .iter()
        .flat_map(|(_, ann)| ann.death_detonations.iter().copied())
        .collect();
    assert_ne!(dets.len(), 0);
    assert!(dets.iter().all(|d| d.radius_cm > 2_000));
}
