//! The build's `GRRandom` type 1: `RanState` xoshiro256** plus its integer projection.

use crate::fixed::q32_mul;

#[derive(Debug, Clone, Copy)]
pub struct GrRandom {
    state: [u64; 4],
}

impl GrRandom {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let mut state = Self {
            state: [seed, 255, 0, 0],
        };
        for _ in 0..16 {
            state.next_u64();
        }
        state
    }

    /// `FightTeam.RefreshRandomData`: builds one team's combat stream seeded by
    /// `(round + teamIndex) * 4444`.
    #[must_use]
    pub fn team_stream(round: u32, team: u32) -> Self {
        Self::new(u64::from(
            round
                .cast_signed()
                .wrapping_add(team.cast_signed())
                .wrapping_mul(4_444)
                .cast_unsigned(),
        ))
    }

    fn next_u64(&mut self) -> u64 {
        let [s0, s1, s2, s3] = self.state;
        let result = s1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t02 = s2 ^ s0;
        let t31 = s3 ^ s1;
        self.state[0] = s0 ^ t31;
        self.state[1] = t02 ^ s1;
        self.state[2] = t02 ^ (s1 << 17);
        self.state[3] = t31.rotate_left(45);
        result
    }

    fn next_inclusive(&mut self, low: i64, high: i64) -> i64 {
        debug_assert!(low <= high);
        let range = high.wrapping_sub(low).cast_unsigned();
        // Every bit up to the range's highest: a range that is itself a power
        // of two keeps its own bit, so a Rapid-Fire Turret's `± 1` draws
        // `+1` as well as `-1` and `0`.
        let mask = u64::MAX.checked_shr(range.leading_zeros()).unwrap_or(0);
        loop {
            let projected = self.next_u64() & mask;
            if projected <= range {
                return low.wrapping_add(projected.cast_signed());
            }
        }
    }

    /// Draws an integer uniformly in `[low, high]`.
    ///
    /// # Panics
    ///
    /// Panics if the sampled `i64` falls outside `i32`.
    pub fn next_between_inclusive(&mut self, low: i32, high: i32) -> i32 {
        i32::try_from(self.next_inclusive(i64::from(low), i64::from(high)))
            .expect("the sample remains inside the i32 input range")
    }

    /// Draws an integer uniformly in `[1 - range, range - 1]`.
    ///
    /// # Panics
    ///
    /// Panics if `range <= 0` or the sampled `i64` falls outside `i32`.
    pub fn next_in_range(&mut self, range: i32) -> i32 {
        debug_assert!(range > 0);
        i32::try_from(self.next_inclusive(i64::from(1 - range), i64::from(range - 1)))
            .expect("the sample remains inside the i32 input range")
    }

    /// `NextFixInRangePrecision`, which `NextFixInRange10` and
    /// `NextFixInRange100` call: an `FPoint` within `range` either way, a
    /// whole number of `factor_raw`s, the build's `C0_1` or `C0_01`. The range
    /// is counted in those steps by `FPoint.RoundToInt`, which rounds a half to
    /// the even neighbour, and the step is the truncated constant, so a draw
    /// of `n` is `n x factor_raw` exactly.
    ///
    /// `None` for a range of less than half a step, which leaves nothing to
    /// draw from.
    pub fn next_fix_in_range(
        &mut self,
        range_q32: i64,
        precision: i32,
        factor_raw: i64,
    ) -> Option<i64> {
        let scaled = q32_mul(range_q32, i64::from(precision) << 32);
        let (whole, fraction) = (scaled >> 32, scaled & 0xFFFF_FFFF);
        let steps = match fraction.cmp(&0x8000_0000) {
            std::cmp::Ordering::Less => whole,
            std::cmp::Ordering::Equal => whole + (whole & 1),
            std::cmp::Ordering::Greater => whole + 1,
        };
        let steps = i32::try_from(steps).ok().filter(|steps| *steps > 0)?;
        Some(i64::from(self.next_in_range(steps)) * factor_raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_native_ran_state_attack_stream() {
        let mut random = GrRandom::new(4_444);
        let actual = (0..12).map(|_| random.next_in_range(6)).collect::<Vec<_>>();
        assert_eq!(actual, [5, -1, 5, 4, 0, -2, -4, 1, 0, 3, 4, -4]);
    }

    /// The stream a unit's first attack interval is staggered by, read back
    /// out of the game.
    ///
    /// Three Marksmen in one round-one fight stored intervals of 55, 65 and 56
    /// ticks against a description of 62, and their `interval_offset` of
    /// `0.6` seconds is twelve ticks. Those three numbers are this stream's
    /// first three draws in that range, in spawn order, which is what says the
    /// stagger comes from the team stream seeded `(round + team) * 4444` and
    /// not from the match seed — the same layout answers the same numbers
    /// under any seed. `docs/rules/combat.md` carries the measurement.
    #[test]
    fn the_first_interval_stagger_is_this_stream() {
        // Round one, team zero: `(round + teamIndex) * 4444`.
        let mut random = GrRandom::new(4_444);
        let drawn = (0..3).map(|_| random.next_in_range(12)).collect::<Vec<_>>();
        assert_eq!(drawn, [-7, 3, -6]);
        let stored = drawn.iter().map(|draw| 62 + draw).collect::<Vec<_>>();
        assert_eq!(stored, [55, 65, 56], "what the game stored for each");
    }

    /// A range that is a power of two, which no unit's stagger is.
    ///
    /// The Rapid-Fire Turret's interval is 0.3 seconds with a random 0.1,
    /// six ticks `± 1`, and the draw spans the three values `-1..=1`, a range
    /// of two. Its shots in `tests/turret/rapid-fire-head-on.yaml` are 7 6 6
    /// 6 6 7 6 5 6 ticks apart: the stream after the Marksman's stagger
    /// (range twelve) and the turret's own (range two). A mask of the range's
    /// next power of two, less one, would never draw `+1`.
    #[test]
    fn a_power_of_two_range_keeps_its_top_value() {
        let mut random = GrRandom::new(4_444);
        random.next_in_range(12);
        random.next_in_range(2);
        let intervals = (0..9)
            .map(|_| 6 + random.next_in_range(2))
            .collect::<Vec<_>>();
        assert_eq!(intervals, [7, 6, 6, 6, 6, 7, 6, 5, 6]);
    }
}
