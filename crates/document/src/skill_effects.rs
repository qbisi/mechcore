//! Shared native battle-skill timing, scatter, oil grid mask, and `expanded`
//! `sub_effects` expansion.

use serde::{Deserialize, Serialize};

use crate::CompiledCatalog;
use crate::layout::Position;
use crate::r#match::{PanelSkill, SkillTarget};
use crate::random::GrRandom;
use mechcore_modpack::fixed::{
    C0_1_RAW, LOGIC_DELTA_RAW, clamp_magnitude_q32_raw, fpcs_sqrt_fastest, fpoint_less_or_equal,
    native_q32_magnitude, q32_div, q32_mul, q32_to_f64_rounded,
};
use mechcore_modpack::pack_rules::{
    PackRules, ResolvedIds, TacticEffectSpec, decimal_to_q32_trunc, int_to_q32,
};

const GRID_SIZE: i64 = 5 << 32;
const GRID_HALF_SIZE: i64 = GRID_SIZE / 2;
/// Native `GridBlockInt` row count (`32 × 32` five-metre cells).
pub const GRID_TEMPLATE_ROWS: usize = 32;
const FLOAT_TOLERANCE: f64 = 1e-3;

#[derive(Debug)]
pub(crate) struct EffectsTable {
    damage_skills: Vec<DamageRow>,
    support_skills: Vec<SupportRow>,
}

impl EffectsTable {
    pub(crate) fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        let mut damage_skills = Vec::new();
        let mut support_skills = Vec::new();
        for (slug, power) in &rules.tactics {
            let &id = ids
                .tactics
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for power {slug:?}"))?;
            match &power.effect {
                TacticEffectSpec::Damage {
                    start_time,
                    move_speed,
                    move_time,
                    count,
                    interval,
                    ..
                } => {
                    let Some(deploy) = power.deployment else {
                        continue;
                    };
                    damage_skills.push(DamageRow {
                        id,
                        is_random_circle: deploy.shape.is_random_circle(),
                        start_time: decimal_to_q32_trunc(*start_time)?,
                        effect_range: int_to_q32(deploy.shape.outer_span_metres()),
                        sub_effect_move_speed: decimal_to_q32_trunc(*move_speed)?,
                        sub_effect_move_time: decimal_to_q32_trunc(*move_time)?,
                        sub_effect_count: *count,
                        sub_effect_range: int_to_q32(deploy.shape.sub_radius_metres()),
                        sub_effect_interval_time: decimal_to_q32_trunc(*interval)?,
                    });
                }
                TacticEffectSpec::Support {
                    unit,
                    max_count,
                    per_time,
                    start_time,
                    move_speed,
                    move_time,
                    create_interval,
                    ..
                } => {
                    let Some(deploy) = power.deployment else {
                        continue;
                    };
                    let unit_type_id = ids
                        .unit_id(unit)
                        .ok_or_else(|| format!("power {slug} references unknown unit {unit:?}"))?;
                    support_skills.push(SupportRow {
                        id,
                        unit_type_id,
                        max_count: *max_count,
                        create_count_per_time: *per_time,
                        start_time: decimal_to_q32_trunc(*start_time)?,
                        effect_range: int_to_q32(deploy.shape.outer_span_metres()),
                        sub_effect_move_speed: decimal_to_q32_trunc(*move_speed)?,
                        sub_effect_move_time: decimal_to_q32_trunc(*move_time)?,
                        create_interval: decimal_to_q32_trunc(*create_interval)?,
                    });
                }
                _ => {}
            }
        }
        Ok(Self {
            damage_skills,
            support_skills,
        })
    }
}

#[derive(Debug)]
struct SupportRow {
    id: i32,
    unit_type_id: u32,
    max_count: u32,
    create_count_per_time: u32,
    start_time: i64,
    effect_range: i64,
    sub_effect_move_speed: i64,
    sub_effect_move_time: i64,
    create_interval: i64,
}

/// Static configuration & schedule for an airdrop summon battle skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SummonSkillInfo {
    pub id: i32,
    pub unit_type_id: u32,
    pub max_count: u32,
    pub create_count_per_time: u32,
    pub lands_tick: u64,
    pub interval_ticks: u64,
    pub spawn_radius_q32: i64,
}

#[derive(Debug)]
struct DamageRow {
    id: i32,
    is_random_circle: bool,
    start_time: i64,
    effect_range: i64,
    sub_effect_move_speed: i64,
    sub_effect_move_time: i64,
    sub_effect_count: u32,
    sub_effect_range: i64,
    sub_effect_interval_time: i64,
}

#[derive(Debug, Clone, Copy)]
struct ExpandableSkillSpec {
    scatter_radius_q32: i64,
    radius_q32: i64,
    start_time: i64,
    move_time: i64,
    move_speed: i64,
    interval_time: i64,
    count: u32,
}

fn expandable_skill_spec(skill_id: i32) -> Result<Option<ExpandableSkillSpec>, String> {
    CompiledCatalog::try_with_current(|catalog| {
        let Some(row) = catalog
            .skill_effects
            .damage_skills
            .iter()
            .find(|r| r.id == skill_id)
        else {
            return Ok(None);
        };
        if !row.is_random_circle {
            return Ok(None);
        }
        Ok(Some(ExpandableSkillSpec {
            scatter_radius_q32: row.effect_range.saturating_sub(row.sub_effect_range),
            radius_q32: row.sub_effect_range,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
            interval_time: row.sub_effect_interval_time,
            count: row.sub_effect_count.max(1),
        }))
    })
}

/// Returns whether a released commander skill expands into `sub_effects`
/// (the 2 PRNG-dependent random-circle strike skills: `orbital_bombardment`
/// and `lightning_storm`).
///
/// # Errors
///
/// Returns an error if the embedded skill effects table fails validation.
pub fn is_expandable_release_skill(skill_id: i32) -> Result<bool, String> {
    Ok(expandable_skill_spec(skill_id)?.is_some())
}

impl EffectsTable {
    pub(crate) fn summon_skill_info(
        &self,
        skill_id: i32,
    ) -> Result<Option<SummonSkillInfo>, String> {
        let Some(row) = self.support_skills.iter().find(|r| r.id == skill_id) else {
            return Ok(None);
        };
        let lands_tick = skill_lands_on(
            row.start_time,
            row.sub_effect_move_time,
            row.sub_effect_move_speed,
        )?;
        let interval_raw = skill_ticks(row.create_interval)?;
        let interval_ticks = u64::try_from(interval_raw.max(0)).unwrap_or(0);
        let spawn_radius_q32 = if row.max_count >= 2 {
            row.effect_range
        } else {
            0
        };
        Ok(Some(SummonSkillInfo {
            id: row.id,
            unit_type_id: row.unit_type_id,
            max_count: row.max_count,
            create_count_per_time: row.create_count_per_time,
            lands_tick,
            interval_ticks,
            spawn_radius_q32,
        }))
    }
}

/// Returns static summon schedule and spawn geometry for an airdrop support skill.
///
/// # Errors
///
/// Returns an error if the embedded skill effects table or landing ticks fail validation.
pub fn summon_skill_info(skill_id: i32) -> Result<Option<SummonSkillInfo>, String> {
    CompiledCatalog::try_with_current(|catalog| catalog.summon_skill_info(skill_id))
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

/// Sub-effect vertical delivery mode for battle-skill scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillDelivery {
    /// Sub-effects resolve immediately after activation with no vertical fall.
    Instant,
    /// Sub-effects descend vertically from `move_speed_q32 * min(start, move_time)`
    /// above target height by `move_speed_q32 * LOGIC_DELTA_RAW` per tick.
    Falling {
        move_time_q32: i64,
        move_speed_q32: i64,
    },
}

impl SkillDelivery {
    /// Classifies `(move_time_q32, move_speed_q32)` into [`Self::Falling`]
    /// when both are strictly positive, or [`Self::Instant`] when either is zero.
    ///
    /// # Errors
    ///
    /// Returns an error if either motion parameter is negative.
    pub fn from_motion(move_time_q32: i64, move_speed_q32: i64) -> Result<Self, String> {
        if move_time_q32 < 0 || move_speed_q32 < 0 {
            return Err(format!(
                "battle skill motion parameters must be non-negative (move_time={move_time_q32}, move_speed={move_speed_q32})"
            ));
        }
        if move_time_q32 > 0 && move_speed_q32 > 0 {
            Ok(Self::Falling {
                move_time_q32,
                move_speed_q32,
            })
        } else {
            Ok(Self::Instant)
        }
    }
}

/// Deterministic tick schedule for one battle-skill sub-effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledSubEffect {
    /// 1-based logic tick on which this sub-effect becomes active.
    pub activate_on: u64,
    /// 1-based logic tick on which this sub-effect first moves (or resolves for `Instant`).
    pub first_move_on: u64,
    /// Expected unobstructed 1-based landing tick.
    pub lands_on: u64,
    /// Offset in ticks relative to sub-effect 0.
    pub later_ticks: u64,
}

/// Shared multi-hit battle-skill timing schedule consumed by both document
/// expansion and combat simulation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerSchedule {
    pub delivery: SkillDelivery,
    pub start_height_q32: i64,
    pub fall_step_q32: i64,
    pub first_move_on: u64,
    pub first_lands_on: u64,
    pub sub_effects: Vec<ScheduledSubEffect>,
}

fn checked_q32_mul_nonneg(left: i64, right: i64) -> Result<i64, String> {
    if left < 0 || right < 0 {
        return Err("negative operand in battle skill timing".to_owned());
    }
    let product = (i128::from(left) * i128::from(right)) >> 32;
    i64::try_from(product).map_err(|_| "battle skill vertical motion overflow".to_owned())
}

fn checked_nonneg_skill_ticks(seconds_raw: i64, label: &str) -> Result<i64, String> {
    if seconds_raw < 0 {
        return Err(format!("battle skill {label} must be non-negative"));
    }
    let ticks = skill_ticks(seconds_raw)?;
    if ticks > i64::from(i32::MAX) {
        return Err(format!(
            "battle skill {label} ({ticks} ticks) exceeds supported duration limit"
        ));
    }
    Ok(ticks)
}

/// Computes the deterministic multi-hit schedule shared between document
/// `expanded` projection and simulation `PowerSystem`.
///
/// Dispatches by delivery mode:
/// - [`SkillDelivery::Falling`] preserves native separate quantization before
///   wait subtraction, first-interval offset, and vertical descent parameters.
/// - [`SkillDelivery::Instant`] schedules sub-effects at the declared quantized
///   `interval_time` with a minimum 1-tick gap between consecutive activations.
///
/// # Errors
///
/// Returns an error if any timing/motion parameter is negative, if a falling
/// power's per-tick descent step quantizes to zero, or if any tick/height
/// calculation overflows supported bounds (`u32::MAX` ticks / `i64` Q32.32 height).
#[allow(clippy::too_many_lines)]
pub fn skill_schedule_power(
    start_time: i64,
    move_time: i64,
    move_speed: i64,
    interval_time: i64,
    count: u32,
) -> Result<PowerSchedule, String> {
    let delivery = SkillDelivery::from_motion(move_time, move_speed)?;
    let start = checked_nonneg_skill_ticks(start_time, "start_time")?;
    let interval = checked_nonneg_skill_ticks(interval_time, "interval_time")?;
    let count_clamped = count.max(1);
    let count_usize = usize::try_from(count_clamped)
        .map_err(|_| "battle skill sub-effect count exceeds usize".to_owned())?;

    match delivery {
        SkillDelivery::Falling {
            move_time_q32,
            move_speed_q32,
        } => {
            let move_ticks = checked_nonneg_skill_ticks(move_time_q32, "move_time")?;
            let prepare = start
                .checked_sub(move_ticks)
                .ok_or_else(|| "battle skill prepare tick overflow".to_owned())?
                .max(1);
            let first_activate = u64::try_from(
                prepare
                    .checked_add(1)
                    .ok_or_else(|| "battle skill activation tick overflow".to_owned())?,
            )
            .map_err(|_| "a battle skill activates before the fight begins".to_owned())?;
            let first_move_on = first_activate
                .checked_add(1)
                .ok_or_else(|| "battle skill move tick overflow".to_owned())?;
            let start_height_q32 =
                checked_q32_mul_nonneg(move_speed_q32, start_time.min(move_time_q32))?;
            let fall_step_q32 = checked_q32_mul_nonneg(move_speed_q32, LOGIC_DELTA_RAW)?;
            if fall_step_q32 <= 0 {
                return Err("battle skill fall step quantizes to zero".to_owned());
            }
            let falls: u64 = if start_height_q32 == 0 {
                1
            } else {
                let h = u128::from(start_height_q32.unsigned_abs());
                let s = u128::from(fall_step_q32.unsigned_abs());
                let steps = ((h - 1) / s) + 1;
                u64::try_from(steps)
                    .map_err(|_| "battle skill fall tick count overflow".to_owned())?
            };
            let first_lands_on = first_activate
                .checked_add(falls)
                .ok_or_else(|| "battle skill landing tick overflow".to_owned())?;
            if first_lands_on > u64::from(u32::MAX) {
                return Err("battle skill landing tick exceeds u32".to_owned());
            }
            let entered = skill_ticks(
                start_time
                    .checked_sub(move_time_q32)
                    .ok_or_else(|| "battle skill entry time overflow".to_owned())?,
            )?;
            let mut update = 0_i64;
            let mut sub_effects = Vec::with_capacity(count_usize);
            for activated in 0..i64::from(count_clamped) {
                let target = interval
                    .checked_mul(activated)
                    .and_then(|v| start.checked_add(v))
                    .and_then(|v| v.checked_sub(move_ticks))
                    .and_then(|v| v.checked_sub(entered))
                    .ok_or_else(|| "battle skill schedule tick overflow".to_owned())?;
                update = update
                    .checked_add(1)
                    .ok_or_else(|| "battle skill schedule tick overflow".to_owned())?
                    .max(target);
                let later = u64::try_from(update - 1)
                    .map_err(|_| "a sub-effect is activated before the first".to_owned())?;
                let activate_on = first_activate
                    .checked_add(later)
                    .ok_or_else(|| "battle skill activation tick overflow".to_owned())?;
                let move_on = first_move_on
                    .checked_add(later)
                    .ok_or_else(|| "battle skill move tick overflow".to_owned())?;
                let lands_on = first_lands_on
                    .checked_add(later)
                    .ok_or_else(|| "battle skill landing tick overflow".to_owned())?;
                if lands_on > u64::from(u32::MAX) {
                    return Err("battle skill landing tick exceeds u32".to_owned());
                }
                sub_effects.push(ScheduledSubEffect {
                    activate_on,
                    first_move_on: move_on,
                    lands_on,
                    later_ticks: later,
                });
            }
            Ok(PowerSchedule {
                delivery,
                start_height_q32,
                fall_step_q32,
                first_move_on,
                first_lands_on,
                sub_effects,
            })
        }
        SkillDelivery::Instant => {
            let prepare = start.max(1);
            let first_activate = u64::try_from(
                prepare
                    .checked_add(1)
                    .ok_or_else(|| "battle skill activation tick overflow".to_owned())?,
            )
            .map_err(|_| "a battle skill activates before the fight begins".to_owned())?;
            let first_move_on = first_activate
                .checked_add(1)
                .ok_or_else(|| "battle skill move tick overflow".to_owned())?;
            let first_lands_on = first_move_on;
            let step_ticks = u64::try_from(interval.max(1))
                .map_err(|_| "battle skill interval must be non-negative".to_owned())?;
            let mut sub_effects = Vec::with_capacity(count_usize);
            for index in 0..u64::from(count_clamped) {
                let later = step_ticks
                    .checked_mul(index)
                    .ok_or_else(|| "battle skill schedule tick overflow".to_owned())?;
                let activate_on = first_activate
                    .checked_add(later)
                    .ok_or_else(|| "battle skill activation tick overflow".to_owned())?;
                let move_on = first_move_on
                    .checked_add(later)
                    .ok_or_else(|| "battle skill move tick overflow".to_owned())?;
                let lands_on = first_lands_on
                    .checked_add(later)
                    .ok_or_else(|| "battle skill landing tick overflow".to_owned())?;
                if lands_on > u64::from(u32::MAX) {
                    return Err("battle skill landing tick exceeds u32".to_owned());
                }
                sub_effects.push(ScheduledSubEffect {
                    activate_on,
                    first_move_on: move_on,
                    lands_on,
                    later_ticks: later,
                });
            }
            Ok(PowerSchedule {
                delivery,
                start_height_q32: 0,
                fall_step_q32: 0,
                first_move_on,
                first_lands_on,
                sub_effects,
            })
        }
    }
}

/// Returns the tick on which the first sub-effect of a `CSRC_Common` skill lands.
///
/// # Errors
///
/// Returns an error if timing arithmetic overflows, fall step quantizes to zero,
/// or timing parameters are invalid.
pub fn skill_lands_on(start_raw: i64, move_time_raw: i64, speed_raw: i64) -> Result<u64, String> {
    Ok(skill_schedule_power(start_raw, move_time_raw, speed_raw, 0, 1)?.first_lands_on)
}

/// Returns `(lands_on, later_ticks)` for every sub-effect of a skill row.
///
/// # Errors
///
/// Returns an error when landing ticks are invalid, overflow, or fall step is zero.
pub fn skill_schedule_landings(
    start_time: i64,
    move_time: i64,
    move_speed: i64,
    interval_time: i64,
    count: u32,
) -> Result<Vec<(u64, u64)>, String> {
    Ok(
        skill_schedule_power(start_time, move_time, move_speed, interval_time, count)?
            .sub_effects
            .into_iter()
            .map(|sub| (sub.lands_on, sub.later_ticks))
            .collect(),
    )
}

fn round_to_int(value: i64) -> i64 {
    let (whole, fraction) = (value >> 32, value & 0xFFFF_FFFF);
    match fraction.cmp(&0x8000_0000) {
        std::cmp::Ordering::Less => whole,
        std::cmp::Ordering::Greater => whole + 1,
        std::cmp::Ordering::Equal => whole + (whole & 1),
    }
}

/// Integer terrain grid cell template for a circular area effect.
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

/// Computes lower-corner cell centre and lattice span for a circular terrain grid.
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

/// A standing oil point's grid rows turned half a turn, which is how red's own
/// frame holds what the world frame does.
#[must_use]
pub fn rotate_oil_grid_rows(rows: &[u32]) -> Vec<u32> {
    rows.iter()
        .rev()
        .map(|row| (row & 0x0fff).reverse_bits() >> 20)
        .collect()
}

/// Local-frame 2D coordinate for an expanded battle-skill sub-effect.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExpandedPosition {
    pub x: f64,
    pub y: f64,
}

/// Expanded read-only sub-effect entry emitted in `expanded` documents for
/// PRNG-dependent random-circle battle skills.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExpandedSubEffect {
    pub tick: u64,
    pub position: ExpandedPosition,
    pub radius: f64,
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
        if positions.len() != 1 {
            return Err(format!(
                "battle skill {skill_id} expects 1 release position, got {}",
                positions.len()
            ));
        }
        let origin_world = to_world_q32(positions[0], team);
        let scatter = ScatterKind::RandomCircle {
            radius_q32: spec.scatter_radius_q32,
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
            });
        }
        out[slot_idx] = Some(expanded);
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
/// Returns an error on count mismatch, tick mismatch, non-finite floats,
/// or numeric drift exceeding `1e-3`.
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
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "mechabellum-tests")]
    use crate::r#match::Release;

    #[cfg(feature = "mechabellum-tests")]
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
    fn oil_template_mask_has_112_cells_and_symmetric_rotation() {
        let radius_q32 = 30 << 32;
        let mask = oil_circle_template_mask(radius_q32).unwrap();
        assert_eq!(mask.len(), 12);
        let total: u32 = mask.iter().map(|col| col.count_ones()).sum();
        assert_eq!(total, 112);
        assert_eq!(rotate_oil_grid_rows(&mask), mask);
    }

    #[test]
    fn power_schedule_matches_falling_instant_short_wait_and_fractional_cases() {
        let sec = |v: f64| decimal_to_q32_trunc(v).unwrap();
        let ticks = |start: f64,
                     move_time: f64,
                     speed: f64,
                     interval: f64,
                     count: u32|
         -> Vec<u64> {
            skill_schedule_landings(sec(start), sec(move_time), sec(speed), sec(interval), count)
                .unwrap()
                .into_iter()
                .map(|(tick, _)| tick)
                .collect()
        };

        // Native falling schedules (exact first-interval & quantization semantics).
        assert_eq!(&ticks(3.0, 1.0, 200.0, 0.3, 60)[..4], [62, 67, 73, 79]);
        assert_eq!(&ticks(3.0, 0.1, 10000.0, 0.4, 30)[..3], [62, 69, 77]);
        let orbital = ticks(3.0, 4.5, 650.0, 1.0, 15);
        assert_eq!(&orbital[..3], [63, 83, 103]);
        assert_eq!(orbital[14], 343);
        assert_eq!(ticks(3.0, 4.5, 650.0, 0.2, 7), [63, 67, 71, 75, 79, 83, 87]);
        assert_eq!(ticks(3.0, 2.0, 1000.0, 0.0, 1), [62]);
        assert_eq!(ticks(2.7, 4.5, 650.0, 0.0, 1), [57]);
        assert_eq!(ticks(0.6, 0.0, 0.0, 0.0, 1), [14]);
        assert_eq!(ticks(1.3, 0.0, 0.0, 0.0, 1), [28]);

        // Zero-flight positive interval (Instant honors declared interval, >= 1 tick gap).
        assert_eq!(ticks(0.2, 0.0, 0.0, 0.2, 3), [6, 10, 14]);
        assert_eq!(ticks(0.5, 0.0, 0.0, 0.25, 3), [12, 17, 22]);
        assert_eq!(ticks(0.2, 0.0, 0.0, 0.02, 3), [6, 7, 8]);

        // Zero interval (both Instant and Falling enforce >= 1 tick gap).
        assert_eq!(ticks(1.0, 0.0, 0.0, 0.0, 3), [22, 23, 24]);
        let falling_zero = ticks(1.0, 0.5, 200.0, 0.0, 3);
        assert_eq!(
            falling_zero,
            [falling_zero[0], falling_zero[0] + 1, falling_zero[0] + 2]
        );

        // Short wait (start < 1 tick / start == 0 for both Instant and Falling).
        assert_eq!(ticks(0.0, 0.0, 0.0, 0.2, 2), [3, 7]);
        assert_eq!(ticks(0.02, 0.0, 0.0, 0.2, 2), [3, 7]);
        assert_eq!(ticks(0.0, 1.0, 200.0, 0.2, 2), [3, 7]);
        assert_eq!(ticks(0.04, 1.0, 650.0, 0.2, 3), [3, 6, 10]);

        // Fractional boundary (30-A): separate quantization before subtraction.
        let frac = skill_schedule_power(sec(1.01), sec(0.04), sec(650.0), sec(0.2), 2).unwrap();
        assert_eq!(frac.first_move_on, 22);
        assert_eq!(
            frac.sub_effects
                .iter()
                .map(|s| (s.activate_on, s.lands_on, s.later_ticks))
                .collect::<Vec<_>>(),
            vec![(21, 22, 0), (25, 26, 4)]
        );
    }

    #[test]
    fn power_schedule_guards_zero_step_extreme_duration_and_overflow() {
        let one_sec = 1_i64 << 32;
        // Zero fall step: tiny positive move_speed quantizes `speed * LOGIC_DELTA_RAW` to 0.
        assert!(skill_schedule_power(one_sec, one_sec, 1, 0, 1).is_err());
        // Negative timing/motion parameters fail closed.
        assert!(skill_schedule_power(-1, 0, 0, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, -1, one_sec, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, one_sec, -1, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, 0, 0, -1, 2).is_err());
        // Extreme durations fail closed instead of saturating/wrapping.
        assert!(skill_schedule_power(i64::MAX, 0, 0, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, i64::MAX, one_sec, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, 0, 0, i64::MAX, 2).is_err());
        // Overflowing vertical height (`speed * move_time` wraps Q32.32 i64) fails closed.
        assert!(skill_schedule_power(2 * one_sec, 2 * one_sec, i64::MAX, 0, 1).is_err());
        // Multi-hit landing tick overflowing u32::MAX fails closed.
        let huge_interval = 10_000_000_i64 << 32;
        assert!(skill_schedule_power(one_sec, 0, 0, huge_interval, 100).is_err());
    }

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn expands_only_random_circle_skills_and_skips_all_others() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        for (id, expected_len, expected_radius) in [
            (300_003, 15_usize, 30.0), // orbital_bombardment
            (300_005, 30_usize, 30.0), // lightning_storm
        ] {
            assert!(is_expandable_release_skill(id).unwrap());
            let skills = vec![panel_area(0, id, Some(0), vec![Position { x: 20, y: 100 }])];
            let expanded = expand_side_releases(3, 0, &skills).unwrap();
            let subs = expanded[0].as_ref().expect("skill should expand");
            assert_eq!(subs.len(), expected_len, "skill {id}");
            for sub in subs {
                assert!((sub.radius - expected_radius).abs() < 1e-6);
                assert!(sub.tick >= 1);
            }
        }

        // Non-expandable: 12 static damage/buff/terrain skills, 5 summons, shield_airdrop, mobile_beacon*.
        for (id, positions) in [
            (200_001, vec![Position { x: 20, y: 100 }]), // electromagnetic_impact
            (200_002, vec![Position { x: 20, y: 100 }]), // electromagnetic_blast
            (200_003, vec![Position { x: 20, y: 100 }]), // photon_emission
            (300_001, vec![Position { x: 20, y: 100 }]), // missile_strike
            (300_004, vec![Position { x: 20, y: 100 }]), // nuke
            (
                300_006,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ), // ion_blast
            (300_007, vec![Position { x: 20, y: 100 }]), // orbital_javelin
            (300_016, vec![Position { x: 20, y: 100 }]), // heavy_missile_strike
            (
                100_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ), // incendiary_bomb
            (
                400_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ), // sticky_oil_bomb
            (
                500_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ), // acid_blast
            (
                600_002,
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ), // smoke_bomb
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
            assert!(!is_expandable_release_skill(id).unwrap(), "skill {id}");
            let skills = vec![panel_area(0, id, Some(0), positions)];
            assert_eq!(
                expand_side_releases(3, 0, &skills).unwrap(),
                vec![None],
                "skill {id}"
            );
        }
    }

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn random_stream_follows_release_order_not_panel_index() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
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
        // Non-expandable releases (shield_airdrop and static ion_blast) must not touch the stream.
        let with_non_random_first = vec![
            panel_area(0, 800_001, Some(0), vec![Position { x: 0, y: -100 }]),
            panel_area(
                1,
                300_006,
                Some(1),
                vec![Position { x: -40, y: 80 }, Position { x: 80, y: 80 }],
            ),
            panel_area(2, 300_005, Some(3), vec![Position { x: -30, y: 120 }]),
            panel_area(5, 300_003, Some(2), vec![Position { x: 10, y: 90 }]),
        ];

        let exp_a = expand_side_releases(4, 1, &by_order).unwrap();
        let exp_b = expand_side_releases(4, 1, &swapped_slots).unwrap();
        let exp_c = expand_side_releases(4, 1, &with_non_random_first).unwrap();

        assert_eq!(exp_a[0], exp_b[1]);
        assert_eq!(exp_a[1], exp_b[0]);
        assert_eq!(exp_a[0], exp_c[3]);
        assert_eq!(exp_a[1], exp_c[2]);
        assert!(exp_c[0].is_none());
        assert!(exp_c[1].is_none());
    }

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn validate_sub_effects_enforces_exact_contracts() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_mechabellum());
        let skills = vec![panel_area(
            0,
            300_003,
            Some(0),
            vec![Position { x: 10, y: 90 }],
        )];
        let expanded = expand_side_releases(4, 1, &skills).unwrap()[0]
            .clone()
            .unwrap();
        assert_eq!(expanded.len(), 15);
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

        let mut bad_radius = expanded.clone();
        bad_radius[0].radius += 0.1;
        assert!(validate_sub_effects(&expanded, &bad_radius, "radius").is_err());

        let mut nan_pos = expanded.clone();
        nan_pos[0].position.y = f64::NAN;
        assert!(validate_sub_effects(&expanded, &nan_pos, "nan").is_err());

        let extra_cov = serde_json::json!({
            "tick": expanded[0].tick,
            "position": {"x": expanded[0].position.x, "y": expanded[0].position.y},
            "radius": expanded[0].radius,
            "coverage": 1.0,
        });
        assert!(serde_json::from_value::<ExpandedSubEffect>(extra_cov).is_err());
    }
}
