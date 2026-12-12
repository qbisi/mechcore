//! Native Q32.32 arithmetic shared by document admission and simulation.

pub const Q32_ONE: i64 = 1 << 32;
pub const C0_1_RAW: i64 = 0x1999_9999;
/// Duration of one logic tick in Q32.32 seconds.
pub const LOGIC_DELTA_RAW: i64 = 0x0CCC_CCCC;

/// `FPoint.RawSqrt`, the polynomial approximation of `FPCSMath.SqrtFastest`.
/// Both the input and output are Q32.32 values. A negative input returns
/// the native NaN sentinel; zero returns zero.
#[inline]
#[must_use]
pub fn fpcs_sqrt_fastest(value: i64) -> i64 {
    if value < 0 {
        return i64::MIN + 1;
    }
    if value == 0 {
        return 0;
    }
    let exponent = 31 - i32::try_from(value.leading_zeros()).unwrap_or(64);
    let normalized = if exponent >= 0 {
        value >> exponent
    } else {
        value.wrapping_shl(exponent.unsigned_abs())
    };
    let mut variable = (i64::from_ne_bytes(0xC000_0000_0000_0000_u64.to_ne_bytes())
        .wrapping_add(normalized.wrapping_shl(30)))
        >> 32;
    let coefficient = variable;
    variable = variable.wrapping_mul(0x0664_5730);
    variable =
        (i64::from_ne_bytes(0xF90F_54C4_0000_0000_u64.to_ne_bytes()).wrapping_add(variable)) >> 32;
    let coefficient = coefficient.wrapping_shl(2);
    variable = variable.wrapping_mul(coefficient);
    variable = (0x1FDA_0F0B_0000_0000_i64.wrapping_add(variable)) >> 32;
    variable = coefficient.wrapping_mul(variable);
    variable = (0x4000_0000_0000_0000_i64.wrapping_add(variable)) >> 32;
    let odd_factor = if exponent & 1 == 0 {
        Q32_ONE
    } else {
        0x0001_6A09_E664
    };
    let mut result = odd_factor.wrapping_mul(variable) >> 30;
    result &= !3;
    let half_exponent = exponent >> 1;
    if half_exponent >= 0 {
        result.wrapping_shl(half_exponent.cast_unsigned())
    } else {
        result >> half_exponent.unsigned_abs()
    }
}

/// `FPoint.op_Multiply`: finite products retain their low 64 bits; its
/// infinity and NaN sentinels are handled before the ordinary product.
#[inline]
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "native finite FPoint multiplication wraps"
)]
pub fn q32_mul(left: i64, right: i64) -> i64 {
    const NAN: i64 = i64::MIN + 1;
    if left == NAN || right == NAN {
        return NAN;
    }
    if [i64::MIN, i64::MAX].contains(&left) || [i64::MIN, i64::MAX].contains(&right) {
        return match left.signum() * right.signum() {
            0 => NAN,
            1 => i64::MAX,
            _ => i64::MIN,
        };
    }
    ((i128::from(left) * i128::from(right)) >> 32) as i64
}

/// `FPoint.RawDiv`: Q32.32 division rounding the quotient's magnitude to nearest.
#[inline]
#[must_use]
pub fn q32_div(numerator: i64, denominator: i64) -> i64 {
    if denominator == 0 {
        return if numerator < 0 { i64::MIN } else { i64::MAX };
    }
    let num_abs = numerator.unsigned_abs();
    let den_abs = denominator.unsigned_abs();
    let rounded = if u32::try_from(num_abs).is_ok() {
        let scaled = num_abs << 32;
        let quotient = scaled / den_abs;
        let remainder = scaled % den_abs;
        u128::from(quotient + u64::from(remainder >= den_abs.div_ceil(2)))
    } else {
        let scaled = u128::from(num_abs) << 32;
        let divisor = u128::from(den_abs);
        let quotient = scaled / divisor;
        let remainder = scaled % divisor;
        quotient.saturating_add(u128::from(remainder.saturating_mul(2) >= divisor))
    };
    if (numerator < 0) == (denominator < 0) {
        i64::try_from(rounded).unwrap_or(i64::MAX)
    } else {
        i64::try_from(rounded)
            .ok()
            .and_then(i64::checked_neg)
            .unwrap_or(i64::MIN)
    }
}

/// `FPoint.op_LessThan`: within 43 raw either way counts as equal, false against sentinel.
#[inline]
#[must_use]
#[allow(
    clippy::cast_sign_loss,
    reason = "the unsigned comparison reproduces the build's tolerance test"
)]
pub fn fpoint_less_than(left: i64, right: i64) -> bool {
    const SENTINEL: i64 = i64::MIN + 1;
    if left == SENTINEL || right == SENTINEL {
        return false;
    }
    let difference = left.wrapping_sub(right);
    difference < 0 && (difference.wrapping_add(43) as u64) >= 87
}

/// `FPoint.op_LessThanOrEqual`: differences of up to 43 raw count as equal.
#[inline]
#[must_use]
pub fn fpoint_less_or_equal(left: i64, right: i64) -> bool {
    const NAN: i64 = i64::MIN + 1;
    if left == NAN || right == NAN {
        return false;
    }
    let difference = left.wrapping_sub(right);
    difference < 0 || difference <= 43
}

/// Native 2D magnitude via `fpcs_sqrt_fastest`.
#[inline]
#[must_use]
pub fn native_q32_magnitude(x: i64, z: i64) -> i64 {
    fpcs_sqrt_fastest(q32_mul(x, x).saturating_add(q32_mul(z, z)))
}

/// Clamps `(dx, dz)` to `maximum` using native Q32.32 arithmetic.
#[inline]
#[must_use]
pub fn clamp_magnitude_q32_raw(dx: i64, dz: i64, maximum: i64) -> (i64, i64) {
    let squared_magnitude = q32_mul(dx, dx).saturating_add(q32_mul(dz, dz));
    let squared_maximum = q32_mul(maximum, maximum);
    if !fpoint_less_than(squared_maximum, squared_magnitude) {
        return (dx, dz);
    }
    let magnitude = fpcs_sqrt_fastest(squared_magnitude);
    if magnitude <= 0 || maximum <= 0 {
        return (0, 0);
    }

    let inverse_magnitude = q32_div(Q32_ONE, magnitude);
    (
        q32_mul(q32_mul(dx, inverse_magnitude), maximum),
        q32_mul(q32_mul(dz, inverse_magnitude), maximum),
    )
}

/// Converts a Q32.32 fixed-point value to `f64`, rounded to 4 decimal places
/// with `-0.0` normalized to `0.0`.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "expanded document output represents Q32.32 coordinates as rounded f64 metres"
)]
pub fn q32_to_f64_rounded(raw: i64) -> f64 {
    let val = raw as f64 / Q32_ONE as f64;
    let rounded = (val * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q32_div_reference(numerator: i64, denominator: i64) -> i64 {
        if denominator == 0 {
            return if numerator < 0 { i64::MIN } else { i64::MAX };
        }
        let scaled = u128::from(numerator.unsigned_abs()) << 32;
        let divisor = u128::from(denominator.unsigned_abs());
        let quotient = scaled / divisor;
        let remainder = scaled % divisor;
        let rounded = quotient.saturating_add(u128::from(remainder.saturating_mul(2) >= divisor));
        if (numerator < 0) == (denominator < 0) {
            i64::try_from(rounded).unwrap_or(i64::MAX)
        } else {
            i64::try_from(rounded)
                .ok()
                .and_then(i64::checked_neg)
                .unwrap_or(i64::MIN)
        }
    }

    #[test]
    fn q32_div_fast_path_matches_u128_reference() {
        let nums = [
            0,
            1,
            -1,
            2,
            -2,
            3,
            -3,
            7,
            -7,
            Q32_ONE - 1,
            -(Q32_ONE - 1),
            Q32_ONE,
            -Q32_ONE,
            i64::from(u32::MAX),
            -i64::from(u32::MAX),
            i64::from(u32::MAX) + 1,
            -(i64::from(u32::MAX) + 1),
            i64::MAX,
            i64::MIN,
        ];
        let dens = [
            0,
            1,
            -1,
            2,
            -2,
            3,
            -3,
            4,
            -4,
            5,
            -5,
            Q32_ONE,
            -Q32_ONE,
            i64::from(u32::MAX),
            -i64::from(u32::MAX),
            i64::MAX,
            i64::MIN,
        ];
        for n in nums {
            for d in dens {
                assert_eq!(q32_div(n, d), q32_div_reference(n, d), "n={n}, d={d}");
            }
        }
    }
}
