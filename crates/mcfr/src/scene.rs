//! Internal scene helpers shared by [`crate::outcome`] and [`crate::outcome_stats`].

use std::collections::BTreeMap;

use mechcore_document::{Layout, UnitPlacement};

use crate::{Error, Identities, Recording, Result, WorldSnapshot};

/// The first tick a recording holds, which is the scene the fight starts from.
pub(crate) const FIRST_TICK: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Side {
    Blue,
    Red,
}

impl Side {
    pub(crate) const BOTH: [Self; 2] = [Self::Blue, Self::Red];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Red => "red",
        }
    }

    pub(crate) const fn seat(self) -> usize {
        match self {
            Self::Blue => 0,
            Self::Red => 1,
        }
    }
}

pub(crate) fn snapshot(reader: &dyn Recording, tick: u32) -> Result<WorldSnapshot> {
    reader
        .state(tick)
        .map(std::borrow::Cow::into_owned)
        .map_err(|error| Error::invalid(format!("recording has no tick {tick}: {error}")))
}

pub(crate) const fn side_of(layout: &Layout, side: Side) -> &mechcore_document::Side {
    match side {
        Side::Blue => &layout.blue,
        Side::Red => &layout.red,
    }
}

pub(crate) fn units_of(layout: &Layout, side: Side) -> &[UnitPlacement] {
    &side_of(layout, side).units
}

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
