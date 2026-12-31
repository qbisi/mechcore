//! Compilation of `ModPack` v2 effect primitives (`stat_modifiers`,
//! `targeting_rule`, `sweep_override`, `damage_rule`, `squad_link`, and
//! `behavior`) into overlay corrections, experience-rate multipliers, and
//! side-table runtime rules/traits.
//!
//! Decimal rule values are quantized to Q32.32 via [`decimal_to_q32_trunc`],
//! preserving exact bit parity with the fixed-point stat pipeline. Unsupported
//! or out-of-range fields fail closed with descriptive diagnostics.

use mechcore_modpack::CompiledRules;
use mechcore_modpack::{
    CompiledBehavior, CompiledBehaviorBuff, CompiledBehaviorStatOverlay,
    fixed::Q32_ONE,
    pack_rules::{
        BuffDuration, BuffImmunityEffect, BuffSpec, BuffTargetScope, BuffTerrainSpec,
        BuffTriggerEffect, BuffTriggerKind, DamageRuleAction, DamageRuleEffect, DamageRuleGuard,
        DamageRuleTrigger, EffectCondition, EffectSkillScope, InterceptMissileEffect,
        InterceptSpec, ModifierScope, ProductionAppearKind, ProductionEffect, ProductionFrameKind,
        ProductionSpec, ProductionTrigger, RebirthEffect, RebirthFollowSpec, ScalarOrByLevel,
        ShieldEffect, SquadLinkEffect, SquadLinkMode, StatModifiersEffect, SweepOverrideEffect,
        TargetPriority, TargetingRuleEffect, TerrainKind, UnitFilter, decimal_to_q32_trunc,
    },
    skills::ProductionLevel,
};

/// Overlay source tag written by a unit production creator (`unit_life_rate`,
/// `unit_damage_rate`) onto produced children, preserved when dead-summon
/// team effects are cleared.
pub(crate) const MAKE_SOURCE: &str = "SupportUnitCreator";

pub(crate) use crate::rules::SPACE_UNITS_PER_METER_SCALE as METERS;
use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, ExperienceRate, Index, OverlaySource},
    rules::{AttackPath, UnitConfig, UnitDomain},
};

const FIXED_ONE: i128 = 1 << 32;

/// Converts a Q32.32 fixed-point value into quantized simulator units.
///
/// Whole values convert exactly; fractional remainders truncate toward zero.
pub(crate) fn fixed_to(raw: i64, quantum: i64) -> i64 {
    let scaled = i128::from(raw) * i128::from(quantum) / FIXED_ONE;
    i64::try_from(scaled).unwrap_or(i64::MAX)
}

/// Scalar or per-level integer curve (flat armor, execute thresholds, or
/// projectile burst count additions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IntCurve {
    Scalar(i64),
    ByLevel(Vec<i64>),
}

impl IntCurve {
    fn from_i32(src: &ScalarOrByLevel<i32>) -> std::result::Result<Self, String> {
        match src {
            ScalarOrByLevel::Scalar(v) => Ok(Self::Scalar(i64::from(*v))),
            ScalarOrByLevel::ByLevel(vs) => {
                if vs.is_empty() {
                    return Err("per-level stat modifier list must not be empty".to_owned());
                }
                Ok(Self::ByLevel(vs.iter().map(|&v| i64::from(v)).collect()))
            }
        }
    }

    fn from_non_negative(
        src: &ScalarOrByLevel<i64>,
        field: &str,
    ) -> std::result::Result<Self, String> {
        match src {
            ScalarOrByLevel::Scalar(v) => {
                if *v < 0 {
                    return Err(format!("{field} must be >= 0"));
                }
                Ok(Self::Scalar(*v))
            }
            ScalarOrByLevel::ByLevel(vs) => {
                if vs.is_empty() {
                    return Err(format!("per-level {field} list must not be empty"));
                }
                if vs.iter().any(|&v| v < 0) {
                    return Err(format!("per-level {field} entries must all be >= 0"));
                }
                Ok(Self::ByLevel(vs.clone()))
            }
        }
    }

    fn from_positive(src: &ScalarOrByLevel<i64>, field: &str) -> std::result::Result<Self, String> {
        match src {
            ScalarOrByLevel::Scalar(v) => {
                if *v <= 0 {
                    return Err(format!("{field} must be > 0"));
                }
                Ok(Self::Scalar(*v))
            }
            ScalarOrByLevel::ByLevel(vs) => {
                if vs.is_empty() {
                    return Err(format!("per-level {field} list must not be empty"));
                }
                if vs.iter().any(|&v| v <= 0) {
                    return Err(format!("per-level {field} entries must all be > 0"));
                }
                Ok(Self::ByLevel(vs.clone()))
            }
        }
    }

    fn from_positive_q32(
        src: &ScalarOrByLevel<f64>,
        field: &str,
    ) -> std::result::Result<Self, String> {
        match src {
            ScalarOrByLevel::Scalar(v) => {
                let raw = decimal_to_q32_trunc(*v)?;
                if raw <= 0 {
                    return Err(format!("{field} must quantize to > 0"));
                }
                Ok(Self::Scalar(raw))
            }
            ScalarOrByLevel::ByLevel(vs) => {
                if vs.is_empty() {
                    return Err(format!("per-level {field} list must not be empty"));
                }
                let mut out = Vec::with_capacity(vs.len());
                for &v in vs {
                    let raw = decimal_to_q32_trunc(v)?;
                    if raw <= 0 {
                        return Err(format!(
                            "per-level {field} entries must all quantize to > 0"
                        ));
                    }
                    out.push(raw);
                }
                Ok(Self::ByLevel(out))
            }
        }
    }

    /// Evaluates this curve at formation `level` (1-indexed, clamping to bounds).
    pub(crate) fn at(&self, level: i64) -> i64 {
        match self {
            Self::Scalar(value) => *value,
            Self::ByLevel(rows) => {
                let idx = usize::try_from(level.saturating_sub(1)).unwrap_or(0);
                rows.get(idx).or_else(|| rows.last()).copied().unwrap_or(0)
            }
        }
    }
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
/// Source-kind default direct-attribute skill scope when `stat_modifiers.skill_scope` is omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefaultSkillScope {
    /// Technologies and specialists default to `main` only.
    MainOnly,
    /// Normal equipments default to `main` and `extra` (not `isolated`).
    MainAndExtra,
    /// All-weapon facility actions default to every group (`main`, `extra`, `isolated`).
    AllGroups,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompiledStatModifier {
    pub(crate) skill_scope: Option<EffectSkillScope>,
    max_life_rate: Option<Q32Curve>,
    armor_add: Option<IntCurve>,
    move_speed_add: Option<Q32Curve>,
    exp_rate: Option<Q32Curve>,
    damage_rate: Option<Q32Curve>,
    damage_reduce_rate_base: Option<Q32Curve>,
    attack_range_add: Option<Q32Curve>,
    attack_range_rate: Option<Q32Curve>,
    attack_interval_add: Option<Q32Curve>,
    attack_interval_rate: Option<Q32Curve>,
    splash_range_add: Option<Q32Curve>,
    min_attack_range_add: Option<Q32Curve>,
    projectile_speed_add: Option<Q32Curve>,
    projectile_count_add: Option<IntCurve>,
    projectile_release_interval_add: Option<Q32Curve>,
    projectile_scatter_radius_add: Option<Q32Curve>,
    projectile_life_rate: Option<Q32Curve>,
    fire_range_add: Option<Q32Curve>,
    fire_life_time_add: Option<Q32Curve>,
}

/// Compiled targeting, air-attack, domain-bias, lock-inversion, and priority rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "orthogonal targeting flags compiled once at catalog load"
)]
pub(crate) struct CompiledTargetingRule {
    toggle_air_attack: bool,
    keep_air_attack: bool,
    inverse_air_extra_skills: bool,
    inverse_lock_target: bool,
    air_range_add_mm: i64,
    ground_range_add_mm: i64,
    /// Amount subtracted from airborne candidate distance scores, in millimetres.
    air_score_subtract_mm: i64,
    /// Amount subtracted from ground candidate distance scores, in millimetres.
    ground_score_subtract_mm: i64,
    air_damage_rate_q32: i64,
    ground_damage_rate_q32: i64,
    priority: Option<TargetPriority>,
}

impl CompiledTargetingRule {
    /// Compiles one [`TargetingRuleEffect`], failing closed on invalid flag
    /// combinations, unsupported skill scopes, or out-of-range decimals.
    pub(crate) fn compile(effect: &TargetingRuleEffect) -> std::result::Result<Self, String> {
        if effect.skill_scope == Some(EffectSkillScope::Extra) {
            return Err(
                "extra-skill-only targeting rules are not enabled in this simulator stage"
                    .to_owned(),
            );
        }
        if effect.keep_air_attack && !effect.toggle_air_attack {
            return Err(
                "targeting_rule keep_air_attack requires toggle_air_attack: true".to_owned(),
            );
        }
        let air_range_add_mm = match effect.air_range_add {
            Some(v) => fixed_to(decimal_to_q32_trunc(v)?, METERS),
            None => 0,
        };
        let ground_range_add_mm = match effect.ground_range_add {
            Some(v) => fixed_to(decimal_to_q32_trunc(v)?, METERS),
            None => 0,
        };
        // Negative JSON offset lowers candidate distance score; `ScoreOffsetFor`
        // stores the value subtracted from distance.
        let air_score_subtract_mm = match effect.air_score_offset {
            Some(v) => fixed_to(decimal_to_q32_trunc(v)?, METERS).saturating_neg(),
            None => 0,
        };
        let ground_score_subtract_mm = match effect.ground_score_offset {
            Some(v) => fixed_to(decimal_to_q32_trunc(v)?, METERS).saturating_neg(),
            None => 0,
        };
        let air_damage_rate_q32 = match effect.air_damage_rate {
            Some(v) => decimal_to_q32_trunc(v)?,
            None => 0,
        };
        let ground_damage_rate_q32 = match effect.ground_damage_rate {
            Some(v) => decimal_to_q32_trunc(v)?,
            None => 0,
        };
        if !effect.toggle_air_attack
            && !effect.inverse_lock_target
            && air_range_add_mm == 0
            && ground_range_add_mm == 0
            && air_score_subtract_mm == 0
            && ground_score_subtract_mm == 0
            && air_damage_rate_q32 == 0
            && ground_damage_rate_q32 == 0
            && effect.priority.is_none()
        {
            return Err(
                "targeting_rule must specify at least one non-zero targeting modification"
                    .to_owned(),
            );
        }
        Ok(Self {
            toggle_air_attack: effect.toggle_air_attack,
            keep_air_attack: effect.keep_air_attack,
            inverse_air_extra_skills: effect.toggle_air_attack
                && effect.skill_scope == Some(EffectSkillScope::AllSkills),
            inverse_lock_target: effect.inverse_lock_target,
            air_range_add_mm,
            ground_range_add_mm,
            air_score_subtract_mm,
            ground_score_subtract_mm,
            air_damage_rate_q32,
            ground_damage_rate_q32,
            priority: effect.priority,
        })
    }

    /// Returns whether this targeting rule propagates air-attack inversion to
    /// own-attribute extra skills.
    #[inline]
    pub(crate) const fn inverses_air_extra_skills(&self) -> bool {
        self.inverse_air_extra_skills
    }

    /// Evaluates overlay entries and side-table target priority for `rules`.
    pub(crate) fn evaluate(
        &self,
        rules: &UnitConfig,
        emp_affected: bool,
        out: &mut Vec<(Channel, Index, Correction)>,
        traits: &mut UnitRuntimeTraits,
    ) -> Result<()> {
        if self.keep_air_attack {
            out.push((
                Channel::Skill,
                Index::AttackValueFor(UnitDomain::Air),
                Correction::Value(1),
            ));
            if self.inverse_air_extra_skills {
                traits.record_extra_air_attack(1, emp_affected);
            }
        } else if self.toggle_air_attack {
            let delta = if rules.attack.targets.air { -1 } else { 1 };
            out.push((
                Channel::Skill,
                Index::AttackValueFor(UnitDomain::Air),
                Correction::Value(delta),
            ));
            if self.inverse_air_extra_skills {
                traits.record_extra_air_attack(delta, emp_affected);
            }
        }
        if self.inverse_lock_target {
            out.push((
                Channel::Skill,
                Index::InverseLockTarget,
                Correction::Value(1),
            ));
        }
        if self.air_range_add_mm != 0 {
            out.push((
                Channel::Skill,
                Index::RangeAgainst(UnitDomain::Air),
                Correction::Value(self.air_range_add_mm),
            ));
        }
        if self.ground_range_add_mm != 0 {
            out.push((
                Channel::Skill,
                Index::RangeAgainst(UnitDomain::Ground),
                Correction::Value(self.ground_range_add_mm),
            ));
        }
        if self.air_score_subtract_mm != 0 {
            out.push((
                Channel::Skill,
                Index::ScoreOffsetFor(UnitDomain::Air),
                Correction::Value(self.air_score_subtract_mm),
            ));
        }
        if self.ground_score_subtract_mm != 0 {
            out.push((
                Channel::Skill,
                Index::ScoreOffsetFor(UnitDomain::Ground),
                Correction::Value(self.ground_score_subtract_mm),
            ));
        }
        if self.air_damage_rate_q32 != 0 {
            out.push((
                Channel::Skill,
                Index::DamageRateAgainst(UnitDomain::Air),
                Correction::Value(self.air_damage_rate_q32),
            ));
        }
        if self.ground_damage_rate_q32 != 0 {
            out.push((
                Channel::Skill,
                Index::DamageRateAgainst(UnitDomain::Ground),
                Correction::Value(self.ground_damage_rate_q32),
            ));
        }
        if let Some(priority) = self.priority {
            traits.set_target_priority(priority, emp_affected)?;
        }
        Ok(())
    }
}

/// Compiled sweep-corridor geometry and direction override.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CompiledSweepOverride {
    pub(crate) perpendicular: Option<bool>,
    pub(crate) reverse: bool,
    pub(crate) disable_direction_change: bool,
    pub(crate) length_add_q32: i64,
    pub(crate) width_add_q32: i64,
}

impl CompiledSweepOverride {
    /// Compiles one [`SweepOverrideEffect`], validating finite dimensions.
    pub(crate) fn compile(effect: &SweepOverrideEffect) -> std::result::Result<Self, String> {
        let length_add_q32 = decimal_to_q32_trunc(effect.length_add)?;
        let width_add_q32 = decimal_to_q32_trunc(effect.width_add)?;
        if effect.perpendicular.is_none()
            && !effect.reverse
            && !effect.disable_direction_change
            && length_add_q32 == 0
            && width_add_q32 == 0
        {
            return Err("sweep_override must specify at least one modification".to_owned());
        }
        Ok(Self {
            perpendicular: effect.perpendicular,
            reverse: effect.reverse,
            disable_direction_change: effect.disable_direction_change,
            length_add_q32,
            width_add_q32,
        })
    }

    /// Composes another sweep override onto `self` in deterministic declaration order.
    pub(crate) fn combine(&mut self, other: Self) {
        if let Some(perpendicular) = other.perpendicular {
            self.perpendicular = Some(perpendicular);
        }
        self.reverse ^= other.reverse;
        self.disable_direction_change |= other.disable_direction_change;
        self.length_add_q32 = self.length_add_q32.saturating_add(other.length_add_q32);
        self.width_add_q32 = self.width_add_q32.saturating_add(other.width_add_q32);
    }
}

/// Per-placement non-overlay combat traits wired into simulation side tables
/// (zero fields added to `Actor`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct UnitRuntimeTraits {
    pub(crate) target_priority: Option<TargetPriority>,
    /// True when `target_priority` came solely from EMP-affected technologies.
    pub(crate) target_priority_emp_affected: bool,
    pub(crate) sweep_override: Option<CompiledSweepOverride>,
    /// Sweep override that remains active while technologies are EMP-disabled
    /// (equipment or `emp_immune` technologies only).
    pub(crate) non_emp_sweep_override: Option<CompiledSweepOverride>,
    /// Static capability: non-travelling units join their unit-type RVO group
    /// (`team = unit_type_id`) at battle start with default `rvo.inner_radius`.
    pub(crate) rvo_team_group: bool,
    /// Air-attack toggle deltas propagated to independent extra skills whose
    /// policy enables `invert_air`: `(delta, emp_affected)`.
    pub(crate) extra_air_toggles: [i64; 2],
}

impl UnitRuntimeTraits {
    pub(crate) const fn is_empty(&self) -> bool {
        self.target_priority.is_none()
            && self.sweep_override.is_none()
            && !self.rvo_team_group
            && self.extra_air_toggles[0] == 0
            && self.extra_air_toggles[1] == 0
    }

    pub(crate) fn record_extra_air_attack(&mut self, delta: i64, emp_affected: bool) {
        let slot = usize::from(emp_affected);
        self.extra_air_toggles[slot] = self.extra_air_toggles[slot].saturating_add(delta);
    }

    pub(crate) fn set_target_priority(
        &mut self,
        priority: TargetPriority,
        emp_affected: bool,
    ) -> Result<()> {
        if let Some(existing) = self.target_priority {
            if existing != priority {
                return Err(Error::new(
                    "conflicting target priority modifiers on the same unit",
                ));
            }
            self.target_priority_emp_affected &= emp_affected;
        } else {
            self.target_priority = Some(priority);
            self.target_priority_emp_affected = emp_affected;
        }
        Ok(())
    }

    pub(crate) fn apply_sweep_override(
        &mut self,
        override_spec: CompiledSweepOverride,
        emp_affected: bool,
    ) {
        match &mut self.sweep_override {
            Some(existing) => existing.combine(override_spec),
            None => self.sweep_override = Some(override_spec),
        }
        if !emp_affected {
            match &mut self.non_emp_sweep_override {
                Some(existing) => existing.combine(override_spec),
                None => self.non_emp_sweep_override = Some(override_spec),
            }
        }
    }

    /// Validates that runtime traits are compatible with `rules` (fail-closed).
    pub(crate) fn validate(&self, rules: &UnitConfig) -> Result<()> {
        if let Some(sweep) = self.sweep_override {
            let AttackPath::Sweep { length, width, .. } = rules.attack.path else {
                return Err(Error::new(
                    "sweep_override cannot apply to a unit whose main skill is not a sweep",
                ));
            };
            let eff_length = (i64::from(length) << 32).saturating_add(sweep.length_add_q32);
            let eff_width = (i64::from(width) << 32).saturating_add(sweep.width_add_q32);
            if eff_length <= 0 {
                return Err(Error::new("sweep_override reduces sweep length to <= 0"));
            }
            if eff_width <= 0 {
                return Err(Error::new("sweep_override reduces sweep width to <= 0"));
            }
        }
        Ok(())
    }
}

/// Formation-bound compiled L3 combat behavior machine attached to a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoundBehavior {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) emp_immune: bool,
    pub(crate) level: i64,
    pub(crate) template: Option<std::sync::Arc<str>>,
    pub(crate) machine: std::sync::Arc<CompiledBehavior>,
}

/// Converts a compiled reversible behavior state stat overlay into tagged
/// `Channel::Unit` / `Channel::Skill` entries owned by `source`.
pub(crate) fn evaluate_behavior_stat_overlay(
    stats: &CompiledBehaviorStatOverlay,
    source: OverlaySource,
    out: &mut Vec<(Channel, Entry)>,
) {
    for (raw, channel, index) in [
        (stats.max_life_rate_q32, Channel::Unit, Index::MaxLife),
        (
            stats.amplify_damage_rate_q32,
            Channel::Unit,
            Index::AmplifyDamage,
        ),
        (stats.move_speed_rate_q32, Channel::Unit, Index::MoveSpeed),
        (stats.damage_rate_q32, Channel::Skill, Index::AttackDamage),
        (
            stats.attack_range_rate_q32,
            Channel::Skill,
            Index::AttackRange,
        ),
        (
            stats.attack_interval_rate_q32,
            Channel::Skill,
            Index::AttackInterval,
        ),
        (
            stats.projectile_life_rate_q32,
            Channel::Skill,
            Index::ProjectileLife,
        ),
    ] {
        push_behavior_rate(out, raw, source, channel, index);
    }

    for (raw, channel, index) in [
        (stats.move_speed_add_q32, Channel::Unit, Index::MoveSpeed),
        (
            stats.attack_range_add_q32,
            Channel::Skill,
            Index::AttackRange,
        ),
        (
            stats.splash_range_add_q32,
            Channel::Skill,
            Index::SplashRange,
        ),
        (
            stats.min_attack_range_add_q32,
            Channel::Skill,
            Index::MinAttackRange,
        ),
        (
            stats.projectile_speed_add_q32,
            Channel::Skill,
            Index::ProjectileSpeed,
        ),
        (
            stats.projectile_scatter_radius_add_q32,
            Channel::Skill,
            Index::ProjectileRandomRange,
        ),
    ] {
        push_behavior_meters(out, raw, source, channel, index);
    }

    for (raw, channel, index) in [
        (stats.armor_add, Channel::Unit, Index::FlatArmor),
        (
            stats.attack_interval_add_q32,
            Channel::Skill,
            Index::AttackInterval,
        ),
        (
            stats.projectile_count_add,
            Channel::Skill,
            Index::ProjectileCount,
        ),
        (
            stats.projectile_release_interval_add_q32,
            Channel::Skill,
            Index::ProjectileDuration,
        ),
    ] {
        push_behavior_raw(out, raw, source, channel, index);
    }
}

fn push_behavior_rate(
    out: &mut Vec<(Channel, Entry)>,
    raw: Option<i64>,
    source: OverlaySource,
    channel: Channel,
    index: Index,
) {
    let Some(v) = raw.filter(|&x| x != 0) else {
        return;
    };
    let correction = if v > 0 {
        Correction::Rate { add: v, reduce: 0 }
    } else {
        Correction::Rate { add: 0, reduce: -v }
    };
    out.push((
        channel,
        Entry {
            index,
            source,
            correction,
        },
    ));
}

fn push_behavior_meters(
    out: &mut Vec<(Channel, Entry)>,
    raw: Option<i64>,
    source: OverlaySource,
    channel: Channel,
    index: Index,
) {
    if let Some(v) = raw.filter(|&x| x != 0) {
        out.push((
            channel,
            Entry {
                index,
                source,
                correction: Correction::Value(fixed_to(v, METERS)),
            },
        ));
    }
}

fn push_behavior_raw(
    out: &mut Vec<(Channel, Entry)>,
    raw: Option<i64>,
    source: OverlaySource,
    channel: Channel,
    index: Index,
) {
    if let Some(v) = raw.filter(|&x| x != 0) {
        out.push((
            channel,
            Entry {
                index,
                source,
                correction: Correction::Value(v),
            },
        ));
    }
}

/// Ownership category of a compiled reactive rule, behavior, or squad-link effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RuleSourceKind {
    Technology,
    Variant,
    Equipment,
    Specialist,
}

/// Pre-quantized action of a compiled [`CompiledDamageRule`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledDamageAction {
    HealAttacker {
        ratio_q32: i64,
    },
    Execute {
        threshold: IntCurve,
        ignores_shield: bool,
    },
    PercentRemainingLife {
        rate_q32: i64,
    },
    SecondarySplash {
        damage: i64,
        splash_radius: i64,
        hits_main_target: bool,
        affected_by_buff: bool,
        apply_buff: Option<Box<CompiledBuff>>,
    },
    SpawnGroundFire,
    ChainBounce {
        select_range_q32: i64,
        preferred_range_q32: i64,
        delay_q32: i64,
        max_hops: u32,
        damage_rate_per_hop_q32: i64,
    },
    HealConvertedTarget {
        recovery_rate: IntCurve,
    },
}

/// Compiled reactive damage-pipeline rule prior to per-formation level binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledDamageRule {
    pub(crate) trigger: DamageRuleTrigger,
    pub(crate) skill_scope: EffectSkillScope,
    pub(crate) guard: DamageRuleGuard,
    pub(crate) action: CompiledDamageAction,
}

/// Per-formation level-bound reactive damage-pipeline action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BoundDamageAction {
    HealAttacker {
        ratio_q32: i64,
    },
    Execute {
        threshold: i64,
        ignores_shield: bool,
    },
    PercentRemainingLife {
        rate_q32: i64,
    },
    SecondarySplash {
        damage: i64,
        splash_radius: i64,
        hits_main_target: bool,
        affected_by_buff: bool,
        apply_buff: Option<Box<CompiledBuff>>,
    },
    SpawnGroundFire,
    ChainBounce {
        select_range_q32: i64,
        preferred_range_q32: i64,
        delay_q32: i64,
        max_hops: u32,
        damage_rate_per_hop_q32: i64,
    },
    HealConvertedTarget {
        rate_q32: i64,
    },
}

/// Level-bound, source-tagged reactive damage-pipeline rule ready for runtime
/// side-table registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoundDamageRule {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) emp_immune: bool,
    pub(crate) trigger: DamageRuleTrigger,
    pub(crate) skill_scope: EffectSkillScope,
    pub(crate) guard: DamageRuleGuard,
    pub(crate) action: BoundDamageAction,
}

impl CompiledDamageRule {
    /// Validates and quantizes one [`DamageRuleEffect`].
    pub(crate) fn compile(
        effect: &DamageRuleEffect,
        doc: &CompiledRules,
    ) -> std::result::Result<Self, String> {
        effect.validate("damage_rule")?;
        let action = match &effect.action {
            DamageRuleAction::HealAttacker { ratio } => CompiledDamageAction::HealAttacker {
                ratio_q32: decimal_to_q32_trunc(*ratio)?,
            },
            DamageRuleAction::Execute {
                threshold,
                ignores_shield,
            } => CompiledDamageAction::Execute {
                threshold: IntCurve::from_positive(threshold, "execute.threshold")?,
                ignores_shield: *ignores_shield,
            },
            DamageRuleAction::PercentRemainingLife { rate } => {
                CompiledDamageAction::PercentRemainingLife {
                    rate_q32: decimal_to_q32_trunc(*rate)?,
                }
            }
            DamageRuleAction::SecondarySplash {
                damage,
                splash_radius,
                hits_main_target,
                affected_by_buff,
                apply_buff,
            } => {
                let compiled_buff = apply_buff
                    .as_deref()
                    .map(|b| CompiledBuff::compile(b, doc).map(Box::new))
                    .transpose()?;
                if *damage == 0 && compiled_buff.is_none() {
                    return Err("zero-damage secondary_splash requires apply_buff".to_owned());
                }
                let splash_radius_space = fixed_to(decimal_to_q32_trunc(*splash_radius)?, METERS);
                if splash_radius_space <= 0 {
                    return Err(
                        "secondary_splash splash_radius must quantize to at least 1 space unit"
                            .to_owned(),
                    );
                }
                CompiledDamageAction::SecondarySplash {
                    damage: *damage,
                    splash_radius: splash_radius_space,
                    hits_main_target: *hits_main_target,
                    affected_by_buff: *affected_by_buff,
                    apply_buff: compiled_buff,
                }
            }
            DamageRuleAction::SpawnGroundFire {} => CompiledDamageAction::SpawnGroundFire,
            DamageRuleAction::ChainBounce {
                select_range,
                preferred_range,
                delay,
                max_hops,
                damage_rate_per_hop,
            } => CompiledDamageAction::ChainBounce {
                select_range_q32: decimal_to_q32_trunc(*select_range)?,
                preferred_range_q32: decimal_to_q32_trunc(*preferred_range)?,
                delay_q32: decimal_to_q32_trunc(*delay)?,
                max_hops: *max_hops,
                damage_rate_per_hop_q32: decimal_to_q32_trunc(*damage_rate_per_hop)?,
            },
            DamageRuleAction::HealConvertedTarget { recovery_rate } => {
                CompiledDamageAction::HealConvertedTarget {
                    recovery_rate: IntCurve::from_positive_q32(
                        recovery_rate,
                        "heal_converted_target.recovery_rate",
                    )?,
                }
            }
        };
        Ok(Self {
            trigger: effect.trigger,
            skill_scope: effect.skill_scope,
            guard: effect.guard.clone(),
            action,
        })
    }

    /// Evaluates any per-level curves at `level` and binds source ownership.
    pub(crate) fn bind(
        &self,
        source_kind: RuleSourceKind,
        source_id: i32,
        emp_immune: bool,
        level: i64,
    ) -> BoundDamageRule {
        let action = match &self.action {
            CompiledDamageAction::HealAttacker { ratio_q32 } => BoundDamageAction::HealAttacker {
                ratio_q32: *ratio_q32,
            },
            CompiledDamageAction::Execute {
                threshold,
                ignores_shield,
            } => BoundDamageAction::Execute {
                threshold: threshold.at(level),
                ignores_shield: *ignores_shield,
            },
            CompiledDamageAction::PercentRemainingLife { rate_q32 } => {
                BoundDamageAction::PercentRemainingLife {
                    rate_q32: *rate_q32,
                }
            }
            CompiledDamageAction::SecondarySplash {
                damage,
                splash_radius,
                hits_main_target,
                affected_by_buff,
                apply_buff,
            } => BoundDamageAction::SecondarySplash {
                damage: *damage,
                splash_radius: *splash_radius,
                hits_main_target: *hits_main_target,
                affected_by_buff: *affected_by_buff,
                apply_buff: apply_buff.clone(),
            },
            CompiledDamageAction::SpawnGroundFire => BoundDamageAction::SpawnGroundFire,
            CompiledDamageAction::ChainBounce {
                select_range_q32,
                preferred_range_q32,
                delay_q32,
                max_hops,
                damage_rate_per_hop_q32,
            } => BoundDamageAction::ChainBounce {
                select_range_q32: *select_range_q32,
                preferred_range_q32: *preferred_range_q32,
                delay_q32: *delay_q32,
                max_hops: *max_hops,
                damage_rate_per_hop_q32: *damage_rate_per_hop_q32,
            },
            CompiledDamageAction::HealConvertedTarget { recovery_rate } => {
                BoundDamageAction::HealConvertedTarget {
                    rate_q32: recovery_rate.at(level),
                }
            }
        };
        BoundDamageRule {
            source_kind,
            source_id,
            emp_immune,
            trigger: self.trigger,
            skill_scope: self.skill_scope,
            guard: self.guard.clone(),
            action,
        }
    }
}

/// Compiled mode of a proximity [`CompiledSquadLink`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompiledSquadLinkMode {
    ShareDamage,
    ScaleDamage { damage_rate_per_link_q32: i64 },
}

/// Compiled proximity squad-link declaration prior to source binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompiledSquadLink {
    pub(crate) link_distance_q32: i64,
    pub(crate) max_group_size: Option<usize>,
    pub(crate) mode: CompiledSquadLinkMode,
}

/// Unique declaration key distinguishing each squad-link effect across
/// technologies, equipments, and multiple effects on one source.
pub(crate) type SquadLinkKey = (RuleSourceKind, i32, u16);

/// Source-bound squad-link descriptor registered per unit into `SquadLinkSystem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundSquadLink {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) declaration_index: u16,
    pub(crate) emp_immune: bool,
    pub(crate) link_distance_q32: i64,
    pub(crate) max_group_size: Option<usize>,
    pub(crate) mode: CompiledSquadLinkMode,
}

impl BoundSquadLink {
    #[inline]
    pub(crate) const fn key(&self) -> SquadLinkKey {
        (self.source_kind, self.source_id, self.declaration_index)
    }
}

impl CompiledSquadLink {
    /// Validates and quantizes one [`SquadLinkEffect`].
    pub(crate) fn compile(effect: &SquadLinkEffect) -> std::result::Result<Self, String> {
        effect.validate("squad_link")?;
        let link_distance_q32 = decimal_to_q32_trunc(effect.link_distance)?;
        let max_group_size = effect
            .max_group_size
            .map(|n| usize::try_from(n).map_err(|_| "max_group_size exceeds usize".to_owned()))
            .transpose()?;
        let mode = match effect.mode {
            SquadLinkMode::ShareDamage => CompiledSquadLinkMode::ShareDamage,
            SquadLinkMode::ScaleDamage {
                damage_rate_per_link,
            } => CompiledSquadLinkMode::ScaleDamage {
                damage_rate_per_link_q32: decimal_to_q32_trunc(damage_rate_per_link)?,
            },
        };
        Ok(Self {
            link_distance_q32,
            max_group_size,
            mode,
        })
    }

    pub(crate) const fn bind(
        self,
        source_kind: RuleSourceKind,
        source_id: i32,
        declaration_index: u16,
        emp_immune: bool,
    ) -> BoundSquadLink {
        BoundSquadLink {
            source_kind,
            source_id,
            declaration_index,
            emp_immune,
            link_distance_q32: self.link_distance_q32,
            max_group_size: self.max_group_size,
            mode: self.mode,
        }
    }
}

/// Quantized Q32.32 anti-missile interception parameters shared by interceptor
/// contraptions and unit `intercept_missile` technologies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompiledInterceptConfig {
    pub(crate) attack: i64,
    pub(crate) decline_step: i64,
    pub(crate) lower_limit_attack: i64,
    pub(crate) rise_step: i64,
    pub(crate) range_min_q32: i64,
    pub(crate) range_max_q32: i64,
    pub(crate) prepare_time_q32: i64,
    pub(crate) reset_time_q32: i64,
    pub(crate) cooling_time_q32: i64,
    pub(crate) rise_interval_q32: i64,
    pub(crate) probability_q32: i64,
}

impl CompiledInterceptConfig {
    /// Validates and quantizes one [`InterceptSpec`] into Q32.32 fixed-point
    /// runtime parameters.
    pub(crate) fn compile(spec: &InterceptSpec) -> std::result::Result<Self, String> {
        spec.validate("intercept")?;
        let _attack_q32 = spec
            .attack
            .checked_mul(Q32_ONE)
            .ok_or_else(|| "intercept attack overflows Q32.32".to_owned())?;
        let range_min_q32 = decimal_to_q32_trunc(spec.range_min)?;
        let range_max_q32 = decimal_to_q32_trunc(spec.range_max)?;
        let prepare_time_q32 = decimal_to_q32_trunc(spec.prepare_time)?;
        let interval_q32 = decimal_to_q32_trunc(spec.interval)?;
        let reset_time_q32 = interval_q32.saturating_sub(prepare_time_q32).max(0);
        let cooling_time_q32 = decimal_to_q32_trunc(spec.cooling_time)?;
        let rise_interval_q32 = decimal_to_q32_trunc(spec.rise_interval)?;
        let decline_q32 = decimal_to_q32_trunc(spec.decline)?;
        let lower_limit_q32 = decimal_to_q32_trunc(spec.lower_limit)?;
        let rise_q32 = decimal_to_q32_trunc(spec.rise)?;
        let probability_q32 = decimal_to_q32_trunc(spec.probability)?;
        let scale = |rate_q32: i64| -> std::result::Result<i64, String> {
            let scaled = (i128::from(spec.attack) * i128::from(rate_q32)) >> 32;
            i64::try_from(scaled).map_err(|_| "intercept attack scaling overflows i64".to_owned())
        };
        let decline_step = scale(decline_q32)?;
        let lower_limit_attack = scale(lower_limit_q32)?.max(1);
        let rise_step = scale(rise_q32)?;
        Ok(Self {
            attack: spec.attack,
            decline_step,
            lower_limit_attack,
            rise_step,
            range_min_q32,
            range_max_q32,
            prepare_time_q32,
            reset_time_q32,
            cooling_time_q32,
            rise_interval_q32,
            probability_q32,
        })
    }
}

/// Compiled unit `intercept_missile` effect prior to technology source binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompiledInterceptMissile {
    pub(crate) intercept: CompiledInterceptConfig,
    pub(crate) weapon_count: u32,
    pub(crate) preemptive: bool,
}

/// Source-bound unit anti-missile interception descriptor registered into
/// `InterceptorSystem` per formation member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundUnitInterceptor {
    pub(crate) source_id: i32,
    pub(crate) emp_immune: bool,
    pub(crate) intercept: CompiledInterceptConfig,
    pub(crate) weapon_count: u32,
    pub(crate) preemptive: bool,
}

impl CompiledInterceptMissile {
    /// Validates and quantizes one [`InterceptMissileEffect`].
    pub(crate) fn compile(effect: &InterceptMissileEffect) -> std::result::Result<Self, String> {
        effect.validate("intercept_missile")?;
        Ok(Self {
            intercept: CompiledInterceptConfig::compile(&effect.intercept)?,
            weapon_count: effect.weapon_count,
            preemptive: effect.preemptive,
        })
    }

    pub(crate) const fn bind(self, source_id: i32, emp_immune: bool) -> BoundUnitInterceptor {
        BoundUnitInterceptor {
            source_id,
            emp_immune,
            intercept: self.intercept,
            weapon_count: self.weapon_count,
            preemptive: self.preemptive,
        }
    }
}

/// Compiled equipment stat-modifier entry preserving scope, exclusion, and condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledEquipmentStat {
    pub(crate) scope: ModifierScope,
    pub(crate) exclude_equipment: Option<String>,
    pub(crate) condition: Option<EffectCondition>,
    pub(crate) modifier: CompiledStatModifier,
}

/// Compiled physical shield primitive prior to per-formation level binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledShieldEffect {
    Personal {
        life_rate_q32: i64,
        priority: u32,
    },
    CarriedDome {
        radius_q32: i64,
        energy: IntCurve,
        recover_seconds_q32: Option<i64>,
        priority: u32,
    },
}

/// Source-bound personal energy shield attached to a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundPersonalShield {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) emp_immune: bool,
    pub(crate) life_rate_q32: i64,
    pub(crate) priority: u32,
}

/// Source-bound carried dome barrier attached to a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundCarriedShield {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) emp_immune: bool,
    pub(crate) radius_q32: i64,
    pub(crate) energy: i64,
    pub(crate) recover_seconds_q32: Option<i64>,
    pub(crate) priority: u32,
}

impl CompiledShieldEffect {
    /// Validates and quantizes one [`ShieldEffect`].
    pub(crate) fn compile(effect: &ShieldEffect) -> std::result::Result<Self, String> {
        effect.validate("shield")?;
        match effect {
            ShieldEffect::Personal {
                life_rate,
                priority,
            } => Ok(Self::Personal {
                life_rate_q32: decimal_to_q32_trunc(*life_rate)?,
                priority: *priority,
            }),
            ShieldEffect::CarriedDome {
                radius,
                energy,
                recover_time,
                priority,
            } => Ok(Self::CarriedDome {
                radius_q32: decimal_to_q32_trunc(*radius)?,
                energy: IntCurve::from_positive(energy, "shield.energy")?,
                recover_seconds_q32: recover_time.map(decimal_to_q32_trunc).transpose()?,
                priority: *priority,
            }),
        }
    }

    /// Evaluates per-level energy at `level` and pushes onto the matching bound list.
    pub(crate) fn bind(
        &self,
        source_kind: RuleSourceKind,
        source_id: i32,
        emp_immune: bool,
        level: i64,
        personal_out: &mut Vec<BoundPersonalShield>,
        carried_out: &mut Vec<BoundCarriedShield>,
    ) {
        match self {
            Self::Personal {
                life_rate_q32,
                priority,
            } => personal_out.push(BoundPersonalShield {
                source_kind,
                source_id,
                emp_immune,
                life_rate_q32: *life_rate_q32,
                priority: *priority,
            }),
            Self::CarriedDome {
                radius_q32,
                energy,
                recover_seconds_q32,
                priority,
            } => carried_out.push(BoundCarriedShield {
                source_kind,
                source_id,
                emp_immune,
                radius_q32: *radius_q32,
                energy: energy.at(level),
                recover_seconds_q32: *recover_seconds_q32,
                priority: *priority,
            }),
        }
    }
}

/// Stacking trigger condition for a compiled runtime buff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompiledBuffStackCondition {
    PeriodicStep,
    DistanceMoved { param_q32: i64 },
}

/// Compiled stacking policy on a [`CompiledBuff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompiledBuffStacking {
    pub(crate) condition: CompiledBuffStackCondition,
    /// Maximum stacks (`0` = unbounded).
    pub(crate) max_stacks: u32,
    /// Whether dealing primary projectile damage resets stacks to 0.
    pub(crate) resets_on_projectile_hit: bool,
}

/// Unit summoned when a target carrying a [`CompiledBuff`] dies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundBuffDeathSummon {
    /// Summons the same unit type as the buff's source unit (`"self"`).
    SourceType,
    /// Summons a specific unit type ID.
    Unit(u32),
}

/// Quantized, ID-resolved runtime buff definition compiled from [`BuffSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "orthogonal catalog buff flags compiled once at catalog load"
)]
pub(crate) struct CompiledBuff {
    pub(crate) id: u32,
    pub(crate) divide: i32,
    pub(crate) additive: bool,
    pub(crate) permanent: bool,
    pub(crate) duration_q32: i64,
    pub(crate) step_time_q32: i64,
    pub(crate) debuff: bool,
    pub(crate) invincible: bool,
    pub(crate) disable_technology: bool,
    pub(crate) disable_recover: bool,
    pub(crate) clear_on_emp: bool,
    pub(crate) exclude_unit_types: Vec<u32>,
    pub(crate) damage_rate_q32: i64,
    pub(crate) amplify_damage_rate_q32: i64,
    pub(crate) max_life_rate_q32: i64,
    pub(crate) life_change_rate_q32: i64,
    pub(crate) current_life_rate_q32: i64,
    pub(crate) move_speed_rate_q32: i64,
    pub(crate) move_speed_value_mm: i64,
    pub(crate) attack_range_value_mm: i64,
    pub(crate) attack_range_rate_q32: i64,
    pub(crate) extra_attack_range_rate_q32: i64,
    pub(crate) stacking: Option<CompiledBuffStacking>,
    pub(crate) on_death_summon: Option<BoundBuffDeathSummon>,
}

impl CompiledBuff {
    /// Compiles and resolves one [`BuffSpec`] against `doc`, failing closed on
    /// unknown slugs or unsupported features.
    pub(crate) fn compile(
        spec: &BuffSpec,
        doc: &CompiledRules,
    ) -> std::result::Result<Self, String> {
        let id = doc
            .buff_id(&spec.slug)
            .ok_or_else(|| format!("unknown buff slug {:?}", spec.slug))?;
        let on_death_summon = match &spec.on_death_summon {
            None => None,
            Some(summon) if summon.unit == "self" => Some(BoundBuffDeathSummon::SourceType),
            Some(summon) => {
                let unit_id = doc.ids.units.get(&summon.unit).copied().ok_or_else(|| {
                    format!(
                        "buff {:?} on_death_summon references unknown unit {:?}",
                        spec.slug, summon.unit
                    )
                })?;
                Some(BoundBuffDeathSummon::Unit(unit_id))
            }
        };
        let (permanent, duration_q32) = match spec.duration {
            BuffDuration::Permanent => (true, 0),
            BuffDuration::Seconds(secs) => (false, decimal_to_q32_trunc(secs)?),
        };
        let step_time_q32 = decimal_to_q32_trunc(spec.step_time)?;
        if (spec.stacking.is_some() || spec.life_change_rate != 0.0) && step_time_q32 <= 0 {
            return Err(format!(
                "buff {:?} periodic life_change_rate or stacking requires step_time > 0",
                spec.slug
            ));
        }
        let mut exclude_unit_types = Vec::with_capacity(spec.exclude_units.len());
        for unit_slug in &spec.exclude_units {
            let unit_id = doc.ids.units.get(unit_slug).copied().ok_or_else(|| {
                format!(
                    "buff {:?} exclude_units references unknown unit {unit_slug:?}",
                    spec.slug
                )
            })?;
            exclude_unit_types.push(unit_id);
        }
        let stacking = compile_buff_stacking(spec)?;
        let quantize_mm = |v: f64| -> std::result::Result<i64, String> {
            let raw = decimal_to_q32_trunc(v)?;
            if raw == 0 {
                Ok(0)
            } else {
                Ok(fixed_to(raw, METERS))
            }
        };
        Ok(Self {
            id,
            divide: 0,
            additive: false,
            permanent,
            duration_q32,
            step_time_q32,
            debuff: spec.debuff,
            invincible: spec.invincible,
            disable_technology: spec.disable_technology,
            disable_recover: spec.disable_recover,
            clear_on_emp: spec.clear_on_emp,
            exclude_unit_types,
            damage_rate_q32: decimal_to_q32_trunc(spec.damage_rate)?,
            amplify_damage_rate_q32: decimal_to_q32_trunc(spec.amplify_damage_rate)?,
            max_life_rate_q32: decimal_to_q32_trunc(spec.max_life_rate)?,
            life_change_rate_q32: decimal_to_q32_trunc(spec.life_change_rate)?,
            current_life_rate_q32: decimal_to_q32_trunc(spec.current_life_rate)?,
            move_speed_rate_q32: decimal_to_q32_trunc(spec.move_speed_rate)?,
            move_speed_value_mm: quantize_mm(spec.move_speed_value)?,
            attack_range_value_mm: quantize_mm(spec.attack_range_value)?,
            attack_range_rate_q32: decimal_to_q32_trunc(spec.attack_range_rate)?,
            extra_attack_range_rate_q32: decimal_to_q32_trunc(spec.extra_attack_range_rate)?,
            stacking,
            on_death_summon,
        })
    }

    /// Resolves a pre-quantized [`CompiledBehaviorBuff`] against `doc`,
    /// failing closed on unknown buff or excluded-unit slugs.
    pub(crate) fn from_behavior_buff(
        b: &CompiledBehaviorBuff,
        doc: &CompiledRules,
    ) -> std::result::Result<Self, String> {
        let id = doc
            .buff_id(&b.slug)
            .ok_or_else(|| format!("unknown behavior terrain buff slug {:?}", b.slug))?;
        if b.life_change_rate_q32 != 0 && b.step_time_q32 <= 0 {
            return Err(format!(
                "behavior terrain buff {:?} periodic life_change_rate requires step_time > 0",
                b.slug
            ));
        }
        let mut exclude_unit_types = Vec::with_capacity(b.exclude_units.len());
        for unit_slug in &b.exclude_units {
            let unit_id = doc.ids.units.get(unit_slug).copied().ok_or_else(|| {
                format!(
                    "behavior terrain buff {:?} exclude_units references unknown unit {unit_slug:?}",
                    b.slug
                )
            })?;
            exclude_unit_types.push(unit_id);
        }
        let to_mm = |raw: i64| if raw == 0 { 0 } else { fixed_to(raw, METERS) };
        Ok(Self {
            id,
            divide: 0,
            additive: false,
            permanent: b.permanent,
            duration_q32: b.duration_q32,
            step_time_q32: b.step_time_q32,
            debuff: b.debuff,
            invincible: b.invincible,
            disable_technology: b.disable_technology,
            disable_recover: b.disable_recover,
            clear_on_emp: b.clear_on_emp,
            exclude_unit_types,
            damage_rate_q32: b.damage_rate_q32,
            amplify_damage_rate_q32: b.amplify_damage_rate_q32,
            max_life_rate_q32: b.max_life_rate_q32,
            life_change_rate_q32: b.life_change_rate_q32,
            current_life_rate_q32: 0,
            move_speed_rate_q32: b.move_speed_rate_q32,
            move_speed_value_mm: to_mm(b.move_speed_value_q32),
            attack_range_value_mm: to_mm(b.attack_range_value_q32),
            attack_range_rate_q32: b.attack_range_rate_q32,
            extra_attack_range_rate_q32: b.extra_attack_range_rate_q32,
            stacking: None,
            on_death_summon: None,
        })
    }
}

fn compile_buff_stacking(
    spec: &BuffSpec,
) -> std::result::Result<Option<CompiledBuffStacking>, String> {
    let Some(st) = &spec.stacking else {
        return Ok(None);
    };
    let condition = match st.condition.as_deref() {
        None | Some("periodic_step") => CompiledBuffStackCondition::PeriodicStep,
        Some("distance_moved") => {
            let param = st.condition_param.ok_or_else(|| {
                format!(
                    "buff {:?} distance_moved stacking requires condition_param",
                    spec.slug
                )
            })?;
            let param_q32 = decimal_to_q32_trunc(param)?;
            if param_q32 <= 0 {
                return Err(format!(
                    "buff {:?} stacking.condition_param must quantize to > 0",
                    spec.slug
                ));
            }
            CompiledBuffStackCondition::DistanceMoved { param_q32 }
        }
        Some(other) => {
            return Err(format!(
                "buff {:?} unsupported stacking.condition {other:?}",
                spec.slug
            ));
        }
    };
    let max_stacks = match st.max_stacks {
        Some(0) => {
            return Err(format!(
                "buff {:?} stacking.max_stacks must be > 0",
                spec.slug
            ));
        }
        Some(n) => n,
        None => 0,
    };
    let resets_on_projectile_hit = match st.reset_condition.as_deref() {
        None => false,
        Some("on_projectile_hit") => true,
        Some(other) => {
            return Err(format!(
                "buff {:?} unsupported stacking.reset_condition {other:?}",
                spec.slug
            ));
        }
    };
    Ok(Some(CompiledBuffStacking {
        condition,
        max_stacks,
        resets_on_projectile_hit,
    }))
}

/// Compiled circular buff-zone terrain spawned on hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledBuffTerrain {
    pub(crate) kind: TerrainKind,
    pub(crate) radius_q32: i64,
    pub(crate) life_time_q32: i64,
    pub(crate) buff: CompiledBuff,
}

impl CompiledBuffTerrain {
    fn compile(spec: &BuffTerrainSpec, doc: &CompiledRules) -> std::result::Result<Self, String> {
        if spec.kind != TerrainKind::Acid {
            return Err(format!(
                "buff_trigger spawn_terrain kind {:?} is not enabled in this simulator stage",
                spec.kind
            ));
        }
        Ok(Self {
            kind: spec.kind,
            radius_q32: decimal_to_q32_trunc(spec.radius)?,
            life_time_q32: decimal_to_q32_trunc(spec.life_time)?,
            buff: CompiledBuff::compile(&spec.buff, doc)?,
        })
    }
}

/// Compiled declarative buff trigger prior to source binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledBuffTrigger {
    pub(crate) trigger: BuffTriggerKind,
    pub(crate) target: BuffTargetScope,
    pub(crate) filter: Option<UnitFilter>,
    pub(crate) probability_q32: i64,
    pub(crate) range_q32: Option<i64>,
    pub(crate) include_target_radius: bool,
    pub(crate) delay_q32: i64,
    pub(crate) interval_q32: i64,
    pub(crate) continuous: bool,
    pub(crate) queued: bool,
    pub(crate) buff: CompiledBuff,
    pub(crate) spawn_terrain: Option<CompiledBuffTerrain>,
}

/// Source-bound declarative buff trigger registered per unit into `BuffState`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "orthogonal trigger scheduling flags compiled once at catalog load"
)]
pub(crate) struct BoundBuffTrigger {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) declaration_index: u16,
    pub(crate) emp_immune: bool,
    pub(crate) trigger: BuffTriggerKind,
    pub(crate) target: BuffTargetScope,
    pub(crate) filter: Option<UnitFilter>,
    pub(crate) probability_q32: i64,
    pub(crate) range_q32: Option<i64>,
    pub(crate) include_target_radius: bool,
    pub(crate) delay_q32: i64,
    pub(crate) interval_q32: i64,
    pub(crate) continuous: bool,
    pub(crate) queued: bool,
    pub(crate) buff: CompiledBuff,
    pub(crate) spawn_terrain: Option<CompiledBuffTerrain>,
}

impl BoundBuffTrigger {
    #[inline]
    pub(crate) const fn affected_by_emp(&self) -> bool {
        matches!(
            self.source_kind,
            RuleSourceKind::Technology | RuleSourceKind::Variant
        ) && !self.emp_immune
    }
}

impl CompiledBuffTrigger {
    /// Validates and quantizes one [`BuffTriggerEffect`].
    pub(crate) fn compile(
        effect: &BuffTriggerEffect,
        doc: &CompiledRules,
    ) -> std::result::Result<Self, String> {
        effect.validate("buff_trigger")?;
        let probability_q32 = decimal_to_q32_trunc(effect.probability)?;
        let range_q32 = effect.range.map(decimal_to_q32_trunc).transpose()?;
        let delay_q32 = decimal_to_q32_trunc(effect.delay)?;
        let interval_q32 = decimal_to_q32_trunc(effect.interval)?;
        let buff = CompiledBuff::compile(&effect.buff, doc)?;
        let spawn_terrain = effect
            .spawn_terrain
            .as_ref()
            .map(|t| CompiledBuffTerrain::compile(t, doc))
            .transpose()?;
        Ok(Self {
            trigger: effect.trigger,
            target: effect.target,
            filter: effect.filter.clone(),
            probability_q32,
            range_q32,
            include_target_radius: effect.include_target_radius,
            delay_q32,
            interval_q32,
            continuous: effect.continuous,
            queued: effect.queued,
            buff,
            spawn_terrain,
        })
    }

    pub(crate) fn bind(
        &self,
        source_kind: RuleSourceKind,
        source_id: i32,
        declaration_index: u16,
        emp_immune: bool,
    ) -> BoundBuffTrigger {
        BoundBuffTrigger {
            source_kind,
            source_id,
            declaration_index,
            emp_immune,
            trigger: self.trigger,
            target: self.target,
            filter: self.filter.clone(),
            probability_q32: self.probability_q32,
            range_q32: self.range_q32,
            include_target_radius: self.include_target_radius,
            delay_q32: self.delay_q32,
            interval_q32: self.interval_q32,
            continuous: self.continuous,
            queued: self.queued,
            buff: self.buff.clone(),
            spawn_terrain: self.spawn_terrain.clone(),
        }
    }
}

/// Compiled buff, slow, and control-beam immunity rules prior to source binding.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    clippy::struct_field_names,
    reason = "orthogonal immunity flags mirroring ModPack v2 schema names"
)]
pub(crate) struct CompiledBuffImmunity {
    pub(crate) ignore_control_beam: bool,
    pub(crate) ignore_buff_slow: bool,
    pub(crate) ignore_tower_loss_buffs: bool,
    pub(crate) ignore_emp_buffs: bool,
    pub(crate) ignore_debuffs: bool,
    pub(crate) ignore_buff_ids: Vec<u32>,
}

/// Source-bound buff immunity descriptor registered per unit into `BuffState`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "orthogonal immunity flags bound per unit source"
)]
pub(crate) struct BoundBuffImmunity {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) emp_immune: bool,
    pub(crate) ignore_control_beam: bool,
    pub(crate) ignore_buff_slow: bool,
    pub(crate) ignore_tower_loss_buffs: bool,
    pub(crate) ignore_emp_buffs: bool,
    pub(crate) ignore_debuffs: bool,
    pub(crate) ignore_buff_ids: Vec<u32>,
}

impl BoundBuffImmunity {
    #[inline]
    pub(crate) const fn affected_by_emp(&self) -> bool {
        matches!(
            self.source_kind,
            RuleSourceKind::Technology | RuleSourceKind::Variant
        ) && !self.emp_immune
    }
}

impl CompiledBuffImmunity {
    /// Validates and resolves buff slugs in one [`BuffImmunityEffect`].
    pub(crate) fn compile(
        effect: &BuffImmunityEffect,
        doc: &CompiledRules,
    ) -> std::result::Result<Self, String> {
        effect.validate("buff_immunity")?;
        let mut ignore_buff_ids = Vec::with_capacity(effect.ignore_buff_slugs.len());
        for slug in &effect.ignore_buff_slugs {
            let id = doc
                .buff_id(slug)
                .ok_or_else(|| format!("buff_immunity references unknown buff slug {slug:?}"))?;
            ignore_buff_ids.push(id);
        }
        Ok(Self {
            ignore_control_beam: effect.ignore_control_beam,
            ignore_buff_slow: effect.ignore_buff_slow,
            ignore_tower_loss_buffs: effect.ignore_tower_loss_buffs,
            ignore_emp_buffs: effect.ignore_emp_buffs,
            ignore_debuffs: effect.ignore_debuffs,
            ignore_buff_ids,
        })
    }

    pub(crate) fn bind(
        &self,
        source_kind: RuleSourceKind,
        source_id: i32,
        emp_immune: bool,
    ) -> BoundBuffImmunity {
        BoundBuffImmunity {
            source_kind,
            source_id,
            emp_immune,
            ignore_control_beam: self.ignore_control_beam,
            ignore_buff_slow: self.ignore_buff_slow,
            ignore_tower_loss_buffs: self.ignore_tower_loss_buffs,
            ignore_emp_buffs: self.ignore_emp_buffs,
            ignore_debuffs: self.ignore_debuffs,
            ignore_buff_ids: self.ignore_buff_ids.clone(),
        }
    }
}

/// Spawn placement mode for units produced by a [`BoundProductionLine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProductionArrival {
    /// Spawns directly at its rotated offset from the owner.
    InPlace,
    /// Spawns at the owner's position and moves to its offset upon joining.
    ComesOut,
}

/// Unit-mounted production line spawning subordinate units at configured offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "orthogonal catalog production flags compiled once per source"
)]
pub(crate) struct BoundProductionLine {
    /// Spawned unit type ID.
    pub(crate) unit_type_id: u32,
    /// Catalog ID of the owning equipment, technology, or gate-production skill source.
    pub(crate) source_id: i32,
    /// Declaration index within the owning technology/equipment `effects[]`
    /// list (`0` for gate-production slots), disambiguating multiple production
    /// effects under one `source_id`.
    pub(crate) declaration_index: u16,
    /// Maximum total batches produced (`0` for unbounded).
    pub(crate) max_batch: u32,
    /// Maximum simultaneously living units from this line (`0` for unbounded).
    pub(crate) max_alive: u32,
    /// Units spawned per batch.
    pub(crate) per_time: u32,
    /// Time between batches in Q32.32 seconds.
    pub(crate) interval_q32: i64,
    /// Per-unit spawn offsets `(right, forward)` in Q32.32 metres relative to owner facing.
    pub(crate) offsets: Vec<(i64, i64)>,
    /// Spawn appear delay in Q32.32 seconds.
    pub(crate) appear_q32: i64,
    /// Spawned unit level policy (`"parent"` or fixed level `1` / `< product max_level`).
    pub(crate) level: ProductionLevel,
    /// When `true`, spawn offsets rotate with the owner's turret/body rather than root facing.
    pub(crate) body_frame: bool,
    /// Spawn placement transition mode.
    pub(crate) arrival: ProductionArrival,
    /// Overlay corrections applied to each spawned unit (`unit_life_rate` / `unit_damage_rate`).
    pub(crate) make_corrections: Vec<(Channel, Entry)>,
    /// When `true`, a support skill gates batch releases while idle/busy.
    pub(crate) gated: bool,
    /// Owning disableable support technology ID (`None` for equipment or surfacing lines).
    pub(crate) technology: Option<i32>,
    /// Whether this production line is immune to EMP technology suppression.
    pub(crate) emp_immune: bool,
}

/// Compiled technology-driven on-death split/summon specification prior to level binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledDeathSummon {
    pub(crate) unit_type_id: u32,
    pub(crate) counts: ScalarOrByLevel<u32>,
    pub(crate) level: ProductionLevel,
    pub(crate) emp_immune: bool,
}

/// Level-bound technology on-death summon descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundDeathSummon {
    pub(crate) unit_type_id: u32,
    pub(crate) count: u32,
    pub(crate) level: i64,
    pub(crate) emp_immune: bool,
}

impl CompiledDeathSummon {
    pub(crate) fn bind(&self, level: i64) -> BoundDeathSummon {
        let count = self
            .counts
            .at_level(usize::try_from(level).unwrap_or(1))
            .unwrap_or(0);
        let child_level = match self.level {
            ProductionLevel::Parent => level,
            ProductionLevel::Fixed(fixed) => i64::from(fixed),
        };
        BoundDeathSummon {
            unit_type_id: self.unit_type_id,
            count,
            level: child_level,
            emp_immune: self.emp_immune,
        }
    }
}

/// Compiled `Effect::Production` variant classified by trigger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledProduction {
    Periodic(BoundProductionLine),
    MovementEvent {
        event: String,
        line: BoundProductionLine,
    },
    OnDeath(CompiledDeathSummon),
}

impl CompiledProduction {
    /// Compiles one [`ProductionEffect`] for a technology or equipment source.
    pub(crate) fn compile(
        effect: &ProductionEffect,
        source_id: i32,
        declaration_index: u16,
        technology: Option<i32>,
        emp_immune: bool,
        doc: &CompiledRules,
    ) -> std::result::Result<Self, String> {
        use mechcore_modpack::pack_rules::BuiltinProductionTrigger;

        effect.validate("production")?;
        match &effect.trigger {
            ProductionTrigger::Builtin(BuiltinProductionTrigger::Periodic) => {
                let spec = effect
                    .spec
                    .as_ref()
                    .ok_or_else(|| "periodic production requires `spec`".to_owned())?;
                let line = compile_production_spec(
                    spec,
                    source_id,
                    declaration_index,
                    technology,
                    emp_immune,
                    doc,
                )?;
                Ok(Self::Periodic(line))
            }
            ProductionTrigger::MachineEvent(ev) => {
                let spec = effect
                    .spec
                    .as_ref()
                    .ok_or_else(|| "machine-event production requires `spec`".to_owned())?;
                let line = compile_production_spec(
                    spec,
                    source_id,
                    declaration_index,
                    None,
                    emp_immune,
                    doc,
                )?;
                Ok(Self::MovementEvent {
                    event: ev.event.clone(),
                    line,
                })
            }
            ProductionTrigger::Builtin(BuiltinProductionTrigger::OnDeath) => {
                let unit_slug = effect
                    .unit
                    .as_deref()
                    .ok_or_else(|| "on_death production requires `unit`".to_owned())?;
                let unit_type_id = doc.ids.units.get(unit_slug).copied().ok_or_else(|| {
                    format!("on_death production references unknown unit {unit_slug:?}")
                })?;
                let counts = effect
                    .count
                    .clone()
                    .ok_or_else(|| "on_death production requires `count`".to_owned())?;
                let target = doc.rules.units.get(unit_slug).ok_or_else(|| {
                    format!("on_death production references unknown unit {unit_slug:?}")
                })?;
                let level = effect.level.unwrap_or(ProductionLevel::Fixed(1));
                mechcore_modpack::pack_rules::validate_production_level(
                    level,
                    unit_slug,
                    target.max_level,
                    "on_death production",
                )?;
                Ok(Self::OnDeath(CompiledDeathSummon {
                    unit_type_id,
                    counts,
                    level,
                    emp_immune,
                }))
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn compile_production_spec(
    spec: &ProductionSpec,
    source_id: i32,
    declaration_index: u16,
    technology: Option<i32>,
    emp_immune: bool,
    doc: &CompiledRules,
) -> std::result::Result<BoundProductionLine, String> {
    let unit_type_id = doc
        .ids
        .units
        .get(&spec.unit)
        .copied()
        .ok_or_else(|| format!("production references unknown unit {:?}", spec.unit))?;
    let target = doc
        .rules
        .units
        .get(&spec.unit)
        .ok_or_else(|| format!("production references unknown unit {:?}", spec.unit))?;
    mechcore_modpack::pack_rules::validate_production_level(
        spec.level,
        &spec.unit,
        target.max_level,
        "production",
    )?;
    let level = spec.level;
    let produce_time_q32 = spec
        .produce_time
        .map(decimal_to_q32_trunc)
        .transpose()?
        .unwrap_or(0);
    let (appear_q32, arrival) = match spec.appear {
        ProductionAppearKind::Immediate | ProductionAppearKind::ImmediateFx => {
            (0, ProductionArrival::InPlace)
        }
        ProductionAppearKind::Transition | ProductionAppearKind::UndergroundEmerge => {
            (Q32_ONE, ProductionArrival::InPlace)
        }
        ProductionAppearKind::Produced => (produce_time_q32, ProductionArrival::InPlace),
        ProductionAppearKind::EmergeFromOwner => (produce_time_q32, ProductionArrival::ComesOut),
    };
    if appear_q32 > 0 && spec.offsets.is_empty() {
        return Err("production with appear delay > 0 requires non-empty offsets".to_owned());
    }
    let interval_q32 = spec
        .interval
        .map(decimal_to_q32_trunc)
        .transpose()?
        .unwrap_or(0);
    let mut offsets = Vec::with_capacity(spec.offsets.len());
    for offset in &spec.offsets {
        offsets.push((
            decimal_to_q32_trunc(offset.x)?,
            decimal_to_q32_trunc(offset.z)?,
        ));
    }
    let body_frame = matches!(spec.frame, Some(ProductionFrameKind::ParentBody));
    let mut make_corrections = Vec::new();
    if let Some(life_rate) = spec.unit_life_rate {
        let raw = decimal_to_q32_trunc(life_rate)?;
        if raw != 0 {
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
            make_corrections.push((
                Channel::Unit,
                Entry {
                    index: Index::MaxLife,
                    source: MAKE_SOURCE.into(),
                    correction,
                },
            ));
        }
    }
    if let Some(damage_rate) = spec.unit_damage_rate {
        let raw = decimal_to_q32_trunc(damage_rate)?;
        if raw != 0 {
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
            make_corrections.push((
                Channel::Skill,
                Entry {
                    index: Index::AttackDamage,
                    source: MAKE_SOURCE.into(),
                    correction,
                },
            ));
        }
    }
    Ok(BoundProductionLine {
        unit_type_id,
        source_id,
        declaration_index,
        max_batch: spec.max_batch,
        max_alive: spec.max_alive,
        per_time: spec.per_time,
        interval_q32,
        offsets,
        appear_q32,
        level,
        body_frame,
        arrival,
        make_corrections,
        gated: false,
        technology,
        emp_immune,
    })
}

/// Quantized Q32.32 follow-ally pilot flight parameters for a [`BoundRebirth`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_field_names,
    reason = "explicit _q32 suffixes denote Q32.32 fixed-point scaling across sibling modifier structs"
)]
pub(crate) struct RebirthFollow {
    pub(crate) interval_x_q32: i64,
    pub(crate) interval_z_q32: i64,
    pub(crate) interval_from_center_z_q32: i64,
    pub(crate) random_offset_q32: [i64; 3],
    pub(crate) start_offset_q32: [i64; 3],
    pub(crate) transfer_distance_q32: i64,
    pub(crate) transfer_speed_q32: i64,
    pub(crate) per_r_q32: i64,
    pub(crate) follow_rate_q32: i64,
}

impl RebirthFollow {
    fn compile(spec: &RebirthFollowSpec) -> std::result::Result<Self, String> {
        let q3 = |arr: [f64; 3]| -> std::result::Result<[i64; 3], String> {
            Ok([
                decimal_to_q32_trunc(arr[0])?,
                decimal_to_q32_trunc(arr[1])?,
                decimal_to_q32_trunc(arr[2])?,
            ])
        };
        Ok(Self {
            interval_x_q32: decimal_to_q32_trunc(spec.interval_x)?,
            interval_z_q32: decimal_to_q32_trunc(spec.interval_z)?,
            interval_from_center_z_q32: decimal_to_q32_trunc(spec.interval_from_center_z)?,
            random_offset_q32: q3(spec.random_offset_range)?,
            start_offset_q32: q3(spec.follow_start_offset_range)?,
            transfer_distance_q32: decimal_to_q32_trunc(spec.transfer_distance_min)?,
            transfer_speed_q32: decimal_to_q32_trunc(spec.speed_in_transfer)?,
            per_r_q32: decimal_to_q32_trunc(spec.per_r)?,
            follow_rate_q32: decimal_to_q32_trunc(spec.follow_rate)?,
        })
    }
}

/// Compiled delayed-rebirth technology descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundRebirth {
    pub(crate) cost_seconds_q32: i64,
    pub(crate) count: i64,
    pub(crate) rebirthing_q32: i64,
    pub(crate) follow: Option<RebirthFollow>,
    pub(crate) emp_immune: bool,
}

impl BoundRebirth {
    pub(crate) fn compile(
        effect: &RebirthEffect,
        owner_unit_slug: &str,
        emp_immune: bool,
    ) -> std::result::Result<Self, String> {
        effect.validate("rebirth")?;
        let cost_seconds_q32 = decimal_to_q32_trunc(effect.cost_time)?;
        let cost_ticks = mechcore_modpack::fixed::q32_div(
            cost_seconds_q32,
            mechcore_modpack::fixed::LOGIC_DELTA_RAW,
        ) >> 32;
        if cost_ticks < 2 {
            return Err(format!(
                "rebirth on {owner_unit_slug:?} cost_time must be at least 2 logic ticks (>= 0.1s), got {}",
                effect.cost_time
            ));
        }
        let follow = effect
            .follow
            .as_ref()
            .map(RebirthFollow::compile)
            .transpose()?;
        Ok(Self {
            cost_seconds_q32,
            count: i64::from(effect.count),
            rebirthing_q32: decimal_to_q32_trunc(effect.rebirthing_time)?,
            follow,
            emp_immune,
        })
    }
}

/// Compiled specialist stat-modifier entry separating unit overlays from
/// side-wide flank travel-time, mine-damage, and shield contraption energy scaling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompiledSpecialistStat {
    pub(crate) modifier: CompiledStatModifier,
    pub(crate) flank_travel_time_rate: i64,
    pub(crate) mine_damage_rate: i64,
    pub(crate) shield_energy_rate: i64,
}

impl CompiledStatModifier {
    /// Compiles one [`StatModifiersEffect`] for unit technologies or facility
    /// actions, failing closed on non-self scopes, conditions, exclusions,
    /// side-wide tactical scaling, or unsupported stat fields.
    pub(crate) fn compile(effect: &StatModifiersEffect) -> std::result::Result<Self, String> {
        reject_non_self_scope_and_condition(effect)?;
        if effect.flank_travel_time_rate.is_some() {
            return Err(
                "flank travel time modification is only supported on side-wide specialists"
                    .to_owned(),
            );
        }
        if effect.mine_damage_rate.is_some() {
            return Err(
                "mine damage rate modification is only supported on side-wide specialists"
                    .to_owned(),
            );
        }
        if effect.shield_energy_rate.is_some() {
            return Err(
                "shield energy rate modification is only supported on side-wide specialists"
                    .to_owned(),
            );
        }
        compile_unit_fields(effect)
    }

    /// Compiles one [`StatModifiersEffect`] for a side-wide specialist or chain
    /// facility upgrade, permitting scalar `flank_travel_time_rate`,
    /// `mine_damage_rate`, and `shield_energy_rate` alongside unit stat modifiers.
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
        let mine_damage_rate = match &effect.mine_damage_rate {
            None => 0,
            Some(ScalarOrByLevel::Scalar(value)) => {
                let raw = decimal_to_q32_trunc(*value)?;
                if Q32_ONE.saturating_add(raw) <= 0 {
                    return Err(format!(
                        "mine_damage_rate {value} reduces mine damage to zero or below"
                    ));
                }
                raw
            }
            Some(ScalarOrByLevel::ByLevel(_)) => {
                return Err(
                    "per-level mine_damage_rate is not supported on side-wide specialists"
                        .to_owned(),
                );
            }
        };
        let shield_energy_rate = match &effect.shield_energy_rate {
            None => 0,
            Some(ScalarOrByLevel::Scalar(value)) => {
                let raw = decimal_to_q32_trunc(*value)?;
                if Q32_ONE.saturating_add(raw) <= 0 {
                    return Err(format!(
                        "shield_energy_rate {value} reduces shield energy to zero or below"
                    ));
                }
                raw
            }
            Some(ScalarOrByLevel::ByLevel(_)) => {
                return Err(
                    "per-level shield_energy_rate is not supported on side-wide specialists"
                        .to_owned(),
                );
            }
        };
        let modifier = compile_unit_fields(effect)?;
        Ok(CompiledSpecialistStat {
            modifier,
            flank_travel_time_rate,
            mine_damage_rate,
            shield_energy_rate,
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
        if effect.mine_damage_rate.is_some() {
            return Err("mine damage rate modification is not supported on equipments".to_owned());
        }
        if effect.shield_energy_rate.is_some() {
            return Err(
                "shield energy rate modification is not supported on equipments".to_owned(),
            );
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

    /// Returns whether this stat modifier's `Channel::Skill` entries reach a
    /// weapon slot belonging to `group` under the source's `default` scope.
    #[must_use]
    pub(crate) const fn reaches_group(
        &self,
        group: mechcore_modpack::skills::ModifierGroup,
        default: DefaultSkillScope,
    ) -> bool {
        use mechcore_modpack::skills::ModifierGroup;
        match self.skill_scope {
            Some(EffectSkillScope::Main) => matches!(group, ModifierGroup::Main),
            Some(EffectSkillScope::Extra) => matches!(group, ModifierGroup::Extra),
            Some(EffectSkillScope::AllSkills) => true,
            None => match default {
                DefaultSkillScope::MainOnly => matches!(group, ModifierGroup::Main),
                DefaultSkillScope::MainAndExtra => {
                    matches!(group, ModifierGroup::Main | ModifierGroup::Extra)
                }
                DefaultSkillScope::AllGroups => true,
            },
        }
    }

    /// Evaluates this modifier for a unit's main channel (`ModifierGroup::Main`):
    /// unit stats always emit, while `Channel::Skill` entries emit only when
    /// this modifier reaches `ModifierGroup::Main`.
    pub(crate) fn evaluate_for_main(
        &self,
        level: i64,
        default: DefaultSkillScope,
        out: &mut Vec<(Channel, Index, Correction)>,
        exp_rate: &mut ExperienceRate,
    ) {
        let start = out.len();
        self.evaluate(level, out, exp_rate);
        if !self.reaches_group(mechcore_modpack::skills::ModifierGroup::Main, default) {
            let mut idx = start;
            while idx < out.len() {
                if out[idx].0 == Channel::Skill {
                    out.remove(idx);
                } else {
                    idx += 1;
                }
            }
        }
    }

    /// Returns whether this modifier writes no unit stats or experience rate.
    pub(crate) const fn is_empty(&self) -> bool {
        self.max_life_rate.is_none()
            && self.armor_add.is_none()
            && self.move_speed_add.is_none()
            && self.exp_rate.is_none()
            && self.damage_rate.is_none()
            && self.damage_reduce_rate_base.is_none()
            && self.attack_range_add.is_none()
            && self.attack_range_rate.is_none()
            && self.attack_interval_add.is_none()
            && self.attack_interval_rate.is_none()
            && self.splash_range_add.is_none()
            && self.min_attack_range_add.is_none()
            && self.projectile_speed_add.is_none()
            && self.projectile_count_add.is_none()
            && self.projectile_release_interval_add.is_none()
            && self.projectile_scatter_radius_add.is_none()
            && self.projectile_life_rate.is_none()
            && self.fire_range_add.is_none()
            && self.fire_life_time_add.is_none()
    }

    /// Evaluates overlay corrections and experience-rate adjustment at `level`.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn evaluate(
        &self,
        level: i64,
        out: &mut Vec<(Channel, Index, Correction)>,
        exp_rate: &mut ExperienceRate,
    ) {
        for (curve, channel, index) in [
            (
                self.damage_rate.as_ref(),
                Channel::Skill,
                Index::AttackDamage,
            ),
            (
                self.damage_reduce_rate_base.as_ref(),
                Channel::Skill,
                Index::DamageReduceRateBase,
            ),
            (
                self.attack_interval_rate.as_ref(),
                Channel::Skill,
                Index::AttackInterval,
            ),
            (
                self.attack_range_rate.as_ref(),
                Channel::Skill,
                Index::AttackRange,
            ),
            (self.max_life_rate.as_ref(), Channel::Unit, Index::MaxLife),
            (
                self.projectile_life_rate.as_ref(),
                Channel::Skill,
                Index::ProjectileLife,
            ),
        ] {
            push_rate_curve(out, curve, level, channel, index);
        }

        for (curve, channel, index) in [
            (
                self.attack_range_add.as_ref(),
                Channel::Skill,
                Index::AttackRange,
            ),
            (
                self.splash_range_add.as_ref(),
                Channel::Skill,
                Index::SplashRange,
            ),
            (
                self.min_attack_range_add.as_ref(),
                Channel::Skill,
                Index::MinAttackRange,
            ),
            (
                self.projectile_speed_add.as_ref(),
                Channel::Skill,
                Index::ProjectileSpeed,
            ),
            (
                self.projectile_scatter_radius_add.as_ref(),
                Channel::Skill,
                Index::ProjectileRandomRange,
            ),
            (
                self.move_speed_add.as_ref(),
                Channel::Unit,
                Index::MoveSpeed,
            ),
        ] {
            push_meters_curve(out, curve, level, channel, index);
        }

        for (curve, index) in [
            (
                self.projectile_release_interval_add.as_ref(),
                Index::ProjectileDuration,
            ),
            (self.attack_interval_add.as_ref(), Index::AttackInterval),
        ] {
            push_raw_curve(out, curve, level, Channel::Skill, index);
        }

        for (curve, index) in [
            (self.fire_range_add.as_ref(), Index::GroundFireRange),
            (self.fire_life_time_add.as_ref(), Index::GroundFireLifeTime),
        ] {
            push_raw_curve(out, curve, level, Channel::Unit, index);
        }

        if let Some(armor) = self
            .armor_add
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v > 0)
        {
            out.push((Channel::Unit, Index::FlatArmor, Correction::Value(armor)));
        }
        if let Some(delta) = self
            .projectile_count_add
            .as_ref()
            .map(|c| c.at(level))
            .filter(|&v| v != 0)
        {
            out.push((
                Channel::Skill,
                Index::ProjectileCount,
                Correction::Value(delta),
            ));
        }
        if let Some(raw) = self.exp_rate.as_ref().map(|rate| rate.at(level))
            && raw != 0
        {
            *exp_rate = exp_rate.with(raw);
        }
    }
}

fn push_rate_curve(
    out: &mut Vec<(Channel, Index, Correction)>,
    curve: Option<&Q32Curve>,
    level: i64,
    channel: Channel,
    index: Index,
) {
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
}

fn push_meters_curve(
    out: &mut Vec<(Channel, Index, Correction)>,
    curve: Option<&Q32Curve>,
    level: i64,
    channel: Channel,
    index: Index,
) {
    if let Some(raw) = curve.map(|c| c.at(level)).filter(|&v| v != 0) {
        out.push((channel, index, Correction::Value(fixed_to(raw, METERS))));
    }
}

fn push_raw_curve(
    out: &mut Vec<(Channel, Index, Correction)>,
    curve: Option<&Q32Curve>,
    level: i64,
    channel: Channel,
    index: Index,
) {
    if let Some(raw) = curve.map(|c| c.at(level)).filter(|&v| v != 0) {
        out.push((channel, index, Correction::Value(raw)));
    }
}

fn compile_unit_fields(
    effect: &StatModifiersEffect,
) -> std::result::Result<CompiledStatModifier, String> {
    Ok(CompiledStatModifier {
        skill_scope: effect.skill_scope,
        max_life_rate: effect
            .max_life_rate
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        armor_add: effect
            .armor_add
            .as_ref()
            .map(|v| IntCurve::from_non_negative(v, "armor_add"))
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
        damage_reduce_rate_base: effect
            .damage_reduce_rate_base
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
        min_attack_range_add: effect
            .min_attack_range_add
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        projectile_speed_add: effect
            .projectile_speed_add
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        projectile_count_add: effect
            .projectile_count_add
            .as_ref()
            .map(IntCurve::from_i32)
            .transpose()?,
        projectile_release_interval_add: effect
            .projectile_release_interval_add
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        projectile_scatter_radius_add: effect
            .projectile_scatter_radius_add
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        projectile_life_rate: effect
            .projectile_life_rate
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        fire_range_add: effect
            .fire_range_add
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
        fire_life_time_add: effect
            .fire_life_time_add
            .as_ref()
            .map(Q32Curve::from_decimal)
            .transpose()?,
    })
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
