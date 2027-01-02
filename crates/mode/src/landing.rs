//! Grid placement in the physical frame with stable tie breaking.
use mechcore_document::Position;

/// The grid a position aligns to, in metres.
pub(crate) const GRID: i64 = 10;

/// A rectangle, as its two corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) min: (i64, i64),
    pub(crate) max: (i64, i64),
}

impl Rect {
    pub(crate) fn around(center: (i64, i64), size: (i64, i64)) -> Self {
        Self {
            min: (center.0 - size.0 / 2, center.1 - size.1 / 2),
            max: (center.0 + size.0 / 2, center.1 + size.1 / 2),
        }
    }

    /// Positive-area overlap. Rectangles that only touch do not overlap.
    pub(crate) const fn overlaps(self, other: Self) -> bool {
        self.min.0 < other.max.0
            && other.min.0 < self.max.0
            && self.min.1 < other.max.1
            && other.min.1 < self.max.1
    }

    pub(crate) const fn within(self, region: Self) -> bool {
        self.min.0 >= region.min.0
            && self.max.0 <= region.max.0
            && self.min.1 >= region.min.1
            && self.max.1 <= region.max.1
    }

    /// The same rectangle in a frame turned half a turn.
    pub(crate) const fn turned(self) -> Self {
        Self {
            min: (-self.max.0, -self.max.1),
            max: (-self.min.0, -self.min.1),
        }
    }
}
/// Rounds half to even (banker's rounding).
fn round_half_even(numerator: i64, denominator: i64) -> i64 {
    let floor = numerator.div_euclid(denominator);
    let twice_remainder = 2 * numerator.rem_euclid(denominator);
    match twice_remainder.cmp(&denominator) {
        std::cmp::Ordering::Less => floor,
        std::cmp::Ordering::Greater => floor + 1,
        std::cmp::Ordering::Equal => floor + floor.rem_euclid(2),
    }
}

pub(crate) fn nearest_landing(
    bound: Rect,
    taken: &[Rect],
    size: (i64, i64),
    red: bool,
) -> Option<Position> {
    // The region's centre, with the formation's corner aligned to the grid.
    let centre = (
        i64::midpoint(bound.min.0, bound.max.0),
        i64::midpoint(bound.min.1, bound.max.1),
    );
    let corner = |axis: usize| {
        let (centre, size) = if axis == 0 {
            (centre.0, size.0)
        } else {
            (centre.1, size.1)
        };
        round_half_even(2 * centre - size, 2 * GRID) * GRID + size / 2
    };
    let prefer = (corner(0), corner(1));

    let mut best: Option<((i64, i64), i64)> = None;
    let mut x = bound.min.0;
    while x < bound.max.0 {
        let mut y = bound.min.1;
        while y < bound.max.1 {
            let rect = Rect {
                min: (x, y),
                max: (x + size.0, y + size.1),
            };
            if rect.within(bound) && !taken.iter().any(|other| rect.overlaps(*other)) {
                let center = (x + size.0 / 2, y + size.1 / 2);
                let distance = (center.0 - prefer.0).pow(2) + (center.1 - prefer.1).pow(2);
                if best.is_none_or(|(_, held)| distance < held) {
                    best = Some((center, distance));
                }
            }
            y += GRID;
        }
        x += GRID;
    }
    let (center, _) = best?;
    let local = if red { (-center.0, -center.1) } else { center };
    Some(Position {
        x: i32::try_from(local.0).ok()?,
        y: i32::try_from(local.1).ok()?,
    })
}
