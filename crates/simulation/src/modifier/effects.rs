//! Shared numeric modifier fields common across officers, technologies,
//! equipment, and Energy Tower skills.
//!
//! Each modifier source populates [`Fields`], and [`corrections`] routes every
//! non-zero entry to the unit or skill overlay channel read by
//! [`crate::data::Stats`].

use crate::data::{Channel, Correction, Index};
pub(crate) use crate::rules::SPACE_UNITS_PER_METER_SCALE as METERS;

const FIXED_ONE: i128 = 1 << 32;

/// Converts a Q32.32 fixed-point value into quantized simulator units.
///
/// Whole values convert exactly; fractional remainders truncate toward zero.
pub(crate) fn fixed_to(raw: i64, quantum: i64) -> i64 {
    let scaled = i128::from(raw) * i128::from(quantum) / FIXED_ONE;
    i64::try_from(scaled).unwrap_or(i64::MAX)
}

/// Converts a Q32.32 length in metres into quantized space units (millimetres).
pub(crate) fn fixed_to_space(raw: i64) -> i64 {
    fixed_to(raw, METERS)
}

/// Shared numeric modifier fields supplied by an officer, technology,
/// equipment, or Energy Tower skill row. Zero and `None` both represent no
/// change.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Fields {
    pub(crate) life_rate: Option<i64>,
    pub(crate) damage_rate: Option<i64>,
    pub(crate) damage_rate_by_kill_count: Option<i64>,
    pub(crate) attack_range_rate: Option<i64>,
    pub(crate) attack_interval_rate: Option<i64>,
    pub(crate) attack_range_value: Option<i64>,
    pub(crate) attack_interval_value: Option<i64>,
    pub(crate) splash_range_value: Option<i64>,
    pub(crate) speed_value: Option<i64>,
    /// Separate base damage reduction rate applied to all weapons, written to
    /// [`Index::DamageReduceRateBase`].
    pub(crate) damage_reduce_rate_base: Option<i64>,
    /// Additive projectile speed delta in Q32.32 metres per second, written to
    /// [`Index::ProjectileSpeed`].
    pub(crate) projectile_speed_value: Option<i64>,
    /// Projectile maximum life multiplier rate in Q32.32, written to
    /// [`Index::ProjectileLife`].
    pub(crate) projectile_life_rate: Option<i64>,
    /// Additive projectile burst count delta, written to
    /// [`Index::ProjectileCount`].
    pub(crate) projectile_count_value: Option<i64>,
    /// Additive inter-projectile burst duration delta in Q32.32 seconds,
    /// written to [`Index::ProjectileDuration`].
    pub(crate) projectile_duration_value: Option<i64>,
    /// Additive projectile scatter radius delta in Q32.32 metres, written to
    /// [`Index::ProjectileRandomRange`].
    pub(crate) projectile_random_range_value: Option<i64>,
    /// When `true`, records one target-lock inversion in
    /// [`Index::InverseLockTarget`].
    pub(crate) inverse_lock_target: bool,
    /// Additive minimum attack range delta in whole metres, written to
    /// [`Index::MinAttackRange`].
    pub(crate) min_attack_range_value: Option<i64>,
}

/// Converts populated [`Fields`] into channel-tagged overlay corrections.
///
/// Multiplicative rates are split by sign: positive values become enhancements
/// (summed) and negative values become impairments (compounded).
pub(crate) fn corrections(fields: &Fields) -> Vec<(Channel, Index, Correction)> {
    let mut written = Vec::new();
    let mut rate = |value: Option<i64>, channel, index| match value.filter(|value| *value != 0) {
        None => {}
        Some(raw) if raw > 0 => {
            written.push((
                channel,
                index,
                Correction::Rate {
                    add: raw,
                    reduce: 0,
                },
            ));
        }
        Some(raw) => written.push((
            channel,
            index,
            Correction::Rate {
                add: 0,
                reduce: -raw,
            },
        )),
    };
    rate(fields.damage_rate, Channel::Skill, Index::AttackDamage);
    rate(
        fields.damage_reduce_rate_base,
        Channel::Skill,
        Index::DamageReduceRateBase,
    );
    // Per-kill damage scaling writes into the skill channel alongside damage rate.
    rate(
        fields.damage_rate_by_kill_count,
        Channel::Skill,
        Index::DamagePerKill,
    );
    rate(
        fields.attack_interval_rate,
        Channel::Skill,
        Index::AttackInterval,
    );
    rate(fields.attack_range_rate, Channel::Skill, Index::AttackRange);
    rate(fields.life_rate, Channel::Unit, Index::MaxLife);
    rate(
        fields.projectile_life_rate,
        Channel::Skill,
        Index::ProjectileLife,
    );

    // Q32.32 lengths in metres convert to millimetres for range resolution;
    // interval deltas remain in Q32.32 seconds so sub-tick fractions are preserved.
    if let Some(raw) = fields.attack_range_value.filter(|raw| *raw != 0) {
        written.push((
            Channel::Skill,
            Index::AttackRange,
            Correction::Value(fixed_to(raw, METERS)),
        ));
    }
    // Splash range deltas quantize to millimetres in the skill channel.
    if let Some(raw) = fields.splash_range_value.filter(|raw| *raw != 0) {
        written.push((
            Channel::Skill,
            Index::SplashRange,
            Correction::Value(fixed_to(raw, METERS)),
        ));
    }
    if let Some(raw) = fields.projectile_speed_value.filter(|raw| *raw != 0) {
        written.push((
            Channel::Skill,
            Index::ProjectileSpeed,
            Correction::Value(fixed_to(raw, METERS)),
        ));
    }
    // Whole-metre minimum attack range delta scaled to millimetres.
    if let Some(raw) = fields.min_attack_range_value.filter(|raw| *raw != 0) {
        written.push((
            Channel::Skill,
            Index::MinAttackRange,
            Correction::Value(raw.saturating_mul(METERS)),
        ));
    }
    if let Some(raw) = fields.attack_interval_value.filter(|raw| *raw != 0) {
        written.push((
            Channel::Skill,
            Index::AttackInterval,
            Correction::Value(raw),
        ));
    }

    // Whole-metre move speed delta stored in the unit channel.
    if let Some(raw) = fields.speed_value.filter(|raw| *raw != 0) {
        written.push((
            Channel::Unit,
            Index::MoveSpeed,
            Correction::Value(raw.saturating_mul(METERS)),
        ));
    }
    written.extend(burst_corrections(fields));
    // Target-lock inversion is stored as a count (+1 per source);
    // `Stats::lock_target` applies the sign relative to the main skill's base flag.
    if fields.inverse_lock_target {
        written.push((
            Channel::Skill,
            Index::InverseLockTarget,
            Correction::Value(1),
        ));
    }
    written
}

/// Converts burst modifier fields into skill overlay corrections: integer
/// projectile count, Q32.32 seconds for burst duration, and millimetres for
/// scatter radius.
fn burst_corrections(fields: &Fields) -> impl Iterator<Item = (Channel, Index, Correction)> {
    [
        (fields.projectile_count_value, Index::ProjectileCount, 1),
        (
            fields.projectile_duration_value,
            Index::ProjectileDuration,
            1,
        ),
        (
            fields.projectile_random_range_value,
            Index::ProjectileRandomRange,
            METERS,
        ),
    ]
    .into_iter()
    .filter_map(|(raw, index, quantum)| {
        let raw = raw.filter(|raw| *raw != 0)?;
        let value = if quantum == 1 {
            raw
        } else {
            fixed_to(raw, quantum)
        };
        Some((Channel::Skill, index, Correction::Value(value)))
    })
}

/// Why a field this build will not apply is refused.
pub(crate) const VALUE_ELSEWHERE: &str = "no number this simulator derives is the one it corrects";
pub(crate) const PROJECTILE: &str = "no mechanism here reads a projectile's own numbers";
