pub(crate) use mechcore_document::fixed::{
    clamp_magnitude_q32_raw, fpcs_sqrt_fastest, fpoint_less_or_equal, fpoint_less_than,
    native_q32_magnitude, q32_div, q32_mul, q32_raw_mul,
};

use super::*;

pub(in crate::fight) const fn gcd(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}

pub(in crate::fight) fn native_time_units_to_steps(time_units: u64) -> u64 {
    seconds_q32_to_steps(time_units_to_seconds_q32(time_units))
}

/// Native time units as Q32.32 seconds, the fraction truncated.
pub(crate) fn time_units_to_seconds_q32(time_units: u64) -> i64 {
    i64::try_from((u128::from(time_units) << 32) / u128::from(TIME_UNITS_PER_SECOND))
        .unwrap_or(i64::MAX)
}

/// `SkillAttackController.PerformAttack`: a blow whose attack point and
/// backswing, in whole ticks, outlast its interval is fitted into it. The
/// attack point is scaled by the interval over the two together, an `FPoint`
/// product whose fraction is dropped, and the backswing takes what is left of
/// the interval.
pub(in crate::fight) fn fitted_attack_timing(
    attack_point: u64,
    backswing: u64,
    interval: u64,
) -> (u64, u64) {
    let whole = attack_point.saturating_add(backswing);
    if whole <= interval {
        return (attack_point, backswing);
    }
    let q32 = |steps: u64| i64::try_from(steps).unwrap_or(i64::MAX >> 32) << 32;
    let rate = q32_div(q32(interval), q32(whole));
    let before = (q32_mul(q32(attack_point), rate).max(0).cast_unsigned()) >> 32;
    (before, interval.saturating_sub(before))
}

/// Whole logic ticks in an `FPoint` of seconds: `FightSkill.RefreshAttackInterval`
/// divides the interval by `FightUtility.DeltaTime` and keeps the integer part.
pub(in crate::fight) fn seconds_q32_to_steps(seconds_q32: i64) -> u64 {
    q32_div(seconds_q32, NATIVE_LOGIC_DELTA_Q32)
        .max(0)
        .cast_unsigned()
        >> 32
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn rotation_distance(left: i64, right: i64) -> i64 {
    ((right.rem_euclid(360_000) - left.rem_euclid(360_000) + 540_000).rem_euclid(360_000) - 180_000)
        .abs()
}

pub(in crate::fight) fn mdeg_to_degrees_q32(value: i64) -> i64 {
    i64::try_from(i128::from(value) * i128::from(Q32_ONE) / 1_000).unwrap_or(if value < 0 {
        i64::MIN
    } else {
        i64::MAX
    })
}

pub(in crate::fight) fn degrees_q32_to_mdeg(value: i64) -> i64 {
    degrees_q32_to_unwrapped_mdeg(value) % 360_000
}

pub(in crate::fight) fn degrees_q32_to_unwrapped_mdeg(value: i64) -> i64 {
    let scaled = i128::from(value) * 1_000;
    let rounded = if scaled >= 0 {
        (scaled + i128::from(Q32_ONE / 2)) >> 32
    } else {
        -((-scaled + i128::from(Q32_ONE / 2)) >> 32)
    };
    i64::try_from(rounded).unwrap_or(if rounded < 0 { i64::MIN } else { i64::MAX })
}

pub(in crate::fight) fn rotate_towards_q32(current: i64, target: i64, maximum: i64) -> i64 {
    rotate_towards_q32_unwrapped(current, target, maximum).rem_euclid(360_i64 << 32)
}

pub(in crate::fight) fn rotate_towards_q32_unwrapped(
    current: i64,
    target: i64,
    maximum: i64,
) -> i64 {
    // FightTransform.RotateTo returns before changing rotation when the
    // converted angle compares equal under FPoint's tolerance.
    if fpoint_equal(current, target) {
        return current;
    }
    let full = 360_i64 << 32;
    let half = 180_i64 << 32;
    let current = current.rem_euclid(full);
    let target = target.rem_euclid(full);
    let mut delta = (target - current).rem_euclid(full);
    if fpoint_less_than(half, delta) {
        delta -= full;
    }
    // RotateLeft/RotateRight use FPoint.Min(distance, rotateDelta), whose
    // equal-within-tolerance branch returns the second argument.
    let turn = fpoint_min(delta.abs(), maximum);
    current + if delta < 0 { -turn } else { turn }
}

pub(in crate::fight) fn rotation_distance_q32(left: i64, right: i64) -> i64 {
    let full = 360_i64 << 32;
    let half = 180_i64 << 32;
    ((right.rem_euclid(full) - left.rem_euclid(full) + full + half).rem_euclid(full) - half).abs()
}

/// `LineRange.Overlaps(CircleRange)`: a circle on either end of the stretch,
/// or one whose centre lies nearer the stretch than its radius and half the
/// width (`FightUtility.CalculateIsDistanceFromPointToLineBiggerThanValue2D`).
pub(in crate::fight) fn line_overlaps_circle_q32(
    start: super::rvo::FixedVec2,
    end: super::rvo::FixedVec2,
    width_q32: i64,
    center: super::rvo::FixedVec2,
    radius_q32: i64,
) -> bool {
    if center == start || center == end {
        return true;
    }
    let from_start = center.sub(start);
    let along = end.sub(start);
    let length_sq = along.dot(along);
    let distance_sq = if length_sq == 0 {
        from_start.sqr_magnitude()
    } else {
        let dot = from_start.dot(along);
        if dot < 1 {
            from_start.sqr_magnitude()
        } else if dot < length_sq {
            let cross =
                q32_mul(along.x, from_start.y).saturating_sub(q32_mul(along.y, from_start.x));
            q32_div(q32_mul(cross, cross), length_sq)
        } else {
            center.sub(end).sqr_magnitude()
        }
    };
    let reach = radius_q32.saturating_add(width_q32 / 2);
    fpoint_less_than(distance_sq, q32_mul(reach, reach))
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn magnitude(x: i64, z: i64) -> i64 {
    integer_sqrt(i128::from(x) * i128::from(x) + i128::from(z) * i128::from(z))
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn q32_distance_within(
    source_x_q32: i64,
    source_z_q32: i64,
    target_x_q32: i64,
    target_z_q32: i64,
    bound_space: i64,
) -> bool {
    let dx = i128::from(target_x_q32) - i128::from(source_x_q32);
    let dz = i128::from(target_z_q32) - i128::from(source_z_q32);
    let bound = i128::from(space_to_q32(bound_space).max(0));
    dx.saturating_mul(dx).saturating_add(dz.saturating_mul(dz)) <= bound.saturating_mul(bound)
}

pub(crate) fn space_to_q32(value: i64) -> i64 {
    // Map coordinates and attack ranges fit in the integer half of Q32.32.
    // Keep the wider calculation for outliers, including saturated ranges.
    if let Some(scaled) = value.checked_mul(Q32_ONE) {
        return scaled / SPACE_UNITS_PER_METER;
    }
    i64::try_from(i128::from(value) * i128::from(Q32_ONE) / i128::from(SPACE_UNITS_PER_METER))
        .unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

pub(in crate::fight) fn q32_to_space_rounded(value: i64) -> i64 {
    let scaled = i128::from(value) * i128::from(SPACE_UNITS_PER_METER);
    let rounded = if scaled >= 0 {
        (scaled + i128::from(Q32_ONE / 2)) >> 32
    } else {
        -((-scaled + i128::from(Q32_ONE / 2)) >> 32)
    };
    i64::try_from(rounded).unwrap_or(if rounded < 0 { i64::MIN } else { i64::MAX })
}

/// `FPoint.op_Equality`: within 43 raw either way, false against the sentinel.
#[allow(
    clippy::cast_sign_loss,
    reason = "the unsigned comparison reproduces the build's tolerance test"
)]
pub(in crate::fight) fn fpoint_equal(left: i64, right: i64) -> bool {
    const SENTINEL: i64 = i64::MIN + 1;
    left != SENTINEL && right != SENTINEL && (left.wrapping_sub(right).wrapping_add(43) as u64) < 87
}

/// `FPoint.op_GreaterThan`: the same 43-raw tolerance, the other way.
pub(in crate::fight) fn fpoint_greater_than(left: i64, right: i64) -> bool {
    fpoint_less_than(right, left)
}

/// `FPoint.op_GreaterThanOrEqual`: true within 43 raw below, false against
/// the sentinel.
pub(in crate::fight) fn fpoint_greater_or_equal(left: i64, right: i64) -> bool {
    const SENTINEL: i64 = i64::MIN + 1;
    left != SENTINEL && right != SENTINEL && !fpoint_less_than(left, right)
}

/// Native `FPoint.Min` and `FPoint.Max` delegate to the tolerant comparison
/// above and return their second argument when the operands compare equal.
/// Preserve that argument-order tie behaviour: quadtree bounds and branch
/// radii feed their result back into later center and reach calculations.
pub(in crate::fight) fn fpoint_min(first: i64, second: i64) -> i64 {
    if fpoint_less_than(first, second) {
        first
    } else {
        second
    }
}

pub(in crate::fight) fn fpoint_max(first: i64, second: i64) -> i64 {
    if fpoint_less_than(second, first) {
        first
    } else {
        second
    }
}

pub(in crate::fight) fn native_q32_magnitude_3d(x: i64, y: i64, z: i64) -> i64 {
    // `FVector3.SqrMagnitude` adds finite products in this order, wrapping.
    let square = q32_mul(y, y)
        .wrapping_add(q32_mul(x, x))
        .wrapping_add(q32_mul(z, z));
    fpcs_sqrt_fastest(square)
}

/// `FPCSMath.LogFastest`: the natural log of a positive Q32.32 number, its
/// mantissa's by a polynomial and its exponent's by ln 2.
pub(in crate::fight) fn fpcs_log_fastest(value: i64) -> i64 {
    debug_assert!(value > 0, "a logarithm of a positive number");
    let exponent = 31 - i64::from(value.leading_zeros());
    let normalized = if exponent >= 0 {
        value >> exponent
    } else {
        value.wrapping_shl(u32::try_from(-exponent).unwrap_or(0))
    };
    let fraction = normalized
        .wrapping_mul(0x4000_0000)
        .wrapping_sub(0x4000_0000_0000_0000);
    let x = (fraction >> 32).wrapping_mul(4);
    let mut y = i64::from((fraction >> 32) as i32)
        .wrapping_mul(0x084E_2FD8)
        .wrapping_sub(0x08E1_E9C8_0000_0000)
        >> 32;
    y = y.wrapping_mul(x).wrapping_add(0x12D0_23B3_0000_0000) >> 32;
    y = y.wrapping_mul(x).wrapping_sub(0x1FA2_CDC8_0000_0000) >> 32;
    y = y.wrapping_mul(x).wrapping_add(0x3FFD_8DE6_0000_0000) >> 32;
    ((x.wrapping_mul(y) >> 30) & !3).wrapping_add(exponent.wrapping_mul(0xB172_17F7))
}

/// `FPCSMath.Exp2Fastest`: two to a Q32.32 power, its fraction's by a
/// polynomial, shifted by its whole part.
pub(in crate::fight) fn fpcs_exp2_fastest(value: i64) -> i64 {
    if value > 0x1F_FFFF_FFFF {
        return 0x7FFF_FFFF_FFFF_FFFE;
    }
    if value < -0x1F_FFFF_FFFF {
        return 0;
    }
    let fraction = (value >> 2) & 0x3FFF_FFFF;
    let small = i64::from(fraction as i32);
    let inner = i64::from(
        (small
            .wrapping_mul(0x1409_5EA4)
            .wrapping_add(0x0E7B_D338_0000_0000)
            >> 32) as i32,
    );
    let term = small
        .wrapping_mul(inner)
        .wrapping_mul(4)
        .cast_unsigned()
        .wrapping_add(0x2C81_D51F_0000_0000)
        >> 32;
    let mantissa =
        ((term.wrapping_mul(fraction.cast_unsigned()) >> 28) + 0x1_0000_0000) & 0x3_FFFF_FFFC;
    let whole = value >> 32;
    if value < 0 {
        (mantissa >> ((-whole) & 63)).cast_signed()
    } else {
        (mantissa << (whole & 63)).cast_signed()
    }
}

/// `FPoint.Pow` of a positive base, `FPCSMath.PowFastest`: two to the
/// exponent times the base's natural log times log2 e. Four to the 1.5 is
/// 7.99999998.
pub(in crate::fight) fn fpcs_pow_fastest(base: i64, exponent: i64) -> i64 {
    if exponent == 0 {
        return 1 << 32;
    }
    if base == 0 {
        return 0;
    }
    let power = q32_mul(fpcs_log_fastest(base), exponent);
    fpcs_exp2_fastest(q32_mul(power, 0x1_7154_7652))
}

pub(in crate::fight) fn q32_exponent(value: i64) -> i32 {
    debug_assert!(value > 0);
    31 - i32::try_from(value.leading_zeros()).unwrap_or(64)
}

pub(in crate::fight) fn normalize_q32(value: i64, exponent: i32) -> i64 {
    if exponent >= 0 {
        value >> exponent
    } else {
        value.wrapping_shl(exponent.unsigned_abs())
    }
}

pub(in crate::fight) fn fpcs_atan2_div_fastest(y: i64, x: i64) -> i32 {
    debug_assert!(y >= 0 && x > 0 && y <= x);
    let exponent = q32_exponent(x);
    let normalized_y = normalize_q32(y, exponent);
    let normalized_x = normalize_q32(x, exponent);
    let mut variable = (i64::from_ne_bytes(0xC000_0000_0000_0000_u64.to_ne_bytes())
        .wrapping_add(normalized_x.wrapping_shl(30)))
        >> 32;
    variable = variable.wrapping_mul(0x279B_5BB0);
    let coefficient = ((i64::from_ne_bytes(0xDD58_0FC7_0000_0000_u64.to_ne_bytes())
        .wrapping_add(variable))
        >> 32)
        .wrapping_mul(
            ((i64::from_ne_bytes(0xC000_0000_0000_0000_u64.to_ne_bytes())
                .wrapping_add(normalized_x.wrapping_shl(30)))
                >> 32)
                .wrapping_shl(2),
        );
    let polynomial = (0x37FD_4590_0000_0000_i64.wrapping_add(coefficient)) >> 32;
    let argument = ((i64::from_ne_bytes(0xC000_0000_0000_0000_u64.to_ne_bytes())
        .wrapping_add(normalized_x.wrapping_shl(30)))
        >> 32)
        .wrapping_shl(2);
    let polynomial = polynomial.wrapping_mul(argument);
    let polynomial = (i64::from_ne_bytes(0xC0C3_D3BF_0000_0000_u64.to_ne_bytes())
        .wrapping_add(polynomial))
        >> 32;
    let polynomial = polynomial.wrapping_mul(argument);
    let polynomial = (0x4000_0000_0000_0000_i64.wrapping_add(polynomial)) >> 32;
    let y_quarter = normalized_y >> 2;
    i32::try_from(polynomial.wrapping_mul(y_quarter) >> 30).unwrap_or(i32::MAX)
}

pub(in crate::fight) fn fpcs_atan_polynomial(divided: i32, sign_mask: i64) -> i64 {
    let variable = i64::from(divided);
    let mut polynomial = variable.wrapping_mul(0x2651_FC38);
    polynomial = (i64::from_ne_bytes(0xE8C5_3128_0000_0000_u64.to_ne_bytes())
        .wrapping_add(polynomial))
        >> 32;
    let argument = variable.wrapping_shl(2);
    polynomial = polynomial.wrapping_mul(argument);
    polynomial = (i64::from_ne_bytes(0xFFE4_A871_0000_0000_u64.to_ne_bytes())
        .wrapping_add(polynomial))
        >> 32;
    polynomial = polynomial.wrapping_mul(argument);
    polynomial = (0x4005_9E04_0000_0000_i64.wrapping_add(polynomial)) >> 32;
    polynomial = polynomial.wrapping_mul(argument) >> 30;
    (polynomial & !3) ^ sign_mask
}

pub(crate) fn fpcs_atan2_fastest(y: i64, x: i64) -> i64 {
    const PI_OVER_TWO: i64 = 0x1921_FB544;
    const PI: i64 = 0x3243_F6A89;
    if x == 0 {
        return match y.cmp(&0) {
            Ordering::Greater => PI_OVER_TWO,
            Ordering::Less => -PI_OVER_TWO,
            Ordering::Equal => 0,
        };
    }
    let absolute_x = x.saturating_abs();
    let absolute_y = y.saturating_abs();
    let sign_mask = (x ^ y) >> 63;
    if absolute_x < absolute_y {
        let divided = fpcs_atan2_div_fastest(absolute_x, absolute_y);
        let approximate = fpcs_atan_polynomial(divided, sign_mask);
        if y > 0 {
            PI_OVER_TWO.wrapping_sub(approximate)
        } else {
            (-PI_OVER_TWO).wrapping_sub(approximate)
        }
    } else {
        let divided = fpcs_atan2_div_fastest(absolute_y, absolute_x);
        let approximate = fpcs_atan_polynomial(divided, sign_mask);
        if x > 0 {
            approximate
        } else if y >= 0 {
            approximate.wrapping_add(PI)
        } else {
            approximate.wrapping_sub(PI)
        }
    }
}

/// `FPCSMath.AsinFastest`: none outside [-1, 1], where the build answers
/// `NaN`.
pub(crate) fn fpcs_asin_fastest(value: i64) -> Option<i64> {
    if !(-Q32_ONE..=Q32_ONE).contains(&value) {
        return None;
    }
    let complement = q32_mul(Q32_ONE.saturating_sub(value), Q32_ONE.saturating_add(value));
    Some(fpcs_atan2_fastest(value, fpcs_sqrt_fastest(complement)))
}

pub(crate) fn fpcs_acos_fastest(value: i64) -> i64 {
    let complement = q32_mul(Q32_ONE.saturating_sub(value), Q32_ONE.saturating_add(value));
    fpcs_atan2_fastest(fpcs_sqrt_fastest(complement), value)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the 32-bit truncation and sign reinterpretation reproduce the build's Q32.32 arithmetic"
)]
pub(crate) fn fpcs_sin_fastest(value: i64) -> i64 {
    let turn = q32_mul(value, 0x28BE_60DC) as i32;
    let doubled = turn.wrapping_mul(2);
    let folded = 0x8000_0000_u32.wrapping_sub(turn as u32) as i32;
    let coordinate = i64::from(if doubled ^ turn >= 0 { turn } else { folded });
    let scaled_coordinate = coordinate.wrapping_mul(4);
    let squared = coordinate.wrapping_mul(scaled_coordinate) >> 32;
    let coefficient = i64::from_ne_bytes(0xD6CF_6F97_0000_0000_u64.to_ne_bytes())
        .wrapping_add(squared.wrapping_mul(0x12A2_8C60))
        >> 32;
    let polynomial = i64::from_ne_bytes(0x6487_ED51_0000_0000_u64.to_ne_bytes())
        .wrapping_add(coefficient.wrapping_mul(squared).wrapping_mul(4))
        >> 32;
    polynomial.wrapping_mul(scaled_coordinate) >> 30 & !3
}

pub(crate) fn fpcs_cos_fastest(value: i64) -> i64 {
    fpcs_sin_fastest(value.saturating_add(0x1_921F_B544))
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn integer_sqrt(value: i128) -> i64 {
    if value <= 0 {
        return 0;
    }
    let value = u128::try_from(value).unwrap_or(u128::MAX);
    let mut low = 0_u128;
    let mut high = value.min(u128::from(u64::MAX));
    while low < high {
        let middle = (low + high).div_ceil(2);
        if middle <= value / middle {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    i64::try_from(low).unwrap_or(i64::MAX)
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn direction_mdeg(dx: i64, dz: i64) -> i64 {
    direction_mdeg_q32_raw(space_to_q32(dx), space_to_q32(dz))
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(in crate::fight) fn direction_mdeg_q32_raw(dx: i64, dz: i64) -> i64 {
    degrees_q32_to_mdeg(direction_degrees_q32_raw(dx, dz))
}

/// `FightUtility.CalculateAngle`: the relative angle and whether the target
/// lies on the left. `ClampRotation` and the half-turn test use `FPoint`
/// comparisons, so an angle down to -43 raw remains negative rather than
/// becoming a positive distance around the circle.
pub(in crate::fight) fn calculate_angle_q32(rotation: i64, dx: i64, dz: i64) -> (i64, bool) {
    if fpoint_equal(dx, 0) && fpoint_equal(dz, 0) {
        return (0, false);
    }
    let delta = clamp_rotation(direction_degrees_q32_raw(dx, dz).saturating_sub(rotation));
    let left = fpoint_greater_than(delta, 180_i64 << 32);
    (
        if left {
            (360_i64 << 32).saturating_sub(delta)
        } else {
            delta
        },
        left,
    )
}

/// The rotation `FightTransform.RotateTo` turns towards along a direction:
/// none along a zero one, which it returns on without turning. A unit whose
/// target stands on its own position keeps its facing. The vector's
/// components use `FPoint` equality, as `FVector3.op_Equality` does.
pub(in crate::fight) fn turn_direction_q32(dx: i64, dz: i64) -> Option<i64> {
    (!fpoint_equal(dx, 0) || !fpoint_equal(dz, 0)).then(|| direction_degrees_q32_raw(dx, dz))
}

/// `FightUtility.ConvertToAngle`: the angle from forward, mirrored to the left
/// half only when it and `-dx` both exceed zero by more than the 43 raw units
/// `FPoint`'s comparisons count as equal. A target 6 raw units left of dead
/// ahead is therefore faced at +0.245°, as `AcosFastest(1)` reads it.
pub(in crate::fight) fn direction_degrees_q32_raw(dx: i64, dz: i64) -> i64 {
    if dx == 0 && dz == 0 {
        return 0;
    }
    let magnitude = native_q32_magnitude(dx, dz);
    if magnitude <= 0 {
        return 0;
    }
    let cosine = q32_div(dz, magnitude).clamp(-Q32_ONE, Q32_ONE);
    let radians = fpcs_acos_fastest(cosine);
    let degrees = q32_mul(radians, 0x0039_4BB8_34C8);
    let degrees = if fpoint_less_than(0, degrees) && fpoint_less_than(dx, 0) {
        (360_i64 << 32).saturating_sub(degrees)
    } else {
        degrees
    };
    degrees.rem_euclid(360_i64 << 32)
}

#[cfg(test)]
mod tests {
    use super::fpcs_pow_fastest;

    #[test]
    fn space_conversion_truncates_towards_zero_on_both_sides_of_the_fast_path() {
        use super::{Q32_ONE, SPACE_UNITS_PER_METER, space_to_q32};
        for value in [
            i64::MIN,
            i64::from(i32::MIN) - 1,
            i64::from(i32::MIN),
            -1001,
            -1,
            0,
            1,
            1001,
            i64::from(i32::MAX),
            i64::from(i32::MAX) + 1,
            i64::MAX,
        ] {
            let wide = i128::from(value) * i128::from(Q32_ONE) / i128::from(SPACE_UNITS_PER_METER);
            assert_eq!(
                i128::from(space_to_q32(value)),
                wide.clamp(i128::from(i64::MIN), i128::from(i64::MAX))
            );
        }
    }

    #[test]
    fn line_overlap_preserves_native_cross_square_overflow() {
        use super::{line_overlaps_circle_q32, rvo::FixedVec2};
        let point = |x: i64, y: i64| FixedVec2 {
            x: x << 32,
            y: y << 32,
        };
        // FightUtility squares the cross product before dividing. For this
        // long segment, 50,000 squared wraps the finite FPoint product.
        // This numeric boundary belongs here: a Mobile Beacon's mouse
        // placement admits only 200 m per segment, not a 500 m path leg.
        assert!(line_overlaps_circle_q32(
            point(0, 0),
            point(500, 0),
            40 << 32,
            point(100, 100),
            10 << 32
        ));
        assert!(!line_overlaps_circle_q32(
            point(0, 0),
            point(200, 0),
            40 << 32,
            point(100, 100),
            10 << 32
        ));
    }

    /// `FPoint.Pow` falls just short of a whole power: four to the 1.5 is
    /// 7.99999998, and five to it, of a 10-metre radius over a Crawler's 2,
    /// 11.18; a Marksman killed under Replicate leaves 7 Crawlers.
    #[test]
    fn fpoint_pow_falls_short_of_a_whole_power() {
        let half = 0x1_8000_0000;
        assert_eq!(fpcs_pow_fastest(4 << 32, half), 34_359_738_304);
        assert_eq!(fpcs_pow_fastest(4 << 32, half) >> 32, 7);
        assert_eq!(fpcs_pow_fastest(5 << 32, half) >> 32, 11);
        assert_eq!(fpcs_pow_fastest(1 << 32, half), 1 << 32);
    }
}
