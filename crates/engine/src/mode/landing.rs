//! Where the board puts a formation no decision placed, and where it lets a
//! decision put one.
//!
//! A card's squads, an officer's delivery, and an opening's force arrive
//! without an explicit position, so the board places them at the main
//! deployment region's centre, aligned to the ten-metre grid, or at the free
//! grid position nearest it.
//!
//! Moves and collision-bearing contraptions check the same region rules: a
//! placement must stay within its target region and avoid overlapping anything
//! standing there.
//!
//! The board aligns the grid in world coordinates and scans in ascending world
//! `x` and `y`. Red's frame is the world turned half a turn, so red's landings
//! are not blue's mirrored and the side has to be named.

use mechcore_document::catalog::{
    resolve_construction_type_in, resolve_contraption_type_in, resolve_unit_type_in,
};
use mechcore_document::layout::{Position, Region};
use mechcore_document::r#match::SideState;
use mechcore_document::territory::{Standard1v1Map, Territory};
use mechcore_modpack::{CompiledRules, ContraptionKind};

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

    pub(crate) const fn grid_aligned(self) -> bool {
        self.min.0.rem_euclid(GRID) == 0 && self.min.1.rem_euclid(GRID) == 0
    }

    /// The same rectangle in a frame turned half a turn.
    const fn turned(self) -> Self {
        Self {
            min: (-self.max.0, -self.max.1),
            max: (-self.min.0, -self.min.1),
        }
    }
}

/// A region's rectangle in the side's own frame from a specific [`Territory`].
pub(crate) const fn bounds_in(territory: Territory, region: Region) -> Rect {
    let rect = match region {
        Region::Main => territory.main,
        Region::LeftFlank => territory.left_flank,
        Region::RightFlank => territory.right_flank,
    };
    Rect {
        min: (rect.min_x, rect.min_y),
        max: (rect.max_x, rect.max_y),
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

pub(crate) fn local(position: Position) -> (i64, i64) {
    (i64::from(position.x), i64::from(position.y))
}

/// A unit's footprint in a region: a flank faces the other way, so what a
/// rotation does there is undone.
pub(crate) fn unit_size(
    rules: &CompiledRules,
    type_name: &str,
    rotated: bool,
    region: Region,
) -> Option<(i64, i64)> {
    let (width, height) = resolve_unit_type_in(rules, type_name)?.footprint?;
    Some(if rotated ^ region.is_flank() {
        (height, width)
    } else {
        (width, height)
    })
}

/// Something standing in one of a side's regions: a unit, a construction, a
/// contraption or a tower, as a rectangle in the side's own frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Occupant {
    pub(crate) region: Region,
    pub(crate) rect: Rect,
    /// The unit's index, when it is one.
    pub(crate) unit: Option<i32>,
}

/// Everything a formation placed in a region cannot overlap on `map` for the
/// given seat (`red`). A region's elements are the ones standing in it, so
/// availability checks only occupants of the target's region.
pub(crate) fn occupants_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    red: bool,
    state: &SideState,
) -> Vec<Occupant> {
    let territory = map.side_territory(red);
    let mut placed = Vec::new();
    for formation in state.active_units() {
        let Some(position) = formation.position else {
            continue;
        };
        let region = territory.region_of(position);
        if let Some(size) = unit_size(
            rules,
            &formation.type_name,
            formation.rotated == Some(true),
            region,
        ) {
            placed.push(Occupant {
                region,
                rect: Rect::around(local(position), size),
                unit: Some(formation.index),
            });
        }
    }
    for construction in &state.constructions {
        if let Some(size) =
            resolve_construction_type_in(rules, &construction.type_name).and_then(|s| s.footprint)
        {
            placed.push(Occupant {
                region: territory.region_of(construction.position),
                rect: Rect::around(local(construction.position), size),
                unit: None,
            });
        }
    }
    // The side's own towers stand in its region from the start.
    for &(center, footprint) in map.own_towers_local(red) {
        let region = match (i32::try_from(center.0), i32::try_from(center.1)) {
            (Ok(x), Ok(y)) => territory.region_of(Position { x, y }),
            _ => Region::Main,
        };
        placed.push(Occupant {
            region,
            rect: Rect::around(center, footprint),
            unit: None,
        });
    }
    for contraption in &state.contraptions {
        // Non-colliding contraptions (shields and missiles) skip deployment collision.
        if !rules
            .contraption_kind(&contraption.type_name)
            .is_some_and(ContraptionKind::participates_in_deployment_collision)
        {
            continue;
        }
        if let Some(size) =
            resolve_contraption_type_in(rules, &contraption.type_name).and_then(|s| s.footprint)
        {
            placed.push(Occupant {
                region: territory.region_of(contraption.position),
                rect: Rect::around(local(contraption.position), size),
                unit: None,
            });
        }
    }
    placed
}

/// Whether moving unit `index` of `type_name` to `position` is permitted on
/// `map` for `red` holding `state`: its footprint must lie inside the target
/// region and overlap nothing in that region except the unit itself.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn unit_fits_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    red: bool,
    state: &SideState,
    index: i32,
    type_name: &str,
    position: Position,
    rotated: bool,
) -> bool {
    let territory = map.side_territory(red);
    let region = territory.region_of(position);
    let Some(size) = unit_size(rules, type_name, rotated, region) else {
        return false;
    };
    let rect = Rect::around(local(position), size);
    rect.within(bounds_in(territory, region))
        && !occupants_on_map(rules, map, red, state)
            .iter()
            .any(|other| {
                other.region == region && other.unit != Some(index) && other.rect.overlaps(rect)
            })
}

/// Whether a contraption of `type_name` can be placed at `position` on `map`
/// for `red` holding `state`.
#[must_use]
pub(crate) fn contraption_fits_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    red: bool,
    state: &SideState,
    type_name: &str,
    position: Position,
) -> bool {
    if !rules
        .contraption_kind(type_name)
        .is_some_and(ContraptionKind::participates_in_deployment_collision)
    {
        return true;
    }
    let Some(size) = resolve_contraption_type_in(rules, type_name).and_then(|spec| spec.footprint)
    else {
        return false;
    };
    let territory = map.side_territory(red);
    let region = territory.region_of(position);
    let rect = Rect::around(local(position), size);
    rect.within(bounds_in(territory, region))
        && !occupants_on_map(rules, map, red, state)
            .iter()
            .any(|other| other.region == region && other.rect.overlaps(rect))
}

/// Where a unit of `type_name` at `position` and `rotated` stands, in the
/// side's own frame on `map` for `red`, for a caller to keep clear.
#[must_use]
pub(crate) fn unit_rect_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    red: bool,
    type_name: &str,
    position: Position,
    rotated: bool,
) -> Option<Rect> {
    let size = unit_size(rules, type_name, rotated, map.region_of(red, position))?;
    Some(Rect::around(local(position), size))
}

/// The free grid position in `region` nearest its centre on `map`, for a unit
/// of `type_name` facing as `rotated` says, overlapping nothing standing there
/// but unit `ignore`, nor any of `avoid`; or nothing when the region has no
/// room.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn free_spot_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    state: &SideState,
    type_name: &str,
    rotated: bool,
    region: Region,
    red: bool,
    ignore: Option<i32>,
    avoid: &[Rect],
) -> Option<Position> {
    let size = unit_size(rules, type_name, rotated, region)?;
    let world = |rect: Rect| if red { rect.turned() } else { rect };
    let bound = world(bounds_in(map.side_territory(red), region));
    let taken: Vec<Rect> = occupants_on_map(rules, map, red, state)
        .into_iter()
        .filter(|other| other.region == region && (ignore.is_none() || other.unit != ignore))
        .map(|other| other.rect)
        .chain(avoid.iter().copied())
        .map(world)
        .collect();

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

/// Where a formation of `type_name` lands on `map` for `red` holding `state`.
#[must_use]
pub fn landing_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    state: &SideState,
    type_name: &str,
    red: bool,
) -> Option<Position> {
    free_spot_on_map(
        rules,
        map,
        state,
        type_name,
        false,
        Region::Main,
        red,
        None,
        &[],
    )
}

/// The board's rule on `map` as the placement [`super::transition::step_placing`]
/// asks for, on one side.
pub fn placement_on_map(
    rules: &CompiledRules,
    map: Standard1v1Map,
    red: bool,
) -> impl FnMut(&SideState, &str) -> Option<Position> + '_ {
    move |state, type_name| landing_on_map(rules, &map, state, type_name, red)
}
