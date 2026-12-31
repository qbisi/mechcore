//! Shared filter/buff/terrain descriptors and unified `Effect[]` primitives.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::behaviors::{BehaviorEffect, BehaviorTemplate, MachineEventRef};
use crate::skills::{ProductionLevel, is_valid_skill_slug};
use crate::types::{Category, UnitSize};

use super::{
    AttackKind, InterceptSpec, PackRules, ScalarOrByLevel, UnitDomain, decimal_to_q32_trunc,
    default_one_f64, default_one_u32, is_false, is_one_f64, is_one_u32, is_zero_f64, is_zero_u32,
    validate_finite_f64,
};

// ============================================================================
// Shared Specs: UnitFilter, BuffSpec, TerrainKind
// ============================================================================

/// Semantic unit target filter replacing numeric target class codes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<UnitDomain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<UnitSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_kind: Option<AttackKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub non_unit: bool,
}

impl UnitFilter {
    /// Returns whether this filter has no restrictions (matches all units).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.domain.is_none()
            && self.size.is_none()
            && self.attack_kind.is_none()
            && self.units.is_empty()
            && !self.non_unit
    }

    /// Returns whether this filter checks the unit's air/ground domain.
    #[must_use]
    pub const fn by_domain(&self) -> bool {
        self.domain.is_some()
    }

    /// Evaluates AND-semantics against a unit's [`Category`].
    #[must_use]
    pub fn matches(&self, unit: &Category<'_>) -> bool {
        if self.non_unit {
            return false;
        }
        if let Some(domain) = self.domain {
            let matches_domain = match domain {
                UnitDomain::Ground => unit.ground,
                UnitDomain::Air => !unit.ground,
            };
            if !matches_domain {
                return false;
            }
        }
        if let Some(size) = self.size
            && unit.size != size
        {
            return false;
        }
        if let Some(kind) = self.attack_kind {
            let matches_kind = match kind {
                AttackKind::Melee => unit.melee,
                AttackKind::Ranged => !unit.melee,
            };
            if !matches_kind {
                return false;
            }
        }
        if !self.units.is_empty() && !self.units.iter().any(|slug| slug == unit.type_name) {
            return false;
        }
        true
    }

    pub(super) fn validate(&self, rules: &PackRules, who: &str) -> Result<(), String> {
        for slug in &self.units {
            if !rules.units.contains_key(slug) {
                return Err(format!("{who}: filter references unknown unit {slug:?}"));
            }
        }
        Ok(())
    }
}

/// Stacking policy attached to a [`BuffSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffStackingSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_param: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_stacks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_condition: Option<String>,
}

/// On-death summon attached to a [`BuffSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffDeathSummonSpec {
    pub unit: String,
}

/// Duration of a [`BuffSpec`]: either `"permanent"` (persists until cleared)
/// or a finite non-negative duration in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BuffDuration {
    Permanent,
    Seconds(f64),
}

impl BuffDuration {
    /// Returns `true` when this buff has permanent duration.
    #[must_use]
    pub const fn is_permanent(self) -> bool {
        matches!(self, Self::Permanent)
    }

    /// Returns the finite duration in seconds, or `None` for `"permanent"`.
    #[must_use]
    pub const fn seconds(self) -> Option<f64> {
        match self {
            Self::Permanent => None,
            Self::Seconds(s) => Some(s),
        }
    }
}

impl Serialize for BuffDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Permanent => serializer.serialize_str("permanent"),
            Self::Seconds(s) => serializer.serialize_f64(s),
        }
    }
}

impl<'de> Deserialize<'de> for BuffDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = BuffDuration;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"permanent\" or a non-negative number of seconds")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "permanent" {
                    Ok(BuffDuration::Permanent)
                } else {
                    Err(E::custom(format!("expected \"permanent\", found {v:?}")))
                }
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                #[allow(clippy::cast_precision_loss, reason = "small duration integers")]
                Ok(BuffDuration::Seconds(v as f64))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                #[allow(clippy::cast_precision_loss, reason = "small duration integers")]
                Ok(BuffDuration::Seconds(v as f64))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(BuffDuration::Seconds(v))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Unified decimal buff/debuff specification shared across skills, tactics, and
/// contraptions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "buff flags are orthogonal catalog properties"
)]
pub struct BuffSpec {
    pub slug: String,
    pub duration: BuffDuration,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub step_time: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub debuff: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invincible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_technology: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_recover: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub clear_on_emp: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_units: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub damage_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub amplify_damage_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub max_life_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub life_change_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub current_life_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub move_speed_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub move_speed_value: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_range_value: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_range_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub extra_attack_range_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stacking: Option<BuffStackingSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_death_summon: Option<BuffDeathSummonSpec>,
}

impl BuffSpec {
    pub(crate) fn validate(&self, who: &str) -> Result<(), String> {
        if !is_valid_skill_slug(&self.slug) {
            return Err(format!("{who}: invalid buff slug {:?}", self.slug));
        }
        if let BuffDuration::Seconds(secs) = self.duration
            && (!secs.is_finite() || secs < 0.0)
        {
            return Err(format!(
                "{who}: buff {:?} duration must be finite and >= 0",
                self.slug
            ));
        }
        if !self.step_time.is_finite() || self.step_time < 0.0 {
            return Err(format!(
                "{who}: buff {:?} step_time must be finite and >= 0",
                self.slug
            ));
        }
        for (name, val) in [
            ("damage_rate", self.damage_rate),
            ("amplify_damage_rate", self.amplify_damage_rate),
            ("max_life_rate", self.max_life_rate),
            ("life_change_rate", self.life_change_rate),
            ("current_life_rate", self.current_life_rate),
            ("move_speed_rate", self.move_speed_rate),
            ("move_speed_value", self.move_speed_value),
            ("attack_range_value", self.attack_range_value),
            ("attack_range_rate", self.attack_range_rate),
            ("extra_attack_range_rate", self.extra_attack_range_rate),
        ] {
            decimal_to_q32_trunc(val)
                .map_err(|e| format!("{who} buff {:?}.{name}: {e}", self.slug))?;
        }
        for slug in &self.exclude_units {
            if !is_valid_skill_slug(slug) {
                return Err(format!(
                    "{who}: buff {:?} invalid exclude_units slug {slug:?}",
                    self.slug
                ));
            }
        }
        if let Some(stacking) = &self.stacking {
            if let Some(cond) = stacking.condition.as_deref() {
                if !matches!(cond, "periodic_step" | "distance_moved") {
                    return Err(format!(
                        "{who}: buff {:?} unsupported stacking.condition {cond:?}",
                        self.slug
                    ));
                }
                if cond == "distance_moved" && stacking.condition_param.is_none() {
                    return Err(format!(
                        "{who}: buff {:?} distance_moved stacking requires condition_param",
                        self.slug
                    ));
                }
            }
            if let Some(param) = stacking.condition_param {
                validate_finite_f64("buff.stacking.condition_param", param)
                    .map_err(|e| format!("{who}: buff {:?} {e}", self.slug))?;
                if param <= 0.0
                    || decimal_to_q32_trunc(param)
                        .map_err(|e| format!("{who}: buff {:?} {e}", self.slug))?
                        <= 0
                {
                    return Err(format!(
                        "{who}: buff {:?} stacking.condition_param must quantize to > 0",
                        self.slug
                    ));
                }
            }
            if let Some(max) = stacking.max_stacks
                && max == 0
            {
                return Err(format!(
                    "{who}: buff {:?} stacking.max_stacks must be > 0",
                    self.slug
                ));
            }
            if let Some(reset) = stacking.reset_condition.as_deref()
                && reset != "on_projectile_hit"
            {
                return Err(format!(
                    "{who}: buff {:?} unsupported stacking.reset_condition {reset:?}",
                    self.slug
                ));
            }
        }
        if let Some(summon) = &self.on_death_summon
            && summon.unit != "self"
            && !is_valid_skill_slug(&summon.unit)
        {
            return Err(format!(
                "{who}: buff {:?} invalid on_death_summon unit {:?}",
                self.slug, summon.unit
            ));
        }
        Ok(())
    }
}

/// Spawn offset in right/forward (`x`, `z`) metres for [`ProductionSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionOffsetXZ {
    pub x: f64,
    pub z: f64,
}

/// Appearance/spawn transition mode for [`ProductionSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionAppearKind {
    Immediate,
    ImmediateFx,
    Transition,
    UndergroundEmerge,
    Produced,
    EmergeFromOwner,
}

/// Coordinate frame rotating spawn offsets in [`ProductionSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionFrameKind {
    None,
    Parent,
    ParentBody,
}

/// Validates a production line or death-split level against the produced unit's
/// declarative `max_level`: `"parent"` and `1` are always valid; fixed levels
/// `> 1` must be strictly less than `product_max_level`.
///
/// # Errors
///
/// Returns an error naming the invalid level and product cap.
pub fn validate_production_level(
    level: ProductionLevel,
    product_unit: &str,
    product_max_level: u32,
    who: &str,
) -> Result<(), String> {
    match level {
        ProductionLevel::Parent | ProductionLevel::Fixed(1) => Ok(()),
        ProductionLevel::Fixed(0) => Err(format!("{who}: production level must be >= 1")),
        ProductionLevel::Fixed(lvl) if lvl < product_max_level => Ok(()),
        ProductionLevel::Fixed(lvl) => Err(format!(
            "{who}: fixed production level {lvl} must be 1 or < {product_unit:?} max_level ({product_max_level})"
        )),
    }
}

/// Unified periodic or on-emerge unit production specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionSpec {
    pub unit: String,
    pub level: ProductionLevel,
    pub max_batch: u32,
    pub max_alive: u32,
    pub per_time: u32,
    pub appear: ProductionAppearKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produce_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<ProductionFrameKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offsets: Vec<ProductionOffsetXZ>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_life_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summon_time: Option<f64>,
}

impl ProductionSpec {
    /// Validates unit slug format, positive batch sizes, and finite Q32 timing/rates.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if !is_valid_skill_slug(&self.unit) {
            return Err(format!(
                "{who}: invalid production unit slug {:?}",
                self.unit
            ));
        }
        if matches!(self.level, ProductionLevel::Fixed(0)) {
            return Err(format!("{who}: production level must be >= 1"));
        }
        if self.per_time == 0 {
            return Err(format!("{who}: production per_time must be > 0"));
        }
        for (field, value) in [
            ("interval", self.interval),
            ("produce_time", self.produce_time),
            ("summon_time", self.summon_time),
        ] {
            if let Some(v) = value {
                validate_finite_f64(&format!("production.{field}"), v)
                    .map_err(|e| format!("{who}: {e}"))?;
                if v < 0.0 {
                    return Err(format!("{who}: production.{field} must be >= 0"));
                }
                decimal_to_q32_trunc(v).map_err(|e| format!("{who}.production.{field}: {e}"))?;
            }
        }
        for (field, value) in [
            ("unit_life_rate", self.unit_life_rate),
            ("unit_damage_rate", self.unit_damage_rate),
        ] {
            if let Some(v) = value {
                validate_finite_f64(&format!("production.{field}"), v)
                    .map_err(|e| format!("{who}: {e}"))?;
                decimal_to_q32_trunc(v).map_err(|e| format!("{who}.production.{field}: {e}"))?;
            }
        }
        for (idx, offset) in self.offsets.iter().enumerate() {
            decimal_to_q32_trunc(offset.x)
                .map_err(|e| format!("{who}.production.offsets[{idx}].x: {e}"))?;
            decimal_to_q32_trunc(offset.z)
                .map_err(|e| format!("{who}.production.offsets[{idx}].z: {e}"))?;
        }
        Ok(())
    }
}

/// Built-in lifecycle trigger for a [`ProductionEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinProductionTrigger {
    Periodic,
    OnDeath,
}

/// Lifecycle trigger for a [`ProductionEffect`]: either a built-in trigger
/// (`"periodic"` / `"on_death"`) or a provider-exported machine event
/// (`{"machine": "movement", "event": "<slug>"}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProductionTrigger {
    Builtin(BuiltinProductionTrigger),
    MachineEvent(MachineEventRef),
}

impl ProductionTrigger {
    /// Built-in `"periodic"` production trigger.
    pub const PERIODIC: Self = Self::Builtin(BuiltinProductionTrigger::Periodic);
    /// Built-in `"on_death"` split/summon trigger.
    pub const ON_DEATH: Self = Self::Builtin(BuiltinProductionTrigger::OnDeath);
}

/// Declarative unit production / split / event-spawn effect (`type: "production"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionEffect {
    pub trigger: ProductionTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ProductionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<ScalarOrByLevel<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<ProductionLevel>,
}

impl ProductionEffect {
    /// Validates trigger-specific field presence and numeric bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        match &self.trigger {
            ProductionTrigger::Builtin(BuiltinProductionTrigger::Periodic) => {
                if self.unit.is_some() || self.count.is_some() || self.level.is_some() {
                    return Err(format!(
                        "{who}: periodic production uses `spec`, not top-level unit/count/level"
                    ));
                }
                let spec = self
                    .spec
                    .as_ref()
                    .ok_or_else(|| format!("{who}: periodic production requires `spec`"))?;
                spec.validate(who)
            }
            ProductionTrigger::MachineEvent(ev) => {
                if !is_valid_skill_slug(&ev.event) {
                    return Err(format!(
                        "{who}: machine event production has invalid event slug {:?}",
                        ev.event
                    ));
                }
                if self.unit.is_some() || self.count.is_some() || self.level.is_some() {
                    return Err(format!(
                        "{who}: machine-event production uses `spec`, not top-level unit/count/level"
                    ));
                }
                let spec = self
                    .spec
                    .as_ref()
                    .ok_or_else(|| format!("{who}: machine-event production requires `spec`"))?;
                spec.validate(who)
            }
            ProductionTrigger::Builtin(BuiltinProductionTrigger::OnDeath) => {
                if self.spec.is_some() {
                    return Err(format!(
                        "{who}: on_death production uses unit/count/level, not `spec`"
                    ));
                }
                let unit = self
                    .unit
                    .as_deref()
                    .ok_or_else(|| format!("{who}: on_death production requires `unit`"))?;
                if !is_valid_skill_slug(unit) {
                    return Err(format!(
                        "{who}: on_death production invalid unit slug {unit:?}"
                    ));
                }
                let count = self
                    .count
                    .as_ref()
                    .ok_or_else(|| format!("{who}: on_death production requires `count`"))?;
                match count {
                    ScalarOrByLevel::Scalar(0) => {
                        return Err(format!("{who}: on_death production count must be > 0"));
                    }
                    ScalarOrByLevel::ByLevel(vs) if vs.is_empty() || vs.contains(&0) => {
                        return Err(format!(
                            "{who}: on_death production count entries must be non-empty and > 0"
                        ));
                    }
                    _ => {}
                }
                if let Some(ProductionLevel::Fixed(0)) = self.level {
                    return Err(format!("{who}: on_death production level must be >= 1"));
                }
                Ok(())
            }
        }
    }
}

/// Optional follow-ally pilot flight parameters on [`RebirthEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebirthFollowSpec {
    pub follow_rate: f64,
    pub follow_start_offset_range: [f64; 3],
    pub interval_from_center_z: f64,
    pub interval_x: f64,
    pub interval_z: f64,
    pub per_r: f64,
    pub random_offset_range: [f64; 3],
    pub speed_in_transfer: f64,
    pub transfer_distance_min: f64,
}

impl RebirthFollowSpec {
    fn validate(&self, who: &str) -> Result<(), String> {
        for (field, value) in [
            ("follow_rate", self.follow_rate),
            ("interval_from_center_z", self.interval_from_center_z),
            ("interval_x", self.interval_x),
            ("interval_z", self.interval_z),
            ("per_r", self.per_r),
            ("speed_in_transfer", self.speed_in_transfer),
            ("transfer_distance_min", self.transfer_distance_min),
        ] {
            decimal_to_q32_trunc(value)
                .map_err(|e| format!("{who}.rebirth.follow.{field}: {e}"))?;
        }
        for (idx, value) in self.follow_start_offset_range.iter().enumerate() {
            decimal_to_q32_trunc(*value).map_err(|e| {
                format!("{who}.rebirth.follow.follow_start_offset_range[{idx}]: {e}")
            })?;
        }
        for (idx, value) in self.random_offset_range.iter().enumerate() {
            decimal_to_q32_trunc(*value)
                .map_err(|e| format!("{who}.rebirth.follow.random_offset_range[{idx}]: {e}"))?;
        }
        Ok(())
    }
}

/// Delayed single self-rebirth effect (`type: "rebirth"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebirthEffect {
    pub count: u32,
    pub cost_time: f64,
    pub rebirthing_time: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<RebirthFollowSpec>,
}

impl RebirthEffect {
    /// Validates positive charges/timers and optional pilot parameters.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if self.count == 0 {
            return Err(format!("{who}: rebirth count must be > 0"));
        }
        let cost_q32 = decimal_to_q32_trunc(self.cost_time)
            .map_err(|e| format!("{who}.rebirth.cost_time: {e}"))?;
        let rebirthing_q32 = decimal_to_q32_trunc(self.rebirthing_time)
            .map_err(|e| format!("{who}.rebirth.rebirthing_time: {e}"))?;
        if self.cost_time <= 0.0 || cost_q32 <= 0 {
            return Err(format!("{who}: rebirth cost_time must quantize to > 0"));
        }
        if self.rebirthing_time < 0.0 || rebirthing_q32 < 0 {
            return Err(format!("{who}: rebirth rebirthing_time must be >= 0"));
        }
        if let Some(follow) = &self.follow {
            follow.validate(who)?;
        }
        Ok(())
    }
}

/// Battlefield terrain kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainKind {
    Fire,
    Oil,
    Fog,
    Acid,
    Sandstorm,
}

// ============================================================================
// Unified Effect Primitives
// ============================================================================

/// Which skill channel(s) an effect applies to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectSkillScope {
    #[default]
    Main,
    AllSkills,
    Extra,
}

/// Target ownership scope for `stat_modifiers`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierScope {
    #[default]
    SelfUnit,
    #[serde(rename = "self")]
    SelfExplicit,
    OtherAllies,
}

impl ModifierScope {
    #[must_use]
    pub const fn is_self(self) -> bool {
        matches!(self, Self::SelfUnit | Self::SelfExplicit)
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_modifier_scope(v: &ModifierScope) -> bool {
    *v == ModifierScope::SelfUnit
}

/// Activation condition on an [`Effect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectCondition {
    UnitSquadCountLe { max_squads: u32 },
}

/// Pure numeric stat modifier effect (`type: "stat_modifiers"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatModifiersEffect {
    #[serde(default, skip_serializing_if = "is_default_modifier_scope")]
    pub scope: ModifierScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_equipment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<EffectCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_life_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armor_add: Option<ScalarOrByLevel<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_reduce_rate_base: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_attack_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_speed_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_count_add: Option<ScalarOrByLevel<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_release_interval_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_scatter_radius_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_life_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flank_travel_time_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mine_damage_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_energy_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_life_time_add: Option<ScalarOrByLevel<f64>>,
}

/// Target selection priority policy applied by [`TargetingRuleEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetPriority {
    /// Keep only in-range candidates tied for the highest current HP before scoring.
    HighestLife,
}

/// Generic targeting, air-attack toggle, domain bias, lock-target inversion,
/// and target priority modifier (`type: "targeting_rule"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetingRuleEffect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
    /// Toggle/invert ability to attack airborne targets.
    #[serde(default, skip_serializing_if = "is_false")]
    pub toggle_air_attack: bool,
    /// Alongside `toggle_air_attack`, ensures air-attack capability is kept
    /// (`+1` contribution) even if another source removes or inverts it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_air_attack: bool,
    /// Toggle/invert the skill's target-lock behavior.
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse_lock_target: bool,
    /// Flat attack range addition (metres) when targeting airborne units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_range_add: Option<f64>,
    /// Flat attack range addition (metres) when targeting ground units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_range_add: Option<f64>,
    /// Distance score offset added to airborne candidates (metres; negative
    /// values reduce score and favor airborne targets, e.g. `-30`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_score_offset: Option<f64>,
    /// Distance score offset added to ground candidates (metres; negative
    /// values reduce score and favor ground targets, e.g. `-60`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_score_offset: Option<f64>,
    /// Additional damage rate applied only against airborne targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_damage_rate: Option<f64>,
    /// Additional damage rate applied only against ground targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_damage_rate: Option<f64>,
    /// Optional target selection priority mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<TargetPriority>,
}

/// Generic sweep-corridor geometry and direction override (`type: "sweep_override"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepOverrideEffect {
    /// Overrides whether the sweep runs perpendicular to the target line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perpendicular: Option<bool>,
    /// Reverses sweep direction when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reverse: bool,
    /// Disables alternating sweep direction on even/odd attack counts when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_direction_change: bool,
    /// Flat sweep length addition in metres.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub length_add: f64,
    /// Flat sweep width addition in metres.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub width_add: f64,
}

/// Deployment & static battlefield capability trait (`type: "deployment_trait"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentTraitKind {
    /// Allows free redeployment during the preparation phase.
    FreeRedeploy,
    /// Non-travelling units join their unit-type RVO avoidance group (`team = unit_type_id`)
    /// at battle start with default `team_radius = rvo.inner_radius`.
    RvoTeamGroup,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_skill_scope(v: &EffectSkillScope) -> bool {
    *v == EffectSkillScope::Main
}

/// Pipeline hook point where a [`DamageRuleEffect`] fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageRuleTrigger {
    /// Runs per target before normal damage resolution; may override and
    /// short-circuit normal damage calculation.
    OnPreDamage,
    /// Runs once after primary targets resolve with aggregate dealt/absorbed totals.
    OnDamageDealt,
    /// Runs after primary hit resolution and hit callbacks (per-hit or per-target follow-up).
    OnHit,
    /// Runs when a control-beam skill converts an enemy unit to the attacker's team.
    OnControlConverted,
}

/// Target class filter for a [`DamageRuleEffect`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageTargetFilter {
    /// Applies to any target (units and structures).
    #[default]
    Any,
    /// Applies only to non-structure units (excluding towers, walls, and turrets).
    Unit,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_damage_target_filter(v: &DamageTargetFilter) -> bool {
    *v == DamageTargetFilter::Any
}

/// Optional guard predicate controlling when a [`DamageRuleEffect`] fires.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DamageRuleGuard {
    #[serde(default, skip_serializing_if = "is_default_damage_target_filter")]
    pub target_kind: DamageTargetFilter,
    /// When true, fires only on primary hits (not on secondary splash or chain hops).
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary_only: bool,
    /// Optional exclusivity group: among active rules sharing the same group on
    /// one unit, only the highest-`priority` rule runs (never stacks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusivity_group: Option<String>,
    /// Priority within `exclusivity_group` (higher wins).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub priority: u32,
}

impl DamageRuleGuard {
    fn is_default(&self) -> bool {
        self.target_kind == DamageTargetFilter::Any
            && !self.primary_only
            && self.exclusivity_group.is_none()
            && self.priority == 0
    }
}

/// Orthogonal action executed when a [`DamageRuleEffect`] fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DamageRuleAction {
    /// Heals the attacking unit for `trunc(total_dealt_and_absorbed * ratio)`,
    /// clamped to `max_life`.
    HealAttacker { ratio: f64 },
    /// Immediately kills a living target whose `current_life <= threshold(attacker_level)`,
    /// skipping normal hit damage calculation.
    Execute {
        threshold: ScalarOrByLevel<i64>,
        #[serde(default, skip_serializing_if = "is_false")]
        ignores_shield: bool,
    },
    /// Deals `trunc(remaining_life * rate)` sourceless damage to each living hit
    /// target, bypassing incoming damage multipliers and flat armor without
    /// emitting hit events or damage statistics.
    PercentRemainingLife { rate: f64 },
    /// Emits a secondary splash hit around the primary impact center after
    /// primary hit callbacks complete.
    SecondarySplash {
        #[serde(default)]
        damage: i64,
        splash_radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        hits_main_target: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        affected_by_buff: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apply_buff: Option<Box<BuffSpec>>,
    },
    /// Spawns ground fire at the primary impact center using the unit's
    /// summed ground-fire radius and lifetime stats.
    SpawnGroundFire {},
    /// Schedules delayed chain bounces from the impact position to nearby
    /// unignored enemy targets.
    ChainBounce {
        select_range: f64,
        preferred_range: f64,
        delay: f64,
        max_hops: u32,
        damage_rate_per_hop: f64,
    },
    /// Heals a newly converted unit up to `floor(max_life * recovery_rate(level))`.
    HealConvertedTarget { recovery_rate: ScalarOrByLevel<f64> },
}

/// Declarative reactive damage-pipeline rule (`type: "damage_rule"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DamageRuleEffect {
    pub trigger: DamageRuleTrigger,
    #[serde(default, skip_serializing_if = "is_default_skill_scope")]
    pub skill_scope: EffectSkillScope,
    #[serde(default, skip_serializing_if = "DamageRuleGuard::is_default")]
    pub guard: DamageRuleGuard,
    pub action: DamageRuleAction,
}

impl DamageRuleEffect {
    /// Validates trigger/action compatibility and finite numeric bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    #[allow(clippy::too_many_lines)]
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if let Some(group) = &self.guard.exclusivity_group
            && !is_valid_skill_slug(group)
        {
            return Err(format!(
                "{who}: damage_rule invalid exclusivity_group slug {group:?}"
            ));
        }
        match (&self.trigger, &self.action) {
            (DamageRuleTrigger::OnDamageDealt, DamageRuleAction::HealAttacker { ratio }) => {
                Self::validate_positive_q32(who, "damage_rule.action.ratio", *ratio)?;
            }
            (DamageRuleTrigger::OnPreDamage, DamageRuleAction::Execute { threshold, .. }) => {
                if !threshold.is_non_empty() {
                    return Err(format!(
                        "{who}: damage_rule execute threshold list must not be empty"
                    ));
                }
                match threshold {
                    ScalarOrByLevel::Scalar(v) if *v <= 0 => {
                        return Err(format!("{who}: damage_rule execute threshold must be > 0"));
                    }
                    ScalarOrByLevel::ByLevel(vs) if vs.iter().any(|&v| v <= 0) => {
                        return Err(format!(
                            "{who}: damage_rule execute threshold entries must all be > 0"
                        ));
                    }
                    _ => {}
                }
            }
            (DamageRuleTrigger::OnHit, DamageRuleAction::PercentRemainingLife { rate }) => {
                Self::validate_positive_q32(who, "damage_rule.action.rate", *rate)?;
                if *rate > 1.0 {
                    return Err(format!(
                        "{who}: damage_rule percent_remaining_life rate must be in (0, 1]"
                    ));
                }
            }
            (
                DamageRuleTrigger::OnHit,
                DamageRuleAction::SecondarySplash {
                    damage,
                    splash_radius,
                    apply_buff,
                    ..
                },
            ) => {
                if *damage < 0 {
                    return Err(format!(
                        "{who}: damage_rule secondary_splash damage must be >= 0"
                    ));
                }
                if *damage == 0 && apply_buff.is_none() {
                    return Err(format!(
                        "{who}: damage_rule secondary_splash with damage == 0 requires apply_buff"
                    ));
                }
                Self::validate_positive_q32(
                    who,
                    "damage_rule.action.splash_radius",
                    *splash_radius,
                )?;
                if let Some(buff) = apply_buff {
                    buff.validate(&format!("{who}.secondary_splash.apply_buff"))?;
                }
            }
            (DamageRuleTrigger::OnHit, DamageRuleAction::SpawnGroundFire {}) => {}
            (
                DamageRuleTrigger::OnHit,
                DamageRuleAction::ChainBounce {
                    select_range,
                    preferred_range,
                    delay,
                    max_hops,
                    damage_rate_per_hop,
                },
            ) => {
                Self::validate_chain_bounce(
                    who,
                    *select_range,
                    *preferred_range,
                    *delay,
                    *max_hops,
                    *damage_rate_per_hop,
                )?;
            }
            (
                DamageRuleTrigger::OnControlConverted,
                DamageRuleAction::HealConvertedTarget { recovery_rate },
            ) => {
                if !recovery_rate.is_non_empty() {
                    return Err(format!(
                        "{who}: damage_rule heal_converted_target recovery_rate list must not be empty"
                    ));
                }
                match recovery_rate {
                    ScalarOrByLevel::Scalar(v) => {
                        Self::validate_positive_q32(who, "damage_rule.action.recovery_rate", *v)?;
                    }
                    ScalarOrByLevel::ByLevel(vs) => {
                        for v in vs {
                            Self::validate_positive_q32(
                                who,
                                "damage_rule.action.recovery_rate",
                                *v,
                            )?;
                        }
                    }
                }
            }
            _ => {
                return Err(format!(
                    "{who}: damage_rule trigger {:?} is incompatible with action {:?}",
                    self.trigger, self.action
                ));
            }
        }
        Ok(())
    }

    fn validate_positive_q32(who: &str, field: &str, value: f64) -> Result<(), String> {
        validate_finite_f64(field, value).map_err(|e| format!("{who}: {e}"))?;
        if value <= 0.0 || decimal_to_q32_trunc(value).map_err(|e| format!("{who}: {e}"))? <= 0 {
            return Err(format!("{who}: {field} must quantize to > 0"));
        }
        Ok(())
    }

    fn validate_chain_bounce(
        who: &str,
        select_range: f64,
        preferred_range: f64,
        delay: f64,
        max_hops: u32,
        damage_rate_per_hop: f64,
    ) -> Result<(), String> {
        Self::validate_positive_q32(who, "damage_rule.action.select_range", select_range)?;
        validate_finite_f64("damage_rule.action.preferred_range", preferred_range)
            .map_err(|e| format!("{who}: {e}"))?;
        let _ = decimal_to_q32_trunc(preferred_range).map_err(|e| format!("{who}: {e}"))?;
        if preferred_range < 0.0 || preferred_range > select_range {
            return Err(format!(
                "{who}: damage_rule chain_bounce preferred_range must be in [0, select_range]"
            ));
        }
        Self::validate_positive_q32(who, "damage_rule.action.delay", delay)?;
        if max_hops == 0 || max_hops > 64 {
            return Err(format!(
                "{who}: damage_rule chain_bounce max_hops must be in 1..=64"
            ));
        }
        Self::validate_positive_q32(
            who,
            "damage_rule.action.damage_rate_per_hop",
            damage_rate_per_hop,
        )?;
        Ok(())
    }
}

/// Mode of operation for a [`SquadLinkEffect`] proximity group.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SquadLinkMode {
    /// Incoming damage on any member divides evenly across linked members.
    ShareDamage,
    /// Grants an additive attack-damage rate per linked partner (up to `max_group_size - 1`).
    ScaleDamage { damage_rate_per_link: f64 },
}

/// Proximity-linked squad coordination effect (`type: "squad_link"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SquadLinkEffect {
    /// Maximum edge-to-edge proximity distance in metres for linking peers.
    pub link_distance: f64,
    /// Optional cap on effective linked group size (`None` = unlimited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_group_size: Option<u32>,
    pub mode: SquadLinkMode,
}

impl SquadLinkEffect {
    /// Validates finite numeric bounds for a squad-link declaration.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        validate_finite_f64("squad_link.link_distance", self.link_distance)
            .map_err(|e| format!("{who}: {e}"))?;
        if self.link_distance <= 0.0
            || decimal_to_q32_trunc(self.link_distance).map_err(|e| format!("{who}: {e}"))? <= 0
        {
            return Err(format!("{who}: squad_link link_distance must be > 0"));
        }
        if let Some(max) = self.max_group_size
            && max < 2
        {
            return Err(format!(
                "{who}: squad_link max_group_size must be >= 2 when specified"
            ));
        }
        if let SquadLinkMode::ScaleDamage {
            damage_rate_per_link,
        } = self.mode
        {
            validate_finite_f64("squad_link.mode.damage_rate_per_link", damage_rate_per_link)
                .map_err(|e| format!("{who}: {e}"))?;
            if damage_rate_per_link == 0.0
                || decimal_to_q32_trunc(damage_rate_per_link).map_err(|e| format!("{who}: {e}"))?
                    == 0
            {
                return Err(format!(
                    "{who}: squad_link scale_damage damage_rate_per_link must be non-zero"
                ));
            }
        }
        Ok(())
    }
}

/// Unit anti-missile interception capability (`type: "intercept_missile"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptMissileEffect {
    #[serde(flatten)]
    pub intercept: InterceptSpec,
    /// Number of independent interception weapon slots on the unit (default 1).
    #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
    pub weapon_count: u32,
    /// When `true`, acquiring an interception lock preempts and locks the unit's
    /// main attack skill until the interception slot returns to idle.
    #[serde(default, skip_serializing_if = "is_false")]
    pub preemptive: bool,
}

impl InterceptMissileEffect {
    /// Validates the embedded interception profile and weapon slot count.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        self.intercept
            .validate(&format!("{who}.intercept_missile"))?;
        if self.weapon_count == 0 || self.weapon_count > 64 {
            return Err(format!(
                "{who}: intercept_missile weapon_count must be in 1..=64"
            ));
        }
        Ok(())
    }
}

/// Unit-attached physical shield effect (`type: "shield"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShieldEffect {
    /// Unit-local energy buffer absorbing entire positive hits before HP.
    Personal {
        /// Fraction of unit `max_life` granted as initial shield energy (`> 0`).
        life_rate: f64,
        /// Override priority when multiple personal shields attach (higher wins).
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        priority: u32,
    },
    /// Moving spherical battlefield dome shield carried by the host unit.
    CarriedDome {
        /// Sphere radius in metres (`> 0`).
        radius: f64,
        /// Initial/maximum shield energy (scalar or 1-based level curve, all `> 0`).
        energy: ScalarOrByLevel<i64>,
        /// Optional regeneration delay in seconds after breaking (`> 0` when present).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recover_time: Option<f64>,
        /// Override priority when multiple carried domes attach (higher wins).
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        priority: u32,
    },
}

impl ShieldEffect {
    /// Validates finite numeric bounds and positive dimensions/energies.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        match self {
            Self::Personal { life_rate, .. } => {
                validate_finite_f64("shield.life_rate", *life_rate)
                    .map_err(|e| format!("{who}: {e}"))?;
                if *life_rate <= 0.0
                    || decimal_to_q32_trunc(*life_rate).map_err(|e| format!("{who}: {e}"))? <= 0
                {
                    return Err(format!("{who}: shield life_rate must quantize to > 0"));
                }
            }
            Self::CarriedDome {
                radius,
                energy,
                recover_time,
                ..
            } => {
                validate_finite_f64("shield.radius", *radius).map_err(|e| format!("{who}: {e}"))?;
                if *radius <= 0.0
                    || decimal_to_q32_trunc(*radius).map_err(|e| format!("{who}: {e}"))? <= 0
                {
                    return Err(format!("{who}: shield radius must quantize to > 0"));
                }
                if !energy.is_non_empty() {
                    return Err(format!("{who}: shield energy list must not be empty"));
                }
                match energy {
                    ScalarOrByLevel::Scalar(v) => {
                        if *v <= 0 || i32::try_from(*v).is_err() {
                            return Err(format!("{who}: shield energy must be in 1..=i32::MAX"));
                        }
                    }
                    ScalarOrByLevel::ByLevel(vs) => {
                        if vs.iter().any(|&v| v <= 0 || i32::try_from(v).is_err()) {
                            return Err(format!(
                                "{who}: shield energy entries must all be in 1..=i32::MAX"
                            ));
                        }
                    }
                }
                if let Some(secs) = recover_time {
                    validate_finite_f64("shield.recover_time", *secs)
                        .map_err(|e| format!("{who}: {e}"))?;
                    if *secs <= 0.0
                        || decimal_to_q32_trunc(*secs).map_err(|e| format!("{who}: {e}"))? <= 0
                    {
                        return Err(format!("{who}: shield recover_time must quantize to > 0"));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Trigger lifecycle point for a [`BuffTriggerEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTriggerKind {
    /// Fires when the host unit's attack strikes a target (direct, projectile,
    /// laser, sweep, or control beam).
    OnHit,
    /// Fires when the host unit is struck by an enemy unit's attack or control beam.
    OnBeHit,
    /// Fires on the host unit after taking actual HP damage (`actual > 0`).
    OnDamaged,
    /// Fires once at battle start (or on arrival for travelling units), optionally
    /// after `delay` seconds.
    OnBattleStart,
    /// Fires repeatedly while the host is alive (either every tick after startup
    /// when `continuous == true`, or every `interval` seconds).
    Periodic,
}

/// Target ownership selection for a [`BuffTriggerEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTargetScope {
    /// Host unit itself.
    #[serde(rename = "self")]
    SelfUnit,
    /// Allied units in range, excluding the host unit.
    OtherAllies,
    /// Allied units in range, including the host unit.
    AlliesAndSelf,
    /// Opposing units (struck targets on `on_hit`, attacker on `on_be_hit`, or
    /// enemy units in range on `on_battle_start` / `periodic`).
    Enemies,
}

/// Circular buff-zone terrain spawned at a hit center by a [`BuffTriggerEffect`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffTerrainSpec {
    pub kind: TerrainKind,
    pub radius: f64,
    pub life_time: f64,
    pub buff: BuffSpec,
}

/// Shared internal compiled terrain payload used to unify semantic validation
/// and oil-to-fire (`burning`) construction across weapon skills, battlefield
/// tactics, buff triggers, and behavior actions.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainSpec {
    pub kind: TerrainKind,
    pub radius_q32: i64,
    pub life_time_q32: Option<i64>,
    pub fire_life_time_q32: Option<i64>,
    pub rounds: u32,
    pub remote_damage_reduction_q32: i64,
    pub buff: Option<BuffSpec>,
}

/// Quantizes a strictly positive decimal value to Q32.32 (truncating toward
/// zero) and rejects values that quantize to `<= 0` (such as `1e-12`).
///
/// # Errors
///
/// Returns an error if `value` is non-finite, out of Q32.32 range, or
/// truncates to `<= 0`.
pub fn validate_positive_q32(who: &str, field: &str, value: f64) -> Result<i64, String> {
    validate_finite_f64(field, value).map_err(|e| format!("{who}: {e}"))?;
    if value <= 0.0 {
        return Err(format!("{who}: {field} must be > 0"));
    }
    let quantized = decimal_to_q32_trunc(value).map_err(|e| format!("{who}.{field}: {e}"))?;
    if quantized <= 0 {
        return Err(format!("{who}: {field} must quantize to > 0"));
    }
    Ok(quantized)
}

impl TerrainSpec {
    /// Validates and quantizes a terrain payload under caller-supplied
    /// persistence (`max_rounds`) constraints.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    #[allow(clippy::too_many_arguments)]
    pub fn validate_and_compile(
        who: &str,
        kind: TerrainKind,
        radius: f64,
        life_time: Option<f64>,
        fire_life_time: Option<f64>,
        rounds: u32,
        max_rounds: u32,
        remote_damage_reduction: f64,
        buff: Option<&BuffSpec>,
    ) -> Result<Self, String> {
        let radius_q32 = validate_positive_q32(who, "radius", radius)?;
        if rounds == 0 {
            return Err(format!("{who}: terrain rounds must be >= 1"));
        }
        if rounds > max_rounds {
            return Err(format!(
                "{who}: terrain rounds {rounds} exceeds maximum {max_rounds} for this source"
            ));
        }
        let life_time_q32 = life_time
            .map(|lt| validate_positive_q32(who, "life_time", lt))
            .transpose()?;
        let fire_life_time_q32 = if kind == TerrainKind::Oil {
            let flt = fire_life_time
                .ok_or_else(|| format!("{who}: oil terrain requires `fire_life_time`"))?;
            Some(validate_positive_q32(who, "fire_life_time", flt)?)
        } else {
            if let Some(flt) = fire_life_time {
                validate_finite_f64("fire_life_time", flt).map_err(|e| format!("{who}: {e}"))?;
                if flt < 0.0 {
                    return Err(format!("{who}: fire_life_time must be >= 0"));
                }
                let _ =
                    decimal_to_q32_trunc(flt).map_err(|e| format!("{who}.fire_life_time: {e}"))?;
            }
            None
        };
        validate_finite_f64("remote_damage_reduction", remote_damage_reduction)
            .map_err(|e| format!("{who}: {e}"))?;
        if !(-1.0..=0.0).contains(&remote_damage_reduction) {
            return Err(format!("{who}: remote_damage_reduction must be in [-1, 0]"));
        }
        if kind != TerrainKind::Sandstorm && remote_damage_reduction != 0.0 {
            return Err(format!(
                "{who}: remote_damage_reduction is only valid for sandstorm terrain"
            ));
        }
        let remote_damage_reduction_q32 = decimal_to_q32_trunc(remote_damage_reduction)
            .map_err(|e| format!("{who}.remote_damage_reduction: {e}"))?;
        if let Some(b) = buff {
            b.validate(who)?;
        }
        Ok(Self {
            kind,
            radius_q32,
            life_time_q32,
            fire_life_time_q32,
            rounds,
            remote_damage_reduction_q32,
            buff: buff.cloned(),
        })
    }

    /// Constructs the fire terrain produced when an oil terrain ignites,
    /// preserving the oil's radius and round count and using
    /// `fire_life_time_q32` as the resulting fire's duration.
    #[must_use]
    pub fn burning(&self) -> Option<Self> {
        if self.kind != TerrainKind::Oil {
            return None;
        }
        let fire_life_time_q32 = self.fire_life_time_q32?;
        Some(Self {
            kind: TerrainKind::Fire,
            radius_q32: self.radius_q32,
            life_time_q32: Some(fire_life_time_q32),
            fire_life_time_q32: None,
            rounds: self.rounds,
            remote_damage_reduction_q32: 0,
            buff: None,
        })
    }
}

impl BuffTerrainSpec {
    /// Validates finite positive radius, lifetime, and embedded buff spec.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        let _ = TerrainSpec::validate_and_compile(
            &format!("{who}.spawn_terrain"),
            self.kind,
            self.radius,
            Some(self.life_time),
            None,
            1,
            1,
            0.0,
            Some(&self.buff),
        )?;
        Ok(())
    }
}

/// Declarative buff application trigger (`type: "buff_trigger"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffTriggerEffect {
    pub trigger: BuffTriggerKind,
    pub target: BuffTargetScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default = "default_one_f64", skip_serializing_if = "is_one_f64")]
    pub probability: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_target_radius: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub delay: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub interval: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub continuous: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub queued: bool,
    pub buff: BuffSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_terrain: Option<BuffTerrainSpec>,
}

impl BuffTriggerEffect {
    /// Validates trigger/target/timing compatibility and finite numeric bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        validate_finite_f64("buff_trigger.probability", self.probability)
            .map_err(|e| format!("{who}: {e}"))?;
        if !(0.0..=1.0).contains(&self.probability)
            || self.probability <= 0.0
            || decimal_to_q32_trunc(self.probability)
                .map_err(|e| format!("{who}.probability: {e}"))?
                <= 0
        {
            return Err(format!(
                "{who}: buff_trigger.probability must quantize to (0, 1]"
            ));
        }
        validate_finite_f64("buff_trigger.delay", self.delay).map_err(|e| format!("{who}: {e}"))?;
        if self.delay < 0.0 {
            return Err(format!("{who}: buff_trigger.delay must be >= 0"));
        }
        decimal_to_q32_trunc(self.delay).map_err(|e| format!("{who}.delay: {e}"))?;
        validate_finite_f64("buff_trigger.interval", self.interval)
            .map_err(|e| format!("{who}: {e}"))?;
        if self.interval < 0.0 {
            return Err(format!("{who}: buff_trigger.interval must be >= 0"));
        }
        let interval_q32 =
            decimal_to_q32_trunc(self.interval).map_err(|e| format!("{who}.interval: {e}"))?;
        if let Some(range) = self.range {
            validate_finite_f64("buff_trigger.range", range).map_err(|e| format!("{who}: {e}"))?;
            if range <= 0.0
                || decimal_to_q32_trunc(range).map_err(|e| format!("{who}.range: {e}"))? <= 0
            {
                return Err(format!("{who}: buff_trigger.range must quantize to > 0"));
            }
        }
        self.validate_trigger_scope(who, interval_q32)?;
        if let Some(terrain) = &self.spawn_terrain {
            if self.trigger != BuffTriggerKind::OnHit {
                return Err(format!(
                    "{who}: buff_trigger spawn_terrain is only supported on trigger \"on_hit\""
                ));
            }
            terrain.validate(who)?;
        }
        self.buff.validate(who)
    }

    fn validate_trigger_scope(&self, who: &str, interval_q32: i64) -> Result<(), String> {
        match self.trigger {
            BuffTriggerKind::OnHit | BuffTriggerKind::OnBeHit => {
                if self.target != BuffTargetScope::Enemies {
                    return Err(format!(
                        "{who}: buff_trigger {:?} requires target \"enemies\"",
                        self.trigger
                    ));
                }
                if self.range.is_some()
                    || self.include_target_radius
                    || self.continuous
                    || self.delay > 0.0
                    || self.interval > 0.0
                {
                    return Err(format!(
                        "{who}: buff_trigger {:?} does not accept range, include_target_radius, delay, interval, or continuous",
                        self.trigger
                    ));
                }
                if self.trigger == BuffTriggerKind::OnHit && self.queued {
                    return Err(format!(
                        "{who}: buff_trigger on_hit does not support queued delivery"
                    ));
                }
            }
            BuffTriggerKind::OnDamaged => {
                if self.target != BuffTargetScope::SelfUnit {
                    return Err(format!(
                        "{who}: buff_trigger on_damaged requires target \"self\""
                    ));
                }
                if self.range.is_some()
                    || self.include_target_radius
                    || self.continuous
                    || self.delay > 0.0
                    || self.interval > 0.0
                    || self.queued
                {
                    return Err(format!(
                        "{who}: buff_trigger on_damaged does not accept range, include_target_radius, delay, interval, continuous, or queued"
                    ));
                }
            }
            BuffTriggerKind::OnBattleStart => {
                if self.continuous || self.interval > 0.0 || self.queued {
                    return Err(format!(
                        "{who}: buff_trigger on_battle_start does not accept continuous, interval, or queued"
                    ));
                }
                if self.target == BuffTargetScope::SelfUnit
                    && (self.range.is_some() || self.include_target_radius)
                {
                    return Err(format!(
                        "{who}: buff_trigger on_battle_start with target \"self\" does not accept range or include_target_radius"
                    ));
                }
                if self.target != BuffTargetScope::SelfUnit && self.range.is_none() {
                    return Err(format!(
                        "{who}: buff_trigger on_battle_start with non-self target requires range"
                    ));
                }
            }
            BuffTriggerKind::Periodic => {
                if self.queued || self.delay > 0.0 {
                    return Err(format!(
                        "{who}: buff_trigger periodic does not accept delay or queued delivery"
                    ));
                }
                if !self.continuous && (self.interval <= 0.0 || interval_q32 <= 0) {
                    return Err(format!(
                        "{who}: buff_trigger periodic requires continuous: true or interval quantizing to > 0"
                    ));
                }
                if self.target == BuffTargetScope::SelfUnit
                    && (self.range.is_some() || self.include_target_radius)
                {
                    return Err(format!(
                        "{who}: buff_trigger periodic with target \"self\" does not accept range or include_target_radius"
                    ));
                }
                if self.target != BuffTargetScope::SelfUnit && self.range.is_none() {
                    return Err(format!(
                        "{who}: buff_trigger periodic with non-self target requires range"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Declarative buff, slow, and control-beam immunity rules (`type: "buff_immunity"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "immunity categories are independent orthogonal flags"
)]
pub struct BuffImmunityEffect {
    /// Target cannot be converted by control beams; beams deal scaled direct damage.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_control_beam: bool,
    /// Ignores move-speed impairments written by active buffs.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_buff_slow: bool,
    /// Ignores tower-destruction loss buffs (`world.tower_levels[].loss_buff`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_tower_loss_buffs: bool,
    /// Ignores buffs that disable technologies (`disable_technology == true`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_emp_buffs: bool,
    /// Ignores buffs flagged as debuffs (`debuff == true`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_debuffs: bool,
    /// Additional explicit buff slugs ignored by this unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_buff_slugs: Vec<String>,
}

impl BuffImmunityEffect {
    /// Validates that at least one immunity rule is specified and all slugs are valid.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if !self.ignore_control_beam
            && !self.ignore_buff_slow
            && !self.ignore_tower_loss_buffs
            && !self.ignore_emp_buffs
            && !self.ignore_debuffs
            && self.ignore_buff_slugs.is_empty()
        {
            return Err(format!(
                "{who}: buff_immunity must specify at least one immunity flag or slug"
            ));
        }
        for slug in &self.ignore_buff_slugs {
            if !is_valid_skill_slug(slug) {
                return Err(format!(
                    "{who}: buff_immunity invalid ignore_buff_slugs entry {slug:?}"
                ));
            }
        }
        Ok(())
    }
}

/// Unified orthogonal combat & deployment effect primitive (`skills.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(
    clippy::large_enum_variant,
    reason = "catalog effects are loaded once per pack and pattern-matched across crates"
)]
pub enum Effect {
    StatModifiers(StatModifiersEffect),
    TargetingRule(TargetingRuleEffect),
    SweepOverride(SweepOverrideEffect),
    DeploymentTrait {
        #[serde(rename = "trait")]
        trait_kind: DeploymentTraitKind,
    },
    Shield(ShieldEffect),
    DamageRule(DamageRuleEffect),
    SquadLink(SquadLinkEffect),
    InterceptMissile(InterceptMissileEffect),
    Behavior(BehaviorEffect),
    BuffTrigger(BuffTriggerEffect),
    BuffImmunity(BuffImmunityEffect),
    Production(Box<ProductionEffect>),
    Rebirth(Box<RebirthEffect>),
}

impl Effect {
    /// Returns whether this effect participates in combat simulation.
    ///
    /// Deployment-only traits (currently `free_redeploy`) do not affect
    /// tick-by-tick combat and are omitted from combat projection.
    #[must_use]
    pub const fn has_combat_presence(&self) -> bool {
        !matches!(
            self,
            Self::DeploymentTrait {
                trait_kind: DeploymentTraitKind::FreeRedeploy
            }
        )
    }
}

fn validate_scalar_or_by_level_f64(
    who: &str,
    field: &str,
    src: &ScalarOrByLevel<f64>,
) -> Result<(), String> {
    match src {
        ScalarOrByLevel::Scalar(v) => {
            decimal_to_q32_trunc(*v).map_err(|e| format!("{who}.{field}: {e}"))?;
        }
        ScalarOrByLevel::ByLevel(vs) => {
            if vs.is_empty() {
                return Err(format!("{who}.{field}: per-level array must not be empty"));
            }
            for v in vs {
                decimal_to_q32_trunc(*v).map_err(|e| format!("{who}.{field}: {e}"))?;
            }
        }
    }
    Ok(())
}

impl StatModifiersEffect {
    fn validate(&self, who: &str) -> Result<(), String> {
        for (field, value) in [
            ("max_life_rate", &self.max_life_rate),
            ("move_speed_add", &self.move_speed_add),
            ("exp_rate", &self.exp_rate),
            ("damage_rate", &self.damage_rate),
            ("damage_reduce_rate_base", &self.damage_reduce_rate_base),
            ("attack_range_add", &self.attack_range_add),
            ("attack_range_rate", &self.attack_range_rate),
            ("attack_interval_add", &self.attack_interval_add),
            ("attack_interval_rate", &self.attack_interval_rate),
            ("splash_range_add", &self.splash_range_add),
            ("min_attack_range_add", &self.min_attack_range_add),
            ("projectile_speed_add", &self.projectile_speed_add),
            (
                "projectile_release_interval_add",
                &self.projectile_release_interval_add,
            ),
            (
                "projectile_scatter_radius_add",
                &self.projectile_scatter_radius_add,
            ),
            ("projectile_life_rate", &self.projectile_life_rate),
            ("flank_travel_time_rate", &self.flank_travel_time_rate),
            ("mine_damage_rate", &self.mine_damage_rate),
            ("shield_energy_rate", &self.shield_energy_rate),
            ("fire_range_add", &self.fire_range_add),
            ("fire_life_time_add", &self.fire_life_time_add),
        ] {
            if let Some(src) = value {
                validate_scalar_or_by_level_f64(who, field, src)?;
            }
        }
        if let Some(armor) = &self.armor_add {
            if !armor.is_non_empty() {
                return Err(format!("{who}: stat_modifiers armor_add must not be empty"));
            }
            match armor {
                ScalarOrByLevel::Scalar(v) if *v < 0 => {
                    return Err(format!("{who}: stat_modifiers armor_add must be >= 0"));
                }
                ScalarOrByLevel::ByLevel(vs) if vs.iter().any(|&v| v < 0) => {
                    return Err(format!(
                        "{who}: stat_modifiers armor_add entries must all be >= 0"
                    ));
                }
                _ => {}
            }
        }
        if let Some(ScalarOrByLevel::ByLevel(vs)) = &self.projectile_count_add
            && vs.is_empty()
        {
            return Err(format!(
                "{who}.projectile_count_add: per-level array must not be empty"
            ));
        }
        Ok(())
    }
}

impl TargetingRuleEffect {
    fn validate(&self, who: &str) -> Result<(), String> {
        if self.keep_air_attack && !self.toggle_air_attack {
            return Err(format!(
                "{who}: targeting_rule keep_air_attack requires toggle_air_attack: true"
            ));
        }
        if !self.toggle_air_attack
            && !self.inverse_lock_target
            && self.air_range_add.is_none()
            && self.ground_range_add.is_none()
            && self.air_score_offset.is_none()
            && self.ground_score_offset.is_none()
            && self.air_damage_rate.is_none()
            && self.ground_damage_rate.is_none()
            && self.priority.is_none()
        {
            return Err(format!(
                "{who}: targeting_rule must specify at least one targeting modification"
            ));
        }
        for (field, value) in [
            ("air_range_add", self.air_range_add),
            ("ground_range_add", self.ground_range_add),
            ("air_score_offset", self.air_score_offset),
            ("ground_score_offset", self.ground_score_offset),
            ("air_damage_rate", self.air_damage_rate),
            ("ground_damage_rate", self.ground_damage_rate),
        ] {
            if let Some(v) = value {
                decimal_to_q32_trunc(v).map_err(|e| format!("{who}.{field}: {e}"))?;
            }
        }
        Ok(())
    }
}

impl SweepOverrideEffect {
    fn validate(&self, who: &str) -> Result<(), String> {
        if self.perpendicular.is_none()
            && !self.reverse
            && !self.disable_direction_change
            && self.length_add == 0.0
            && self.width_add == 0.0
        {
            return Err(format!(
                "{who}: sweep_override must specify at least one sweep modification"
            ));
        }
        decimal_to_q32_trunc(self.length_add).map_err(|e| format!("{who}.length_add: {e}"))?;
        decimal_to_q32_trunc(self.width_add).map_err(|e| format!("{who}.width_add: {e}"))?;
        Ok(())
    }
}

impl Effect {
    /// Validates finite numeric ranges and structural invariants of an effect
    /// without external behavior templates (inline behaviors validate standalone).
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        let empty = BTreeMap::new();
        self.validate_with_templates(who, &empty)
    }

    /// Validates finite numeric ranges, structural invariants, and any
    /// compile-time behavior template references against `templates`.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate_with_templates(
        &self,
        who: &str,
        templates: &BTreeMap<String, BehaviorTemplate>,
    ) -> Result<(), String> {
        match self {
            Self::StatModifiers(stats) => stats.validate(who),
            Self::TargetingRule(rule) => rule.validate(who),
            Self::SweepOverride(sweep) => sweep.validate(who),
            Self::DeploymentTrait { .. } => Ok(()),
            Self::Shield(shield) => shield.validate(who),
            Self::DamageRule(rule) => rule.validate(who),
            Self::SquadLink(link) => link.validate(who),
            Self::InterceptMissile(intercept) => intercept.validate(who),
            Self::Behavior(behavior) => behavior.compile(who, templates).map(|_| ()),
            Self::BuffTrigger(trigger) => trigger.validate(who),
            Self::BuffImmunity(immunity) => immunity.validate(who),
            Self::Production(prod) => prod.validate(who),
            Self::Rebirth(reb) => reb.validate(who),
        }
    }
}
