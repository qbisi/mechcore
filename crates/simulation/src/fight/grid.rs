//! `GridBlockInt`: a terrain cut into five-metre cells, as a battlefield
//! shield leaves it.
//!
//! A circle's cells are a template the build caches by radius
//! (`FightCacheData.GetGridBlockInt`): the cells of a circle centred at
//! `(r, r)` whose centre the circle contains. A grid of the circle where it
//! stands is that template placed on the world's five-metre lattice
//! (`GridBlockInt.Create`), its first cell where `CalculateGridDataForCheck`
//! rounds the circle's lower corner to. Comparing two grids shifts one into
//! the other's cells (`ConvertToLocalSpace`). `docs/rules/terrain.md` states
//! the rule.

use mechcore_document::skill_effects::{
    GRID_TEMPLATE_ROWS, GridTemplate, circle_grid_template, grid_data,
};
use mechcore_mcfr::TerrainGridState;

use super::{q32_div, q32_mul};
use crate::{Error, Result};

/// `RangeItemEffectLayerGrid.gridSize`, five metres.
const GRID_SIZE: i64 = 5 << 32;
/// `GridBlockInt.MAX_SIZE_HALF`: sixteen cells. A circle this wide or wider
/// is compared as a `GridBlockLong`, which is not read.
const MAX_SIZE_HALF: i64 = GRID_SIZE << 4;
/// A grid's 32 rows of 32 cells.
const ROWS: usize = GRID_TEMPLATE_ROWS;

/// A `GridBlockInt`: the centre of its first cell, its size in cells, and its
/// rows, `grids[y]` holding cell `x` at bit `31 - x`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct GridBlock {
    position_x: i64,
    position_y: i64,
    size: (u32, u32),
    rows: [u32; ROWS],
}

/// A circle: its centre and radius, Q32.32 metres.
pub(in crate::fight) type Circle = (i64, i64, i64);

/// `FightRange.Overlaps` of a circle and a rectangle: the rectangle's point
/// nearest the circle's centre strictly inside the circle.
fn circle_overlaps_rect((x, y, radius): Circle, (centre_x, centre_y, width, height): Rect) -> bool {
    let (half_width, half_height) = (q32_div(width, 2 << 32), q32_div(height, 2 << 32));
    let nearest_x = x.min(centre_x + half_width).max(centre_x - half_width);
    let nearest_y = y.min(centre_y + half_height).max(centre_y - half_height);
    let (dx, dy) = (nearest_x - x, nearest_y - y);
    q32_mul(dx, dx) + q32_mul(dy, dy) < q32_mul(radius, radius)
}

/// `RectRange.Overlaps(RectRange)`: strict overlap on both axes.
fn rects_overlap((ax, ay, aw, ah): Rect, (bx, by, bw, bh): Rect) -> bool {
    const HALF: i64 = 1 << 31;
    (ax - bx).abs() < q32_mul(aw + bw, HALF) && (ay - by).abs() < q32_mul(ah + bh, HALF)
}

/// A `RectRange`: its centre and its size.
type Rect = (i64, i64, i64, i64);

impl GridBlock {
    /// `GridBlockInt..ctor`, the template `FightCacheData` keeps for a
    /// radius: the circle centred at `(r, r)`, each cell set whose centre it
    /// contains, and the size the set cells span.
    fn template(radius: i64) -> Result<Self> {
        let tmpl = circle_grid_template(radius).map_err(Error::new)?;
        Ok(Self {
            position_x: tmpl.position_x,
            position_y: tmpl.position_y,
            size: tmpl.size,
            rows: tmpl.rows,
        })
    }

    /// `FightCacheData.GetGridBlockInt` then `GridBlockInt.Create`: the
    /// template of a circle's radius, placed where the circle stands.
    pub(in crate::fight) fn of_circle(circle: Circle) -> Result<Self> {
        let template = Self::template(circle.2)?;
        let (position_x, position_y, _) = grid_data(circle);
        Ok(Self {
            position_x,
            position_y,
            ..template
        })
    }

    /// The grid a recording's rows leave of a circle's
    /// (`GridBlockInt.Sync`): its cells the recording does not hold go.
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

    /// `GridBlockInt.CalculateBounds`.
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

    /// `GridBlockInt.ConvertToLocalSpace`: `target`'s cells shifted onto
    /// this grid's. A column shift is masked to five bits, as C#'s is.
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
        // `FPoint.op_GreaterThanOrEqual`, which counts 43 raw short as equal.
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

    /// `GridBlockInt.TryDisableGrid`: the cells a circle's own grid covers
    /// go, and whether any did.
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

    /// Whether no cell is left, every row of `grids` zero.
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.rows.iter().all(|&row| row == 0)
    }

    /// `GridBlockInt.Overlaps` of a circle: whether the circle's own grid
    /// shares a cell with this one.
    pub(in crate::fight) fn overlaps(&self, circle: Circle) -> Result<bool> {
        Ok(self.local_circle(circle)?.is_some_and(|target| {
            self.rows
                .iter()
                .zip(target.rows)
                .any(|(row, other)| row & other != 0)
        }))
    }

    /// `GridBlockInt.Overlaps(GridBlockInt)`: whether two grids share a set cell.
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

    /// The grid as a recording reads it: the native rows taken as columns,
    /// so its row `i` holds cell `(i, j)` at bit `j`.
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
