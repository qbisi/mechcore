//! Cross-crate streaming and archive parity.
use super::{compare_recording_with, fight, open, simulate_with};
use std::{
    ops::ControlFlow,
    sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
};

use mechcore_document::{Layout, Source};
use mechcore_engine::{MechEngine, ObservationPlan, SimulationOptions};
use mechcore_frame::{
    AbortReason, EventKind, FrameHeader, FrameSink, HashSink, Identities, Settlement, TeeSink,
    TickFrame,
};
use mechcore_mcfr::{McfrReader, McfrWriter};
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
    engine().parse_layout(yaml.as_bytes()).unwrap()
}

#[test]
fn simulate_file_hash_and_compare_recording_agree() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("fight.mcfr");
    let layout = parse_layout(DUEL_LAYOUT);
    let options = SimulationOptions::default()
        .with_seed(Some(7))
        .allow_generated_seed();

    let written = simulate_with(engine(), &layout, Some(&output), &options).unwrap();
    assert_eq!(written.game_build, engine().rules().build_or_empty());
    assert_eq!(written.seed, 7);
    assert_eq!(written.seed_source, "external");
    assert_eq!(written.end_reason, "natural_module_drain");
    assert_eq!(written.output.as_deref(), output.to_str());
    assert!(written.winner.is_some());
    assert!(!written.draw);
    let phases = written.profiling.phases_milliseconds;
    let phase_sum = phases.prepare + phases.step + phases.snapshot + phases.record + phases.finish;
    assert!(
        written.profiling.generation_duration_milliseconds + 1e-6 >= phase_sum,
        "generation_duration ({}) must cover all phases including archive verification ({phase_sum})",
        written.profiling.generation_duration_milliseconds,
    );

    let reader = open(engine(), &output).unwrap();
    assert_eq!(reader.hashes(), &written.hashes);
    assert_eq!(
        Some(reader.file_size_bytes()),
        written.profiling.file_size_bytes
    );
    assert_eq!(
        Some(reader.member_sizes_bytes()),
        written.profiling.member_sizes_bytes.as_ref()
    );
    let event_kinds = (1..=reader.tick_count())
        .flat_map(|tick| reader.events(tick).unwrap().events)
        .map(|event| event.kind())
        .collect::<Vec<_>>();
    assert!(event_kinds.contains(&EventKind::ProjectileReleased));
    assert!(event_kinds.contains(&EventKind::Damage));
    assert!(event_kinds.contains(&EventKind::ProjectileRemoved));

    let hashed = simulate_with(engine(), &layout, None, &options).unwrap();
    assert_eq!(hashed.hashes, written.hashes);

    let cancel = AtomicBool::new(false);
    let comparison = compare_recording_with(engine(), &reader, &cancel).unwrap();
    assert!(comparison.equal);
    assert_eq!(comparison.identities_equal, Some(true));
}

#[test]
fn live_and_archived_evidence_project_the_same_fights() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("duel.mcfr");
    let mut layout = parse_layout(DUEL_LAYOUT);
    layout.seed = Some(7);
    layout.map = Some(engine.rules().default_physical_map().to_owned());
    let result =
        simulate_with(engine, &layout, Some(&path), &SimulationOptions::default()).unwrap();
    let cancel = AtomicBool::new(false);
    let observation = ObservationPlan::parse(None, None)
        .unwrap()
        .run(engine.simulation_catalog(), &layout, &cancel)
        .unwrap();
    let expanded = engine
        .observed_outcome_expanded(
            layout.clone(),
            observation.evidence.unwrap(),
            observation.tick,
        )
        .unwrap();
    for expanded in [false, true] {
        assert_eq!(
            engine
                .simulate_fight(&layout, &SimulationOptions::default(), expanded)
                .unwrap(),
            fight(engine, &path, expanded).unwrap()
        );
    }
    let compact = engine.fight_outcome(layout, &cancel).unwrap();
    for (live, mut archived) in [
        (compact, fight(engine, &path, false).unwrap()),
        (expanded, fight(engine, &path, true).unwrap()),
    ] {
        let trajectory = archived.trajectory.take().unwrap();
        assert_eq!(trajectory.ticks, observation.tick);
        assert_eq!(trajectory.hash.profile, mechcore_frame::HASH_PROFILE);
        assert_eq!(trajectory.hash.result, result.hashes.result_hash);
        assert_eq!(live.source, Source::Simulator);
        assert_eq!(live, archived);
    }
}

#[test]
fn compact_evidence_cannot_supply_expanded_statistics() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact.mcfr");
    let layout = parse_layout(DUEL_LAYOUT);
    let options = SimulationOptions::default().with_seed(Some(7));
    simulate_with(engine, &layout, Some(&path), &options).unwrap();
    let reader = open(engine, &path).unwrap();
    let compact =
        mechcore_mcfr::settlement_evidence(&reader, mechcore_mcfr::EvidenceDetail::Compact)
            .unwrap();
    let error = engine
        .observed_outcome_expanded(reader.layout().clone(), compact, reader.terminal_tick())
        .unwrap_err();
    assert_eq!(error.kind(), mechcore_engine::ErrorKind::Refused);
    assert!(error.reason().contains("expanded settlement evidence"));
}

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
    simulate_with(
        engine(),
        &layout,
        Some(&original),
        &SimulationOptions::default().with_seed(Some(4242)),
    )
    .unwrap();
    let source = open(engine(), &original).unwrap();
    let mut writer = McfrWriter::create_with(
        &permuted,
        source.producer(),
        engine().rules(),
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
    let result =
        compare_recording_with(engine(), &open(engine(), &permuted).unwrap(), &cancel).unwrap();
    assert_eq!(result.first_divergence, None);
    assert_eq!(result.identities_equal, Some(false));
    assert!(!result.equal);
}

struct EarlyStopSink {
    stop_at: u32,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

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

struct CancelAtTickSink {
    cancel_at: u32,
    cancel: Arc<AtomicBool>,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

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

#[test]
fn tee_sink_with_mcfr_writer_matches_and_aborts_cleanly_on_early_stop_or_cancel() {
    let sim = engine().simulation_catalog();
    let mut layout = parse_layout(DUEL_LAYOUT);
    layout.seed = Some(101);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tee.mcfr");

    let tee = TeeSink::new(
        HashSink::new(),
        McfrWriter::for_archive(&path, Arc::clone(&sim.rules), layout.clone()),
    );
    let result = simulate_into_pipelined(sim, &layout, &SimulationOptions::default(), tee).unwrap();
    let (hash_out, archive_out) = result.output.unwrap();
    assert_eq!(hash_out, archive_out);
    let reader = McfrReader::open_with(&path, &sim.rules).unwrap();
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
        McfrWriter::for_archive(&partial_path, Arc::clone(&sim.rules), layout.clone()),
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
        McfrWriter::for_archive(&cancelled_path, Arc::clone(&sim.rules), layout.clone()),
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
