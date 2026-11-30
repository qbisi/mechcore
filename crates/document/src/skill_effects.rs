//! Shared native battle-skill timing, scatter, oil grid mask, and `expanded`
//! `sub_effects` expansion.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::fixed::{
    C0_1_RAW, LOGIC_DELTA_RAW, clamp_magnitude_q32_raw, fpcs_sqrt_fastest, fpoint_less_or_equal,
    native_q32_magnitude, q32_div, q32_mul, q32_to_f64_rounded,
};
use crate::layout::{OilArea, Position, STICKY_OIL_BOMB_SKILL};
use crate::r#match::{PanelSkill, SkillTarget};
use crate::random::GrRandom;

const DEFAULT_EFFECTS: &str = include_str!("../../../config/commander_skill_effects.yaml");
const GRID_SIZE: i64 = 5 << 32;
const GRID_HALF_SIZE: i64 = GRID_SIZE / 2;
/// Native `GridBlockInt` row count (`32 × 32` five-metre cells).
pub const GRID_TEMPLATE_ROWS: usize = 32;
const FLOAT_TOLERANCE: f64 = 1e-3;

#[derive(Debug, Deserialize)]
struct EffectsTable {
    schema: String,
    buff_skills: Vec<BuffRow>,
    damage_skills: Vec<DamageRow>,
    terrain_skills: Vec<TerrainRow>,
}

#[derive(Debug, Deserialize)]
struct BuffRow {
    id: i32,
    effect_range_type: i32,
    start_time: i64,
    effect_range: i64,
    sub_effect_move_speed: i64,
    sub_effect_move_time: i64,
}

#[derive(Debug, Deserialize)]
struct DamageRow {
    id: i32,
    effect_range_type: i32,
    start_time: i64,
    effect_range: i64,
    sub_effect_move_speed: i64,
    sub_effect_move_time: i64,
    sub_effect_count: u32,
    sub_effect_range: i64,
    sub_effect_interval_time: i64,
}

#[derive(Debug, Deserialize)]
struct TerrainRow {
    id: i32,
    effect_range_type: i32,
    start_time: i64,
    sub_effect_range: i64,
    sub_effect_move_speed: i64,
    sub_effect_move_time: i64,
    sub_effect_count: u32,
    sub_effect_interval_time: i64,
}

#[derive(Debug, Clone, Copy)]
enum ScatterSpec {
    Point,
    RandomCircle { radius_q32: i64 },
    Line,
}

#[derive(Debug, Clone, Copy)]
struct ExpandableSkillSpec {
    positions: usize,
    scatter: ScatterSpec,
    radius_q32: i64,
    start_time: i64,
    move_time: i64,
    move_speed: i64,
    interval_time: i64,
    count: u32,
}

fn effects_table() -> Result<&'static EffectsTable, String> {
    static TABLE: OnceLock<Result<EffectsTable, String>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            let table: EffectsTable = serde_yaml::from_str(DEFAULT_EFFECTS)
                .map_err(|e| format!("cannot read commander_skill_effects.yaml: {e}"))?;
            if table.schema != "mechcore.commander_skill_effects" {
                return Err(format!(
                    "commander skill table declares schema {:?}",
                    table.schema
                ));
            }
            Ok(table)
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn expandable_skill_spec(skill_id: i32) -> Result<Option<ExpandableSkillSpec>, String> {
    let table = effects_table()?;
    if let Some(row) = table.buff_skills.iter().find(|r| r.id == skill_id) {
        if row.effect_range_type != 0 {
            return Err(format!(
                "buff skill {skill_id} has unsupported range type {}",
                row.effect_range_type
            ));
        }
        return Ok(Some(ExpandableSkillSpec {
            positions: 1,
            scatter: ScatterSpec::Point,
            radius_q32: row.effect_range,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
            interval_time: 0,
            count: 1,
        }));
    }
    if let Some(row) = table.damage_skills.iter().find(|r| r.id == skill_id) {
        let (positions, scatter) = match row.effect_range_type {
            0 => (1, ScatterSpec::Point),
            1 => (2, ScatterSpec::Line),
            2 => (
                1,
                ScatterSpec::RandomCircle {
                    radius_q32: row.effect_range.saturating_sub(row.sub_effect_range),
                },
            ),
            other => {
                return Err(format!(
                    "damage skill {skill_id} has unsupported range type {other}"
                ));
            }
        };
        return Ok(Some(ExpandableSkillSpec {
            positions,
            scatter,
            radius_q32: row.sub_effect_range,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
            interval_time: row.sub_effect_interval_time,
            count: row.sub_effect_count.max(1),
        }));
    }
    if let Some(row) = table.terrain_skills.iter().find(|r| r.id == skill_id) {
        if row.effect_range_type != 1 {
            return Err(format!(
                "terrain skill {skill_id} has unsupported range type {}",
                row.effect_range_type
            ));
        }
        return Ok(Some(ExpandableSkillSpec {
            positions: 2,
            scatter: ScatterSpec::Line,
            radius_q32: row.sub_effect_range,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
            interval_time: row.sub_effect_interval_time,
            count: row.sub_effect_count.max(1),
        }));
    }
    Ok(None)
}

/// Returns whether a released commander skill expands into `sub_effects`
/// (the 14 strike, buff, and terrain skills).
///
/// # Errors
///
/// Returns an error if the embedded skill effects table fails validation.
pub fn is_expandable_release_skill(skill_id: i32) -> Result<bool, String> {
    Ok(expandable_skill_spec(skill_id)?.is_some())
}

/// `CalculateAttackPositions`' line: the `step`th of `count` points
/// `length / (count - 1)` apart from `from` towards `to`, the way there
/// clamped to its distance, so the last falls a fraction of a millimetre off
/// `to`.
#[must_use]
pub fn line_point(
    (x_q32, z_q32): (i64, i64),
    (to_x, to_z): (i64, i64),
    count: i64,
    step: i64,
) -> (i64, i64) {
    let (dx, dz) = (to_x.saturating_sub(x_q32), to_z.saturating_sub(z_q32));
    let spacing = q32_div(native_q32_magnitude(dx, dz), (count - 1).max(1) << 32);
    let (ox, oz) = clamp_magnitude_q32_raw(dx, dz, q32_mul(spacing, step << 32));
    (x_q32.saturating_add(ox), z_q32.saturating_add(oz))
}

/// Draws one random-circle sub-effect offset `(across, along)` in Q32.32
/// world metres from the team's `GrRandom` stream.
///
/// # Errors
///
/// Returns an error when `radius_q32` is too small to draw a non-empty range.
pub fn random_circle_offset(random: &mut GrRandom, radius_q32: i64) -> Result<(i64, i64), String> {
    let across = random
        .next_fix_in_range(radius_q32, 10, C0_1_RAW)
        .ok_or_else(|| String::from("a random circle has no radius"))?;
    let room =
        fpcs_sqrt_fastest(q32_mul(radius_q32, radius_q32).saturating_sub(q32_mul(across, across)));
    let along = random.next_fix_in_range(room, 10, C0_1_RAW).unwrap_or(0);
    Ok((across, along))
}

/// Converts a row's Q32.32 seconds into native whole ticks.
///
/// # Errors
///
/// Returns an error when the quotient overflows `i64`.
pub fn skill_ticks(seconds_raw: i64) -> Result<i64, String> {
    let scaled = u128::from(seconds_raw.unsigned_abs()) << 32;
    let divisor = u128::from(LOGIC_DELTA_RAW.unsigned_abs());
    let magnitude = scaled / divisor + u128::from((scaled % divisor) * 2 >= divisor);
    let magnitude = i128::try_from(magnitude).unwrap_or(i128::MAX);
    let quotient = if seconds_raw < 0 {
        -magnitude
    } else {
        magnitude
    };
    i64::try_from(quotient >> 32)
        .map_err(|_| format!("a battle skill time of {seconds_raw} is not a tick count"))
}

/// Returns the tick on which the first sub-effect of a `CSRC_Common` skill lands.
///
/// # Errors
///
/// Returns an error if timing arithmetic overflows or lands before tick 1.
pub fn skill_lands_on(start_raw: i64, move_time_raw: i64, speed_raw: i64) -> Result<u64, String> {
    let prepare = (skill_ticks(start_raw)? - skill_ticks(move_time_raw)?).max(1);
    let falls = if speed_raw == 0 {
        1
    } else {
        let height = q32_mul(speed_raw, start_raw.min(move_time_raw));
        let step = q32_mul(speed_raw, LOGIC_DELTA_RAW);
        (height + step - 1) / step
    };
    u64::try_from(prepare + 1 + falls)
        .map_err(|_| String::from("a battle skill lands before the fight begins"))
}

/// Returns `(lands_on, later_ticks)` for every sub-effect of a skill row.
///
/// # Errors
///
/// Returns an error when landing ticks are invalid or negative.
pub fn skill_schedule_landings(
    start_time: i64,
    move_time: i64,
    move_speed: i64,
    interval_time: i64,
    count: u32,
) -> Result<Vec<(u64, u64)>, String> {
    let first_lands = skill_lands_on(start_time, move_time, move_speed)?;
    let (start, interval, move_ticks) = (
        skill_ticks(start_time)?,
        skill_ticks(interval_time)?,
        skill_ticks(move_time)?,
    );
    let entered = skill_ticks(start_time.saturating_sub(move_time))?;
    let mut update = 0_i64;
    let mut landings = Vec::with_capacity(usize::try_from(count.max(1)).unwrap_or(1));
    for activated in 0..i64::from(count.max(1)) {
        update = if move_time == 0 {
            update + 1
        } else {
            (update + 1).max(start + interval * activated - move_ticks - entered)
        };
        let later = u64::try_from(update - 1)
            .map_err(|_| String::from("a sub-effect is activated before the first"))?;
        landings.push((first_lands + later, later));
    }
    Ok(landings)
}

fn round_to_int(value: i64) -> i64 {
    let (whole, fraction) = (value >> 32, value & 0xFFFF_FFFF);
    match fraction.cmp(&0x8000_0000) {
        std::cmp::Ordering::Less => whole,
        std::cmp::Ordering::Greater => whole + 1,
        std::cmp::Ordering::Equal => whole + (whole & 1),
    }
}

/// Native `GridBlockInt` cell template produced by `FightCacheData.GetGridBlockInt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridTemplate {
    pub position_x: i64,
    pub position_y: i64,
    pub size: (u32, u32),
    pub rows: [u32; GRID_TEMPLATE_ROWS],
}

impl GridTemplate {
    /// Converts native rows into recorded `(x, y)` column bitmasks (`rows[x]` holds cell `y` at bit `y`).
    #[must_use]
    pub fn recorded_rows(&self) -> Vec<u32> {
        let mut rows = vec![0_u32; usize::try_from(self.size.1).unwrap_or_default()];
        for (x, column) in self
            .rows
            .iter()
            .copied()
            .enumerate()
            .take(usize::try_from(self.size.0).unwrap_or_default())
        {
            for (y, row) in rows.iter_mut().enumerate() {
                if column & (1 << (31 - y)) != 0 {
                    *row |= 1 << x;
                }
            }
        }
        rows
    }
}

/// `GridBlockInt.CalculateGridDataForCheck`: lower-corner cell centre and lattice span.
#[must_use]
pub fn grid_data((x, y, radius): (i64, i64, i64)) -> (i64, i64, usize) {
    let corner = |centre: i64| {
        q32_mul(
            round_to_int(q32_div(centre.saturating_sub(radius), GRID_SIZE)) << 32,
            GRID_SIZE,
        )
        .saturating_add(GRID_HALF_SIZE)
    };
    let count = (q32_div(radius.saturating_mul(2), GRID_SIZE) + (1 << 32)) >> 32;
    (
        corner(x),
        corner(y),
        usize::try_from(count).unwrap_or_default(),
    )
}

/// `GridBlockInt..ctor`: builds the native five-metre lattice template for a circle radius (`Q32.32`).
///
/// # Errors
///
/// Returns an error if the circle spans more than 32 five-metre cells.
pub fn circle_grid_template(radius_q32: i64) -> Result<GridTemplate, String> {
    let (position_x, position_y, count) = grid_data((radius_q32, radius_q32, radius_q32));
    if count > GRID_TEMPLATE_ROWS {
        return Err("a terrain wider than a grid's 32 cells is not read".to_owned());
    }
    let mut grid = GridTemplate {
        position_x,
        position_y,
        size: (0, 0),
        rows: [0; GRID_TEMPLATE_ROWS],
    };
    for (y, row) in grid.rows.iter_mut().enumerate().take(count) {
        let cell_y = position_y + (i64::try_from(y).unwrap_or_default() << 32) * 5;
        let mut any = false;
        for x in 0..count {
            let cell_x = position_x + (i64::try_from(x).unwrap_or_default() << 32) * 5;
            if fpoint_less_or_equal(
                native_q32_magnitude(cell_x - radius_q32, cell_y - radius_q32),
                radius_q32,
            ) {
                *row |= 1 << (31 - x);
                grid.size.0 = grid.size.0.max(u32::try_from(x).unwrap_or_default());
                any = true;
            }
        }
        if any {
            grid.size.1 = grid.size.1.max(u32::try_from(y).unwrap_or_default());
        }
    }
    grid.size = (grid.size.0 + 1, grid.size.1 + 1);
    Ok(grid)
}

/// Returns the recorded-format cell bitmask `[x]` -> bit `y` for a circle radius (`Q32.32`).
///
/// # Errors
///
/// Returns an error if the circle spans more than 32 five-metre cells.
pub fn oil_circle_template_mask(radius_q32: i64) -> Result<Vec<u32>, String> {
    Ok(circle_grid_template(radius_q32)?.recorded_rows())
}

/// Computes the surviving cell coverage `[0.0, 1.0]` of a standing terrain point
/// against the native template for `radius_q32` (`[]` means full unclipped circle `1.0`).
///
/// # Errors
///
/// Returns an error if the radius template cannot be built or `rows` length mismatches the template.
#[allow(
    clippy::cast_precision_loss,
    reason = "coverage is reported as a rounded f64 ratio in [0.0, 1.0]"
)]
pub fn standing_oil_coverage(radius_q32: i64, rows: &[u32]) -> Result<f64, String> {
    if rows.is_empty() {
        return Ok(1.0);
    }
    let template = oil_circle_template_mask(radius_q32)?;
    if rows.len() != template.len() {
        return Err(format!(
            "standing oil grid_rows length {} does not match {}-row template for radius {}",
            rows.len(),
            template.len(),
            q32_to_f64_rounded(radius_q32)
        ));
    }
    let total: u32 = template.iter().map(|col| col.count_ones()).sum();
    if total == 0 {
        return Ok(0.0);
    }
    let active: u32 = template
        .iter()
        .zip(rows)
        .map(|(tmpl, row)| (*tmpl & *row).count_ones())
        .sum();
    let ratio = f64::from(active) / f64::from(total);
    let rounded = (ratio * 10_000.0).round() / 10_000.0;
    Ok(if rounded == 0.0 { 0.0 } else { rounded })
}

fn deserialize_present_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    f64::deserialize(deserializer).map(Some)
}

/// Local-frame 2D coordinate for an expanded battle-skill sub-effect.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExpandedPosition {
    pub x: f64,
    pub y: f64,
}

/// Expanded read-only sub-effect entry emitted in `expanded` state documents.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExpandedSubEffect {
    pub tick: u64,
    pub position: ExpandedPosition,
    pub radius: f64,
    #[serde(
        default,
        deserialize_with = "deserialize_present_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub coverage: Option<f64>,
}

fn to_world_q32(pos: Position, team: u32) -> (i64, i64) {
    let (lx, lz) = (i64::from(pos.x), i64::from(pos.y));
    if team == 0 {
        (lx << 32, lz << 32)
    } else {
        (-lx << 32, -lz << 32)
    }
}

fn world_to_local_expanded((east_q32, north_q32): (i64, i64), team: u32) -> ExpandedPosition {
    let (local_east, local_north) = if team == 0 {
        (east_q32, north_q32)
    } else {
        (east_q32.saturating_neg(), north_q32.saturating_neg())
    };
    ExpandedPosition {
        x: q32_to_f64_rounded(local_east),
        y: q32_to_f64_rounded(local_north),
    }
}

/// World-coordinate scatter dispatch shared with `Simulation::place_sub_effects`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScatterKind {
    Point,
    RandomCircle { radius_q32: i64 },
    Line { to_world: (i64, i64) },
}

/// Computes one sub-effect's world `(x_q32, z_q32)` position according to `scatter`,
/// consuming `next_random` only for `ScatterKind::RandomCircle`.
///
/// # Errors
///
/// Returns an error if drawing from the team random stream fails.
pub fn place_sub_effect_position<'r, F>(
    origin_world: (i64, i64),
    scatter: ScatterKind,
    count: i64,
    step: i64,
    next_random: F,
) -> Result<(i64, i64), String>
where
    F: FnOnce() -> Result<&'r mut GrRandom, String>,
{
    Ok(match scatter {
        ScatterKind::Point => origin_world,
        ScatterKind::RandomCircle { radius_q32 } => {
            let (across, along) = random_circle_offset(next_random()?, radius_q32)?;
            (
                origin_world.0.saturating_add(across),
                origin_world.1.saturating_add(along),
            )
        }
        ScatterKind::Line { to_world } => line_point(origin_world, to_world, count, step),
    })
}

/// Expands all expandable combat `battle_skills[].release` entries on one side
/// into `sub_effects` in owning-side local coordinates, consuming `GrRandom::team_stream(round, team)`
/// strictly in ascending `release.order`.
///
/// Returns a vector parallel to `skills` (`None` for non-combat or non-expandable slots).
///
/// # Errors
///
/// Returns an error if `round < 1` when combat releases exist, if target positions
/// are invalid for the skill, or if native scheduling fails.
pub fn expand_side_releases(
    round: i32,
    team: u32,
    skills: &[PanelSkill],
) -> Result<Vec<Option<Vec<ExpandedSubEffect>>>, String> {
    let mut ordered: Vec<(i32, usize, i32, &[Position])> = Vec::new();
    for (slot_idx, skill) in skills.iter().enumerate() {
        let Some(release) = &skill.release else {
            continue;
        };
        let Some(order) = release.order else {
            continue;
        };
        if let SkillTarget::Area(positions) = &release.target {
            ordered.push((order, slot_idx, skill.id, positions.as_slice()));
        }
    }
    ordered.sort_by_key(|(order, slot_idx, _, _)| (*order, *slot_idx));
    let releases: Vec<(usize, i32, &[Position])> = ordered
        .into_iter()
        .map(|(_, slot_idx, id, positions)| (slot_idx, id, positions))
        .collect();
    expand_ordered_releases(round, team, skills.len(), &releases)
}

/// Expands all expandable `battle_skills` release entries on one `layout` / `fight` side
/// into `sub_effects` in owning-side local coordinates, consuming `GrRandom::team_stream(round, team)`
/// in declaration release order.
///
/// Returns a vector parallel to `entries` (`None` for standing entries and non-expandable releases).
///
/// # Errors
///
/// Returns an error if `round < 1` when combat releases exist, if a battle-skill name is unknown,
/// if release positions are invalid for the skill, or if native scheduling fails.
pub fn expand_layout_releases(
    round: i32,
    team: u32,
    entries: &[crate::layout::BattleSkillEntry],
) -> Result<Vec<Option<Vec<ExpandedSubEffect>>>, String> {
    let mut releases: Vec<(usize, i32, &[Position])> = Vec::new();
    for (slot_idx, entry) in entries.iter().enumerate() {
        let crate::layout::BattleSkillEntry::Release(release) = entry else {
            continue;
        };
        let skill_id = crate::catalog::resolve_battle_skill_type(&release.type_name)
            .ok_or_else(|| format!("battle skill type {:?} is unknown", release.type_name))?
            .commander_skill_id;
        releases.push((slot_idx, skill_id, release.positions.as_slice()));
    }
    expand_ordered_releases(round, team, entries.len(), &releases)
}

fn expand_ordered_releases(
    round: i32,
    team: u32,
    total_len: usize,
    ordered: &[(usize, i32, &[Position])],
) -> Result<Vec<Option<Vec<ExpandedSubEffect>>>, String> {
    let mut out = vec![None; total_len];
    if ordered.is_empty() {
        return Ok(out);
    }
    let round_u32 = u32::try_from(round)
        .ok()
        .filter(|&r| r >= 1)
        .ok_or_else(|| format!("expanded battle skill releases require round >= 1, got {round}"))?;
    let mut team_random = GrRandom::team_stream(round_u32, team);

    for &(slot_idx, skill_id, positions) in ordered {
        let Some(spec) = expandable_skill_spec(skill_id)? else {
            continue;
        };
        if positions.len() != spec.positions {
            return Err(format!(
                "battle skill {skill_id} expects {} release positions, got {}",
                spec.positions,
                positions.len()
            ));
        }
        let origin_world = to_world_q32(positions[0], team);
        let scatter = match spec.scatter {
            ScatterSpec::Point => ScatterKind::Point,
            ScatterSpec::RandomCircle { radius_q32 } => ScatterKind::RandomCircle { radius_q32 },
            ScatterSpec::Line => ScatterKind::Line {
                to_world: to_world_q32(positions[1], team),
            },
        };
        let landings = skill_schedule_landings(
            spec.start_time,
            spec.move_time,
            spec.move_speed,
            spec.interval_time,
            spec.count,
        )?;
        let radius = q32_to_f64_rounded(spec.radius_q32);
        let count_i64 = i64::try_from(landings.len()).unwrap_or(i64::MAX);
        let mut expanded = Vec::with_capacity(landings.len());
        for (step, (tick, _)) in landings.into_iter().enumerate() {
            let (wx, wz) = place_sub_effect_position(
                origin_world,
                scatter,
                count_i64,
                i64::try_from(step).unwrap_or(i64::MAX),
                || Ok(&mut team_random),
            )?;
            expanded.push(ExpandedSubEffect {
                tick,
                position: world_to_local_expanded((wx, wz), team),
                radius,
                coverage: None,
            });
        }
        out[slot_idx] = Some(expanded);
    }
    Ok(out)
}

/// Expands a standing `sticky_oil_bomb` entry into its surviving sub-effects
/// in owning-side local coordinates (`tick: 0`, `radius: 30.0`, `coverage`).
///
/// # Errors
///
/// Returns an error if `oil.control_points` does not hold two points or `oil.grid_rows`
/// violates the standing-oil mask contract.
pub fn expand_standing_oil(team: u32, oil: &OilArea) -> Result<Vec<ExpandedSubEffect>, String> {
    let table = effects_table()?;
    let row = table
        .terrain_skills
        .iter()
        .find(|r| r.id == STICKY_OIL_BOMB_SKILL)
        .ok_or_else(|| {
            String::from("sticky_oil_bomb is missing from commander_skill_effects.yaml")
        })?;
    let [from, to] = oil.control_points.as_slice() else {
        return Err(format!(
            "standing sticky_oil_bomb expects 2 control_points, got {}",
            oil.control_points.len()
        ));
    };
    crate::compile::validate_grid_rows("standing sticky_oil_bomb", &oil.grid_rows)?;
    let count = row.sub_effect_count.max(1);
    let count_i64 = i64::from(count);
    let from_world = to_world_q32(*from, team);
    let to_world = to_world_q32(*to, team);
    let radius = q32_to_f64_rounded(row.sub_effect_range);

    let points: Vec<(u32, f64)> = if oil.grid_rows.is_empty() {
        (0..count).map(|idx| (idx, 1.0)).collect()
    } else {
        let mut items = Vec::with_capacity(oil.grid_rows.len());
        for (&idx, rows) in &oil.grid_rows {
            if idx >= count {
                return Err(format!(
                    "standing sticky_oil_bomb point index {idx} out of range 0..{count}"
                ));
            }
            items.push((idx, standing_oil_coverage(row.sub_effect_range, rows)?));
        }
        items
    };

    let mut out = Vec::with_capacity(points.len());
    for (idx, coverage) in points {
        let (wx, wz) = line_point(from_world, to_world, count_i64, i64::from(idx));
        out.push(ExpandedSubEffect {
            tick: 0,
            position: world_to_local_expanded((wx, wz), team),
            radius,
            coverage: Some(coverage),
        });
    }
    Ok(out)
}

fn check_close(actual: f64, expected: f64, label: &str) -> Result<(), String> {
    if !actual.is_finite() || (actual - expected).abs() > FLOAT_TOLERANCE {
        return Err(format!(
            "{label} mismatch: expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

/// Validates a parsed `sub_effects` array against the engine's deterministic expansion.
///
/// # Errors
///
/// Returns an error on count mismatch, tick mismatch, unexpected or missing `coverage`,
/// out-of-range coverage, non-finite floats, or numeric drift exceeding `1e-3`.
pub fn validate_sub_effects(
    expected: &[ExpandedSubEffect],
    actual: &[ExpandedSubEffect],
    context: &str,
) -> Result<(), String> {
    if actual.len() != expected.len() {
        return Err(format!(
            "{context} sub_effects count mismatch: expected {}, got {}",
            expected.len(),
            actual.len()
        ));
    }
    for (idx, (exp, act)) in expected.iter().zip(actual).enumerate() {
        if act.tick != exp.tick {
            return Err(format!(
                "{context} sub_effects[{idx}] tick mismatch: expected {}, got {}",
                exp.tick, act.tick
            ));
        }
        check_close(
            act.position.x,
            exp.position.x,
            &format!("{context} sub_effects[{idx}].position.x"),
        )?;
        check_close(
            act.position.y,
            exp.position.y,
            &format!("{context} sub_effects[{idx}].position.y"),
        )?;
        check_close(
            act.radius,
            exp.radius,
            &format!("{context} sub_effects[{idx}].radius"),
        )?;
        match (exp.coverage, act.coverage) {
            (None, None) => {}
            (None, Some(_)) => {
                return Err(format!(
                    "{context} sub_effects[{idx}] must not carry coverage"
                ));
            }
            (Some(_), None) => {
                return Err(format!("{context} sub_effects[{idx}] is missing coverage"));
            }
            (Some(ec), Some(ac)) => {
                if !ac.is_finite() || !(0.0..=1.0).contains(&ac) {
                    return Err(format!(
                        "{context} sub_effects[{idx}].coverage out of [0, 1] range: {ac}"
                    ));
                }
                check_close(ac, ec, &format!("{context} sub_effects[{idx}].coverage"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grbr::rotate_oil_grid_rows;
    use crate::layout::Standing;
    use crate::r#match::Release;
    use std::collections::BTreeMap;

    fn panel_area(index: i32, id: i32, order: Option<i32>, positions: Vec<Position>) -> PanelSkill {
        PanelSkill {
            index,
            id,
            cooldown: 0,
            standing: Vec::new(),
            release: Some(Release {
                order,
                target: SkillTarget::Area(positions),
            }),
        }
    }

    #[test]
    fn oil_template_mask_has_112_cells_and_symmetric_coverage() {
        let radius_q32 = 30 << 32;
        let mask = oil_circle_template_mask(radius_q32).unwrap();
        let total: u32 = mask.iter().map(|col| col.count_ones()).sum();
        assert_eq!(total, 112);
        assert_eq!(standing_oil_coverage(radius_q32, &[]).unwrap(), 1.0);
        assert!((standing_oil_coverage(radius_q32, &mask).unwrap() - 1.0).abs() < 1e-6);

        let partial = vec![0x00ff_u32, 0x0f0f, 0x00ff, 0x0fff, 0, 0, 0, 0, 0, 0, 0, 0];
        let rotated = rotate_oil_grid_rows(&partial);
        assert_eq!(
            standing_oil_coverage(radius_q32, &partial).unwrap(),
            standing_oil_coverage(radius_q32, &rotated).unwrap()
        );
    }

    #[test]
    fn expands_all_14_release_skills_and_skips_non_expandable() {
        let expected_counts = [
            (200_001, 1, 1usize, 60.0),  // electromagnetic_impact
            (200_002, 1, 1usize, 130.0), // electromagnetic_blast
            (200_003, 1, 1usize, 110.0), // photon_emission
            (300_001, 1, 1usize, 40.0),  // missile_strike
            (300_003, 1, 15usize, 30.0), // orbital_bombardment
            (300_004, 1, 1usize, 100.0), // nuke
            (300_005, 1, 30usize, 30.0), // lightning_storm
            (300_006, 2, 60usize, 20.0), // ion_blast
            (300_007, 1, 1usize, 30.0),  // orbital_javelin
            (300_016, 1, 1usize, 40.0),  // heavy_missile_strike
            (100_002, 2, 7usize, 40.0),  // incendiary_bomb
            (400_002, 2, 7usize, 30.0),  // sticky_oil_bomb
            (500_002, 2, 7usize, 40.0),  // acid_blast
            (600_002, 2, 7usize, 50.0),  // smoke_bomb
        ];
        for (id, pos_count, expected_len, expected_radius) in expected_counts {
            assert!(is_expandable_release_skill(id).unwrap());
            let positions = if pos_count == 1 {
                vec![Position { x: 20, y: 100 }]
            } else {
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }]
            };
            let skills = vec![panel_area(0, id, Some(0), positions)];
            let expanded = expand_side_releases(3, 0, &skills).unwrap();
            let subs = expanded[0].as_ref().expect("skill should expand");
            assert_eq!(subs.len(), expected_len, "skill {id}");
            for sub in subs {
                assert!((sub.radius - expected_radius).abs() < 1e-6);
                assert!(sub.coverage.is_none());
                assert!(sub.tick >= 1);
            }
        }

        // Non-expandable: 5 summons, shield_airdrop, mobile_beacon*, deployment skills.
        for (id, positions) in [
            (1_200_001, vec![Position { x: 0, y: 80 }]),
            (1_200_002, vec![Position { x: 0, y: 80 }]),
            (1_200_003, vec![Position { x: 0, y: 80 }]),
            (1_200_004, vec![Position { x: 0, y: 80 }]),
            (1_200_005, vec![Position { x: 0, y: 80 }]),
            (800_001, vec![Position { x: 0, y: -80 }]),
            (
                1_500_001,
                vec![
                    Position { x: 0, y: -150 },
                    Position { x: 0, y: -100 },
                    Position { x: 0, y: -50 },
                ],
            ),
            (
                1_500_002,
                vec![
                    Position { x: 0, y: -150 },
                    Position { x: 0, y: -100 },
                    Position { x: 0, y: -50 },
                ],
            ),
        ] {
            assert!(!is_expandable_release_skill(id).unwrap());
            let skills = vec![panel_area(0, id, Some(0), positions)];
            assert_eq!(expand_side_releases(3, 0, &skills).unwrap(), vec![None]);
        }
    }

    #[test]
    fn random_stream_follows_release_order_not_panel_index() {
        let p0 = vec![Position { x: 10, y: 90 }];
        let p1 = vec![Position { x: -30, y: 120 }];
        let by_order = vec![
            panel_area(0, 300_003, Some(0), p0.clone()),
            panel_area(1, 300_005, Some(1), p1.clone()),
        ];
        let swapped_slots = vec![
            panel_area(2, 300_005, Some(1), p1),
            panel_area(5, 300_003, Some(0), p0),
        ];
        // Non-expandable shield_airdrop at order 0 must not touch the stream.
        let with_shield_first = vec![
            panel_area(0, 800_001, Some(0), vec![Position { x: 0, y: -100 }]),
            panel_area(2, 300_005, Some(2), vec![Position { x: -30, y: 120 }]),
            panel_area(5, 300_003, Some(1), vec![Position { x: 10, y: 90 }]),
        ];

        let exp_a = expand_side_releases(4, 1, &by_order).unwrap();
        let exp_b = expand_side_releases(4, 1, &swapped_slots).unwrap();
        let exp_c = expand_side_releases(4, 1, &with_shield_first).unwrap();

        assert_eq!(exp_a[0], exp_b[1]);
        assert_eq!(exp_a[1], exp_b[0]);
        assert_eq!(exp_a[0], exp_c[2]);
        assert_eq!(exp_a[1], exp_c[1]);
        assert!(exp_c[0].is_none());
    }

    #[test]
    fn standing_oil_and_validation_enforce_exact_contracts() {
        let mut grid_rows = BTreeMap::new();
        grid_rows.insert(0, Vec::new());
        grid_rows.insert(2, vec![0x0fff; 12]);
        let oil = OilArea {
            control_points: vec![Position { x: -24, y: 11 }, Position { x: 80, y: 1 }],
            grid_rows,
        };
        let mut expanded = expand_standing_oil(1, &oil).unwrap();
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].tick, 0);
        assert_eq!(expanded[0].coverage, Some(1.0));
        assert_eq!(expanded[1].coverage, Some(1.0));
        assert!((expanded[0].radius - 30.0).abs() < 1e-6);

        validate_sub_effects(&expanded, &expanded, "ok").unwrap();

        // Within tolerance passes; beyond tolerance or invalid fields fail closed.
        let mut slightly_shifted = expanded.clone();
        slightly_shifted[0].position.x += 5e-4;
        validate_sub_effects(&expanded, &slightly_shifted, "tol").unwrap();

        let mut bad_tick = expanded.clone();
        bad_tick[0].tick = 1;
        assert!(validate_sub_effects(&expanded, &bad_tick, "tick").is_err());

        let mut bad_pos = expanded.clone();
        bad_pos[0].position.x += 2e-3;
        assert!(validate_sub_effects(&expanded, &bad_pos, "pos").is_err());

        let mut bad_cov = expanded.clone();
        bad_cov[0].coverage = Some(0.5);
        assert!(validate_sub_effects(&expanded, &bad_cov, "cov").is_err());

        let mut missing_cov = expanded.clone();
        missing_cov[0].coverage = None;
        assert!(validate_sub_effects(&expanded, &missing_cov, "missing_cov").is_err());

        expanded[0].coverage = None;
        let mut extra_cov = expanded.clone();
        extra_cov[0].coverage = Some(1.0);
        assert!(validate_sub_effects(&expanded, &extra_cov, "extra_cov").is_err());

        let mut nan_pos = expanded.clone();
        nan_pos[0].position.y = f64::NAN;
        assert!(validate_sub_effects(&expanded, &nan_pos, "nan").is_err());

        // Standing shield stays unexpanded via Standing enum.
        assert!(!matches!(
            Standing::Shield {
                position: Position { x: 0, y: -100 }
            },
            Standing::Oil(_)
        ));
    }
}
