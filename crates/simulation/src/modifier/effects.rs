//! Compilation of `ModPack` v2 [`StatModifiersEffect`] records into overlay
//! corrections and experience-rate multipliers.
//!
//! Decimal rule values are quantized to Q32.32 via [`decimal_to_q32_trunc`],
//! preserving exact bit parity with the fixed-point stat pipeline. Deferred
//! stat-modifier fields fail closed with descriptive diagnostics.

use mechcore_document::{
    fixed::Q32_ONE,
    pack_rules::{
        EffectCondition, EffectSkillScope, ModifierScope, ScalarOrByLevel, StatModifiersEffect,
        decimal_to_q32_trunc,
    },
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
    damage_per_kill_rate: Option<Q32Curve>,
    attack_range_add: Option<Q32Curve>,
    attack_range_rate: Option<Q32Curve>,
    attack_interval_add: Option<Q32Curve>,
    attack_interval_rate: Option<Q32Curve>,
    splash_range_add: Option<Q32Curve>,
    projectile_life_rate: Option<Q32Curve>,
}

/// Compiled equipment stat-modifier entry preserving scope, exclusion, and condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledEquipmentStat {
    pub(crate) scope: ModifierScope,
    pub(crate) exclude_equipment: Option<String>,
    pub(crate) condition: Option<EffectCondition>,
    pub(crate) modifier: CompiledStatModifier,
}

/// Compiled specialist stat-modifier entry separating unit overlays from
/// side-wide flank travel-time scaling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompiledSpecialistStat {
    pub(crate) modifier: CompiledStatModifier,
    pub(crate) flank_travel_time_rate: i64,
}

impl CompiledStatModifier {
    /// Compiles one [`StatModifiersEffect`] for unit technologies or facility
    /// actions, failing closed on non-self scopes, conditions, exclusions,
    /// side-wide travel-time scaling, or deferred stat fields.
    pub(crate) fn compile(effect: &StatModifiersEffect) -> std::result::Result<Self, String> {
        reject_non_self_scope_and_condition(effect)?;
        if effect.flank_travel_time_rate.is_some() {
            return Err(
                "flank travel time modification is only supported on side-wide specialists"
                    .to_owned(),
            );
        }
        compile_unit_fields(effect)
    }

    /// Compiles one [`StatModifiersEffect`] for a side-wide specialist or chain
    /// facility upgrade, permitting scalar `flank_travel_time_rate` alongside
    /// unit stat modifiers.
    pub(crate) fn compile_for_specialist(
        effect: &StatModifiersEffect,
    ) -> std::result::Result<CompiledSpecialistStat, String> {
        reject_non_self_scope_and_condition(effect)?;
        let flank_travel_time_rate = match &effect.flank_travel_time_rate {
            None => 0,
            Some(ScalarOrByLevel::Scalar(value)) => {
                let raw = decimal_to_q32_trunc(*value)?;
                if Q32_ONE.saturating_add(raw) <= 0 {
                    return Err(format!(
                        "flank_travel_time_rate {value} reduces travel duration to zero or below"
                    ));
                }
                raw
            }
            Some(ScalarOrByLevel::ByLevel(_)) => {
                return Err(
                    "per-level flank_travel_time_rate is not supported on side-wide specialists"
                        .to_owned(),
                );
            }
        };
        let modifier = compile_unit_fields(effect)?;
        Ok(CompiledSpecialistStat {
            modifier,
            flank_travel_time_rate,
        })
    }

    /// Compiles one [`StatModifiersEffect`] for an equipment item, permitting
    /// `scope: other_allies`, `exclude_equipment`, and `condition`.
    pub(crate) fn compile_for_equipment(
        effect: &StatModifiersEffect,
    ) -> std::result::Result<CompiledEquipmentStat, String> {
        if effect.flank_travel_time_rate.is_some() {
            return Err("flank travel time modification is not supported on equipments".to_owned());
        }
        if effect.exclude_equipment.is_some() && effect.scope.is_self() {
            return Err(
                "exclude_equipment is only supported on allied-aura stat modifiers".to_owned(),
            );
        }
        let modifier = compile_unit_fields(effect)?;
        Ok(CompiledEquipmentStat {
            scope: effect.scope,
            exclude_equipment: effect.exclude_equipment.clone(),
            condition: effect.condition.clone(),
            modifier,
        })
    }

    /// Returns whether this modifier writes no unit stats or experience rate.
    pub(crate) const fn is_empty(&self) -> bool {
        self.max_life_rate.is_none()
            && self.move_speed_add.is_none()
            && self.exp_rate.is_none()
            && self.damage_rate.is_none()
            && self.damage_per_kill_rate.is_none()
            && self.attack_range_add.is_none()
            && self.attack_range_rate.is_none()
            && self.attack_interval_add.is_none()
            && self.attack_interval_rate.is_none()
            && self.splash_range_add.is_none()
            && self.projectile_life_rate.is_none()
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
            self.damage_per_kill_rate.as_ref(),
            Channel::Skill,
            Index::DamagePerKill,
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

fn compile_unit_fields(
    effect: &StatModifiersEffect,
) -> std::result::Result<CompiledStatModifier, String> {
    reject_deferred_stat_fields(effect)?;
    Ok(CompiledStatModifier {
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
        damage_per_kill_rate: effect
            .damage_per_kill_rate
            .as_ref()
            .map(compile_non_negative_curve)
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

fn compile_non_negative_curve(src: &ScalarOrByLevel<f64>) -> std::result::Result<Q32Curve, String> {
    let curve = Q32Curve::from_decimal(src)?;
    let has_negative = match &curve {
        Q32Curve::Scalar(v) => *v < 0,
        Q32Curve::ByLevel(vs) => vs.iter().any(|&v| v < 0),
    };
    if has_negative {
        return Err(
            "negative damage_per_kill_rate is not supported in this simulator stage".to_owned(),
        );
    }
    Ok(curve)
}

fn reject_non_self_scope_and_condition(
    effect: &StatModifiersEffect,
) -> std::result::Result<(), String> {
    if !effect.scope.is_self() {
        return Err("allied-aura stat modifiers are only supported on equipments".to_owned());
    }
    if effect.exclude_equipment.is_some() {
        return Err(
            "equipment-excluded aura modifiers are only supported on equipments".to_owned(),
        );
    }
    if effect.condition.is_some() {
        return Err("conditional stat modifiers are only supported on equipments".to_owned());
    }
    Ok(())
}

fn reject_deferred_stat_fields(effect: &StatModifiersEffect) -> std::result::Result<(), String> {
    let rejected = [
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
    ];
    for (present, reason) in rejected {
        if present {
            return Err(reason.to_owned());
        }
    }
    Ok(())
}
