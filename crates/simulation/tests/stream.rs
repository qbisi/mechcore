use std::{
    ops::ControlFlow,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use mechcore_document::Layout;
use mechcore_frame::{
    AbortReason, FrameHeader, FrameSink, Identities, Settlement, TeeSink, TickFrame,
    validate_settlement_formations, validate_tick_frame,
};
use mechcore_simulation::{
    SimulationCatalog, SimulationOptions, simulate_into, simulate_into_pipelined,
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
