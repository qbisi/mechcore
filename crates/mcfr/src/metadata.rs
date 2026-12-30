//! The recording header is available without opening a Parquet member.

#[cfg(feature = "archive")]
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{
    DurableContext, Error, HASH_PROFILE, Hashes, MCFR_FORMAT, Producer, Rational, Result,
    Settlement,
};

pub(crate) const MAX_HEADER_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub combat_round: u32,
    pub logic_step: Rational,
    pub time_units_per_second: u32,
}

impl Timing {
    pub(crate) fn with_match_seed(self, match_seed: i32) -> DurableContext {
        DurableContext {
            logic_step: self.logic_step,
            time_units_per_second: self.time_units_per_second,
            combat_round: self.combat_round,
            match_seed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub durable_context: Timing,
    pub format: String,
    pub game_build: String,
    pub hash_profile: String,
    pub producer: Producer,
    pub result_hash: String,
    pub settlement: Settlement,
    pub terminal_tick: u32,
    pub tick_count: u32,
}

impl Meta {
    pub(crate) fn new(
        producer: Producer,
        game_build: String,
        context: &DurableContext,
        settlement: Settlement,
        hashes: &Hashes,
        tick_count: u32,
    ) -> Result<Self> {
        let meta = Self {
            durable_context: Timing {
                combat_round: context.combat_round,
                logic_step: context.logic_step,
                time_units_per_second: context.time_units_per_second,
            },
            format: MCFR_FORMAT.into(),
            game_build,
            hash_profile: HASH_PROFILE.into(),
            producer,
            result_hash: hashes.result_hash.clone(),
            settlement,
            terminal_tick: tick_count,
            tick_count,
        };
        meta.validate()?;
        if encode_json(&meta)?.len() > MAX_HEADER_BYTES {
            return Err(Error::invalid("meta.json exceeds 1 MiB"));
        }
        Ok(meta)
    }

    pub(crate) fn hashes(&self) -> Hashes {
        Hashes {
            result_hash: self.result_hash.clone(),
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.format != MCFR_FORMAT {
            return Err(Error::invalid(format!(
                "unsupported MCFR format {:?}",
                self.format
            )));
        }
        if self.hash_profile != HASH_PROFILE {
            return Err(Error::invalid("unsupported hash profile"));
        }
        if self.game_build.trim().is_empty() {
            return Err(Error::invalid("meta.json game_build must not be empty"));
        }
        if self.tick_count == 0 || self.terminal_tick != self.tick_count {
            return Err(Error::invalid(
                "MCFR must contain T(1) and terminal_tick must equal tick_count",
            ));
        }
        self.durable_context.with_match_seed(0).validate()?;
        self.hashes().validate_encoding()?;
        self.settlement.validate()?;
        Ok(())
    }
}

// The metadata and identity types have only ASCII keys. Their JSON sorts
// even internally tagged enum keys, unlike the content hash's payloads.
pub(crate) fn encode_json<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut sorted = serde_json::to_value(value)?;
    sorted.sort_all_objects();
    Ok(serde_json::to_vec(&sorted)?)
}

#[cfg(feature = "archive")]
pub(crate) fn decode_json<T: DeserializeOwned + Serialize>(bytes: &[u8], label: &str) -> Result<T> {
    let value: T = serde_json::from_slice(bytes)
        .map_err(|error| Error::invalid(format!("invalid {label}: {error}")))?;
    if encode_json(&value)? != bytes {
        return Err(Error::invalid(format!(
            "{label} is not encoded in canonical form"
        )));
    }
    Ok(value)
}
