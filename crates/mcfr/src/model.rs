use serde::{Deserialize, Serialize};

use crate::{TransitionEvents, WorldSnapshot};

/// The format: how a recording is stored, which the hash does not read.
pub const MCFR_FORMAT: &str = "0.31.0";

/// One logical-tick comparison unit.
///
/// Tick `0` holds the combat-entry state `S(0)` with empty `events` (`E(0)`).
/// For `tick >= 1`, `events` are the native events observed while advancing
/// from `S(tick - 1)` to `S(tick)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TickSlice {
    pub events: TransitionEvents,
    pub state: WorldSnapshot,
    pub tick: u32,
    pub tick_hash: String,
}
