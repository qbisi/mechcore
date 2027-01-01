//! Recover settlement evidence from an archive.

use crate::{Error, McfrReader, Result};
use mechcore_frame::{SettlementEvidence, WorldSnapshot};
use std::borrow::Cow;

/// How much of the recording to inspect for settlement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceDetail {
    /// Opening and terminal states, identities and settlement only.
    Compact,
    /// Also collect per-entity history and first-seen shield states.
    Expanded,
}

fn snapshot(reader: &McfrReader, tick: u32) -> Result<WorldSnapshot> {
    reader
        .state(tick)
        .map_err(|error| Error::invalid(format!("recording has no tick {tick}: {error}")))
}

/// Reconstruct the same facts a live observer collects. Compact reads skip
/// intermediate ticks and leave the expanded statistics and shield map empty.
///
/// # Errors
/// Returns an error if any required snapshot or event batch cannot be read.
pub fn settlement_evidence(
    reader: &McfrReader,
    detail: EvidenceDetail,
) -> Result<SettlementEvidence> {
    let last = reader.terminal_tick();
    let opened = snapshot(reader, 0)?;
    let ended = snapshot(reader, last)?;
    let expanded = if detail == EvidenceDetail::Expanded {
        let mut expanded = mechcore_frame::ExpandedEvidence::default();
        for tick in 0..=last {
            let state = if tick == 0 {
                Cow::Borrowed(&opened)
            } else if tick == last {
                Cow::Borrowed(&ended)
            } else {
                Cow::Owned(snapshot(reader, tick)?)
            };
            let events = reader.events(tick).map_err(|error| {
                Error::invalid(format!("recording has no events at tick {tick}: {error}"))
            })?;

            expanded.record_tick(tick, &state, &events.events, &reader.identities().missiles);
        }
        Some(expanded)
    } else {
        None
    };
    Ok(SettlementEvidence {
        first: opened,
        last: ended,
        identities: reader.identities().clone(),
        settlement: reader.settlement().clone(),
        expanded,
    })
}
