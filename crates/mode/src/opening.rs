/// The match's reinforcement random stream.
///
/// `GRRandom` delegates to `RanState`, which is Lua 5.4's generator: xoshiro256\*\*
/// for the values and Lua's own rejection loop for a range. Both are reproduced
/// here rather than approximated, because the replay records the generator's
/// 256-bit state and a near miss would not land on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    state: [u64; 4],
}

impl Stream {
    /// The stream as it stands, which a replay records once per round.
    ///
    /// # Errors
    ///
    /// Refuses the all-zero state, which cannot be reached by this generator.
    pub fn from_state(state: [u64; 4]) -> Result<Self, String> {
        if state == [0; 4] {
            return Err("opening random state must not be all zero".into());
        }
        Ok(Self { state })
    }

    /// The stream a match seed starts, as `math_randomseed(seed, 0)` builds it.
    ///
    /// Lua fills the state with the seed, a constant, the second seed and zero,
    /// then throws away sixteen values to spread it. Every tracked match seed is
    /// positive, so which way a negative one widens is not covered.
    #[must_use]
    pub fn seeded(seed: i32) -> Self {
        let mut stream = Self {
            state: [i64::from(seed).cast_unsigned(), 0xff, 0, 0],
        };
        for _ in 0..16 {
            stream.value();
        }
        stream
    }

    /// Where the stream stands, for a caller comparing against a recorded one.
    #[must_use]
    pub const fn state(&self) -> [u64; 4] {
        self.state
    }

    /// Steps the stream without reading it.
    #[cfg(test)]
    pub fn skip(&mut self, values: u32) {
        for _ in 0..values {
            self.value();
        }
    }

    /// `nextrand`: one xoshiro256\*\* value.
    fn value(&mut self) -> u64 {
        let [zero, one, two, three] = self.state;
        let two = two ^ zero;
        let three = three ^ one;
        let result = one.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        self.state = [
            zero ^ three,
            one ^ two,
            two ^ (one << 17),
            three.rotate_left(45),
        ];
        result
    }

    /// `math_random(low, up)`: uniform on the inclusive range.
    ///
    /// The mask is folded five times rather than six, so this build's copy is
    /// the 32-bit one. Nothing here draws a range that would notice.
    fn range(&mut self, low: u64, up: u64) -> u64 {
        let mut value = self.value();
        let span = up.wrapping_sub(low);
        if (span + 1) & span == 0 {
            return low.wrapping_add(value & span);
        }
        let mut limit = span;
        for shift in [1, 2, 4, 8, 16] {
            limit |= limit >> shift;
        }
        value &= limit;
        while value > span {
            value = self.value() & limit;
        }
        low.wrapping_add(value)
    }

    /// `ReinforcePool.ServerRand(bottom, top)`: uniform on `bottom..top`.
    pub(crate) fn pick(&mut self, bottom: usize, top: usize) -> usize {
        let low = bottom as u64 + 1;
        let up = top as u64;
        usize::try_from(self.range(low, up)).unwrap_or(bottom) - 1
    }
}
#[cfg(test)]
mod stream_tests {
    use super::Stream;

    #[test]
    fn an_all_zero_state_is_refused() {
        assert!(Stream::from_state([0; 4]).is_err());
        let seeded = Stream::seeded(1);
        assert_eq!(Stream::from_state(seeded.state()).unwrap(), seeded);
    }

    /// The stream is the one thing here with no tolerance at all.
    #[test]
    fn the_stream_is_lua_54_seeded_the_way_lua_seeds_it() {
        let mut stream = Stream::seeded(1);
        // Lua 5.4 `math.randomseed(1, 0)` xoshiro256** state after 16 warm-up draws.
        assert_eq!(
            stream.state(),
            [
                0xc2a9_7c4e_b6c8_bd1e,
                0xc8a8_9186_f9b9_5c3f,
                0x9926_46ac_d103_1a35,
                0x6bff_63fd_ae17_18d7,
            ]
        );
        let draw = stream.value();
        assert_eq!(draw, 0xd0ca_5cf2_ca9b_8d9d);
        assert_eq!(
            stream.state(),
            [
                0x61fe_8e35_e166_f9f6,
                0x9327_ab64_9e72_fb14,
                0x7882_c990_dfb5_a72b,
                0xc89d_146a_fe4f_6af5,
            ]
        );
        let mut again = Stream::seeded(1);
        again.skip(1);
        assert_eq!(stream.state(), again.state());
        assert_ne!(Stream::seeded(1).state(), Stream::seeded(2).state());
    }
}
