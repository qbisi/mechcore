use serde::{Deserialize, Serialize};

use crate::{Result, TransitionEvents, WorldSnapshot, canonical};

/// The format: how a recording is stored, which the hash does not read.
pub const MCFR_FORMAT: &str = "0.30.0";

/// The hash domain, numbered independently of the physical format. A global
/// encoding or domain change moves every pin. An optional field omitted while
/// absent can be admitted under the same domain, moving only fights where it
/// is present, as the admission rules specify. Domain strings spell profile
/// `n` as `0.n.0`, the form used while this was the format's number.
macro_rules! hash_profile {
    () => {
        "30"
    };
}
pub(crate) use hash_profile;

/// The profile a fight document writes before its hash (`<profile>:<hex>`).
pub const HASH_PROFILE: &str = hash_profile!();

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Hashes {
    pub result_hash: String,
}

impl Hashes {
    pub(crate) fn from_raw(result: [u8; canonical::HASH_BYTES]) -> Self {
        Self {
            result_hash: canonical::hex(&result),
        }
    }

    pub(crate) fn validate_encoding(&self) -> Result<()> {
        canonical::parse_hex(&self.result_hash, "result_hash")?;
        Ok(())
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TickHashes {
    pub tick_hash: String,
}
