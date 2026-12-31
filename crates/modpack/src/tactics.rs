//! Static tactical scheduling, scatter, oil-grid templates, battle-skill
//! geometry, and static equipment target tables shared across documents,
//! mode policy, and combat simulation.

use crate::fixed::{
    C0_1_RAW, LOGIC_DELTA_RAW, clamp_magnitude_q32_raw, fpcs_sqrt_fastest, fpoint_less_or_equal,
    native_q32_magnitude, q32_div, q32_mul,
};
use crate::pack_rules::{
    PackRules, ResolvedIds, TacticEffectSpec, UnitFilter, decimal_to_q32_trunc, int_to_q32,
};
use crate::random::GrRandom;
use crate::types::{Position, Rect};

const GRID_SIZE: i64 = 5 << 32;
const GRID_HALF_SIZE: i64 = GRID_SIZE / 2;
/// Native `GridBlockInt` row count (`32 × 32` five-metre cells).
pub const GRID_TEMPLATE_ROWS: usize = 32;

// ============================================================================
// Battle-Skill & Equipment Static Metadata
// ============================================================================

/// Compiled deployment shape of a battlefield tactic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BattleSkillShape {
    Circle { radius: i64 },
    RandomCircle { outer_radius: i64, radius: i64 },
    Line { width: i64, length: i64 },
    Path { width: i64, max_segment: i64 },
}

/// Battlefield containment rule for a tactic release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BattleSkillMapRule {
    Overlap,
    Center,
    Contained,
}

/// Compiled static deployment specification for one battlefield tactic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BattleSkillSpec {
    pub commander_skill_id: i32,
    pub positions: usize,
    pub shape: BattleSkillShape,
    pub map_rule: BattleSkillMapRule,
    pub tower_exclusion_radius: Option<i64>,
}

/// Shape of a committed commander skill deployment preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillPresentationGeometry {
    Line,
    Circle,
    Path,
}

/// Presentation timing and radius (in raw Q32.32 units) for one battle skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillPresentation {
    pub id: i32,
    pub geometry: SkillPresentationGeometry,
    pub radius_q32: i64,
    pub start_time_q32: i64,
    pub interval_time_q32: i64,
    pub count: u32,
}

/// Static oil-power geometry derived from its `deployment.shape` radius via
/// [`circle_grid_template`] and its `effect.count`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OilTacticSpec {
    pub count: u32,
    pub radius_metres: i64,
    pub grid_size_x: u32,
    pub grid_size_y: u32,
    pub rounds: u32,
    pub recoverable: bool,
}

impl OilTacticSpec {
    /// Bitmask covering valid cell bits (`0..grid_size_y`) in one recorded row.
    #[must_use]
    pub const fn row_mask(self) -> u32 {
        if self.grid_size_y >= 32 {
            u32::MAX
        } else {
            (1_u32 << self.grid_size_y) - 1
        }
    }
}

/// Static target-filter entry for one equipment item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EquipmentTargetRow {
    pub id: i32,
    pub name: String,
    pub filter: Option<UnitFilter>,
}

/// Builds static equipment target-filter rows from `rules` and `ids`.
#[must_use]
pub fn equipment_rows_from_rules(rules: &PackRules, ids: &ResolvedIds) -> Vec<EquipmentTargetRow> {
    rules
        .equipments
        .iter()
        .filter_map(|(slug, spec)| {
            let &id = ids.equipments.get(slug)?;
            Some(EquipmentTargetRow {
                id,
                name: slug.clone(),
                filter: spec.filter.clone(),
            })
        })
        .collect()
}

// ============================================================================
// Skill Effects Table & Scheduling
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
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

/// Static specification for a PRNG-dependent random-circle expandable skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpandableSkillSpec {
    pub scatter_radius_q32: i64,
    pub radius_q32: i64,
    pub start_time: i64,
    pub move_time: i64,
    pub move_speed: i64,
    pub interval_time: i64,
    pub count: u32,
}

/// Compiled static damage/support battle-skill timing and scatter table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillEffectsTable {
    damage_skills: Vec<DamageRow>,
    support_skills: Vec<SupportRow>,
}

impl SkillEffectsTable {
    /// Compiles tactical timing and summon rows from `rules` and `ids`.
    ///
    /// # Errors
    ///
    /// Returns an error if a tactic references an unknown ID/unit or fails Q32.32 conversion.
    pub fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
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

    /// Returns expandable random-circle parameters for `skill_id`, if any.
    #[must_use]
    pub fn expandable_skill_spec(&self, skill_id: i32) -> Option<ExpandableSkillSpec> {
        let row = self.damage_skills.iter().find(|r| r.id == skill_id)?;
        if !row.is_random_circle {
            return None;
        }
        Some(ExpandableSkillSpec {
            scatter_radius_q32: row.effect_range.saturating_sub(row.sub_effect_range),
            radius_q32: row.sub_effect_range,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
            interval_time: row.sub_effect_interval_time,
            count: row.sub_effect_count.max(1),
        })
    }

    /// Returns static summon schedule and spawn geometry for an airdrop support skill.
    ///
    /// # Errors
    ///
    /// Returns an error if landing ticks fail validation.
    pub fn summon_skill_info(&self, skill_id: i32) -> Result<Option<SummonSkillInfo>, String> {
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

/// Computes the `step`th of `count` points spaced along the line from `from`
/// towards `to`, clamped to its distance.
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
/// world metres from the team's [`GrRandom`] stream.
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
/// # Errors
///
/// Returns an error if any timing/motion parameter is negative, if a falling
/// power's per-tick descent step quantizes to zero, or if any tick/height
/// calculation overflows supported bounds.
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

/// Returns the tick on which the first sub-effect of a battle skill lands.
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

/// World-coordinate scatter dispatch shared with simulation and document expansion.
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

// ============================================================================
// Circular Oil Grid Template & Rotation
// ============================================================================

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

/// Builds the five-metre lattice template for a circular area radius (`Q32.32`).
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

/// Rotates a 12-cell-wide standing oil point's grid rows by 180 degrees.
#[must_use]
pub fn rotate_oil_grid_rows(rows: &[u32]) -> Vec<u32> {
    rows.iter()
        .rev()
        .map(|row| (row & 0x0fff).reverse_bits() >> 20)
        .collect()
}

/// Rotates a standing oil point's recorded grid rows (`rows[x]` holding bits
/// `0..grid_size_y`) by 180 degrees between world space and red's local frame.
#[must_use]
pub fn rotate_oil_grid_rows_sized(rows: &[u32], grid_size_y: u32) -> Vec<u32> {
    if grid_size_y == 0 {
        return vec![0; rows.len()];
    }
    let width = grid_size_y.min(32);
    let mask = if width == 32 {
        u32::MAX
    } else {
        (1_u32 << width) - 1
    };
    let shift = 32 - width;
    rows.iter()
        .rev()
        .map(|row| (row & mask).reverse_bits() >> shift)
        .collect()
}

// ============================================================================
// Pure Battle-Skill Placement Geometry
// ============================================================================

/// Returns the closed `[lo, hi]` interval of real coordinates that truncate
/// toward zero to integer `v`.
const fn truncation_cell(v: i32) -> (i64, i64) {
    let v = v as i64;
    if v > 0 {
        (v, v + 1)
    } else if v < 0 {
        (v - 1, v)
    } else {
        (-1, 1)
    }
}

/// Returns `(min_distance, max_distance)` from `origin` to the toward-zero
/// truncation cell of `target`.
#[must_use]
pub fn truncation_axis_bounds(origin: i32, target: i32) -> (i128, i128) {
    let origin = i64::from(origin);
    let (lo, hi) = truncation_cell(target);
    let near = if (lo..=hi).contains(&origin) {
        0
    } else {
        (origin - lo).abs().min((origin - hi).abs())
    };
    let far = (origin - lo).abs().max((origin - hi).abs());
    (i128::from(near), i128::from(far))
}

/// Returns whether `aim` falls within the toward-zero integer truncation cell
/// of an endpoint at exact distance `length` from `from`.
#[must_use]
pub fn is_within_line_truncation_cell(from: Position, aim: Position, length: i64) -> bool {
    let (near_x, far_x) = truncation_axis_bounds(from.x, aim.x);
    let (near_y, far_y) = truncation_axis_bounds(from.y, aim.y);
    let min_sq = near_x * near_x + near_y * near_y;
    let max_sq = far_x * far_x + far_y * far_y;
    let target_sq = i128::from(length) * i128::from(length);
    min_sq <= target_sq && target_sq <= max_sq
}

/// Projects a fixed-length line skill's aim point onto placement length `length`.
///
/// If `aim` already falls within the toward-zero integer truncation cell of a
/// real endpoint at distance `length` from `from`, `aim` is returned verbatim.
/// When `|aim - from| < 0.1`, defaults to `+y`.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "mirrors float32 projection and toward-zero integer coordinate truncation"
)]
pub fn project_line_endpoints(from: Position, aim: Position, length: i64) -> Position {
    if length <= 0 || is_within_line_truncation_cell(from, aim, length) {
        return aim;
    }
    let dx = (i64::from(aim.x) - i64::from(from.x)) as f32;
    let dy = (i64::from(aim.y) - i64::from(from.y)) as f32;
    let dist = dx.hypot(dy);
    let (dir_x, dir_y) = if dist < 0.1_f32 {
        (0.0_f32, 1.0_f32)
    } else {
        (dx / dist, dy / dist)
    };
    let len = length as f32;
    Position {
        x: (from.x as f32 + dir_x * len) as i32,
        y: (from.y as f32 + dir_y * len) as i32,
    }
}

/// Projects release positions according to `shape` (clamping fixed-length lines).
#[must_use]
pub fn project_battle_skill_positions(
    positions: &[Position],
    shape: BattleSkillShape,
) -> Vec<Position> {
    match (shape, positions) {
        (BattleSkillShape::Line { length, .. }, [from, aim]) if length > 0 => {
            vec![*from, project_line_endpoints(*from, *aim, length)]
        }
        _ => positions.to_vec(),
    }
}

/// Validates a waypoint path against `shape`'s `max_segment` placement range.
///
/// # Errors
///
/// Returns an error for any segment exceeding `max_segment` after coordinate truncation.
pub fn validate_battle_skill_path_for_shape(
    type_name: &str,
    shape: BattleSkillShape,
    positions: &[Position],
) -> Result<(), String> {
    let BattleSkillShape::Path { max_segment, .. } = shape else {
        return Ok(());
    };
    for (index, pair) in positions.windows(2).enumerate() {
        let [from, to] = pair else { unreachable!() };
        let dx = i64::from(to.x) - i64::from(from.x);
        let dy = i64::from(to.y) - i64::from(from.y);
        let squared = i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy);
        let limit = i128::from(max_segment) * i128::from(max_segment);
        let (nx, _) = truncation_axis_bounds(from.x, to.x);
        let (ny, _) = truncation_axis_bounds(from.y, to.y);
        let nearest_squared = nx * nx + ny * ny;
        let float_tangent = nearest_squared == limit && nx != 0 && ny != 0;
        if squared > limit && nearest_squared >= limit && !float_tangent {
            return Err(format!(
                "battle skill {type_name:?} segment {} from ({}, {}) to ({}, {}) exceeds its {max_segment} m placement range after coordinate truncation",
                index + 1,
                from.x,
                from.y,
                to.x,
                to.y
            ));
        }
    }
    Ok(())
}

/// Margin in metres for [`BattleSkillMapRule::Contained`].
#[must_use]
pub const fn battle_skill_margin(shape: BattleSkillShape) -> i64 {
    match shape {
        BattleSkillShape::Circle { radius } => radius,
        BattleSkillShape::RandomCircle {
            outer_radius,
            radius,
        } => outer_radius + radius,
        BattleSkillShape::Line { width, .. } | BattleSkillShape::Path { width, .. } => width / 2,
    }
}

/// Returns whether a battle skill placed at `positions` with `shape` overlaps `battlefield`.
#[must_use]
pub fn battle_skill_overlaps_map(
    positions: &[Position],
    shape: BattleSkillShape,
    battlefield: Rect,
) -> bool {
    match shape {
        BattleSkillShape::Circle { radius } => positions
            .iter()
            .any(|&position| circle_overlaps_map(position, radius, battlefield)),
        BattleSkillShape::RandomCircle {
            outer_radius,
            radius,
        } => positions
            .iter()
            .any(|&position| circle_overlaps_map(position, outer_radius + radius, battlefield)),
        BattleSkillShape::Line { width, .. } | BattleSkillShape::Path { width, .. } => {
            positions.windows(2).any(|segment| {
                thick_segment_overlaps_map(segment[0], segment[1], width / 2, battlefield)
            })
        }
    }
}

fn circle_overlaps_map(position: Position, radius: i64, battlefield: Rect) -> bool {
    let x = i64::from(position.x);
    let y = i64::from(position.y);
    let nearest_x = x.clamp(battlefield.min_x, battlefield.max_x);
    let nearest_y = y.clamp(battlefield.min_y, battlefield.max_y);
    let dx = i128::from(x - nearest_x);
    let dy = i128::from(y - nearest_y);
    dx * dx + dy * dy <= i128::from(radius).pow(2)
}

fn thick_segment_overlaps_map(
    start: Position,
    end: Position,
    radius: i64,
    battlefield: Rect,
) -> bool {
    let start = (i64::from(start.x), i64::from(start.y));
    let end = (i64::from(end.x), i64::from(end.y));
    let corners = [
        (battlefield.min_x, battlefield.min_y),
        (battlefield.min_x, battlefield.max_y),
        (battlefield.max_x, battlefield.max_y),
        (battlefield.max_x, battlefield.min_y),
    ];
    if point_in_battlefield(start, battlefield)
        || point_in_battlefield(end, battlefield)
        || corners
            .iter()
            .copied()
            .zip(corners.iter().copied().cycle().skip(1))
            .take(4)
            .any(|(left, right)| segments_intersect(start, end, left, right))
    {
        return true;
    }

    let radius_squared = i128::from(radius).pow(2);
    point_to_map_distance_squared(start, battlefield) <= radius_squared
        || point_to_map_distance_squared(end, battlefield) <= radius_squared
        || corners
            .iter()
            .copied()
            .any(|corner| point_within_segment_distance(corner, start, end, radius_squared))
}

fn point_in_battlefield((x, y): (i64, i64), battlefield: Rect) -> bool {
    (battlefield.min_x..=battlefield.max_x).contains(&x)
        && (battlefield.min_y..=battlefield.max_y).contains(&y)
}

fn point_to_map_distance_squared((x, y): (i64, i64), battlefield: Rect) -> i128 {
    let nearest_x = x.clamp(battlefield.min_x, battlefield.max_x);
    let nearest_y = y.clamp(battlefield.min_y, battlefield.max_y);
    let dx = i128::from(x - nearest_x);
    let dy = i128::from(y - nearest_y);
    dx * dx + dy * dy
}

fn point_within_segment_distance(
    point: (i64, i64),
    start: (i64, i64),
    end: (i64, i64),
    radius_squared: i128,
) -> bool {
    let dx = i128::from(end.0 - start.0);
    let dy = i128::from(end.1 - start.1);
    let offset_x = i128::from(point.0 - start.0);
    let offset_y = i128::from(point.1 - start.1);
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0 {
        return offset_x * offset_x + offset_y * offset_y <= radius_squared;
    }
    let projection = offset_x * dx + offset_y * dy;
    if projection <= 0 {
        return offset_x * offset_x + offset_y * offset_y <= radius_squared;
    }
    if projection >= length_squared {
        let end_x = i128::from(point.0 - end.0);
        let end_y = i128::from(point.1 - end.1);
        return end_x * end_x + end_y * end_y <= radius_squared;
    }
    let perpendicular = offset_x * dy - offset_y * dx;
    perpendicular
        .checked_mul(perpendicular)
        .is_some_and(|distance| distance <= radius_squared * length_squared)
}

fn segments_intersect(
    first_start: (i64, i64),
    first_end: (i64, i64),
    second_start: (i64, i64),
    second_end: (i64, i64),
) -> bool {
    let first_left = cross(first_start, first_end, second_start);
    let first_right = cross(first_start, first_end, second_end);
    let second_left = cross(second_start, second_end, first_start);
    let second_right = cross(second_start, second_end, first_end);
    if first_left == 0 && point_on_segment(second_start, first_start, first_end)
        || first_right == 0 && point_on_segment(second_end, first_start, first_end)
        || second_left == 0 && point_on_segment(first_start, second_start, second_end)
        || second_right == 0 && point_on_segment(first_end, second_start, second_end)
    {
        return true;
    }
    first_left.signum() != first_right.signum() && second_left.signum() != second_right.signum()
}

fn cross(origin: (i64, i64), left: (i64, i64), right: (i64, i64)) -> i128 {
    i128::from(left.0 - origin.0) * i128::from(right.1 - origin.1)
        - i128::from(left.1 - origin.1) * i128::from(right.0 - origin.0)
}

fn point_on_segment(point: (i64, i64), start: (i64, i64), end: (i64, i64)) -> bool {
    (start.0.min(end.0)..=start.0.max(end.0)).contains(&point.0)
        && (start.1.min(end.1)..=start.1.max(end.1)).contains(&point.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oil_template_mask_has_112_cells_and_symmetric_rotation() {
        let radius_q32 = 30 << 32;
        let mask = oil_circle_template_mask(radius_q32).unwrap();
        assert_eq!(mask.len(), 12);
        let total: u32 = mask.iter().map(|col| col.count_ones()).sum();
        assert_eq!(total, 112);
        assert_eq!(rotate_oil_grid_rows(&mask), mask);
        assert_eq!(rotate_oil_grid_rows_sized(&mask, 12), mask);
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

        assert_eq!(ticks(0.2, 0.0, 0.0, 0.2, 3), [6, 10, 14]);
        assert_eq!(ticks(0.5, 0.0, 0.0, 0.25, 3), [12, 17, 22]);
        assert_eq!(ticks(0.2, 0.0, 0.0, 0.02, 3), [6, 7, 8]);

        assert_eq!(ticks(1.0, 0.0, 0.0, 0.0, 3), [22, 23, 24]);
        let falling_zero = ticks(1.0, 0.5, 200.0, 0.0, 3);
        assert_eq!(
            falling_zero,
            [falling_zero[0], falling_zero[0] + 1, falling_zero[0] + 2]
        );

        assert_eq!(ticks(0.0, 0.0, 0.0, 0.2, 2), [3, 7]);
        assert_eq!(ticks(0.02, 0.0, 0.0, 0.2, 2), [3, 7]);
        assert_eq!(ticks(0.0, 1.0, 200.0, 0.2, 2), [3, 7]);
        assert_eq!(ticks(0.04, 1.0, 650.0, 0.2, 3), [3, 6, 10]);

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
        assert!(skill_schedule_power(one_sec, one_sec, 1, 0, 1).is_err());
        assert!(skill_schedule_power(-1, 0, 0, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, -1, one_sec, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, one_sec, -1, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, 0, 0, -1, 2).is_err());
        assert!(skill_schedule_power(i64::MAX, 0, 0, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, i64::MAX, one_sec, 0, 1).is_err());
        assert!(skill_schedule_power(one_sec, 0, 0, i64::MAX, 2).is_err());
        assert!(skill_schedule_power(2 * one_sec, 2 * one_sec, i64::MAX, 0, 1).is_err());
        let huge_interval = 10_000_000_i64 << 32;
        assert!(skill_schedule_power(one_sec, 0, 0, huge_interval, 100).is_err());
    }
}
