//! Unit, structure, and contraption entity schemas (`rules/entities/*/*.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::skills::{SkillSlotRole, SkillSlotSpec};
use crate::types::UnitSize;

use super::{
    BuffSpec, Effect, ScalarOrByLevel, decimal_to_q32_trunc, default_true, is_false, is_true,
    is_zero_f64, is_zero_i32,
};

// ============================================================================
// Entity Geometry & Unit Spec (rules/entities/units/<unit>.json)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Footprint {
    pub width: i64,
    pub depth: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitDomain {
    Ground,
    Air,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttackKind {
    Melee,
    Ranged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RvoSize {
    Xs,
    S,
    M,
    L,
    Xl,
    Xxl,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvoConfig {
    pub outer_radius: f64,
    pub inner_radius: f64,
    pub size: RvoSize,
    pub collider_priority: i32,
    pub priority: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationFootprint {
    pub width: f64,
    pub depth: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationConfig {
    pub members: u32,
    pub slot_size: f64,
    pub footprint: FormationFootprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UndergroundConfig {
    pub enter: f64,
    pub exit: f64,
    pub exit_keep: f64,
    pub attack_range: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitPriceSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_supply: Option<i32>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub wears_equipment: bool,
}

impl UnitPriceSpec {
    /// Returns the effective level-upgrade supply cost (`upgrade_supply` if
    /// specified, otherwise `supply / 2`).
    #[must_use]
    pub const fn effective_upgrade_supply(self) -> i32 {
        match self.upgrade_supply {
            Some(v) => v,
            None => self.supply / 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitExperienceSpec {
    pub upgrade_exp: Vec<i64>,
    pub loot_exp: Vec<i64>,
}

/// Shared weapon sub-structs referenced by [`crate::skills`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Magazine {
    pub capacity: u32,
    pub reload: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackTargets {
    pub ground: bool,
    pub air: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackTiming {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub interval: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub interval_offset: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub prepare: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_point: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub backswing: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cooling: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponMount {
    #[default]
    Default,
    MechBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponArc {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub default: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepHitCap {
    pub radius: f64,
    pub hits: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplosionDamage {
    Attack,
    CurrentLife,
    MaxLife,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeadFire {
    pub life_time: f64,
    pub radius: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "unit flags mirror orthogonal ModPack v2 rules properties"
)]
pub struct UnitSpec {
    pub deployable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research_limit: Option<usize>,
    pub formation: FormationConfig,
    pub domain: UnitDomain,
    pub size: UnitSize,
    pub max_life: i64,
    pub collision_radius: f64,
    pub move_speed: f64,
    pub rotate_speed: f64,
    pub has_body: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub free_move: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mech_search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underground: Option<UndergroundConfig>,
    pub rvo: RvoConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<UnitPriceSpec>,
    pub experience: UnitExperienceSpec,
    pub core_score: ScalarOrByLevel<i32>,
    pub skill_slots: BTreeMap<String, SkillSlotSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub technologies: BTreeMap<String, TechSpec>,
}

impl UnitSpec {
    /// Returns the unit's main skill slot and inline skill, if valid.
    #[must_use]
    pub fn main_skill(&self) -> Option<(&str, &SkillSlotSpec, &crate::skills::SkillSpec)> {
        self.skill_slots
            .iter()
            .find(|(_, slot)| slot.role() == SkillSlotRole::Main)
            .and_then(|(id, slot)| Some((id.as_str(), slot, slot.skill.as_ref()?)))
    }
}

/// Optional Route 1 deployment-history initialization-order sensitivity tag on
/// a [`TechSpec`].
///
/// Preserves document-layer deployment normalization and history-warning
/// semantics independently of how the technology's combat runtime is modeled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TechInitOrder {
    /// Cloak activation whose research order relative to flank travel matters.
    Cloak,
    /// Domain-switching technology (`ground -> air` or `air -> ground`).
    DomainTransition,
    /// Terrain-clearing effect whose research order relative to flank travel matters.
    TerrainClear,
    /// Extra-weapon technology on an air unit that interacts with `DomainTransition`.
    ExtraWeapon,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub emp_immune: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_order: Option<TechInitOrder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

// ============================================================================
// Structures (rules/entities/structures/<slug>.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StructureSpec {
    Tower {
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        radius: f64,
        collision_enabled: bool,
    },
    Fortification {
        footprint: Footprint,
        segment_offsets: Vec<f64>,
        recovers: i32,
        max_life: i64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        rotate_speed: f64,
        exp: i64,
        collider_priority: i32,
        radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        enable_block: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        affected_by_tower_buff: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        enable_search_target: bool,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        skill_slots: BTreeMap<String, SkillSlotSpec>,
    },
}

// ============================================================================
// Contraptions (rules/entities/contraptions/<slug>.json)
// ============================================================================

/// Semantic category of a battlefield contraption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContraptionKind {
    Shield,
    Missile,
    Interceptor,
}

impl ContraptionKind {
    /// Whether contraptions of this category occupy deployment collision space
    /// and align to the 10 m grid.
    #[must_use]
    pub const fn participates_in_deployment_collision(self) -> bool {
        matches!(self, Self::Interceptor)
    }

    /// Neutral human-readable category label for diagnostics.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Shield => "shield",
            Self::Missile => "missile",
            Self::Interceptor => "interceptor",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptSpec {
    pub attack: i64,
    pub range_min: f64,
    pub range_max: f64,
    pub prepare_time: f64,
    pub interval: f64,
    pub cooling_time: f64,
    pub rise_interval: f64,
    pub decline: f64,
    pub lower_limit: f64,
    pub rise: f64,
    pub probability: f64,
}

impl InterceptSpec {
    /// Validates finite Q32.32 quantization and semantic bounds for an
    /// interception profile.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if self.attack <= 0 {
            return Err(format!("{who}.attack must be > 0"));
        }
        for (name, v) in [
            ("range_min", self.range_min),
            ("range_max", self.range_max),
            ("prepare_time", self.prepare_time),
            ("interval", self.interval),
            ("cooling_time", self.cooling_time),
            ("rise_interval", self.rise_interval),
            ("decline", self.decline),
            ("lower_limit", self.lower_limit),
            ("rise", self.rise),
            ("probability", self.probability),
        ] {
            decimal_to_q32_trunc(v).map_err(|e| format!("{who}.{name}: {e}"))?;
        }
        if self.range_min < 0.0 {
            return Err(format!("{who}.range_min must be >= 0"));
        }
        if self.range_max <= self.range_min {
            return Err(format!("{who}.range_max must be > range_min"));
        }
        if self.prepare_time < 0.0 {
            return Err(format!("{who}.prepare_time must be >= 0"));
        }
        if self.interval <= 0.0 {
            return Err(format!("{who}.interval must be > 0"));
        }
        if self.interval < self.prepare_time {
            return Err(format!("{who}.interval must be >= prepare_time"));
        }
        if self.cooling_time < 0.0 {
            return Err(format!("{who}.cooling_time must be >= 0"));
        }
        if self.rise_interval <= 0.0 {
            return Err(format!("{who}.rise_interval must be > 0"));
        }
        if !(0.0..=1.0).contains(&self.decline) {
            return Err(format!("{who}.decline must be in [0, 1]"));
        }
        if !(0.0..=1.0).contains(&self.lower_limit) || self.lower_limit <= 0.0 {
            return Err(format!("{who}.lower_limit must be in (0, 1]"));
        }
        if !(0.0..=1.0).contains(&self.rise) {
            return Err(format!("{who}.rise must be in [0, 1]"));
        }
        if !(0.0..=1.0).contains(&self.probability) {
            return Err(format!("{who}.probability must be in [0, 1]"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case", deny_unknown_fields)]
#[allow(
    clippy::large_enum_variant,
    reason = "catalog contraption specs are loaded once per pack"
)]
pub enum ContraptionSpec {
    Shield {
        supply: i32,
        energy: i64,
        radius: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
    },
    Missile {
        supply: i32,
        damage: i64,
        max_life: i64,
        trigger_range: f64,
        splash_radius: f64,
        speed: f64,
        interceptible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    Interceptor {
        supply: i32,
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        slot_size: f64,
        path_radius: f64,
        collider_priority: i32,
        intercept: InterceptSpec,
    },
}

impl ContraptionSpec {
    /// Returns the semantic [`ContraptionKind`].
    #[must_use]
    pub const fn kind(&self) -> ContraptionKind {
        match self {
            Self::Shield { .. } => ContraptionKind::Shield,
            Self::Missile { .. } => ContraptionKind::Missile,
            Self::Interceptor { .. } => ContraptionKind::Interceptor,
        }
    }

    /// Returns the deployment purchase cost.
    #[must_use]
    pub const fn supply(&self) -> i32 {
        match self {
            Self::Shield { supply, .. }
            | Self::Missile { supply, .. }
            | Self::Interceptor { supply, .. } => *supply,
        }
    }

    /// Returns the optional deployment footprint.
    #[must_use]
    pub const fn footprint(&self) -> Option<Footprint> {
        match self {
            Self::Shield { footprint, .. } | Self::Missile { footprint, .. } => *footprint,
            Self::Interceptor { footprint, .. } => Some(*footprint),
        }
    }

    /// Returns the shield radius in whole metres for shield contraptions.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "shield radii are small positive metre values"
    )]
    pub fn shield_radius_metres(&self) -> Option<i64> {
        match self {
            Self::Shield { radius, .. } => Some(radius.round() as i64),
            Self::Missile { .. } | Self::Interceptor { .. } => None,
        }
    }
}
