//! Native Q32.32 arithmetic shared by document admission and simulation.

pub const Q32_ONE: i64 = 1 << 32;
pub const C0_1_RAW: i64 = 0x1999_9999;
/// Duration of one logic tick in Q32.32 seconds.
pub const LOGIC_DELTA_RAW: i64 = 0x0CCC_CCCC;

/// Fast polynomial Q32.32 square-root approximation. Both the input and output
/// are Q32.32 values. A negative input returns the NaN sentinel; zero returns
/// zero.
#[inline]
#[must_use]
pub fn fpcs_sqrt_fastest(value: i64) -> i64 {
    if value < 0 {
        return i64::MIN + 1;
    }
    if value == 0 {
        return 0;
    }
    // The polynomial reads just the 30 bits below the leading one.
    // Align that one to bit 63 and discard it after shifting the fraction.
    let leading = value.leading_zeros();
    let coefficient = ((value << leading) >> 33) & 0x3fff_ffff;
    let mut variable = coefficient.wrapping_mul(0x0664_5730);
    variable =
        (i64::from_ne_bytes(0xF90F_54C4_0000_0000_u64.to_ne_bytes()).wrapping_add(variable)) >> 32;
    let coefficient = coefficient.wrapping_shl(2);
    variable = variable.wrapping_mul(coefficient);
    variable = (0x1FDA_0F0B_0000_0000_i64.wrapping_add(variable)) >> 32;
    variable = coefficient.wrapping_mul(variable);
    variable = (0x4000_0000_0000_0000_i64.wrapping_add(variable)) >> 32;
    // The Q32.32 exponent is 31 - leading, odd for an even leading count.
    let odd_factor = if leading & 1 == 0 {
        0x0001_6A09_E664
    } else {
        Q32_ONE
    };
    let result = (odd_factor.wrapping_mul(variable) >> 30) & !3;
    // floor((31 - leading) / 2) = 15 - floor(leading / 2). The shift
    // by 30 above leaves ample headroom to apply the left shift first.
    (result << 15) >> (leading / 2)
}

/// Raw Q32.32 product, including the wraparound used by the RVO solver.
/// An arithmetic shift retains bits 32 through 95 even for negative products.
#[inline]
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "finite Q32.32 multiplication wraps on overflow"
)]
pub const fn q32_raw_mul(left: i64, right: i64) -> i64 {
    ((left as i128 * right as i128) >> 32) as i64
}

/// Saturating/sentinel-aware Q32.32 multiplication: finite products retain
/// their low 64 bits; infinity and NaN sentinels are handled before the
/// ordinary product.
#[inline]
#[must_use]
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
    q32_raw_mul(left, right)
}

/// Q32.32 division rounding the quotient's magnitude to nearest.
#[inline]
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "the rounded magnitude is checked before conversion in this const function"
)]
pub const fn q32_div(numerator: i64, denominator: i64) -> i64 {
    if denominator == 0 {
        return if numerator < 0 { i64::MIN } else { i64::MAX };
    }
    let num_abs = numerator.unsigned_abs();
    let den_abs = denominator.unsigned_abs();
    let rounded = if num_abs <= u32::MAX as u64 {
        let scaled = num_abs << 32;
        let quotient = scaled / den_abs;
        let remainder = scaled % den_abs;
        (quotient + (remainder >= den_abs.div_ceil(2)) as u64) as u128
    } else if num_abs == Q32_ONE as u64 {
        // Normalizing a vector divides 1 by its length. Its scaled numerator
        // is 2^64. Divide 2^64 - 1 and count the missing bit in the remainder
        // so this frequent reciprocal still takes one 64-bit division.
        let quotient = u64::MAX / den_abs;
        let remainder = u64::MAX % den_abs;
        quotient as u128 + (remainder + 1 >= den_abs.div_ceil(2)) as u128
    } else {
        // The scaled magnitude uses at most 96 bits, leaving room to round
        // ties away from zero before the division.
        let scaled = (num_abs as u128) << 32;
        (scaled + (den_abs >> 1) as u128) / den_abs as u128
    };
    let negative = (numerator < 0) != (denominator < 0);
    if rounded > i64::MAX as u128 {
        if negative { i64::MIN } else { i64::MAX }
    } else if negative {
        -(rounded as i64)
    } else {
        rounded as i64
    }
}

/// Tolerance-aware Q32.32 strict less-than: within 43 raw either way counts as
/// equal; always false against the NaN sentinel.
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

/// Tolerance-aware Q32.32 less-than-or-equal: differences of up to 43 raw
/// count as equal.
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

    #[test]
    fn square_root_keeps_the_polynomial_at_exponent_boundaries() {
        assert_eq!(fpcs_sqrt_fastest(i64::MIN), i64::MIN + 1);
        assert_eq!(fpcs_sqrt_fastest(-1), i64::MIN + 1);
        assert_eq!(fpcs_sqrt_fastest(0), 0);
        for k in 0..=31 {
            // The square root of 4^k raw is 2^(k+16) raw.
            assert_eq!(fpcs_sqrt_fastest(1 << (2 * k)), 1 << (k + 16));
        }
        // The polynomial discards two low bits before rescaling.
        assert_eq!(fpcs_sqrt_fastest(2), 92_681);
        assert_eq!(fpcs_sqrt_fastest(Q32_ONE - 1), Q32_ONE - 6);
        assert_eq!(fpcs_sqrt_fastest(Q32_ONE + 1), Q32_ONE);
        assert_eq!(fpcs_sqrt_fastest(i64::MAX), 199_032_864_636_928);
    }

    #[test]
    fn raw_products_keep_the_middle_bits_even_at_sentinels() {
        assert_eq!(q32_raw_mul(-1, Q32_ONE / 2), -1);
        assert_eq!(q32_raw_mul(i64::MAX, 2 * Q32_ONE), -2);
        assert_eq!(q32_raw_mul(i64::MIN, -Q32_ONE), i64::MIN);
        assert_eq!(q32_raw_mul(i64::MIN + 1, 0), 0);
        assert_eq!(q32_mul(i64::MIN + 1, 0), i64::MIN + 1);
    }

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
            Q32_ONE + 1,
            -(Q32_ONE + 1),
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
