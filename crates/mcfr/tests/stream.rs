use std::{
    ops::ControlFlow,
    sync::{Arc, OnceLock},
};

use mechcore_document::CompiledCatalog;
#[cfg(feature = "archive")]
use mechcore_document::Layout;
#[cfg(feature = "archive")]
use mechcore_mcfr::{AbortReason, McfrReader, McfrWriter, TeeSink};
use mechcore_mcfr::{
    DamageStatistics, Domain, DurableContext, Event, EventPayload, FormationIdentity,
    FormationState, FrameHeader, FrameSink, GaugeI32, HashSink, Identities, IdentityDelta,
    LiveUnitState, MotionState, ObjectKind, ObjectRef, PersonalShieldState, Producer, QPlanar,
    QVec3, Rational, RecorderKind, Settlement, TeamSettlement, TickFrame, TransitionEvents,
    UnitIdentity, UnitOrigin, Visibility, WorldSnapshot,
};

fn ref_catalog() -> &'static Arc<CompiledCatalog> {
    static CATALOG: OnceLock<Arc<CompiledCatalog>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        Arc::new(
            CompiledCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
                .expect("sandbox pack compiles"),
        )
    })
}

fn context() -> DurableContext {
    DurableContext {
        logic_step: Rational {
            numerator: 1,
            denominator: 20,
        },
        time_units_per_second: 2_000,
        combat_round: 1,
        match_seed: 42,
    }
}

#[cfg(feature = "archive")]
fn sample_layout() -> Layout {
    ref_catalog()
        .parse_layout_yaml(
            br"kind: layout
seed: 42
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
",
        )
        .unwrap()
}

fn header() -> FrameHeader {
    FrameHeader {
        producer: Producer::Simulator,
        game_build: ref_catalog().build.clone(),
        pack_fingerprint: Some(ref_catalog().fingerprint.clone()),
        context: context(),
    }
}

fn unit_type_id(name: &str) -> u32 {
    u32::try_from(ref_catalog().unit_id_from_type(name).unwrap()).unwrap()
}

fn sample_unit(unit_id: u64, team_id: u32, name: &str, x_q32: i64, life: i32) -> LiveUnitState {
    LiveUnitState {
        unit_id,
        team_id,
        original_team_id: team_id,
        formation_id: Some(unit_id),
        unit_type_id: unit_type_id(name),
        domain: Domain::Ground,
        position: QVec3 {
            x: x_q32,
            y: 0,
            z: 0,
        },
        body_rotation: 0,
        turret_rotation: None,
        velocity: QPlanar { x: 0, z: 0 },
        motion_state: MotionState::Idle,
        mech_lock_target: None,
        collision_radius: 1 << 32,
        life: GaugeI32 {
            current: life,
            maximum: 100,
        },
        active: true,
        targetable: true,
        visibility: Visibility::Normal,
        buffs: Vec::new(),
        personal_shield: PersonalShieldState {
            active: false,
            enabled: false,
            energy: GaugeI32 {
                current: 0,
                maximum: 0,
            },
        },
        move_speed: 0,
        skills: Vec::new(),
        control: None,
        rebirth_count: 0,
        siege_elapsed: None,
        production_lines: Vec::new(),
    }
}

fn sample_snapshot(life: i32) -> WorldSnapshot {
    let mut snapshot = WorldSnapshot {
        live_units: vec![
            sample_unit(1, 0, "sniper", 0, life),
            sample_unit(2, 1, "trooper", 10 << 32, 100),
        ],
        rebirths: Vec::new(),
        projectiles: Vec::new(),
        buildings: Vec::new(),
        shields: Vec::new(),
        terrains: Vec::new(),
        statistics: vec![
            DamageStatistics {
                team_id: 0,
                recorder: RecorderKind::Formation,
                recorder_id: 1,
                damage: 0,
                damage_real: 0,
                kills: 0,
                damage_taken: 0,
            },
            DamageStatistics {
                team_id: 1,
                recorder: RecorderKind::Formation,
                recorder_id: 2,
                damage: 0,
                damage_real: 0,
                kills: 0,
                damage_taken: 0,
            },
        ],
        formations: vec![
            FormationState {
                team_id: 0,
                formation_id: 1,
                experience: 0,
                max_experience: 100 << 32,
            },
            FormationState {
                team_id: 1,
                formation_id: 2,
                experience: 0,
                max_experience: 100 << 32,
            },
        ],
    };
    snapshot.canonicalize();
    snapshot
}

fn sample_identities() -> Identities {
    Identities {
        buildings: Vec::new(),
        formations: vec![
            FormationIdentity {
                formation_id: 1,
                level: 1,
                members: vec![1],
                name: "sniper".into(),
                placement_index: 0,
                team_id: 0,
                unit_type_id: unit_type_id("sniper"),
            },
            FormationIdentity {
                formation_id: 2,
                level: 1,
                members: vec![2],
                name: "trooper".into(),
                placement_index: 0,
                team_id: 1,
                unit_type_id: unit_type_id("trooper"),
            },
        ],
        missiles: Vec::new(),
        shields: Vec::new(),
        skills: Vec::new(),
        terrains: Vec::new(),
        units: vec![
            UnitIdentity {
                initial_max_life: None,
                level: 1,
                origin: UnitOrigin::Deployed { formation_id: 1 },
                original_team_id: 0,
                unit_id: 1,
                unit_type_id: unit_type_id("sniper"),
            },
            UnitIdentity {
                initial_max_life: None,
                level: 1,
                origin: UnitOrigin::Deployed { formation_id: 2 },
                original_team_id: 1,
                unit_id: 2,
                unit_type_id: unit_type_id("trooper"),
            },
        ],
    }
}

fn sample_settlement() -> Settlement {
    Settlement {
        formations: vec![
            FormationState {
                team_id: 0,
                formation_id: 1,
                experience: 0,
                max_experience: 100 << 32,
            },
            FormationState {
                team_id: 1,
                formation_id: 2,
                experience: 0,
                max_experience: 100 << 32,
            },
        ],
        teams: vec![
            TeamSettlement {
                team_id: 0,
                score: 0,
                retained_contraptions: Vec::new(),
            },
            TeamSettlement {
                team_id: 1,
                score: 0,
                retained_contraptions: Vec::new(),
            },
        ],
    }
}

fn empty_events() -> TransitionEvents {
    TransitionEvents { events: Vec::new() }
}

fn frame(tick: u32, state: &WorldSnapshot, events: &TransitionEvents) -> TickFrame {
    TickFrame {
        tick,
        state: state.clone(),
        events: events.clone(),
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn hash_sink_enforces_lifecycle_header_validation_and_poisoning() {
    let mut unstarted = HashSink::new();
    assert!(
        unstarted
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .is_err()
    );
    assert!(unstarted.on_start(&header()).is_err());

    let mut bad_seed = header();
    bad_seed.context.match_seed = 0;
    let mut sink = HashSink::new();
    assert!(sink.on_start(&bad_seed).is_err());
    assert!(sink.on_start(&header()).is_err());

    let mut bad_fp = header();
    bad_fp.pack_fingerprint = Some("not-a-64-hex-blake3".into());
    let mut fp_sink = HashSink::new();
    assert!(fp_sink.on_start(&bad_fp).is_err());

    let mut zero_ticks = HashSink::new();
    zero_ticks.on_start(&header()).unwrap();
    assert!(
        zero_ticks
            .on_finish(&sample_identities(), &sample_settlement())
            .is_err()
    );

    // Only S(0) without T(1) is still refused on finish.
    let mut only_s0 = HashSink::new();
    only_s0.on_start(&header()).unwrap();
    assert_eq!(
        only_s0
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert!(
        only_s0
            .on_finish(&sample_identities(), &sample_settlement())
            .is_err()
    );

    let mut skipped = HashSink::new();
    skipped.on_start(&header()).unwrap();
    assert!(
        skipped
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .is_err()
    );
    assert!(
        skipped
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .is_err()
    );
    assert!(
        skipped
            .on_finish(&sample_identities(), &sample_settlement())
            .is_err()
    );

    let mut bad_event_sink = HashSink::new();
    bad_event_sink.on_start(&header()).unwrap();
    assert_eq!(
        bad_event_sink
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    let bad_events = TransitionEvents {
        events: vec![Event {
            subject: Some(ObjectRef::new(ObjectKind::Unit, 0)),
            source: None,
            source_team_id: None,
            target: None,
            payload: EventPayload::Healing { amount: 5 },
        }],
    };
    assert!(
        bad_event_sink
            .on_tick(&frame(1, &sample_snapshot(100), &bad_events))
            .is_err()
    );
    assert!(
        bad_event_sink
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .is_err()
    );

    // Non-empty events on tick 0 are refused and poison the sink.
    let mut e0_sink = HashSink::new();
    e0_sink.on_start(&header()).unwrap();
    let valid_events = TransitionEvents {
        events: vec![Event {
            subject: None,
            source: None,
            source_team_id: None,
            target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
            payload: EventPayload::Healing { amount: 5 },
        }],
    };
    assert!(
        e0_sink
            .on_tick(&frame(0, &sample_snapshot(100), &valid_events))
            .is_err()
    );
    assert!(
        e0_sink
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .is_err()
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn identity_delta_validates_ordering_conflicts_and_terminal_coverage() {
    let ids = sample_identities();
    let mut sink = HashSink::new();
    sink.on_start(&header()).unwrap();

    let delta0 = IdentityDelta {
        units: vec![ids.units[0]],
        ..IdentityDelta::default()
    };
    sink.on_identity_delta(0, &delta0).unwrap();
    assert_eq!(
        sink.on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        sink.on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    // Backwards delta tick is rejected and poisons the sink.
    assert!(sink.on_identity_delta(0, &delta0).is_err());
    assert!(sink.on_finish(&ids, &sample_settlement()).is_err());

    // Conflicting unit redeclaration is rejected.
    let mut conflict = HashSink::new();
    conflict.on_start(&header()).unwrap();
    conflict.on_identity_delta(0, &delta0).unwrap();
    let mut bad_unit = ids.units[0];
    bad_unit.level = 2;
    assert!(
        conflict
            .on_identity_delta(
                0,
                &IdentityDelta {
                    units: vec![bad_unit],
                    ..IdentityDelta::default()
                },
            )
            .is_err()
    );

    // Missing previously announced delta entry at on_finish is rejected.
    let mut missing = HashSink::new();
    missing.on_start(&header()).unwrap();
    missing.on_identity_delta(0, &delta0).unwrap();
    assert_eq!(
        missing
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        missing
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    let mut incomplete_ids = ids.clone();
    incomplete_ids.units.remove(0);
    assert!(
        missing
            .on_finish(&incomplete_ids, &sample_settlement())
            .is_err()
    );

    // Directional terminal check: None -> Some(_) succeeds, Some(_) -> None fails.
    let mut unit_with_max = ids.units[0];
    unit_with_max.initial_max_life = Some(100);
    let mut dropped_opt = HashSink::new();
    dropped_opt.on_start(&header()).unwrap();
    dropped_opt
        .on_identity_delta(
            0,
            &IdentityDelta {
                units: vec![unit_with_max],
                ..IdentityDelta::default()
            },
        )
        .unwrap();
    assert_eq!(
        dropped_opt
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        dropped_opt
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert!(
        dropped_opt.on_finish(&ids, &sample_settlement()).is_err(),
        "terminal Identities dropping an established initial_max_life must fail"
    );

    let mut filled_opt = HashSink::new();
    filled_opt.on_start(&header()).unwrap();
    filled_opt.on_identity_delta(0, &delta0).unwrap();
    assert_eq!(
        filled_opt
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        filled_opt
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    let mut enriched_ids = ids;
    enriched_ids.units[0].initial_max_life = Some(100);
    assert!(
        filled_opt
            .on_finish(&enriched_ids, &sample_settlement())
            .is_ok(),
        "terminal Identities populating a previously None initial_max_life must succeed"
    );
}

#[cfg(feature = "archive")]
#[test]
fn mcfr_writer_frame_sink_and_replay_into() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamed.mcfr");

    let mut writer = McfrWriter::for_archive(&path, Arc::clone(ref_catalog()), sample_layout());
    writer.on_start(&header()).unwrap();
    assert_eq!(
        writer
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        writer
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        writer
            .on_tick(&frame(2, &sample_snapshot(90), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    let written_hashes = writer
        .on_finish(&sample_identities(), &sample_settlement())
        .unwrap();

    let reader = McfrReader::open_with(&path, ref_catalog()).unwrap();
    assert_eq!(reader.hashes(), &written_hashes);

    let replayed = reader.replay_into(HashSink::new()).unwrap().unwrap();
    assert_eq!(replayed, written_hashes);
}

#[cfg(feature = "archive")]
struct StopAtTick {
    stop_tick: u32,
    aborted: Arc<std::sync::Mutex<Option<AbortReason>>>,
}

#[cfg(feature = "archive")]
impl FrameSink for StopAtTick {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        if frame.tick == self.stop_tick {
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
        panic!("early-stopping sink must not receive on_finish");
    }

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[cfg(feature = "archive")]
#[test]
fn tee_sink_fans_out_and_cleans_up_archive_on_early_stop() {
    let dir = tempfile::tempdir().unwrap();
    let ok_path = dir.path().join("tee_ok.mcfr");

    let mut tee = TeeSink::new(
        HashSink::new(),
        McfrWriter::for_archive(&ok_path, Arc::clone(ref_catalog()), sample_layout()),
    );
    tee.on_start(&header()).unwrap();
    assert_eq!(
        tee.on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        tee.on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        tee.on_tick(&frame(2, &sample_snapshot(85), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    let (hash_out, archive_out) = tee
        .on_finish(&sample_identities(), &sample_settlement())
        .unwrap();
    assert_eq!(hash_out, archive_out);
    assert!(ok_path.exists());

    // Early stop via replay_into aborts both children and publishes no archive.
    let aborted_path = dir.path().join("tee_aborted.mcfr");
    let aborted_reason = Arc::new(std::sync::Mutex::new(None));
    let reader = McfrReader::open_with(&ok_path, ref_catalog()).unwrap();
    let tee_stop = TeeSink::new(
        StopAtTick {
            stop_tick: 1,
            aborted: Arc::clone(&aborted_reason),
        },
        McfrWriter::for_archive(&aborted_path, Arc::clone(ref_catalog()), sample_layout()),
    );
    let result = reader.replay_into(tee_stop).unwrap();
    assert!(result.is_none());
    assert_eq!(
        *aborted_reason.lock().unwrap(),
        Some(AbortReason::EarlyStop)
    );
    assert!(!aborted_path.exists());
    // No temporary `.zip.part` files left behind in dir.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".zip.part"), "leftover temp file {name}");
    }

    // TeeSink refuses on_finish after Break(()) and aborts child B cleanly.
    let second_aborted = Arc::new(std::sync::Mutex::new(None));
    let mut tee_refuse = TeeSink::new(
        StopAtTick {
            stop_tick: 1,
            aborted: Arc::new(std::sync::Mutex::new(None)),
        },
        StopAtTick {
            stop_tick: 99,
            aborted: Arc::clone(&second_aborted),
        },
    );
    tee_refuse.on_start(&header()).unwrap();
    assert_eq!(
        tee_refuse
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        tee_refuse
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Break(())
    );
    assert!(
        tee_refuse
            .on_finish(&sample_identities(), &sample_settlement())
            .is_err()
    );
    assert!(matches!(
        *second_aborted.lock().unwrap(),
        Some(AbortReason::ProducerFailed(_))
    ));
}

#[test]
fn hash_sink_rejects_incomplete_terminal_identities_without_deltas() {
    let mut sink = HashSink::new();
    sink.on_start(&header()).unwrap();
    assert_eq!(
        sink.on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        sink.on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert!(
        sink.on_finish(&Identities::default(), &sample_settlement())
            .is_err(),
        "HashSink::on_finish must reject Identities missing observed units/formations"
    );
}

#[cfg(feature = "archive")]
struct CancellingSink {
    aborted: Arc<std::sync::Mutex<Option<AbortReason>>>,
}

#[cfg(feature = "archive")]
impl FrameSink for CancellingSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
        Ok(())
    }

    fn on_tick(&mut self, _frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        Err(mechcore_frame::Error::cancelled("replay cancelled"))
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_frame::Result<()> {
        panic!("cancelled sink must not receive on_finish");
    }

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[cfg(feature = "archive")]
#[test]
fn replay_into_maps_cancelled_error_to_abort_reason_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cancel_replay.mcfr");
    let mut writer = McfrWriter::for_archive(&path, Arc::clone(ref_catalog()), sample_layout());
    writer.on_start(&header()).unwrap();
    assert_eq!(
        writer
            .on_tick(&frame(0, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    assert_eq!(
        writer
            .on_tick(&frame(1, &sample_snapshot(100), &empty_events()))
            .unwrap(),
        ControlFlow::Continue(())
    );
    writer
        .on_finish(&sample_identities(), &sample_settlement())
        .unwrap();

    let reader = McfrReader::open_with(&path, ref_catalog()).unwrap();
    let aborted = Arc::new(std::sync::Mutex::new(None));
    let err = reader
        .replay_into(CancellingSink {
            aborted: Arc::clone(&aborted),
        })
        .unwrap_err();
    assert!(matches!(err, mechcore_mcfr::Error::Cancelled(_)));
    assert_eq!(*aborted.lock().unwrap(), Some(AbortReason::Cancelled));
}
