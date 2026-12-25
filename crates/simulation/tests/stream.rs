use std::{
    ops::ControlFlow,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use mechcore_document::Layout;
#[cfg(feature = "archive")]
use mechcore_mcfr::TeeSink;
use mechcore_mcfr::{
    AbortReason, FrameHeader, FrameSink, HashSink, Identities, Settlement, TransitionEvents,
    WorldSnapshot,
};
use mechcore_simulation::{
    Record, SimulationCatalog, SimulationOptions, simulate, simulate_into, simulate_into_pipelined,
};

fn ref_catalog() -> &'static Arc<SimulationCatalog> {
    static CATALOG: OnceLock<Arc<SimulationCatalog>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let pack = mechcore_document::ModPack::load_dir(dir).expect("packs/reference loads");
        Arc::new(SimulationCatalog::from_pack(&pack).expect("reference simulation catalog builds"))
    })
}

fn ref_layout() -> Layout {
    ref_catalog()
        .document
        .parse_layout_yaml(
            br"kind: layout
seed: 101
round: 1
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -120}}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -120}}
",
        )
        .unwrap()
}

struct EarlyStopSink {
    stop_at: u32,
    seen_ticks: Arc<Mutex<Vec<u32>>>,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

impl FrameSink for EarlyStopSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_mcfr::Result<()> {
        Ok(())
    }

    fn on_tick(
        &mut self,
        tick: u32,
        _state: &WorldSnapshot,
        _events: &TransitionEvents,
    ) -> mechcore_mcfr::Result<ControlFlow<()>> {
        self.seen_ticks.lock().unwrap().push(tick);
        if tick >= self.stop_at {
            Ok(ControlFlow::Break(()))
        } else {
            Ok(ControlFlow::Continue(()))
        }
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_mcfr::Result<()> {
        panic!("early-stopping sink must not be finished");
    }

    fn on_abort(self, reason: AbortReason) {
        *self.aborted.lock().unwrap() = Some(reason);
    }
}

#[test]
fn simulate_into_inline_and_pipelined_match_record_hash() {
    let catalog = ref_catalog();
    let layout = ref_layout();
    let options = SimulationOptions::default();

    let baseline = simulate(catalog, &layout, Record::Hash, &options).unwrap();
    let inline = simulate_into(catalog, &layout, &options, HashSink::new()).unwrap();
    let pipelined = simulate_into_pipelined(catalog, &layout, &options, HashSink::new()).unwrap();

    assert_eq!(inline.steps, baseline.steps);
    assert_eq!(inline.output.unwrap(), baseline.hashes);
    assert_eq!(pipelined.steps, baseline.steps);
    assert_eq!(pipelined.output.unwrap(), baseline.hashes);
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

#[cfg(feature = "archive")]
#[test]
fn simulate_into_tee_archive_matches_and_early_stop_leaves_no_file() {
    let catalog = ref_catalog();
    let layout = ref_layout();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tee.mcfr");

    let tee = TeeSink::new(
        HashSink::new(),
        mechcore_mcfr::McfrWriter::for_archive(&path, Arc::clone(&catalog.document)),
    );
    let result =
        simulate_into_pipelined(catalog, &layout, &SimulationOptions::default(), tee).unwrap();
    let (hash_out, archive_out) = result.output.unwrap();
    assert_eq!(hash_out, archive_out);

    let reader = mechcore_mcfr::McfrReader::open_with(&path, &catalog.document).unwrap();
    assert_eq!(reader.hashes(), &hash_out);
    let replayed = reader.replay_into(HashSink::new()).unwrap().unwrap();
    assert_eq!(replayed, hash_out);

    // Early stop in TeeSink with McfrWriter never publishes partial archive.
    let partial_path = dir.path().join("partial.mcfr");
    let aborted = Arc::new(Mutex::new(None));
    let tee_stop = TeeSink::new(
        EarlyStopSink {
            stop_at: 2,
            seen_ticks: Arc::new(Mutex::new(Vec::new())),
            aborted: Arc::clone(&aborted),
        },
        mechcore_mcfr::McfrWriter::for_archive(&partial_path, Arc::clone(&catalog.document)),
    );
    let stopped =
        simulate_into_pipelined(catalog, &layout, &SimulationOptions::default(), tee_stop).unwrap();
    assert!(stopped.output.is_none());
    assert_eq!(*aborted.lock().unwrap(), Some(AbortReason::EarlyStop));
    assert!(!partial_path.exists());
}

struct CancelOnTickSink {
    cancel_at: u32,
    cancel: Arc<AtomicBool>,
    aborted: Arc<Mutex<Option<AbortReason>>>,
}

impl FrameSink for CancelOnTickSink {
    type Output = ();

    fn on_start(&mut self, _header: &FrameHeader) -> mechcore_mcfr::Result<()> {
        Ok(())
    }

    fn on_tick(
        &mut self,
        tick: u32,
        _state: &WorldSnapshot,
        _events: &TransitionEvents,
    ) -> mechcore_mcfr::Result<ControlFlow<()>> {
        if tick == self.cancel_at {
            self.cancel.store(true, Ordering::Relaxed);
        }
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        _identities: &Identities,
        _settlement: &Settlement,
    ) -> mechcore_mcfr::Result<()> {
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
    let baseline = simulate(
        catalog,
        &layout,
        Record::Hash,
        &SimulationOptions::default(),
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

    // Pipelined path (with archive writer): cancel flipped on the final tick
    // prevents archive publication and aborts cleanly with Cancelled.
    #[cfg(feature = "archive")]
    {
        let dir = tempfile::tempdir().unwrap();
        let cancelled_path = dir.path().join("cancelled_before_commit.mcfr");
        let cancel_pipe = Arc::new(AtomicBool::new(false));
        let aborted_pipe = Arc::new(Mutex::new(None));
        let tee = TeeSink::new(
            CancelOnTickSink {
                cancel_at: terminal_tick,
                cancel: Arc::clone(&cancel_pipe),
                aborted: Arc::clone(&aborted_pipe),
            },
            mechcore_mcfr::McfrWriter::for_archive(&cancelled_path, Arc::clone(&catalog.document)),
        );
        let err = simulate_into_pipelined(
            catalog,
            &layout,
            &SimulationOptions::default().with_cancel(&cancel_pipe),
            tee,
        )
        .unwrap_err();
        assert!(err.is_cancelled());
        assert_eq!(*aborted_pipe.lock().unwrap(), Some(AbortReason::Cancelled));
        assert!(!cancelled_path.exists());
    }
}
