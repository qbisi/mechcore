use std::ops::ControlFlow;

use crate::{
    AbortReason, Error, FrameHeader, FrameSink, Hashes, Identities, IdentityDelta,
    IdentityDeltaTracker, ObservedEntityIds, Result, Settlement, SinkState, TickFrame,
    hash::{self, TickHash, TrajectoryHasher},
};

/// Zero-history BLAKE3 content hash consumer.
///
/// Encodes each canonical tick into reusable scratch buffers without retaining
/// past snapshots and produces [`Hashes`] on [`FrameSink::on_finish`].
#[derive(Debug)]
pub struct HashSink {
    state: SinkState,
    hasher: TrajectoryHasher,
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
            hasher: TrajectoryHasher::default(),
            deltas: IdentityDeltaTracker::default(),
            observed: ObservedEntityIds::default(),
        }
    }

    /// Number of advancing combat ticks (`1..=N`) successfully ingested so far.
    #[must_use]
    pub fn tick_count(&self) -> u32 {
        self.hasher.tick_count()
    }

    /// Raw 32-byte BLAKE3 hash of the most recently ingested tick, if any.
    #[must_use]
    pub fn last_tick_hash(&self) -> Option<TickHash> {
        self.hasher.last_tick_hash()
    }

    /// Canonical lowercase hex BLAKE3 hash of the most recently ingested tick.
    #[must_use]
    pub fn last_tick_hash_hex(&self) -> Option<String> {
        self.last_tick_hash().map(|hash| hash::hex(&hash))
    }

    fn ensure_streaming(&mut self) -> Result<()> {
        match self.state {
            SinkState::Streaming => Ok(()),
            SinkState::Ready => {
                self.state = SinkState::Poisoned;
                Err(Error::invalid("FrameSink::on_start has not been called"))
            }
            SinkState::Stopped | SinkState::Poisoned => {
                Err(Error::invalid("cannot use a stopped or poisoned FrameSink"))
            }
        }
    }
}

impl FrameSink for HashSink {
    type Output = Hashes;

    fn on_start(&mut self, header: &FrameHeader) -> Result<()> {
        if self.state != SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(Error::invalid(
                "FrameSink::on_start called on a started or poisoned HashSink",
            ));
        }
        self.state = SinkState::Poisoned;
        header.validate()?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(&mut self, tick: u32, delta: &IdentityDelta) -> Result<()> {
        self.ensure_streaming()?;
        self.state = SinkState::Poisoned;
        let current = self.tick_count();
        self.deltas.record(tick, current, delta)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> Result<ControlFlow<()>> {
        self.ensure_streaming()?;
        self.state = SinkState::Poisoned;
        self.hasher
            .append(frame.tick, &frame.state, &frame.events)?;
        self.observed.record_snapshot(&frame.state);
        self.state = SinkState::Streaming;
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Hashes> {
        if self.state != SinkState::Streaming {
            return Err(Error::invalid(
                "HashSink::on_finish requires a streaming, unpoisoned sink",
            ));
        }
        self.deltas.verify_subset_of(identities)?;
        self.observed.verify_covered_by(identities)?;
        self.hasher.finish(settlement)
    }

    fn on_abort(self, _reason: AbortReason) {}
}

#[cfg(test)]
#[path = "hash_sink_tests.rs"]
mod tests;
