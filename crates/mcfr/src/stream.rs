//! Replay archived frames into a sink.
use crate::{AbortReason, Error, FrameHeader, FrameSink, McfrReader, Result, TickFrame};
use std::ops::ControlFlow;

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

/// Replays a [`McfrReader`]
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
pub(crate) fn replay_recording_into<S: FrameSink>(
    recording: &McfrReader,
    mut sink: S,
) -> Result<Option<S::Output>> {
    let header = FrameHeader {
        producer: recording.producer(),
        game_build: recording.game_build().to_owned(),
        pack_fingerprint: None,
        context: recording.context().clone(),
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
            state,
            events,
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
