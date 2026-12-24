//! 32x32 bitmask grid of 5-metre terrain cells.
//!
//! Circular terrain areas are quantized onto a world-aligned 5-metre lattice
//! using a radius-keyed circle template whose origin is snapped to the circle's
//! rounded lower corner. Overlap and cutout operations shift one grid's bitmask
//! rows into the other's local cell coordinates.

use mechcore_document::skill_effects::{
    GRID_TEMPLATE_ROWS, GridTemplate, circle_grid_template, grid_data,
};
use mechcore_mcfr::TerrainGridState;

use super::{q32_div, q32_mul};
use crate::{Error, Result};

/// Terrain grid cell size: 5 metres in Q32.32.
const GRID_SIZE: i64 = 5 << 32;
/// Maximum supported half-extent (16 cells = 80 metres); larger circles fail closed.
const MAX_SIZE_HALF: i64 = GRID_SIZE << 4;
/// Grid row count (32 rows of 32 cells).
const ROWS: usize = GRID_TEMPLATE_ROWS;

/// 32x32 terrain cell bitmask: origin of the first cell, active cell dimensions,
/// and bitmask rows where `rows[y]` stores cell `x` at bit `31 - x`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct GridBlock {
    position_x: i64,
    position_y: i64,
    size: (u32, u32),
    rows: [u32; ROWS],
}

/// A circle: its centre and radius, Q32.32 metres.
pub(in crate::fight) type Circle = (i64, i64, i64);

/// Returns whether a circle strictly overlaps an axis-aligned rectangle
/// (the rectangle's nearest point to the circle centre lies strictly inside).
fn circle_overlaps_rect((x, y, radius): Circle, (centre_x, centre_y, width, height): Rect) -> bool {
    let (half_width, half_height) = (q32_div(width, 2 << 32), q32_div(height, 2 << 32));
    let nearest_x = x.min(centre_x + half_width).max(centre_x - half_width);
    let nearest_y = y.min(centre_y + half_height).max(centre_y - half_height);
    let (dx, dy) = (nearest_x - x, nearest_y - y);
    q32_mul(dx, dx) + q32_mul(dy, dy) < q32_mul(radius, radius)
}

/// Returns whether two axis-aligned rectangles strictly overlap on both axes.
fn rects_overlap((ax, ay, aw, ah): Rect, (bx, by, bw, bh): Rect) -> bool {
    const HALF: i64 = 1 << 31;
    (ax - bx).abs() < q32_mul(aw + bw, HALF) && (ay - by).abs() < q32_mul(ah + bh, HALF)
}

/// Axis-aligned rectangle represented as `(center_x, center_y, width, height)` in Q32.32.
type Rect = (i64, i64, i64, i64);

impl GridBlock {
    /// Builds the local cell template for `radius` centred at `(r, r)`,
    /// marking every cell whose centre falls inside the circle.
    fn template(radius: i64) -> Result<Self> {
        let tmpl = circle_grid_template(radius).map_err(Error::new)?;
        Ok(Self {
            position_x: tmpl.position_x,
            position_y: tmpl.position_y,
            size: tmpl.size,
            rows: tmpl.rows,
        })
    }

    /// Places the circle's radius template onto the world 5-metre lattice.
    pub(in crate::fight) fn of_circle(circle: Circle) -> Result<Self> {
        let template = Self::template(circle.2)?;
        let (position_x, position_y, _) = grid_data(circle);
        Ok(Self {
            position_x,
            position_y,
            ..template
        })
    }

    /// Constructs a circle grid masked to retain only the cells present in
    /// `recorded`.
    pub(in crate::fight) fn of_circle_holding(circle: Circle, recorded: &[u32]) -> Result<Self> {
        let mut grid = Self::of_circle(circle)?;
        let mut held = [0_u32; ROWS];
        for (x, row) in recorded.iter().enumerate().take(ROWS) {
            for (y, held) in held.iter_mut().enumerate() {
                if row & (1 << y) != 0 {
                    *held |= 1 << (31 - x);
                }
            }
        }
        for (row, held) in grid.rows.iter_mut().zip(held) {
            *row &= held;
        }
        Ok(grid)
    }

    /// Bounding rectangle of the active cell region in world Q32.32 coordinates.
    fn bounds(&self) -> Rect {
        let width = q32_mul(i64::from(self.size.0) << 32, GRID_SIZE);
        let height = q32_mul(i64::from(self.size.1) << 32, GRID_SIZE);
        (
            self.position_x + width / 2,
            self.position_y + height / 2,
            width,
            height,
        )
    }

    /// Shifts `target`'s cell bitmask into `self`'s local cell coordinate
    /// space. Horizontal bit shifts wrap modulo 32 (5-bit mask).
    fn convert_to_local(&self, target: &mut Self) {
        let cells = |from: i64, to: i64| q32_div(to - from, GRID_SIZE) >> 32;
        let dx = cells(self.position_x, target.position_x);
        let shift = u32::try_from(dx.unsigned_abs() & 31).unwrap_or_default();
        for row in &mut target.rows {
            *row = if dx < 0 { *row << shift } else { *row >> shift };
        }
        let dy = cells(self.position_y, target.position_y);
        let shifted = target.rows;
        for (index, row) in target.rows.iter_mut().enumerate() {
            let from = i64::try_from(index).unwrap_or_default() - dy;
            *row = usize::try_from(from)
                .ok()
                .and_then(|from| shifted.get(from))
                .copied()
                .unwrap_or(0);
        }
    }

    /// A circle's grid shifted onto this one's cells, when the circle comes
    /// near enough to have any.
    fn local_circle(&self, circle: Circle) -> Result<Option<Self>> {
        if !circle_overlaps_rect(circle, self.bounds()) {
            return Ok(None);
        }
        // Q32.32 comparison with 43-raw-unit epsilon tolerance.
        if circle.2.saturating_add(43) >= MAX_SIZE_HALF {
            return Err(Error::new(
                "a circle of 80 metres or more meets a terrain's grid, which is not read"
                    .to_owned(),
            ));
        }
        let mut target = Self::of_circle(circle)?;
        self.convert_to_local(&mut target);
        Ok(Some(target))
    }

    /// Clears all cells covered by `circle`'s grid and returns whether any
    /// cell was cleared.
    pub(in crate::fight) fn disable(&mut self, circle: Circle) -> Result<bool> {
        let mut changed = false;
        if let Some(target) = self.local_circle(circle)? {
            for (row, cut) in self.rows.iter_mut().zip(target.rows) {
                let before = *row;
                *row &= !cut;
                changed |= *row != before;
            }
        }
        Ok(changed)
    }

    /// Returns whether no cells remain set across all rows.
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.rows.iter().all(|&row| row == 0)
    }

    /// Returns whether `circle`'s quantized grid shares at least one set cell
    /// with `self`.
    pub(in crate::fight) fn overlaps(&self, circle: Circle) -> Result<bool> {
        Ok(self.local_circle(circle)?.is_some_and(|target| {
            self.rows
                .iter()
                .zip(target.rows)
                .any(|(row, other)| row & other != 0)
        }))
    }

    /// Returns whether two quantized grids share at least one set cell.
    pub(in crate::fight) fn overlaps_grid(&self, other: &Self) -> bool {
        if !rects_overlap(self.bounds(), other.bounds()) {
            return false;
        }
        let mut target = *other;
        self.convert_to_local(&mut target);
        self.rows
            .iter()
            .zip(target.rows)
            .any(|(row, other)| row & other != 0)
    }

    /// Converts the grid to MCFR recording format (transposed so row `i`
    /// stores cell `(i, j)` at bit `j`).
    pub(in crate::fight) fn recorded(&self) -> TerrainGridState {
        let rows = GridTemplate {
            position_x: self.position_x,
            position_y: self.position_y,
            size: self.size,
            rows: self.rows,
        }
        .recorded_rows();
        TerrainGridState {
            origin_x: self.position_x,
            origin_y: self.position_y,
            size_x: self.size.0,
            size_y: self.size.1,
            rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oil_is_twelve_cells_across() {
        let grid = GridBlock::of_circle((-60 << 32, -40 << 32, 30 << 32)).unwrap();
        let recorded = grid.recorded();
        assert_eq!((recorded.size_x, recorded.size_y), (12, 12));
        assert_eq!(
            (recorded.origin_x, recorded.origin_y),
            ((-875 << 32) / 10, (-675 << 32) / 10)
        );
        assert_eq!(recorded.rows[0], 0b0000_1111_0000);
    }
}
