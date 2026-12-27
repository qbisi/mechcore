//! Compilation of `ModPack` v2 [`StatModifiersEffect`] records into overlay
//! corrections and experience-rate multipliers.
//!
//! Decimal rule values are quantized to Q32.32 via [`decimal_to_q32_trunc`],
//! preserving exact bit parity with the fixed-point stat pipeline. Deferred
//! stat-modifier fields, non-self scopes, and conditional/aura modifiers fail
//! closed with descriptive diagnostics.

use mechcore_document::pack_rules::{
    EffectSkillScope, ScalarOrByLevel, StatModifiersEffect, decimal_to_q32_trunc,
};

use crate::data::{Channel, Correction, ExperienceRate, Index};
pub(crate) use crate::rules::SPACE_UNITS_PER_METER_SCALE as METERS;

const FIXED_ONE: i128 = 1 << 32;

/// Converts a Q32.32 fixed-point value into quantized simulator units.
///
/// Whole values convert exactly; fractional remainders truncate toward zero.
pub(crate) fn fixed_to(raw: i64, quantum: i64) -> i64 {
    let scaled = i128::from(raw) * i128::from(quantum) / FIXED_ONE;
    i64::try_from(scaled).unwrap_or(i64::MAX)
}

/// Scalar or per-level quantized Q32.32 curve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Q32Curve {
    Scalar(i64),
    ByLevel(Vec<i64>),
}

impl Q32Curve {
    fn from_decimal(src: &ScalarOrByLevel<f64>) -> std::result::Result<Self, String> {
        match src {
            ScalarOrByLevel::Scalar(v) => Ok(Self::Scalar(decimal_to_q32_trunc(*v)?)),
            ScalarOrByLevel::ByLevel(vs) => {
                if vs.is_empty() {
                    return Err("per-level stat modifier list must not be empty".to_owned());
                }
                let raw = vs
                    .iter()
                    .map(|v| decimal_to_q32_trunc(*v))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(Self::ByLevel(raw))
            }
        }
    }

    /// Evaluates this curve at formation `level` (1-indexed, clamping to bounds).
    pub(crate) fn at(&self, level: i64) -> i64 {
        match self {
            Self::Scalar(raw) => *raw,
            Self::ByLevel(rows) => {
                let idx = usize::try_from(level.saturating_sub(1)).unwrap_or(0);
                rows.get(idx).or_else(|| rows.last()).copied().unwrap_or(0)
            }
        }
    }
}

/// Compiled pure-numeric stat modifier ready for per-unit evaluation at level.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompiledStatModifier {
    max_life_rate: Option<Q32Curve>,
    move_speed_add: Option<Q32Curve>,
    exp_rate: Option<Q32Curve>,
    damage_rate: Option<Q32Curve>,
    attack_range_add: Option<Q32Curve>,
    attack_range_rate: Option<Q32Curve>,
    attack_interval_add: Option<Q32Curve>,
    attack_interval_rate: Option<Q32Curve>,
    splash_range_add: Option<Q32Curve>,
    projectile_life_rate: Option<Q32Curve>,
}

impl CompiledStatModifier {
    /// Compiles one [`StatModifiersEffect`] against the active simulator stage's
    /// supported pure-stat surface, failing closed on any deferred scope,
    /// condition, exclusion, or stat field.
    pub(crate) fn compile(effect: &StatModifiersEffect) -> std::result::Result<Self, String> {
        reject_deferred_fields(effect)?;
        Ok(Self {
            max_life_rate: effect
                .max_life_rate
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            move_speed_add: effect
                .move_speed_add
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            exp_rate: effect
                .exp_rate
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            damage_rate: effect
                .damage_rate
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            attack_range_add: effect
                .attack_range_add
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            attack_range_rate: effect
                .attack_range_rate
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            attack_interval_add: effect
                .attack_interval_add
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            attack_interval_rate: effect
                .attack_interval_rate
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            splash_range_add: effect
                .splash_range_add
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
            projectile_life_rate: effect
                .projectile_life_rate
                .as_ref()
                .map(Q32Curve::from_decimal)
                .transpose()?,
        })
    }

    /// Evaluates overlay corrections and experience-rate adjustment at `level`.
    pub(crate) fn evaluate(
        &self,
        level: i64,
        out: &mut Vec<(Channel, Index, Correction)>,
        exp_rate: &mut ExperienceRate,
    ) {
        let mut push_rate = |curve: Option<&Q32Curve>, channel: Channel, index: Index| {
            let Some(raw) = curve.map(|c| c.at(level)).filter(|&v| v != 0) else {
                return;
            };
            let correction = if raw > 0 {
                Correction::Rate {
                    add: raw,
                    reduce: 0,
                }
            } else {
                Correction::Rate {
                    add: 0,
                    reduce: -raw,
                }
            };
            out.push((channel, index, correction));
        };

        push_rate(
            self.damage_rate.as_ref(),
            Channel::Skill,
            Index::AttackDamage,
        );
        push_rate(
            self.attack_interval_rate.as_ref(),
            Channel::Skill,
            Index::AttackInterval,
        );
        push_rate(
            self.attack_range_rate.as_ref(),
            Channel::Skill,
            Index::AttackRange,
        );
        push_rate(self.max_life_rate.as_ref(), Channel::Unit, Index::MaxLife);
        push_rate(
            self.projectile_life_rate.as_ref(),
            Channel::Skill,
            Index::ProjectileLife,
        );

        if let Some(raw) = self
            .attack_range_add
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v != 0)
        {
            out.push((
                Channel::Skill,
                Index::AttackRange,
                Correction::Value(fixed_to(raw, METERS)),
            ));
        }
        if let Some(raw) = self
            .splash_range_add
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v != 0)
        {
            out.push((
                Channel::Skill,
                Index::SplashRange,
                Correction::Value(fixed_to(raw, METERS)),
            ));
        }
        if let Some(raw) = self
            .attack_interval_add
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v != 0)
        {
            out.push((
                Channel::Skill,
                Index::AttackInterval,
                Correction::Value(raw),
            ));
        }
        if let Some(raw) = self
            .move_speed_add
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v != 0)
        {
            out.push((
                Channel::Unit,
                Index::MoveSpeed,
                Correction::Value(fixed_to(raw, METERS)),
            ));
        }
        if let Some(raw) = self
            .exp_rate
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v != 0)
        {
            *exp_rate = exp_rate.with(raw);
        }
    }
}

fn reject_deferred_fields(effect: &StatModifiersEffect) -> std::result::Result<(), String> {
    let rejected = [
        (
            !effect.scope.is_self(),
            "allied-aura stat modifiers are not enabled in this simulator stage",
        ),
        (
            effect.exclude_equipment.is_some(),
            "equipment-excluded aura modifiers are not enabled in this simulator stage",
        ),
        (
            effect.condition.is_some(),
            "conditional stat modifiers are not enabled in this simulator stage",
        ),
        (
            effect
                .skill_scope
                .is_some_and(|scope| scope != EffectSkillScope::Main),
            "extra-skill stat modifiers are not enabled in this simulator stage",
        ),
        (
            effect.inverse_lock_target,
            "target lock inversion is not enabled in this simulator stage",
        ),
        (
            effect.armor_add.is_some(),
            "flat armor damage reduction is not enabled in this simulator stage",
        ),
        (
            effect.damage_reduce_rate_base.is_some(),
            "base damage reduction rate is not enabled in this simulator stage",
        ),
        (
            effect.damage_per_kill_rate.is_some(),
            "per-kill damage scaling is not enabled in this simulator stage",
        ),
        (
            effect.min_attack_range_add.is_some(),
            "minimum attack range modification is not enabled in this simulator stage",
        ),
        (
            effect.projectile_count_add.is_some()
                || effect.projectile_release_interval_add.is_some()
                || effect.projectile_scatter_radius_add.is_some(),
            "projectile burst modification is not enabled in this simulator stage",
        ),
        (
            effect.projectile_speed_add.is_some(),
            "projectile speed modification is not enabled in this simulator stage",
        ),
        (
            effect.shield_energy_rate.is_some(),
            "shield energy rate modification is not enabled in this simulator stage",
        ),
        (
            effect.mine_damage_rate.is_some(),
            "mine damage rate modification is not enabled in this simulator stage",
        ),
        (
            effect.flank_travel_time_rate.is_some(),
            "flank travel time modification is not enabled in this simulator stage",
        ),
    ];
    for (present, reason) in rejected {
        if present {
            return Err(reason.to_owned());
        }
    }
    Ok(())
}
