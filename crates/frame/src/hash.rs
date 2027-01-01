//! Profiled combat content hashes, independent of archive storage.

use serde::{Deserialize, Serialize};

use crate::{
    Error, FormationState, Result, Settlement, TransitionEvents, WorldSnapshot, canonical,
    validate_settlement_formations, validate_tick_parts,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hashes {
    pub result_hash: String,
}

impl Hashes {
    fn from_raw(result: [u8; canonical::HASH_BYTES]) -> Self {
        Self {
            result_hash: canonical::hex(&result),
        }
    }

    /// # Errors
    /// Rejects any result other than 32 bytes encoded as lowercase hexadecimal.
    pub fn validate_encoding(&self) -> Result<()> {
        canonical::parse_hex(&self.result_hash, "result_hash")?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickHashes {
    pub tick_hash: String,
}

/// Raw digest stored for each tick in a trajectory.
pub type TickHash = [u8; canonical::HASH_BYTES];

pub use crate::canonical::hex;

/// Scratch buffers shared across ticks, without retaining previous frames.
#[derive(Debug, Default)]
struct Encoder {
    state_bytes: Vec<u8>,
    event_bytes: Vec<u8>,
}

impl Encoder {
    fn hash(
        &mut self,
        tick: u32,
        state: &WorldSnapshot,
        events: &TransitionEvents,
    ) -> Result<TickHash> {
        canonical::encode_into(&mut self.state_bytes, state)?;
        canonical::encode_into(&mut self.event_bytes, events)?;
        Ok(canonical::tick_hash(
            tick,
            &self.state_bytes,
            &self.event_bytes,
        ))
    }
}

/// Recompute a single canonical tick digest for random-access verification.
///
/// # Errors
/// Returns an error if the state or events cannot be encoded.
pub fn tick_hash(tick: u32, state: &WorldSnapshot, events: &TransitionEvents) -> Result<TickHash> {
    Encoder::default().hash(tick, state, events)
}

/// Recompute the result from ordered digests including T(0), without reading snapshots.
///
/// # Errors
/// Rejects incomplete trajectories, oversized counts or unencodable settlements.
pub fn result_hash(ticks: &[TickHash], settlement: &Settlement) -> Result<Hashes> {
    if ticks.len() < 2 {
        return Err(Error::invalid(
            "a trajectory must contain T(0) and at least T(1)",
        ));
    }
    Ok(Hashes::from_raw(canonical::result_hash(
        ticks,
        &canonical::encode(settlement)?,
    )?))
}

/// Incremental combat hash shared by frame sinks and archive writers.
/// Callers own stream lifecycle and identity checks.
#[derive(Debug, Default)]
pub struct TrajectoryHasher {
    encoder: Encoder,
    ticks: Vec<TickHash>,
    last_formations: Vec<FormationState>,
}

impl TrajectoryHasher {
    /// # Errors
    /// Rejects a sequence whose next tick cannot be represented.
    pub fn next_tick(&self) -> Result<u32> {
        u32::try_from(self.ticks.len()).map_err(|_| Error::invalid("tick count overflow"))
    }

    /// Number of advancing ticks, excluding the initial snapshot.
    #[must_use]
    pub fn tick_count(&self) -> u32 {
        u32::try_from(self.ticks.len().saturating_sub(1)).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn last_tick_hash(&self) -> Option<TickHash> {
        self.ticks.last().copied()
    }

    /// Validate and append one tick in canonical order.
    ///
    /// # Errors
    /// Rejects invalid, out-of-sequence or unencodable frames.
    pub fn append(
        &mut self,
        tick: u32,
        state: &WorldSnapshot,
        events: &TransitionEvents,
    ) -> Result<TickHash> {
        validate_tick_parts(tick, self.next_tick()?, state, events)?;
        let digest = self.encoder.hash(tick, state, events)?;
        self.last_formations.clone_from(&state.formations);
        self.ticks.push(digest);
        Ok(digest)
    }

    /// # Errors
    /// Rejects incomplete trajectories and inconsistent terminal formations.
    pub fn finish(&self, settlement: &Settlement) -> Result<Hashes> {
        validate_settlement_formations(&self.last_formations, settlement)?;
        result_hash(&self.ticks, settlement)
    }
}
