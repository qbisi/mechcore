//! Unit, structure, and contraption entity schemas (`rules/entities/*/*.yaml`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::skills::{SkillSlotRole, SkillSlotSpec};
use crate::types::UnitSize;

use super::{
    BuffSpec, Effect, FacilityActionSpec, FacilityUpgradeSpec, PerkEconomySpec, ScalarOrByLevel,
    UnitFilter, decimal_to_q32_trunc, default_true, is_false, is_true, is_zero_f64, is_zero_i32,
};

// ============================================================================
// Entity Geometry & Unit Spec (rules/entities/units/<unit>.yaml)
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

/// Semantic RVO avoidance channel occupied during a locomotion ability's state
/// (orthogonal to combat [`UnitDomain`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocomotionRvoChannel {
    /// Subterranean avoidance plane (`main_layer = 0`).
    Subterranean {},
    /// Standard ground avoidance plane (`main_layer = 1`).
    Ground {},
    /// Standard air avoidance plane (`main_layer = 2`).
    Air {},
    /// Isolated named avoidance plane deterministically mapped at catalog
    /// compilation time to a dedicated non-conflicting RVO layer (`>= 3`).
    Isolated { channel: String },
}

/// Visibility override applied by a movement state overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocomotionVisibility {
    Hide,
    Disappear,
    Stealth,
}

/// Validates that a locomotion timing or distance value fits on the exact
/// `1/scale` kernel grid and satisfies positivity/non-negativity bounds.
pub(crate) fn validate_locomotion_grid_value(
    who: &str,
    field: &str,
    v: f64,
    scale: f64,
    allow_zero: bool,
) -> Result<i64, String> {
    let raw = decimal_to_q32_trunc(v).map_err(|e| format!("{who}.locomotion.{field}: {e}"))?;
    let scaled = v * scale;
    if !v.is_finite()
        || v < 0.0
        || (!allow_zero && v == 0.0)
        || scaled > 9_000_000_000_000_000.0
        || (scaled - scaled.round()).abs() > 1.0e-9
    {
        return Err(format!(
            "{who}.locomotion.{field} ({v}) cannot be represented exactly on the 1/{scale} kernel grid"
        ));
    }
    if !allow_zero && raw <= 0 {
        return Err(format!("{who}.locomotion.{field} must be > 0"));
    }
    if raw < 0 {
        return Err(format!("{who}.locomotion.{field} must be >= 0"));
    }
    Ok(raw)
}

/// Controlled declarative special locomotion specification on a [`UnitSpec`].
///
/// Mirrors [`crate::behaviors::BehaviorEffect`]: supports either a compile-time
/// movement state-machine template call (`rules/behaviors/<slug>.fsm`, with
/// `"kind": "movement"`) or an inline declarative movement state machine
/// (`{"initial": ..., "states": ..., "transitions": ...}`). Both compile in
/// one pass into identical [`crate::behaviors::CompiledMovementMachine`] IR at
/// pack/catalog compile time.
#[derive(Debug, Clone, PartialEq)]
pub enum UnitLocomotionSpec {
    /// Compile-time movement state-machine template invocation
    /// (`{"template": "<slug>", "params": {...}}`).
    Template(crate::behaviors::BehaviorTemplateRef),
    /// Inline declarative movement state machine (`{"initial": ..., "states": ..., ...}`).
    Inline(Box<crate::behaviors::MovementMachineSpec>),
}

impl Serialize for UnitLocomotionSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Template(call) => call.serialize(serializer),
            Self::Inline(spec) => spec.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for UnitLocomotionSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(obj) = value.as_object() else {
            return Err(serde::de::Error::custom(
                "unit locomotion must be a JSON object",
            ));
        };
        if obj.contains_key("template") {
            let call: crate::behaviors::BehaviorTemplateRef =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self::Template(call))
        } else {
            let spec: crate::behaviors::MovementMachineSpec =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self::Inline(Box::new(spec)))
        }
    }
}

impl UnitLocomotionSpec {
    /// Compiles and validates this unit locomotion specification against the
    /// pack's compile-time movement state-machine templates, returning the
    /// canonical [`crate::behaviors::CompiledMovementMachine`] IR.
    ///
    /// # Errors
    ///
    /// Returns an error if a referenced movement template does not exist or has
    /// the wrong kind, template parameters do not match, or the resulting
    /// movement state machine violates any structural, timing, or grid invariant.
    pub fn resolve(
        &self,
        who: &str,
        templates: &BTreeMap<String, crate::behaviors::BehaviorTemplate>,
    ) -> Result<crate::behaviors::CompiledMovementMachine, String> {
        match self {
            Self::Inline(spec) => spec.compile(who),
            Self::Template(call) => match templates.get(&call.template) {
                Some(crate::behaviors::BehaviorTemplate::Movement(tpl)) => {
                    tpl.compile_with_args(who, &call.params)
                }
                Some(crate::behaviors::BehaviorTemplate::Skill(_)) => Err(format!(
                    "{who}.locomotion: behavior template {:?} has kind \"skill\" and cannot be used as unit locomotion (expected kind \"movement\")",
                    call.template
                )),
                None => Err(format!(
                    "{who}.locomotion: unknown movement behavior template {:?}",
                    call.template
                )),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitPriceSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_supply: Option<i32>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
}

impl UnitPriceSpec {
    /// Returns the default standard-mode level-upgrade supply cost
    /// (`upgrade_supply` if specified, otherwise `supply / 2`).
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

/// Shared weapon targeting mask serialized as `"ground" | "air" | "both" | "none"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackTargets {
    pub ground: bool,
    pub air: bool,
}

impl Serialize for AttackTargets {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let tag = match (self.ground, self.air) {
            (true, false) => "ground",
            (false, true) => "air",
            (true, true) => "both",
            (false, false) => "none",
        };
        serializer.serialize_str(tag)
    }
}

impl<'de> Deserialize<'de> for AttackTargets {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        match s.as_str() {
            "ground" => Ok(Self {
                ground: true,
                air: false,
            }),
            "air" => Ok(Self {
                ground: false,
                air: true,
            }),
            "both" => Ok(Self {
                ground: true,
                air: true,
            }),
            "none" => Ok(Self {
                ground: false,
                air: false,
            }),
            other => Err(serde::de::Error::custom(format!(
                "invalid `targets` {other:?}: expected \"ground\", \"air\", \"both\", or \"none\""
            ))),
        }
    }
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

#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "unit flags mirror orthogonal ModPack v2 rules properties"
)]
pub struct UnitSpec {
    pub deployable: bool,
    pub wears_equipment: bool,
    pub max_level: u32,
    pub research_limit: Option<usize>,
    pub formation: FormationConfig,
    pub domain: UnitDomain,
    pub size: UnitSize,
    pub max_life: i64,
    pub collision_radius: f64,
    pub move_speed: f64,
    pub rotate_speed: f64,
    pub has_body: bool,
    pub free_move: bool,
    pub mech_search: bool,
    pub locomotion: Option<UnitLocomotionSpec>,
    pub rvo: RvoConfig,
    pub price: Option<UnitPriceSpec>,
    pub experience: UnitExperienceSpec,
    pub core_score: ScalarOrByLevel<i32>,
    pub skill_slots: BTreeMap<String, SkillSlotSpec>,
    pub technologies: BTreeMap<String, TechSpec>,
    pub variants: BTreeMap<String, VariantSpec>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "wire representation mirrors UnitSpec orthogonal booleans"
)]
struct UnitSpecWire {
    deployable: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    wears_equipment: bool,
    #[serde(default)]
    max_level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    research_limit: Option<usize>,
    formation: FormationConfig,
    domain: UnitDomain,
    size: UnitSize,
    max_life: i64,
    collision_radius: f64,
    move_speed: f64,
    rotate_speed: f64,
    has_body: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    free_move: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    mech_search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locomotion: Option<UnitLocomotionSpec>,
    rvo: RvoConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    price: Option<UnitPriceSpec>,
    experience: UnitExperienceSpec,
    core_score: ScalarOrByLevel<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    main_weapon: Option<crate::skills::AuthorWeaponSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    skill_slots: BTreeMap<String, crate::skills::AuthorWeaponSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    technologies: BTreeMap<String, crate::skills::TechSpecWire>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    variants: BTreeMap<String, crate::skills::VariantSpecWire>,
}

impl Serialize for UnitSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (main_weapon, skill_slots, technologies, variants) =
            crate::skills::project_unit_weapons(self);
        UnitSpecWire {
            deployable: self.deployable,
            wears_equipment: self.wears_equipment,
            max_level: Some(self.max_level),
            research_limit: self.research_limit,
            formation: self.formation,
            domain: self.domain,
            size: self.size,
            max_life: self.max_life,
            collision_radius: self.collision_radius,
            move_speed: self.move_speed,
            rotate_speed: self.rotate_speed,
            has_body: self.has_body,
            free_move: self.free_move,
            mech_search: self.mech_search,
            locomotion: self.locomotion.clone(),
            rvo: self.rvo,
            price: self.price,
            experience: self.experience.clone(),
            core_score: self.core_score.clone(),
            main_weapon,
            skill_slots,
            technologies,
            variants,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for UnitSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = UnitSpecWire::deserialize(deserializer)?;
        let (skill_slots, technologies, variants) = crate::skills::expand_unit_weapons(
            wire.main_weapon,
            wire.skill_slots,
            wire.technologies,
            wire.variants,
        )
        .map_err(serde::de::Error::custom)?;
        let max_level = wire.max_level.unwrap_or_else(|| {
            u32::try_from(wire.experience.upgrade_exp.len())
                .unwrap_or(0)
                .saturating_add(1)
        });
        Ok(Self {
            deployable: wire.deployable,
            wears_equipment: wire.wears_equipment,
            max_level,
            research_limit: wire.research_limit,
            formation: wire.formation,
            domain: wire.domain,
            size: wire.size,
            max_life: wire.max_life,
            collision_radius: wire.collision_radius,
            move_speed: wire.move_speed,
            rotate_speed: wire.rotate_speed,
            has_body: wire.has_body,
            free_move: wire.free_move,
            mech_search: wire.mech_search,
            locomotion: wire.locomotion,
            rvo: wire.rvo,
            price: wire.price,
            experience: wire.experience,
            core_score: wire.core_score,
            skill_slots,
            technologies,
            variants,
        })
    }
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

impl TechSpec {
    /// Whether this technology participates in combat simulation (carries
    /// combat effects, unlocks a skill slot, or is explicitly deferred).
    #[must_use]
    pub fn has_combat_presence(&self, unit: &UnitSpec, tech_slug: &str) -> bool {
        self.deferred
            || self.effects.iter().any(Effect::has_combat_presence)
            || unit
                .skill_slots
                .values()
                .any(|slot| slot.unlock.tech_slug() == Some(tech_slug))
    }
}

/// Unit-owned variant declaration (`rules/entities/units/<unit>.yaml` `variants.<id>`).
///
/// Shares effects, inline `weapon`, and economy declarations with technologies
/// and perks, while defaulting `emp_immune` to `true` and implicitly scoping
/// filter/economy ownership to the declaring unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariantSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub emp_immune: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<PerkEconomySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl Default for VariantSpec {
    fn default() -> Self {
        Self {
            supply: None,
            emp_immune: true,
            deferred: false,
            economy: None,
            filter: None,
            effects: Vec::new(),
        }
    }
}

impl VariantSpec {
    /// Returns the effective combat [`UnitFilter`] for this variant, preserving
    /// any additional filter constraints while scoping `units` to `owner_unit`.
    #[must_use]
    pub fn effective_filter(&self, owner_unit: &str) -> UnitFilter {
        let mut filter = self.filter.clone().unwrap_or_default();
        filter.units = vec![owner_unit.to_owned()];
        filter
    }

    /// Whether this variant carries combat effects, unlocks an extra weapon
    /// slot on `unit`, or is explicitly deferred.
    #[must_use]
    pub fn has_combat_presence(&self, unit: &UnitSpec, variant_slug: &str) -> bool {
        self.deferred
            || self.effects.iter().any(Effect::has_combat_presence)
            || unit
                .skill_slots
                .values()
                .any(|slot| slot.unlock.variant_slug() == Some(variant_slug))
    }
}

// ============================================================================
// Structures (rules/entities/structures/<slug>.yaml)
// ============================================================================

/// Per-level strengthen curve entry on a `kind: "tower"` structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerLevelSpec {
    pub life_add: i64,
    pub loss_buff: String,
    pub loss_duration: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
}

/// Shared destruction debuff parameters owned by a `kind: "tower"` structure.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerDestroyedBuffSpec {
    pub divide: i32,
    pub additive: bool,
    pub affects_structures: bool,
    pub move_speed_rate: f64,
    pub damage_rate: f64,
    pub amplify_damage_rate: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StructureSpec {
    Tower {
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        radius: f64,
        collision_enabled: bool,
        levels: Vec<TowerLevelSpec>,
        destroyed_buff: TowerDestroyedBuffSpec,
        actions: BTreeMap<String, FacilityActionSpec>,
        upgrades: BTreeMap<String, FacilityUpgradeSpec>,
    },
    Fortification {
        footprint: Footprint,
        segment_offsets: Vec<f64>,
        recovers: i32,
        max_life: i64,
        rotate_speed: f64,
        exp: i64,
        collider_priority: i32,
        radius: f64,
        enable_block: bool,
        affected_by_tower_buff: bool,
        enable_search_target: bool,
        skill_slots: BTreeMap<String, SkillSlotSpec>,
        behaviors: Vec<crate::behaviors::BehaviorEffect>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
enum StructureSpecWire {
    Tower {
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        radius: f64,
        collision_enabled: bool,
        levels: Vec<TowerLevelSpec>,
        destroyed_buff: TowerDestroyedBuffSpec,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        actions: BTreeMap<String, FacilityActionSpec>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        upgrades: BTreeMap<String, FacilityUpgradeSpec>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        main_weapon: Option<crate::skills::AuthorWeaponSpec>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        skill_slots: BTreeMap<String, crate::skills::AuthorWeaponSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        behaviors: Vec<crate::behaviors::BehaviorEffect>,
    },
}

impl Serialize for StructureSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Tower {
                footprint,
                max_life,
                exp,
                radius,
                collision_enabled,
                levels,
                destroyed_buff,
                actions,
                upgrades,
            } => StructureSpecWire::Tower {
                footprint: *footprint,
                max_life: *max_life,
                exp: *exp,
                radius: *radius,
                collision_enabled: *collision_enabled,
                levels: levels.clone(),
                destroyed_buff: *destroyed_buff,
                actions: actions.clone(),
                upgrades: upgrades.clone(),
            }
            .serialize(serializer),
            Self::Fortification {
                footprint,
                segment_offsets,
                recovers,
                max_life,
                rotate_speed,
                exp,
                collider_priority,
                radius,
                enable_block,
                affected_by_tower_buff,
                enable_search_target,
                skill_slots,
                behaviors,
            } => {
                let (main_weapon, explicit_slots) =
                    crate::skills::project_structure_weapons(skill_slots);
                StructureSpecWire::Fortification {
                    footprint: *footprint,
                    segment_offsets: segment_offsets.clone(),
                    recovers: *recovers,
                    max_life: *max_life,
                    rotate_speed: *rotate_speed,
                    exp: *exp,
                    collider_priority: *collider_priority,
                    radius: *radius,
                    enable_block: *enable_block,
                    affected_by_tower_buff: *affected_by_tower_buff,
                    enable_search_target: *enable_search_target,
                    main_weapon,
                    skill_slots: explicit_slots,
                    behaviors: behaviors.clone(),
                }
                .serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for StructureSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match StructureSpecWire::deserialize(deserializer)? {
            StructureSpecWire::Tower {
                footprint,
                max_life,
                exp,
                radius,
                collision_enabled,
                levels,
                destroyed_buff,
                actions,
                upgrades,
            } => Ok(Self::Tower {
                footprint,
                max_life,
                exp,
                radius,
                collision_enabled,
                levels,
                destroyed_buff,
                actions,
                upgrades,
            }),
            StructureSpecWire::Fortification {
                footprint,
                segment_offsets,
                recovers,
                max_life,
                rotate_speed,
                exp,
                collider_priority,
                radius,
                enable_block,
                affected_by_tower_buff,
                enable_search_target,
                main_weapon,
                skill_slots,
                behaviors,
            } => {
                let skill_slots = crate::skills::expand_structure_weapons(main_weapon, skill_slots)
                    .map_err(serde::de::Error::custom)?;
                Ok(Self::Fortification {
                    footprint,
                    segment_offsets,
                    recovers,
                    max_life,
                    rotate_speed,
                    exp,
                    collider_priority,
                    radius,
                    enable_block,
                    affected_by_tower_buff,
                    enable_search_target,
                    skill_slots,
                    behaviors,
                })
            }
        }
    }
}

// ============================================================================
// Contraptions (rules/entities/contraptions/<slug>.yaml)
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
