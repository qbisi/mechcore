//! Shared pure value types referenced across `ModPack` rules, documents,
//! and combat simulation.

use serde::{Deserialize, Serialize};

use crate::pack_rules::SlotFacing;

/// 2D integer-metre coordinate in side-local or map-local layout space.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

/// An axis-aligned rectangle in metres: least corner to greatest corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

impl Rect {
    /// Converts a world-space rectangle into `facing`'s local frame using exact
    /// integer arithmetic.
    #[must_use]
    pub const fn world_to_local(self, facing: SlotFacing) -> Self {
        let (ax, ay) = facing.world_to_local(self.min_x, self.min_y);
        let (bx, by) = facing.world_to_local(self.max_x, self.max_y);
        Self {
            min_x: if ax < bx { ax } else { bx },
            min_y: if ay < by { ay } else { by },
            max_x: if ax > bx { ax } else { bx },
            max_y: if ay > by { ay } else { by },
        }
    }

    /// Converts a slot-local rectangle back into world space using exact
    /// integer arithmetic.
    #[must_use]
    pub const fn local_to_world(self, facing: SlotFacing) -> Self {
        let (ax, ay) = facing.local_to_world(self.min_x, self.min_y);
        let (bx, by) = facing.local_to_world(self.max_x, self.max_y);
        Self {
            min_x: if ax < bx { ax } else { bx },
            min_y: if ay < by { ay } else { by },
            max_x: if ax > bx { ax } else { bx },
            max_y: if ay > by { ay } else { by },
        }
    }

    #[must_use]
    pub const fn contains(self, x: i64, y: i64) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    #[must_use]
    pub const fn overlaps_interior(self, other: Self) -> bool {
        self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self {
            min_x: if self.min_x < other.min_x {
                self.min_x
            } else {
                other.min_x
            },
            min_y: if self.min_y < other.min_y {
                self.min_y
            } else {
                other.min_y
            },
            max_x: if self.max_x > other.max_x {
                self.max_x
            } else {
                other.max_x
            },
            max_y: if self.max_y > other.max_y {
                self.max_y
            } else {
                other.max_y
            },
        }
    }
}

/// Deployment zone classification in a side's local coordinate frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    /// The side's own deployment half.
    Main,
    /// The flank whose local `x` is negative.
    LeftFlank,
    /// The flank whose local `x` is positive.
    RightFlank,
}

impl Region {
    /// A side's three regions, its main half first.
    pub const ALL: [Self; 3] = [Self::Main, Self::LeftFlank, Self::RightFlank];

    /// Which region holds a position given `flank_min_y`.
    #[must_use]
    pub const fn of_with_flank_min_y(position: Position, flank_min_y: i64) -> Self {
        if (position.y as i64) < flank_min_y {
            Self::Main
        } else if position.x < 0 {
            Self::LeftFlank
        } else {
            Self::RightFlank
        }
    }

    /// Whether this region is one of the two flanks.
    #[must_use]
    pub const fn is_flank(self) -> bool {
        !matches!(self, Self::Main)
    }
}

/// A side's regions in its own frame, and the map's bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Territory {
    /// The main deployment region.
    pub main: Rect,
    /// The flank whose local `x` is negative (or an empty rect if the map has no flanks).
    pub left_flank: Rect,
    /// The flank whose local `x` is positive (or an empty rect if the map has no flanks).
    pub right_flank: Rect,
    /// The least rectangle holding every region on the map, in the side's frame.
    pub bound: Rect,
}

impl Territory {
    /// Whether this territory includes flank deployment regions.
    #[must_use]
    pub const fn has_flanks(self) -> bool {
        self.left_flank.max_x > self.left_flank.min_x
            && self.right_flank.max_x > self.right_flank.min_x
    }

    /// Classifies a side-local `position` into its deployment [`Region`] using
    /// actual region rectangle membership first, falling back to spatial zones
    /// only for out-of-bounds positions.
    #[must_use]
    pub const fn region_of(self, position: Position) -> Region {
        if !self.has_flanks() {
            return Region::Main;
        }
        let x = position.x as i64;
        let y = position.y as i64;
        if self.main.contains(x, y) {
            return Region::Main;
        }
        if self.left_flank.contains(x, y) {
            return Region::LeftFlank;
        }
        if self.right_flank.contains(x, y) {
            return Region::RightFlank;
        }
        let flank_min_y = if self.left_flank.min_y < self.right_flank.min_y {
            self.left_flank.min_y
        } else {
            self.right_flank.min_y
        };
        if y < flank_min_y {
            return Region::Main;
        }
        let split_x = i64::midpoint(self.left_flank.max_x, self.right_flank.min_x);
        if x < split_x {
            Region::LeftFlank
        } else {
            Region::RightFlank
        }
    }
}

/// Required `center mod 10` remainder for an even 10 m-multiple footprint extent.
#[must_use]
pub const fn grid_center_remainder(extent: i64) -> Option<i64> {
    match extent.rem_euclid(20) {
        0 => Some(0),
        10 => Some(5),
        _ => None,
    }
}

/// Returns whether `position` lies inside the closed integer bounds `[min_x, max_x] x [min_y, max_y]`.
#[must_use]
pub const fn position_within(
    position: Position,
    min_x: i64,
    max_x: i64,
    min_y: i64,
    max_y: i64,
) -> bool {
    let x = position.x as i64;
    let y = position.y as i64;
    x >= min_x && x <= max_x && y >= min_y && y <= max_y
}

/// Returns whether `[min_x, max_x] x [min_y, max_y]` fits completely inside `bound`.
#[must_use]
pub const fn rect_within(min_x: i64, max_x: i64, min_y: i64, max_y: i64, bound: Rect) -> bool {
    min_x >= bound.min_x && max_x <= bound.max_x && min_y >= bound.min_y && max_y <= bound.max_y
}

/// The income a round hands out, shared across versus maps in a game mode.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoundSupply {
    pub first: i32,
    pub increase: i32,
    pub max: i32,
}

/// Unit size class matched by small, medium, or huge target filters.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnitSize {
    Small,
    Medium,
    Huge,
}

/// Unit attributes read by target-filter evaluation.
#[derive(Debug, Clone, Copy)]
pub struct Category<'a> {
    pub type_name: &'a str,
    /// Whether the unit's main attack is melee.
    pub melee: bool,
    /// Whether the unit is currently in the ground domain.
    pub ground: bool,
    pub size: UnitSize,
}
