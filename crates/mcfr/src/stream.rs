//! MCFR streaming consumers (`HashSink`, `MemorySink`) and recording replay.
//!
//! Core frame streaming traits (`FrameSink`, `TeeSink`, `FrameHeader`,
//! `IdentityDeltaTracker`) live in [`mechcore_frame`].

use std::{ops::ControlFlow, sync::Arc};

use mechcore_document::{CompiledCatalog, Layout};
use mechcore_frame::{ObservedEntityIds, SinkState};

use crate::{
    AbortReason, DurableContext, Error, FormationState, FrameHeader, FrameSink, Hashes, Identities,
    IdentityDelta, IdentityDeltaTracker, MemoryRecording, Meta, Producer, Recording, Result,
    Settlement, TickFrame, TransitionEvents, WorldSnapshot, canonical,
    validate_settlement_formations, validate_tick_frame,
};

/// Validates terminal settlement against `last_formations` and computes the
/// recording [`Hashes`] over `tick_hashes` and canonical `settlement`.
pub(crate) fn finalize_hashes(
    tick_hashes: &[[u8; canonical::HASH_BYTES]],
    last_formations: &[FormationState],
    settlement: &Settlement,
) -> Result<Hashes> {
    validate_settlement_formations(last_formations, settlement)?;
    let settlement_bytes = canonical::encode(settlement)?;
    if tick_hashes.len() < 2 {
        return Err(Error::invalid(
            "an MCFR must contain T(0) and at least T(1)",
        ));
    }
    Ok(Hashes::from_raw(canonical::result_hash(
        tick_hashes,
        &settlement_bytes,
    )))
}

/// Zero-history BLAKE3 content hash consumer.
///
/// Encodes each canonical tick into reusable scratch buffers without retaining
/// past snapshots and produces [`Hashes`] on [`FrameSink::on_finish`].
#[derive(Debug)]
pub struct HashSink {
    state: SinkState,
    tick_hashes: Vec<[u8; canonical::HASH_BYTES]>,
    state_bytes: Vec<u8>,
    event_bytes: Vec<u8>,
    last_formations: Vec<FormationState>,
    deltas: IdentityDeltaTracker,
    observed: ObservedEntityIds,
}

impl Default for HashSink {
    fn default() -> Self {
        Self::new()
    }
}

impl HashSink {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: SinkState::Ready,
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            last_formations: Vec::new(),
            deltas: IdentityDeltaTracker::default(),
            observed: ObservedEntityIds::default(),
        }
    }

    /// Number of advancing combat ticks (`1..=N`) successfully ingested so far.
    #[must_use]
    pub fn tick_count(&self) -> u32 {
        u32::try_from(self.tick_hashes.len().saturating_sub(1)).unwrap_or(u32::MAX)
    }

    /// Raw 32-byte BLAKE3 hash of the most recently ingested tick, if any.
    #[must_use]
    pub fn last_tick_hash(&self) -> Option<[u8; canonical::HASH_BYTES]> {
        self.tick_hashes.last().copied()
    }

    /// Canonical lowercase hex BLAKE3 hash of the most recently ingested tick.
    #[must_use]
    pub fn last_tick_hash_hex(&self) -> Option<String> {
        self.last_tick_hash().map(|hash| canonical::hex(&hash))
    }

    fn ensure_streaming(&mut self) -> mechcore_frame::Result<()> {
        match self.state {
            SinkState::Streaming => Ok(()),
            SinkState::Ready => {
                self.state = SinkState::Poisoned;
                Err(mechcore_frame::Error::invalid(
                    "FrameSink::on_start has not been called",
                ))
            }
            SinkState::Stopped | SinkState::Poisoned => Err(mechcore_frame::Error::invalid(
                "cannot use a stopped or poisoned FrameSink",
            )),
        }
    }
}

impl FrameSink for HashSink {
    type Output = Hashes;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        if self.state != SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "FrameSink::on_start called on a started or poisoned HashSink",
            ));
        }
        self.state = SinkState::Poisoned;
        header.validate()?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(
        &mut self,
        tick: u32,
        delta: &IdentityDelta,
    ) -> mechcore_frame::Result<()> {
        self.ensure_streaming()?;
        self.state = SinkState::Poisoned;
        let current = self.tick_count();
        self.deltas.record(tick, current, delta)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        self.ensure_streaming()?;
        self.state = SinkState::Poisoned;
        let expected = u32::try_from(self.tick_hashes.len())
            .map_err(|_| mechcore_frame::Error::invalid("tick count overflow"))?;
        validate_tick_frame(frame, expected)?;
        canonical::encode_into(&mut self.state_bytes, &frame.state)
            .map_err(Error::into_frame_error)?;
        canonical::encode_into(&mut self.event_bytes, &frame.events)
            .map_err(Error::into_frame_error)?;
        let tick_hash = canonical::tick_hash(frame.tick, &self.state_bytes, &self.event_bytes);
        self.last_formations.clone_from(&frame.state.formations);
        self.observed.record_snapshot(&frame.state);
        self.tick_hashes.push(tick_hash);
        self.state = SinkState::Streaming;
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<Hashes> {
        if self.state != SinkState::Streaming {
            return Err(mechcore_frame::Error::invalid(
                "HashSink::on_finish requires a streaming, unpoisoned sink",
            ));
        }
        self.deltas.verify_subset_of(identities)?;
        self.observed.verify_covered_by(identities)?;
        finalize_hashes(&self.tick_hashes, &self.last_formations, settlement)
            .map_err(Error::into_frame_error)
    }

    fn on_abort(mut self, _reason: AbortReason) {
        self.state = SinkState::Poisoned;
        self.tick_hashes.clear();
        self.last_formations.clear();
        self.observed.clear();
    }
}

/// In-memory [`FrameSink`] producing a validated [`MemoryRecording`].
pub struct MemorySink {
    catalog: Arc<CompiledCatalog>,
    input_layout: Layout,
    state: SinkState,
    producer: Option<Producer>,
    context: Option<DurableContext>,
    layout: Option<Layout>,
    hasher: HashSink,
    ticks: Vec<(WorldSnapshot, TransitionEvents)>,
}

impl MemorySink {
    #[must_use]
    pub fn new(catalog: Arc<CompiledCatalog>, layout: Layout) -> Self {
        Self {
            catalog,
            input_layout: layout,
            state: SinkState::Ready,
            producer: None,
            context: None,
            layout: None,
            hasher: HashSink::new(),
            ticks: Vec::new(),
        }
    }
}

impl FrameSink for MemorySink {
    type Output = MemoryRecording;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        if self.state != SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "FrameSink::on_start called on a started or poisoned MemorySink",
            ));
        }
        self.state = SinkState::Poisoned;
        header.validate()?;
        let layout =
            crate::writer::embedded_layout_for_header(&self.catalog, header, &self.input_layout)
                .map_err(Error::into_frame_error)?;
        self.hasher.on_start(header)?;
        self.producer = Some(header.producer);
        self.context = Some(header.context.clone());
        self.layout = Some(layout);
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(
        &mut self,
        tick: u32,
        delta: &IdentityDelta,
    ) -> mechcore_frame::Result<()> {
        if self.state != SinkState::Streaming {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "MemorySink is not in streaming state",
            ));
        }
        self.state = SinkState::Poisoned;
        self.hasher.on_identity_delta(tick, delta)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        if self.state != SinkState::Streaming {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "MemorySink is not in streaming state",
            ));
        }
        self.state = SinkState::Poisoned;
        let flow = self.hasher.on_tick(frame)?;
        self.ticks.push((frame.state.clone(), frame.events.clone()));
        self.state = SinkState::Streaming;
        Ok(flow)
    }

    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<MemoryRecording> {
        if self.state != SinkState::Streaming {
            return Err(mechcore_frame::Error::invalid(
                "MemorySink::on_finish requires a streaming, unpoisoned sink",
            ));
        }
        let tick_count = self.hasher.tick_count();
        let hashes = self.hasher.on_finish(identities, settlement)?;
        let producer = self
            .producer
            .ok_or_else(|| mechcore_frame::Error::invalid("memory sink producer is unavailable"))?;
        let context = self
            .context
            .ok_or_else(|| mechcore_frame::Error::invalid("memory sink context is unavailable"))?;
        let layout = self
            .layout
            .ok_or_else(|| mechcore_frame::Error::invalid("memory sink layout is unavailable"))?;
        let meta = Meta::new(
            producer,
            layout.game_build.clone(),
            &context,
            settlement.clone(),
            &hashes,
            tick_count,
        )
        .map_err(Error::into_frame_error)?;
        crate::validation::validate_identities(identities, Some(&self.catalog), &layout, &meta)
            .map_err(Error::into_frame_error)?;
        let recording = MemoryRecording {
            meta,
            layout,
            identities: identities.clone(),
            hashes,
            ticks: self.ticks,
        };
        crate::validation::timeline(&recording.identities, &recording.meta, &recording.ticks)
            .map_err(Error::into_frame_error)?;
        Ok(recording)
    }

    fn on_abort(mut self, reason: AbortReason) {
        self.state = SinkState::Poisoned;
        self.ticks.clear();
        self.hasher.on_abort(reason);
    }
}

fn abort_reason_for(err: &Error) -> AbortReason {
    if matches!(err, Error::Cancelled(_)) {
        AbortReason::Cancelled
    } else {
        AbortReason::ProducerFailed(err.to_string())
    }
}

fn abort_reason_for_frame(err: &mechcore_frame::Error) -> AbortReason {
    if matches!(err, mechcore_frame::Error::Cancelled(_)) {
        AbortReason::Cancelled
    } else {
        AbortReason::ProducerFailed(err.to_string())
    }
}

/// Replays any [`Recording`] (disk [`crate::McfrReader`] or [`MemoryRecording`])
/// through a [`FrameSink`], driving `on_start`, `on_tick(0..=terminal_tick)`,
/// and `on_finish(identities, settlement)`.
///
/// Returns `Ok(None)` when the sink requests an early stop via
/// `ControlFlow::Break(())`, after invoking `on_abort(AbortReason::EarlyStop)`.
///
/// # Errors
///
/// Aborts the sink with [`AbortReason::Cancelled`] for [`Error::Cancelled`] or
/// [`AbortReason::ProducerFailed`] otherwise, and propagates any reader or sink
/// error.
pub fn replay_recording_into<S: FrameSink>(
    recording: &dyn Recording,
    mut sink: S,
) -> Result<Option<S::Output>> {
    let context = match recording.context() {
        Ok(context) => context,
        Err(err) => {
            sink.on_abort(abort_reason_for(&err));
            return Err(err);
        }
    };
    let header = FrameHeader {
        producer: recording.producer(),
        game_build: recording.game_build().to_owned(),
        pack_fingerprint: None,
        context,
    };
    if let Err(err) = sink.on_start(&header) {
        sink.on_abort(abort_reason_for_frame(&err));
        return Err(err.into());
    }
    for tick in 0..=recording.terminal_tick() {
        let state = match recording.state(tick) {
            Ok(state) => state,
            Err(err) => {
                sink.on_abort(abort_reason_for(&err));
                return Err(err);
            }
        };
        let events = match recording.events(tick) {
            Ok(events) => events,
            Err(err) => {
                sink.on_abort(abort_reason_for(&err));
                return Err(err);
            }
        };
        let frame = TickFrame {
            tick,
            state: state.into_owned(),
            events: events.into_owned(),
        };
        match sink.on_tick(&frame) {
            Ok(ControlFlow::Continue(())) => {}
            Ok(ControlFlow::Break(())) => {
                sink.on_abort(AbortReason::EarlyStop);
                return Ok(None);
            }
            Err(err) => {
                sink.on_abort(abort_reason_for_frame(&err));
                return Err(err.into());
            }
        }
    }
    sink.on_finish(recording.identities(), recording.settlement())
        .map(Some)
        .map_err(Error::from)
}
