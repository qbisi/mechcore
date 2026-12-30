//! Cross-crate simulation + MCFR recording, comparison, and streaming archive
//! orchestration integration tests (`mechcore-simulation` + `mechcore-mcfr` via
//! `mechcore-engine`).

use std::{
    ops::ControlFlow,
    sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
};

use mechcore_document::Layout;
use mechcore_engine::{MechEngine, Record, SimulationOptions};
use mechcore_frame::{AbortReason, FrameHeader, FrameSink, Identities, Settlement, TickFrame};
#[cfg(feature = "archive")]
use mechcore_mcfr::{EventKind, HashSink, McfrReader, McfrWriter, Recording, TeeSink};
use mechcore_simulation::simulate_into_pipelined;

fn engine() -> &'static MechEngine {
    static ENGINE: OnceLock<MechEngine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        MechEngine::from_pack(mechcore_modpack::testing::sandbox_pack())
            .expect("sandbox engine initializes")
    })
}

const DUEL_LAYOUT: &str = r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}}
  north:
    team: red
    units:
    - {name: brawler, index: 0, position: {x: 5, y: -55}}
";

fn parse_layout(yaml: &str) -> Layout {
    engine()
        .catalog()
        .parse_layout_yaml(yaml.as_bytes())
        .unwrap()
}

#[cfg(feature = "archive")]
#[test]
fn simulate_file_memory_hash_and_compare_recording_agree() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("fight.mcfr");
    let layout = parse_layout(DUEL_LAYOUT);
    let options = SimulationOptions::default()
        .with_seed(Some(7))
        .allow_generated_seed();

    let written = engine()
        .simulate_fight(&layout, Record::File(&output), &options)
        .unwrap();
    assert_eq!(written.game_build, engine().catalog().build);
    assert_eq!(written.seed, 7);
    assert_eq!(written.seed_source, "external");
    assert_eq!(written.end_reason, "natural_module_drain");
    assert_eq!(written.output.as_deref(), output.to_str());
    assert!(written.recording.is_none());
    assert!(written.winner.is_some());
    assert!(!written.draw);
    let phases = written.profiling.phases_milliseconds;
    let phase_sum = phases.prepare + phases.step + phases.snapshot + phases.record + phases.finish;
    assert!(
        written.profiling.generation_duration_milliseconds + 1e-6 >= phase_sum,
        "generation_duration ({}) must cover all phases including archive verification ({phase_sum})",
        written.profiling.generation_duration_milliseconds,
    );

    let kept = engine()
        .simulate_fight(&layout, Record::Memory, &options)
        .unwrap();
    assert_eq!(kept.output, None);
    assert_eq!(kept.hashes, written.hashes);
    let kept_rec = kept.recording.unwrap();

    let reader = engine().open_recording(&output).unwrap();
    assert_eq!(reader.hashes(), &written.hashes);
    assert_eq!(
        Some(reader.file_size_bytes()),
        written.profiling.file_size_bytes
    );
    assert_eq!(
        Some(reader.member_sizes_bytes()),
        written.profiling.member_sizes_bytes.as_ref()
    );
    let written_dyn: &dyn Recording = &reader;
    assert_eq!(kept_rec.producer(), written_dyn.producer());
    assert_eq!(kept_rec.layout(), written_dyn.layout());
    assert_eq!(kept_rec.identities(), written_dyn.identities());
    assert_eq!(kept_rec.terminal_tick(), written_dyn.terminal_tick());
    for tick in 0..=written_dyn.terminal_tick() {
        assert_eq!(
            kept_rec.state(tick).unwrap(),
            written_dyn.state(tick).unwrap()
        );
        assert_eq!(
            kept_rec.events(tick).unwrap(),
            written_dyn.events(tick).unwrap()
        );
    }

    let event_kinds = (1..=reader.tick_count())
        .flat_map(|tick| reader.events(tick).unwrap().events)
        .map(|event| event.kind())
        .collect::<Vec<_>>();
    assert!(event_kinds.contains(&EventKind::ProjectileReleased));
    assert!(event_kinds.contains(&EventKind::Damage));
    assert!(event_kinds.contains(&EventKind::ProjectileRemoved));

    let hashed = engine()
        .simulate_fight(&layout, Record::Hash, &options)
        .unwrap();
    assert_eq!(hashed.hashes, written.hashes);

    let cancel = AtomicBool::new(false);
    let comparison = engine().compare_recording(&reader, &cancel).unwrap();
    assert!(comparison.equal);
    assert_eq!(comparison.identities_equal, Some(true));
}

#[cfg(feature = "archive")]
#[test]
fn slot_permutation_fails_comparison_even_when_hashes_match() {
    let layout = parse_layout(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -150}}
  north:
    team: red
    units:
    - {name: brawler, index: 0, position: {x: 5, y: -55}}
",
    );
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.mcfr");
    let permuted = dir.path().join("permuted.mcfr");
    engine()
        .simulate_fight(
            &layout,
            Record::File(&original),
            &SimulationOptions::default().with_seed(Some(4242)),
        )
        .unwrap();
    let source = engine().open_recording(&original).unwrap();
    let mut writer = McfrWriter::create_with(
        &permuted,
        source.producer(),
        engine().catalog(),
        source.context(),
        source.layout(),
    )
    .unwrap();
    for tick in 0..=source.terminal_tick() {
        writer
            .append_tick(source.state(tick).unwrap(), &source.events(tick).unwrap())
            .unwrap();
    }
    let mut identities = source.identities().clone();
    identities.formations[0].members.swap(0, 1);
    let hashes = writer.finish(source.settlement(), &identities).unwrap();
    assert_eq!(&hashes, source.hashes());

    let cancel = AtomicBool::new(false);
    let result = engine()
        .compare_recording(&engine().open_recording(&permuted).unwrap(), &cancel)
        .unwrap();
    assert_eq!(result.first_divergence, None);
    assert_eq!(result.identities_equal, Some(false));
    assert!(!result.equal);
}

#[cfg(feature = "archive")]
struct EarlyStopSink {
    stop_at: u32,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

#[cfg(feature = "archive")]
impl FrameSink for EarlyStopSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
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

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[cfg(feature = "archive")]
struct CancelAtTickSink {
    cancel_at: u32,
    cancel: Arc<AtomicBool>,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

#[cfg(feature = "archive")]
impl FrameSink for CancelAtTickSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_frame::Result<()> {
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        if frame.tick == self.cancel_at {
            self.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_frame::Result<()> {
        panic!("cancelled sink must not finish");
    }

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[cfg(feature = "archive")]
#[test]
fn tee_sink_with_mcfr_writer_matches_and_aborts_cleanly_on_early_stop_or_cancel() {
    let sim = engine().simulation_catalog();
    let mut layout = parse_layout(DUEL_LAYOUT);
    layout.seed = Some(101);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tee.mcfr");

    let tee = TeeSink::new(
        HashSink::new(),
        McfrWriter::for_archive(&path, Arc::clone(&sim.document), layout.clone()),
    );
    let result = simulate_into_pipelined(sim, &layout, &SimulationOptions::default(), tee).unwrap();
    let (hash_out, archive_out) = result.output.unwrap();
    assert_eq!(hash_out, archive_out);
    let reader = McfrReader::open_with(&path, &sim.document).unwrap();
    assert_eq!(reader.hashes(), &hash_out);
    let replayed = reader.replay_into(HashSink::new()).unwrap().unwrap();
    assert_eq!(replayed, hash_out);

    // Early stop never publishes partial archive.
    let partial_path = dir.path().join("partial.mcfr");
    let aborted = Arc::new(Mutex::new(None));
    let tee_stop = TeeSink::new(
        EarlyStopSink {
            stop_at: 2,
            aborted: Arc::clone(&aborted),
        },
        McfrWriter::for_archive(&partial_path, Arc::clone(&sim.document), layout.clone()),
    );
    let stopped =
        simulate_into_pipelined(sim, &layout, &SimulationOptions::default(), tee_stop).unwrap();
    assert!(stopped.output.is_none());
    assert_eq!(*aborted.lock().unwrap(), Some(AbortReason::EarlyStop));
    assert!(!partial_path.exists());

    // Cancellation on terminal tick prevents archive publication.
    let terminal_tick = u32::try_from(result.steps).unwrap();
    let cancelled_path = dir.path().join("cancelled.mcfr");
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_aborted = Arc::new(Mutex::new(None));
    let tee_cancel = TeeSink::new(
        CancelAtTickSink {
            cancel_at: terminal_tick,
            cancel: Arc::clone(&cancel_flag),
            aborted: Arc::clone(&cancel_aborted),
        },
        McfrWriter::for_archive(&cancelled_path, Arc::clone(&sim.document), layout.clone()),
    );
    let err = simulate_into_pipelined(
        sim,
        &layout,
        &SimulationOptions::default().with_cancel(&cancel_flag),
        tee_cancel,
    )
    .unwrap_err();
    assert!(err.is_cancelled());
    assert_eq!(
        *cancel_aborted.lock().unwrap(),
        Some(AbortReason::Cancelled)
    );
    assert!(!cancelled_path.exists());
}
