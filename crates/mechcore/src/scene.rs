//! Read immutable placements and recorded states for a fight projection.

use std::collections::BTreeMap;

use mechcore_document::{Layout, UnitPlacement};
use mechcore_mcfr::{Identities, Recording, WorldSnapshot};

use crate::{cli::Failure, side::Side};

/// The first tick a recording holds, which is the scene the fight starts from.
pub(crate) const FIRST_TICK: u32 = 1;

pub(crate) fn snapshot(reader: &dyn Recording, tick: u32) -> Result<WorldSnapshot, Failure> {
    reader
        .state(tick)
        .map_err(|error| Failure::refused(format!("recording has no tick {tick}: {error}")))
}

pub(crate) fn side_of(layout: &Layout, side: Side) -> &mechcore_document::Side {
    match side {
        Side::Blue => &layout.blue,
        Side::Red => &layout.red,
    }
}

pub(crate) fn units_of(layout: &Layout, side: Side) -> &[UnitPlacement] {
    &side_of(layout, side).units
}

/// Deployment ownership is stable through mind control and rebirth.
pub(crate) fn formations(ids: &Identities) -> BTreeMap<u64, (Side, i32)> {
    ids.formations
        .iter()
        .map(|f| {
            (
                f.formation_id,
                (
                    if f.team_id == 0 {
                        Side::Blue
                    } else {
                        Side::Red
                    },
                    f.placement_index,
                ),
            )
        })
        .collect()
}
