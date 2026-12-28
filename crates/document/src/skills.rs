//! Inline `ModPack` v2 weapon/skill pipelines and host `skill_slots` contracts.
//!
//! Implements the schema, preset resolution, deterministic slot expansion, and
//! fail-closed static validation specified in `docs/spec/modpack/skills.md`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::pack_rules::{
    AttackTargets, AttackTiming, BuffSpec, CombatModifierEffect, DeadFire, Effect, ExplosionDamage,
    Magazine, PackRules, ResolvedIds, StructureSpec, SweepHitCap, UnitSpec, WeaponArc, WeaponMount,
};

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_true(value: &bool) -> bool {
    *value
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_one_u32(value: &u32) -> bool {
    *value == 1
}

/// Default collision strength of a projectile against destructible map crystals.
pub const DEFAULT_PROJECTILE_STRENGTH: i32 = 3;

const fn default_projectile_strength() -> i32 {
    DEFAULT_PROJECTILE_STRENGTH
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_projectile_strength(value: &i32) -> bool {
    *value == DEFAULT_PROJECTILE_STRENGTH
}

const fn default_true() -> bool {
    true
}

const fn default_one_u32() -> u32 {
    1
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_weapon_mount(value: &WeaponMount) -> bool {
    *value == WeaponMount::Default
}

/// Validates a canonical `skills.md` identifier (`^[a-z][a-z0-9_]{0,63}$`).
#[must_use]
pub fn is_valid_skill_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

// ============================================================================
// SkillSpec (data/skills.json)
// ============================================================================

/// First-class static weapon/skill asset stored in `data/skills.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSpec {
    pub targeting: SkillTargeting,
    pub cadence: SkillCadence,
    pub delivery: SkillDelivery,
    #[serde(default, skip_serializing_if = "SkillImpact::is_default")]
    pub impact: SkillImpact,
    #[serde(default, skip_serializing_if = "SkillEffects::is_empty")]
    pub effects: SkillEffects,
}

impl SkillSpec {
    /// Returns the single `on_hit` damage effect, if declared.
    #[must_use]
    pub fn damage_effect(&self) -> Option<&DamageEffect> {
        self.effects.on_hit.iter().find_map(|entry| match entry {
            SkillEffectEntry::Damage(dmg) => Some(dmg),
            _ => None,
        })
    }

    /// Returns the single direct `on_hit` buff effect, if declared.
    #[must_use]
    pub fn direct_buff_effect(&self) -> Option<&BuffSpec> {
        self.effects.on_hit.iter().find_map(|entry| match entry {
            SkillEffectEntry::ApplyBuff { buff } => Some(buff),
            _ => None,
        })
    }

    /// Returns the single `on_hit` terrain spawn effect, if declared.
    #[must_use]
    pub fn terrain_effect(&self) -> Option<&SpawnTerrainEffect> {
        self.effects.on_hit.iter().find_map(|entry| match entry {
            SkillEffectEntry::SpawnTerrain(terrain) => Some(terrain),
            _ => None,
        })
    }

    /// Returns the `on_cast` self-destruct explosion block, if declared.
    #[must_use]
    pub fn self_destruct_effect(&self) -> Option<&SelfDestructExplosion> {
        self.effects.on_cast.iter().find_map(|entry| match entry {
            SkillEffectEntry::SelfDestruct { explosion } => Some(explosion),
            _ => None,
        })
    }

    /// Whether this skill self-destructs on cast.
    #[must_use]
    pub fn is_self_destruct(&self) -> bool {
        self.self_destruct_effect().is_some()
    }

    /// Returns the static flat level-1 base damage (from `on_hit.damage` `Flat`
    /// or `on_cast.self_destruct.explosion.attack_base`), defaulting to `0`.
    #[must_use]
    pub fn static_base_damage(&self) -> i64 {
        if let Some(exp) = self.self_destruct_effect() {
            return exp.attack_base;
        }
        match self.damage_effect().map(|d| &d.amount) {
            Some(DamageAmount::Flat { value }) => *value,
            _ => 0,
        }
    }

    /// Returns the `rate_of_main` multiplier if declared on `on_hit.damage`.
    #[must_use]
    pub fn rate_of_main(&self) -> Option<f64> {
        match self.damage_effect().map(|d| &d.amount) {
            Some(DamageAmount::RateOfMain { rate }) => Some(*rate),
            _ => None,
        }
    }

    /// Returns the per-level flat damage table if declared on `on_hit.damage`.
    #[must_use]
    pub fn damage_by_level(&self) -> Option<&[i64]> {
        match self.damage_effect().map(|d| &d.amount) {
            Some(DamageAmount::ByLevel { values }) => Some(values.as_slice()),
            _ => None,
        }
    }

    /// Returns the explicit shield-damage override if declared on `on_hit.damage`.
    #[must_use]
    pub fn shield_override(&self) -> Option<i64> {
        self.damage_effect().and_then(|d| d.shield_override)
    }

    /// Whether hits from this skill ignite oil terrain.
    #[must_use]
    pub fn ignites_oil(&self) -> bool {
        self.damage_effect().is_some_and(|d| d.ignites_oil)
    }

    /// Projectile collision strength against map buildings/crystals.
    #[must_use]
    pub const fn projectile_strength(&self) -> i32 {
        match self.delivery {
            SkillDelivery::Projectile {
                projectile_strength,
                ..
            } => projectile_strength,
            _ => 0,
        }
    }

    /// Iterates every [`BuffSpec`] referenced by this skill (direct buffs
    /// and terrain aura buffs across all effect phases).
    pub fn all_buffs(&self) -> impl Iterator<Item = &BuffSpec> {
        self.effects
            .on_cast
            .iter()
            .chain(self.effects.on_hit.iter())
            .filter_map(|entry| match entry {
                SkillEffectEntry::ApplyBuff { buff } => Some(buff),
                SkillEffectEntry::SpawnTerrain(terrain) => terrain.buff.as_ref(),
                _ => None,
            })
    }
}

/// Target acquisition and engagement parameters for a [`SkillSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "targeting flags are independent catalog fields"
)]
pub struct SkillTargeting {
    pub targets: AttackTargets,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub min_range: f64,
    pub range: f64,
    pub attack_half_angle: f64,
    pub lock_target: bool,
    pub quick_switch_target: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub melee: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub crosses_shields: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub extra_shield_range: f64,
}

/// Attack cadence, optional magazine, and optional fast-path firing gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillCadence {
    pub timing: AttackTiming,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magazine: Option<Magazine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<CadenceGate>,
}

/// Fast-path idle firing gate evaluated before leaving `Idle`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CadenceGate {
    AroundEnemyCount {
        select_radius: f64,
        target_count: u32,
    },
}

/// Physical delivery mechanism carrying a skill's attack to its impact point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SkillDelivery {
    Projectile {
        #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
        count: u32,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        release_interval: f64,
        speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        target_offset_radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        evenly_allocate_targets: bool,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        extra_search_range: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        pre_flight_height: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        simulated_motion: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        interceptible: bool,
        #[serde(default, skip_serializing_if = "is_zero_i64")]
        max_life: i64,
        #[serde(
            default = "default_projectile_strength",
            skip_serializing_if = "is_default_projectile_strength"
        )]
        projectile_strength: i32,
    },
    Instant,
    Laser {
        damage_multipliers: Vec<f64>,
    },
    ControlBeam {
        warmup_attack_count: u32,
        warmup_damage_multiplier: f64,
        keeps_buffs: Vec<String>,
    },
    Sweep {
        perpendicular: bool,
        length: u32,
        width: u32,
        sweeps: u32,
        damage_times: u32,
        damage_interval: f64,
        damage_delay: f64,
        hit_caps: Vec<SweepHitCap>,
    },
    GateProduction {
        line: ProductionLineSpec,
    },
}

/// Persistent unit production line gated by a `gate_production` skill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionLineSpec {
    pub unit: String,
    pub level: ProductionLevel,
    pub max_batch: u32,
    pub max_alive: u32,
    pub per_time: u32,
    pub interval: f64,
    pub appear: f64,
    pub frame: ProductionFrame,
    pub offsets: Vec<ProductionOffset>,
}

/// Level rule for spawned production units: `"parent"` or a positive integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductionLevel {
    Parent,
    Fixed(u32),
}

impl Serialize for ProductionLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Parent => serializer.serialize_str("parent"),
            Self::Fixed(level) => serializer.serialize_u32(level),
        }
    }
}

impl<'de> Deserialize<'de> for ProductionLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = ProductionLevel;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"parent\" or a positive integer level")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "parent" {
                    Ok(ProductionLevel::Parent)
                } else {
                    Err(E::custom(format!("expected \"parent\", found {v:?}")))
                }
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                let level = u32::try_from(v)
                    .map_err(|_| E::custom(format!("production level {v} out of range")))?;
                if level == 0 {
                    return Err(E::custom("fixed production level must be >= 1"));
                }
                Ok(ProductionLevel::Fixed(level))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Coordinate frame rotating a production line's spawn offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionFrame {
    Parent,
    ParentBody,
}

/// Right/forward spawn offset in metres.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionOffset {
    pub x: f64,
    pub y: f64,
}

/// Origin of impact resolution (`"target"` or `"self"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactOrigin {
    #[default]
    Target,
    #[serde(rename = "self")]
    SelfOrigin,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_impact_origin(value: &ImpactOrigin) -> bool {
    *value == ImpactOrigin::Target
}

/// Windup target recheck strategy after entering an attack blow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindupInterrupt {
    #[default]
    TargetAndAngle,
    Uninterruptible,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_windup_interrupt(value: &WindupInterrupt) -> bool {
    *value == WindupInterrupt::TargetAndAngle
}

/// Expanding wave parameters on an `instant` impact.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactWave {
    pub interval: f64,
    pub step_radius: f64,
}

/// Impact center, visibility, windup interruption, and splash geometry.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillImpact {
    #[serde(default, skip_serializing_if = "is_default_impact_origin")]
    pub origin: ImpactOrigin,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub splash_radius: f64,
    #[serde(default, skip_serializing_if = "is_default_windup_interrupt")]
    pub windup_interrupt: WindupInterrupt,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retained_reaches_stealth: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub shield_blocks_center: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<ImpactWave>,
}

impl Default for SkillImpact {
    fn default() -> Self {
        Self {
            origin: ImpactOrigin::Target,
            splash_radius: 0.0,
            windup_interrupt: WindupInterrupt::TargetAndAngle,
            retained_reaches_stealth: false,
            shield_blocks_center: true,
            wave: None,
        }
    }
}

impl SkillImpact {
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Composable side-effect lists attached to a [`SkillSpec`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillEffects {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_cast: Vec<SkillEffectEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_hit: Vec<SkillEffectEntry>,
}

impl SkillEffects {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.on_cast.is_empty() && self.on_hit.is_empty()
    }
}

/// One composable effect entry inside `on_cast` or `on_hit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SkillEffectEntry {
    Damage(DamageEffect),
    ApplyBuff { buff: BuffSpec },
    SpawnTerrain(SpawnTerrainEffect),
    SelfDestruct { explosion: SelfDestructExplosion },
}

/// Primary hit damage declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DamageEffect {
    pub amount: DamageAmount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_override: Option<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignites_oil: bool,
}

/// Damage base model for [`DamageEffect`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DamageAmount {
    Flat { value: i64 },
    ByLevel { values: Vec<i64> },
    RateOfMain { rate: f64 },
}

/// Terrain kind created by [`SpawnTerrainEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillTerrainKind {
    Fire,
    Oil,
    Fog,
    Acid,
}

/// Battlefield terrain spawn effect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpawnTerrainEffect {
    pub kind: SkillTerrainKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_life_time: Option<f64>,
    #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
    pub rounds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<BuffSpec>,
}

/// Self-destruct explosion parameters attached to `on_cast` `self_destruct`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelfDestructExplosion {
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub attack_base: i64,
    pub amount: ExplosionAmount,
    pub friendly_fire: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_fire: Option<DeadFire>,
}

/// Explosion damage formula for [`SelfDestructExplosion`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExplosionAmount {
    Flat {
        value: i64,
    },
    OwnerStat {
        basis: ExplosionDamage,
        multiplier: f64,
    },
}

// ============================================================================
// Host Mounting: Skill Slots (rules/entities/{units,structures}/*.json)
// ============================================================================

/// Slot role within its host (`"main"` or `"extra"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSlotRole {
    Main,
    Extra,
}

/// Unlock condition for a skill slot (`"always"` or `{"tech": "<tech_slug>"}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SlotUnlock {
    #[default]
    Always,
    Tech {
        tech: String,
    },
}

impl SlotUnlock {
    #[must_use]
    pub fn is_always(&self) -> bool {
        matches!(self, Self::Always)
    }

    #[must_use]
    pub fn tech_slug(&self) -> Option<&str> {
        match self {
            Self::Always => None,
            Self::Tech { tech } => Some(tech.as_str()),
        }
    }
}

impl Serialize for SlotUnlock {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct TechUnlock<'a> {
            tech: &'a str,
        }
        match self {
            Self::Always => serializer.serialize_str("always"),
            Self::Tech { tech } => TechUnlock { tech }.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SlotUnlock {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = SlotUnlock;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"always\" or {\"tech\": \"<tech_slug>\"}")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "always" {
                    Ok(SlotUnlock::Always)
                } else {
                    Err(E::custom(format!("expected \"always\", found {v:?}")))
                }
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut tech: Option<String> = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "tech" {
                        if tech.is_some() {
                            return Err(de::Error::duplicate_field("tech"));
                        }
                        tech = Some(map.next_value()?);
                    } else {
                        return Err(de::Error::unknown_field(&key, &["tech"]));
                    }
                }
                let tech = tech.ok_or_else(|| de::Error::missing_field("tech"))?;
                Ok(SlotUnlock::Tech { tech })
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Initial fight-entry state of a slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotInitialState {
    #[default]
    Active,
    Gated,
    Locked,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_initial_state(value: &SlotInitialState) -> bool {
    *value == SlotInitialState::Active
}

/// Cross-slot macro scheduling strategy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlotScheduling {
    Primary,
    Independent,
    JoinGroup {
        target_slot: String,
    },
    SideArm {
        anchor_slot: String,
        search_range: f64,
        fire_delay: f64,
    },
    TransientPreemptive {
        preempts: String,
    },
    FsmControlled,
}

/// Hardware subslot expansion mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponLayout {
    Single,
    Group,
    Standalone,
}

/// Hardware mount topology and subslot expansion parameters for a slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotTopology {
    pub layout: WeaponLayout,
    pub indices: Vec<i32>,
    /// Weapon indices grouped into each runtime subslot. Optional for
    /// `layout: "single"` (defaults to `indices.len()`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_skill: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fusillade: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_same_target: Option<bool>,
    #[serde(default, skip_serializing_if = "is_default_weapon_mount")]
    pub mount: WeaponMount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fixed_to_body: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arcs: Option<Vec<WeaponArc>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub default_rotation_search: bool,
}

impl SlotTopology {
    /// Effective `per_skill` value (`indices.len()` when omitted on `single` layout).
    #[must_use]
    pub fn effective_per_skill(&self) -> u32 {
        match (self.per_skill, self.layout) {
            (Some(v), _) => v,
            (None, WeaponLayout::Single) => u32::try_from(self.indices.len()).unwrap_or(u32::MAX),
            (None, WeaponLayout::Group | WeaponLayout::Standalone) => 0,
        }
    }

    /// Expands this topology into the ordered weapon-index slices owned by
    /// each runtime subslot it produces.
    #[must_use]
    pub fn slot_weapon_chunks(&self) -> Vec<Vec<i32>> {
        match self.layout {
            WeaponLayout::Single => vec![self.indices.clone()],
            WeaponLayout::Group | WeaponLayout::Standalone => {
                if self.indices.is_empty() {
                    vec![Vec::new()]
                } else {
                    let per_skill = usize::try_from(self.effective_per_skill())
                        .unwrap_or(1)
                        .max(1);
                    self.indices
                        .chunks(per_skill)
                        .map(<[i32]>::to_vec)
                        .collect()
                }
            }
        }
    }

    /// Number of runtime subslots produced by this topology.
    #[must_use]
    pub fn subslot_count(&self) -> usize {
        match self.layout {
            WeaponLayout::Single => 1,
            WeaponLayout::Group | WeaponLayout::Standalone => {
                if self.indices.is_empty() {
                    1
                } else {
                    let per_skill = usize::try_from(self.effective_per_skill())
                        .unwrap_or(1)
                        .max(1);
                    self.indices.len().div_ceil(per_skill)
                }
            }
        }
    }
}

/// Optional overrides permitted on `join_group` slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotOverrides {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub range_offset: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_half_angle: Option<f64>,
}

/// Named preset for [`SlotPolicySpec::modifiers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierPreset {
    Main,
    MainCorrected,
    MainCorrectedShared,
    Extra,
    Isolated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributeChannelScope {
    Main,
    Own,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentModifierScope {
    Main,
    Extra,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillEffectScope {
    Main,
    Extra,
    MainAndExtra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HitCallbackScope {
    Main,
    Extra,
    CorrectedMain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeChannelScope {
    Main,
    Extra,
    None,
}

/// Sparse modifier-routing override object accepted in `policy.modifiers`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModifierPolicyPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<AttributeChannelScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment: Option<EquipmentModifierScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_tower: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_effects: Option<SkillEffectScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_callbacks: Option<HitCallbackScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_channel: Option<RangeChannelScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert_air: Option<bool>,
}

/// Either a named preset string or an explicit partial override object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModifierPolicySpec {
    Preset(ModifierPreset),
    Explicit(ModifierPolicyPatch),
}

/// Fully expanded modifier-routing matrix for a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedModifierPolicy {
    pub attributes: AttributeChannelScope,
    pub equipment: EquipmentModifierScope,
    pub energy_tower: bool,
    pub skill_effects: SkillEffectScope,
    pub hit_callbacks: HitCallbackScope,
    pub range_channel: RangeChannelScope,
    pub invert_air: bool,
}

impl ResolvedModifierPolicy {
    #[must_use]
    pub const fn from_preset(preset: ModifierPreset) -> Self {
        match preset {
            ModifierPreset::Main => Self {
                attributes: AttributeChannelScope::Main,
                equipment: EquipmentModifierScope::Main,
                energy_tower: true,
                skill_effects: SkillEffectScope::Main,
                hit_callbacks: HitCallbackScope::Main,
                range_channel: RangeChannelScope::Main,
                invert_air: true,
            },
            ModifierPreset::MainCorrected => Self {
                attributes: AttributeChannelScope::Main,
                equipment: EquipmentModifierScope::Main,
                energy_tower: true,
                skill_effects: SkillEffectScope::Main,
                hit_callbacks: HitCallbackScope::CorrectedMain,
                range_channel: RangeChannelScope::Main,
                invert_air: true,
            },
            ModifierPreset::MainCorrectedShared => Self {
                attributes: AttributeChannelScope::Main,
                equipment: EquipmentModifierScope::Main,
                energy_tower: true,
                skill_effects: SkillEffectScope::MainAndExtra,
                hit_callbacks: HitCallbackScope::CorrectedMain,
                range_channel: RangeChannelScope::Main,
                invert_air: true,
            },
            ModifierPreset::Extra => Self {
                attributes: AttributeChannelScope::Own,
                equipment: EquipmentModifierScope::Extra,
                energy_tower: true,
                skill_effects: SkillEffectScope::Extra,
                hit_callbacks: HitCallbackScope::Extra,
                range_channel: RangeChannelScope::Extra,
                invert_air: true,
            },
            ModifierPreset::Isolated => Self {
                attributes: AttributeChannelScope::Own,
                equipment: EquipmentModifierScope::None,
                energy_tower: true,
                skill_effects: SkillEffectScope::Extra,
                hit_callbacks: HitCallbackScope::Extra,
                range_channel: RangeChannelScope::Extra,
                invert_air: true,
            },
        }
    }

    #[must_use]
    pub const fn apply_patch(self, patch: ModifierPolicyPatch) -> Self {
        Self {
            attributes: match patch.attributes {
                Some(v) => v,
                None => self.attributes,
            },
            equipment: match patch.equipment {
                Some(v) => v,
                None => self.equipment,
            },
            energy_tower: match patch.energy_tower {
                Some(v) => v,
                None => self.energy_tower,
            },
            skill_effects: match patch.skill_effects {
                Some(v) => v,
                None => self.skill_effects,
            },
            hit_callbacks: match patch.hit_callbacks {
                Some(v) => v,
                None => self.hit_callbacks,
            },
            range_channel: match patch.range_channel {
                Some(v) => v,
                None => self.range_channel,
            },
            invert_air: match patch.invert_air {
                Some(v) => v,
                None => self.invert_air,
            },
        }
    }
}

/// Attack-range source for a slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RangeSource {
    #[default]
    Own,
    MainPlusOffset {
        offset: f64,
    },
}

/// Sparse slot policy block serialized in `rules/entities/{units,structures}/*.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotPolicySpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<ModifierPolicySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_source: Option<RangeSource>,
}

impl SlotPolicySpec {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.modifiers.is_none() && self.range_source.is_none()
    }
}

/// Fully resolved slot policy after filling role/scheduling defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSlotPolicy {
    pub modifiers: ResolvedModifierPolicy,
    pub range_source: RangeSource,
}

/// One declared skill slot on a unit or fortification host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSlotSpec {
    pub order: i32,
    #[serde(default, skip_serializing_if = "SlotUnlock::is_always")]
    pub unlock: SlotUnlock,
    #[serde(default, skip_serializing_if = "is_default_initial_state")]
    pub initial_state: SlotInitialState,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred_on_travel: bool,
    pub scheduling: SlotScheduling,
    pub topology: SlotTopology,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<SlotOverrides>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<SlotPolicySpec>,
    /// Inline skill specification; required unless `scheduling` is `join_group`,
    /// in which case it must be omitted (inheriting `target_slot`'s skill).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillSpec>,
}

impl SkillSlotSpec {
    /// Derived slot role: `Main` iff `scheduling` is [`SlotScheduling::Primary`].
    #[must_use]
    pub const fn role(&self) -> SkillSlotRole {
        match self.scheduling {
            SlotScheduling::Primary => SkillSlotRole::Main,
            _ => SkillSlotRole::Extra,
        }
    }

    /// Whether this slot joins its host's main weapon group.
    #[must_use]
    pub const fn joins_main_group(&self) -> bool {
        matches!(self.scheduling, SlotScheduling::JoinGroup { .. })
    }

    /// Resolves `policy` with role/scheduling defaults applied.
    #[must_use]
    pub fn effective_policy(&self) -> ResolvedSlotPolicy {
        let default_preset = if self.role() == SkillSlotRole::Main || self.joins_main_group() {
            ModifierPreset::Main
        } else {
            ModifierPreset::Extra
        };
        let Some(policy) = &self.policy else {
            return ResolvedSlotPolicy {
                modifiers: ResolvedModifierPolicy::from_preset(default_preset),
                range_source: RangeSource::Own,
            };
        };
        let modifiers = match policy.modifiers {
            None => ResolvedModifierPolicy::from_preset(default_preset),
            Some(ModifierPolicySpec::Preset(preset)) => ResolvedModifierPolicy::from_preset(preset),
            Some(ModifierPolicySpec::Explicit(patch)) => {
                ResolvedModifierPolicy::from_preset(default_preset).apply_patch(patch)
            }
        };
        ResolvedSlotPolicy {
            modifiers,
            range_source: policy.range_source.unwrap_or(RangeSource::Own),
        }
    }
}

// ============================================================================
// Deterministic Runtime Slot Resolution (Shared by Simulation & Timeline)
// ============================================================================

/// One resolved unit runtime skill subslot, shared by simulator & timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSkillSlot<'a> {
    pub slot: u16,
    pub slot_id: &'a str,
    pub subslot_index: u16,
    pub tech_slug: Option<&'a str>,
    pub tech_id: Option<i32>,
    pub role: SkillSlotRole,
    pub emp_immune: bool,
    pub joins_main_group: bool,
    pub slot_spec: &'a SkillSlotSpec,
    pub skill: &'a SkillSpec,
    pub weapon_indices: Vec<i32>,
}

struct UnlockedExtra<'a> {
    slot_id: &'a str,
    slot_spec: &'a SkillSlotSpec,
    tech_slug: Option<&'a str>,
    tech_id: Option<i32>,
    emp_immune: bool,
}

/// Resolves the deterministic runtime skill slot table for `unit_slug` under
/// researched technology IDs `researched_techs`.
///
/// Order: main slot subslots -> unlocked `join_group` slots (ascending
/// `order`) -> remaining unlocked extra slots (ascending `order`).
#[must_use]
pub fn resolve_unit_skill_slots<'a, S: std::hash::BuildHasher>(
    rules: &'a PackRules,
    ids: &ResolvedIds,
    unit_slug: &str,
    researched_techs: &HashSet<i32, S>,
) -> Vec<ResolvedSkillSlot<'a>> {
    let Some(unit) = rules.units.get(unit_slug) else {
        return Vec::new();
    };
    let mut slots = Vec::new();

    let main_entry = unit
        .skill_slots
        .iter()
        .find(|(_, slot)| slot.role() == SkillSlotRole::Main);
    let main_skill = main_entry.and_then(|(_, slot)| slot.skill.as_ref());

    if let (Some((main_id, main_slot)), Some(skill)) = (main_entry, main_skill) {
        push_resolved_subslots(
            &mut slots,
            main_id,
            main_slot,
            skill,
            None,
            None,
            SkillSlotRole::Main,
            true,
            false,
        );
    }

    let mut unlocked_extras: Vec<UnlockedExtra<'_>> = unit
        .skill_slots
        .iter()
        .filter(|(_, slot)| slot.role() == SkillSlotRole::Extra)
        .filter_map(|(slot_id, slot)| match &slot.unlock {
            SlotUnlock::Always => Some(UnlockedExtra {
                slot_id: slot_id.as_str(),
                slot_spec: slot,
                tech_slug: None,
                tech_id: None,
                emp_immune: false,
            }),
            SlotUnlock::Tech { tech } => {
                let tech_id = ids.technology_id(unit_slug, tech)?;
                let emp_immune = unit.technologies.get(tech).is_some_and(|t| t.emp_immune);
                researched_techs
                    .contains(&tech_id)
                    .then_some(UnlockedExtra {
                        slot_id: slot_id.as_str(),
                        slot_spec: slot,
                        tech_slug: Some(tech.as_str()),
                        tech_id: Some(tech_id),
                        emp_immune,
                    })
            }
        })
        .collect();
    unlocked_extras.sort_by_key(|extra| extra.slot_spec.order);

    for extra in unlocked_extras
        .iter()
        .filter(|extra| extra.slot_spec.joins_main_group())
    {
        let inherited = match &extra.slot_spec.scheduling {
            SlotScheduling::JoinGroup { target_slot } => unit
                .skill_slots
                .get(target_slot)
                .and_then(|t| t.skill.as_ref()),
            _ => None,
        };
        if let Some(skill) = inherited {
            push_resolved_subslots(
                &mut slots,
                extra.slot_id,
                extra.slot_spec,
                skill,
                extra.tech_slug,
                extra.tech_id,
                SkillSlotRole::Extra,
                extra.emp_immune,
                true,
            );
        }
    }

    for extra in unlocked_extras
        .into_iter()
        .filter(|extra| !extra.slot_spec.joins_main_group())
    {
        if let Some(skill) = extra.slot_spec.skill.as_ref() {
            push_resolved_subslots(
                &mut slots,
                extra.slot_id,
                extra.slot_spec,
                skill,
                extra.tech_slug,
                extra.tech_id,
                SkillSlotRole::Extra,
                extra.emp_immune,
                false,
            );
        }
    }

    slots
}

#[allow(clippy::too_many_arguments)]
fn push_resolved_subslots<'a>(
    out: &mut Vec<ResolvedSkillSlot<'a>>,
    slot_id: &'a str,
    slot_spec: &'a SkillSlotSpec,
    skill: &'a SkillSpec,
    tech_slug: Option<&'a str>,
    tech_id: Option<i32>,
    role: SkillSlotRole,
    emp_immune: bool,
    joins_main_group: bool,
) {
    for (sub_idx, weapon_indices) in slot_spec
        .topology
        .slot_weapon_chunks()
        .into_iter()
        .enumerate()
    {
        let slot = u16::try_from(out.len()).unwrap_or(u16::MAX);
        let subslot_index = u16::try_from(sub_idx).unwrap_or(u16::MAX);
        out.push(ResolvedSkillSlot {
            slot,
            slot_id,
            subslot_index,
            tech_slug,
            tech_id,
            role,
            emp_immune,
            joins_main_group,
            slot_spec,
            skill,
            weapon_indices,
        });
    }
}

// ============================================================================
// Fail-Closed Static Validation
// ============================================================================

fn check_finite(val: f64, ctx: &str, field: &str) -> Result<(), String> {
    if !val.is_finite() {
        return Err(format!("{ctx}: `{field}` must be finite, got {val}"));
    }
    Ok(())
}

fn check_non_neg(val: f64, ctx: &str, field: &str) -> Result<(), String> {
    check_finite(val, ctx, field)?;
    if val < 0.0 {
        return Err(format!("{ctx}: `{field}` must be >= 0, got {val}"));
    }
    Ok(())
}

fn check_pos(val: f64, ctx: &str, field: &str) -> Result<(), String> {
    check_finite(val, ctx, field)?;
    if val <= 0.0 {
        return Err(format!("{ctx}: `{field}` must be > 0, got {val}"));
    }
    Ok(())
}

fn validate_buff(buff: &BuffSpec, ctx: &str) -> Result<(), String> {
    buff.validate(ctx)
}

#[allow(clippy::too_many_lines)]
fn validate_skill_spec(ctx: &str, skill: &SkillSpec, rules: &PackRules) -> Result<(), String> {
    let t = &skill.targeting;
    let is_gate_prod = matches!(skill.delivery, SkillDelivery::GateProduction { .. });
    if !is_gate_prod && !t.targets.ground && !t.targets.air {
        return Err(format!(
            "{ctx}: `targeting.targets` cannot have both ground and air false"
        ));
    }
    check_non_neg(t.min_range, ctx, "targeting.min_range")?;
    check_non_neg(t.range, ctx, "targeting.range")?;
    if t.min_range > t.range {
        return Err(format!(
            "{ctx}: `targeting.min_range` ({}) exceeds `targeting.range` ({})",
            t.min_range, t.range
        ));
    }
    check_non_neg(t.attack_half_angle, ctx, "targeting.attack_half_angle")?;
    if t.attack_half_angle > 360.0 {
        return Err(format!(
            "{ctx}: `targeting.attack_half_angle` ({}) exceeds 360",
            t.attack_half_angle
        ));
    }
    check_non_neg(t.extra_shield_range, ctx, "targeting.extra_shield_range")?;

    let tm = &skill.cadence.timing;
    check_non_neg(tm.interval, ctx, "cadence.timing.interval")?;
    check_non_neg(tm.interval_offset, ctx, "cadence.timing.interval_offset")?;
    check_non_neg(tm.prepare, ctx, "cadence.timing.prepare")?;
    check_non_neg(tm.attack_point, ctx, "cadence.timing.attack_point")?;
    check_non_neg(tm.backswing, ctx, "cadence.timing.backswing")?;
    check_non_neg(tm.cooling, ctx, "cadence.timing.cooling")?;
    let allows_zero_interval = is_gate_prod
        || (matches!(skill.delivery, SkillDelivery::Instant) && skill.is_self_destruct());
    if !allows_zero_interval && tm.interval <= 0.0 {
        return Err(format!("{ctx}: `cadence.timing.interval` must be > 0"));
    }
    if let Some(mag) = &skill.cadence.magazine {
        if mag.capacity == 0 {
            return Err(format!("{ctx}: `cadence.magazine.capacity` must be >= 1"));
        }
        check_non_neg(mag.reload, ctx, "cadence.magazine.reload")?;
    }
    if let Some(CadenceGate::AroundEnemyCount {
        select_radius,
        target_count,
    }) = skill.cadence.gate
    {
        check_pos(select_radius, ctx, "cadence.gate.select_radius")?;
        if target_count == 0 {
            return Err(format!("{ctx}: `cadence.gate.target_count` must be >= 1"));
        }
    }

    match &skill.delivery {
        SkillDelivery::Projectile {
            count,
            release_interval,
            speed,
            target_offset_radius,
            extra_search_range,
            pre_flight_height,
            interceptible,
            max_life,
            ..
        } => {
            if *count == 0 {
                return Err(format!("{ctx}: `delivery.count` must be >= 1"));
            }
            check_non_neg(*release_interval, ctx, "delivery.release_interval")?;
            check_pos(*speed, ctx, "delivery.speed")?;
            check_non_neg(*target_offset_radius, ctx, "delivery.target_offset_radius")?;
            if *target_offset_radius > 0.0 && *target_offset_radius < 0.01 {
                return Err(format!(
                    "{ctx}: non-zero `delivery.target_offset_radius` ({target_offset_radius}) must be >= 0.01"
                ));
            }
            check_non_neg(*extra_search_range, ctx, "delivery.extra_search_range")?;
            check_non_neg(*pre_flight_height, ctx, "delivery.pre_flight_height")?;
            if *max_life < 0 {
                return Err(format!("{ctx}: `delivery.max_life` must be >= 0"));
            }
            if *interceptible && *max_life <= 0 {
                return Err(format!(
                    "{ctx}: interceptible projectile must have `delivery.max_life` > 0"
                ));
            }
        }
        SkillDelivery::Instant => {}
        SkillDelivery::Laser { damage_multipliers } => {
            if damage_multipliers.is_empty() {
                return Err(format!(
                    "{ctx}: `delivery.damage_multipliers` must not be empty"
                ));
            }
            for &m in damage_multipliers {
                check_pos(m, ctx, "delivery.damage_multipliers[]")?;
            }
            if skill.damage_effect().is_none() {
                return Err(format!("{ctx}: `laser` delivery requires `on_hit` damage"));
            }
        }
        SkillDelivery::ControlBeam {
            warmup_attack_count,
            warmup_damage_multiplier,
            keeps_buffs,
        } => {
            if *warmup_attack_count == 0 {
                return Err(format!(
                    "{ctx}: `delivery.warmup_attack_count` must be >= 1"
                ));
            }
            check_pos(
                *warmup_damage_multiplier,
                ctx,
                "delivery.warmup_damage_multiplier",
            )?;
            for buff_slug in keeps_buffs {
                if !is_valid_skill_slug(buff_slug) {
                    return Err(format!(
                        "{ctx}: invalid `delivery.keeps_buffs` slug {buff_slug:?}"
                    ));
                }
            }
            if skill.damage_effect().is_none() {
                return Err(format!(
                    "{ctx}: `control_beam` delivery requires `on_hit` damage"
                ));
            }
        }
        SkillDelivery::Sweep {
            length,
            width,
            sweeps,
            damage_times,
            damage_interval,
            damage_delay,
            hit_caps,
            ..
        } => {
            if *length == 0 || *width == 0 {
                return Err(format!("{ctx}: `sweep` length and width must be > 0"));
            }
            if *sweeps != 1 {
                return Err(format!("{ctx}: `sweep.sweeps` must be 1"));
            }
            if *damage_times == 0 {
                return Err(format!("{ctx}: `sweep.damage_times` must be >= 1"));
            }
            check_pos(*damage_interval, ctx, "delivery.damage_interval")?;
            check_non_neg(*damage_delay, ctx, "delivery.damage_delay")?;
            let mut prev = 0.0_f64;
            for cap in hit_caps {
                check_pos(cap.radius, ctx, "delivery.hit_caps[].radius")?;
                if cap.radius <= prev {
                    return Err(format!(
                        "{ctx}: `delivery.hit_caps` radii must be strictly ascending"
                    ));
                }
                prev = cap.radius;
            }
        }
        SkillDelivery::GateProduction { line } => {
            if skill.cadence.magazine.is_some() {
                return Err(format!(
                    "{ctx}: `gate_production` cannot declare `cadence.magazine`"
                ));
            }
            if skill.cadence.gate.is_some() {
                return Err(format!(
                    "{ctx}: `gate_production` cannot declare `cadence.gate`"
                ));
            }
            if !skill.effects.on_hit.is_empty() {
                return Err(format!(
                    "{ctx}: `gate_production` requires empty `effects.on_hit`"
                ));
            }
            if !rules.units.contains_key(&line.unit) {
                return Err(format!(
                    "{ctx}: `gate_production.line.unit` references unknown unit {:?}",
                    line.unit
                ));
            }
            if matches!(line.level, ProductionLevel::Fixed(0)) {
                return Err(format!("{ctx}: `gate_production.line.level` must be >= 1"));
            }
            if line.per_time == 0 {
                return Err(format!(
                    "{ctx}: `gate_production.line.per_time` must be >= 1"
                ));
            }
            check_pos(line.interval, ctx, "delivery.line.interval")?;
            check_non_neg(line.appear, ctx, "delivery.line.appear")?;
            if line.offsets.is_empty() {
                return Err(format!(
                    "{ctx}: `gate_production.line.offsets` must not be empty"
                ));
            }
            for offset in &line.offsets {
                check_finite(offset.x, ctx, "delivery.line.offsets[].x")?;
                check_finite(offset.y, ctx, "delivery.line.offsets[].y")?;
            }
        }
    }

    check_non_neg(skill.impact.splash_radius, ctx, "impact.splash_radius")?;
    if let Some(wave) = skill.impact.wave {
        if !matches!(skill.delivery, SkillDelivery::Instant) {
            return Err(format!(
                "{ctx}: `impact.wave` is only allowed on `instant` delivery"
            ));
        }
        if skill.impact.splash_radius <= 0.0 {
            return Err(format!("{ctx}: `impact.wave` requires `splash_radius > 0`"));
        }
        check_pos(wave.interval, ctx, "impact.wave.interval")?;
        check_pos(wave.step_radius, ctx, "impact.wave.step_radius")?;
    }

    // Validate effects per phase.
    let mut self_destruct_count = 0usize;
    for entry in &skill.effects.on_cast {
        match entry {
            SkillEffectEntry::Damage(_) => {
                return Err(format!(
                    "{ctx}: `damage` effect is only allowed in `on_hit`"
                ));
            }
            SkillEffectEntry::ApplyBuff { buff } => validate_buff(buff, ctx)?,
            SkillEffectEntry::SpawnTerrain(terrain) => {
                validate_terrain(terrain, skill.impact.splash_radius, ctx)?;
            }
            SkillEffectEntry::SelfDestruct { explosion } => {
                self_destruct_count += 1;
                if !matches!(skill.delivery, SkillDelivery::Instant) {
                    return Err(format!(
                        "{ctx}: `self_destruct` requires `delivery.type = \"instant\"`"
                    ));
                }
                if skill.impact.splash_radius <= 0.0 {
                    return Err(format!(
                        "{ctx}: `self_destruct` requires `impact.splash_radius > 0`"
                    ));
                }
                if !skill.effects.on_hit.is_empty() {
                    return Err(format!(
                        "{ctx}: `self_destruct` requires empty `effects.on_hit`"
                    ));
                }
                if explosion.attack_base < 0 {
                    return Err(format!("{ctx}: `self_destruct.attack_base` must be >= 0"));
                }
                match explosion.amount {
                    ExplosionAmount::Flat { value } => {
                        if value < 0 {
                            return Err(format!(
                                "{ctx}: `self_destruct.amount.value` must be >= 0"
                            ));
                        }
                    }
                    ExplosionAmount::OwnerStat { basis, multiplier } => {
                        check_pos(multiplier, ctx, "self_destruct.amount.multiplier")?;
                        if basis == ExplosionDamage::Attack && explosion.attack_base <= 0 {
                            return Err(format!(
                                "{ctx}: `self_destruct` with `basis = \"attack\"` requires `attack_base > 0`"
                            ));
                        }
                    }
                }
                if let Some(fire) = explosion.dead_fire {
                    check_pos(fire.life_time, ctx, "self_destruct.dead_fire.life_time")?;
                    check_pos(fire.radius, ctx, "self_destruct.dead_fire.radius")?;
                }
            }
        }
    }
    if self_destruct_count > 1 {
        return Err(format!("{ctx}: at most one `self_destruct` is allowed"));
    }

    let (mut dmg_n, mut buff_n, mut terrain_n) = (0usize, 0usize, 0usize);
    for entry in &skill.effects.on_hit {
        match entry {
            SkillEffectEntry::Damage(dmg) => {
                dmg_n += 1;
                match &dmg.amount {
                    DamageAmount::Flat { value } => {
                        if *value < 0 {
                            return Err(format!("{ctx}: `damage.amount.value` must be >= 0"));
                        }
                    }
                    DamageAmount::ByLevel { values } => {
                        if values.is_empty() || values.iter().any(|&v| v < 0) {
                            return Err(format!(
                                "{ctx}: `damage.amount.values` must be non-empty and >= 0"
                            ));
                        }
                    }
                    DamageAmount::RateOfMain { rate } => {
                        check_pos(*rate, ctx, "damage.amount.rate")?;
                    }
                }
                if let Some(s) = dmg.shield_override
                    && s < 0
                {
                    return Err(format!("{ctx}: `damage.shield_override` must be >= 0"));
                }
            }
            SkillEffectEntry::ApplyBuff { buff } => {
                buff_n += 1;
                validate_buff(buff, ctx)?;
            }
            SkillEffectEntry::SpawnTerrain(terrain) => {
                terrain_n += 1;
                validate_terrain(terrain, skill.impact.splash_radius, ctx)?;
            }
            SkillEffectEntry::SelfDestruct { .. } => {
                return Err(format!(
                    "{ctx}: `self_destruct` is only allowed in `on_cast`"
                ));
            }
        }
    }
    if dmg_n > 1 || buff_n > 1 || terrain_n > 1 {
        return Err(format!(
            "{ctx}: `effects.on_hit` allows at most one damage, one apply_buff, and one spawn_terrain"
        ));
    }
    Ok(())
}

fn validate_terrain(
    terrain: &SpawnTerrainEffect,
    default_splash: f64,
    ctx: &str,
) -> Result<(), String> {
    let radius = match terrain.radius {
        Some(r) => {
            check_pos(r, ctx, "spawn_terrain.radius")?;
            r
        }
        None => default_splash,
    };
    if radius <= 0.0 {
        return Err(format!(
            "{ctx}: `spawn_terrain` requires positive `radius` or `impact.splash_radius`"
        ));
    }
    if terrain.rounds == 0 {
        return Err(format!("{ctx}: `spawn_terrain.rounds` must be >= 1"));
    }
    if let Some(buff) = &terrain.buff {
        validate_buff(buff, ctx)?;
    }
    match terrain.kind {
        SkillTerrainKind::Fire => {
            let Some(lt) = terrain.life_time else {
                return Err(format!("{ctx}: `fire` terrain requires `life_time`"));
            };
            check_pos(lt, ctx, "spawn_terrain.life_time")?;
        }
        SkillTerrainKind::Oil => {
            let Some(flt) = terrain.fire_life_time else {
                return Err(format!("{ctx}: `oil` terrain requires `fire_life_time`"));
            };
            check_pos(flt, ctx, "spawn_terrain.fire_life_time")?;
            if terrain.buff.is_none() {
                return Err(format!("{ctx}: `oil` terrain requires `buff`"));
            }
        }
        SkillTerrainKind::Fog => {
            if terrain.buff.is_none() {
                return Err(format!("{ctx}: `fog` terrain requires `buff`"));
            }
        }
        SkillTerrainKind::Acid => {}
    }
    Ok(())
}

fn validate_topology(topo: &SlotTopology, ctx: &str) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for &idx in &topo.indices {
        if !seen.insert(idx) {
            return Err(format!(
                "{ctx}: duplicate weapon index {idx} in `topology.indices`"
            ));
        }
    }
    let eff_per_skill = topo.effective_per_skill();
    if topo.indices.is_empty() {
        if topo.layout != WeaponLayout::Single || eff_per_skill != 0 {
            return Err(format!(
                "{ctx}: empty `topology.indices` requires `layout = \"single\"` and `per_skill = 0`"
            ));
        }
    } else {
        let len = u32::try_from(topo.indices.len()).unwrap_or(u32::MAX);
        match topo.layout {
            WeaponLayout::Single => {
                if eff_per_skill != len {
                    return Err(format!(
                        "{ctx}: `single` layout requires `per_skill == indices.len()` ({len}), got {eff_per_skill}"
                    ));
                }
            }
            WeaponLayout::Group | WeaponLayout::Standalone => {
                let Some(explicit) = topo.per_skill else {
                    return Err(format!(
                        "{ctx}: `group`/`standalone` layout requires explicit `per_skill`"
                    ));
                };
                if explicit == 0 || len % explicit != 0 {
                    return Err(format!(
                        "{ctx}: `per_skill` ({explicit}) must be >= 1 and divide `indices.len()` ({len})"
                    ));
                }
            }
        }
    }
    if topo.layout == WeaponLayout::Group
        && (topo.fusillade.is_none() || topo.allow_same_target.is_none())
    {
        return Err(format!(
            "{ctx}: `group` layout requires `fusillade` and `allow_same_target`"
        ));
    }
    if let Some(speed) = topo.rotation_speed {
        check_pos(speed, ctx, "topology.rotation_speed")?;
    }
    if let Some(arcs) = &topo.arcs {
        if arcs.len() != topo.indices.len() {
            return Err(format!(
                "{ctx}: `topology.arcs` length ({}) must equal `topology.indices` length ({})",
                arcs.len(),
                topo.indices.len()
            ));
        }
        for arc in arcs {
            check_finite(arc.default, ctx, "topology.arcs[].default")?;
            if let Some(left) = arc.left {
                check_non_neg(left, ctx, "topology.arcs[].left")?;
            }
            if let Some(right) = arc.right {
                check_non_neg(right, ctx, "topology.arcs[].right")?;
            }
        }
    } else if topo.default_rotation_search {
        return Err(format!(
            "{ctx}: `topology.default_rotation_search` requires `topology.arcs`"
        ));
    }
    Ok(())
}

/// Validates every unit's inline `skill_slots`, every fortification's inline
/// `skill_slots`, and technology `sweep_override` slot references.
///
/// # Errors
///
/// Returns an error naming the first violated invariant from
/// `docs/spec/modpack/skills.md`.
#[allow(clippy::too_many_lines)]
pub fn validate_pack_skills(rules: &PackRules) -> Result<(), String> {
    for (unit_slug, unit) in &rules.units {
        validate_unit_slots(unit_slug, unit, rules)?;
        for (tech_slug, tech) in &unit.technologies {
            for effect in &tech.effects {
                if let Effect::CombatModifier(CombatModifierEffect::SweepOverride { slot, .. }) =
                    effect
                    && !unit.skill_slots.contains_key(slot)
                {
                    return Err(format!(
                        "technology {unit_slug}.{tech_slug}: unknown `sweep_override.slot` {slot:?}"
                    ));
                }
            }
        }
    }

    for (slug, structure) in &rules.structures {
        if let StructureSpec::Fortification { skill_slots, .. } = structure {
            validate_structure_slots(&format!("structure {slug:?}"), skill_slots, rules)?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_lines)]
fn validate_unit_slots(unit_slug: &str, unit: &UnitSpec, rules: &PackRules) -> Result<(), String> {
    let mut main_slot_id: Option<&str> = None;
    let mut orders = BTreeSet::new();
    for (slot_id, slot) in &unit.skill_slots {
        if !is_valid_skill_slug(slot_id) {
            return Err(format!(
                "unit {unit_slug:?}: invalid slot_id {slot_id:?}: must match ^[a-z][a-z0-9_]{{0,63}}$"
            ));
        }
        if !orders.insert(slot.order) {
            return Err(format!(
                "unit {unit_slug:?}: duplicate `skill_slots` order {}",
                slot.order
            ));
        }
        if slot.role() == SkillSlotRole::Main && main_slot_id.replace(slot_id.as_str()).is_some() {
            return Err(format!(
                "unit {unit_slug:?}: declared more than one `scheduling.kind = \"primary\"` slot"
            ));
        }
    }
    let Some(main_id) = main_slot_id else {
        return Err(format!(
            "unit {unit_slug:?}: missing required `scheduling.kind = \"primary\"` skill slot"
        ));
    };
    let main_slot = &unit.skill_slots[main_id];
    let main_skill = main_slot.skill.as_ref().ok_or_else(|| {
        format!("unit {unit_slug:?} slot {main_id:?}: `main` slot must declare inline `skill`")
    })?;

    let mut side_arm_anchors = BTreeSet::new();
    let mut total_subslots = 0usize;
    for (slot_id, slot) in &unit.skill_slots {
        let ctx = format!("unit {unit_slug:?} slot {slot_id:?}");
        let skill = if let SlotScheduling::JoinGroup { target_slot } = &slot.scheduling {
            if slot.skill.is_some() {
                return Err(format!(
                    "{ctx}: `join_group` slot must omit inline `skill` (inherits target_slot)"
                ));
            }
            let target = unit.skill_slots.get(target_slot).ok_or_else(|| {
                format!("{ctx}: `join_group.target_slot` references unknown slot {target_slot:?}")
            })?;
            target.skill.as_ref().ok_or_else(|| {
                format!("{ctx}: `join_group.target_slot` {target_slot:?} has no inline `skill`")
            })?
        } else {
            let inline = slot
                .skill
                .as_ref()
                .ok_or_else(|| format!("{ctx}: non-join_group slot must declare inline `skill`"))?;
            validate_skill_spec(&ctx, inline, rules)?;
            inline
        };

        validate_topology(&slot.topology, &ctx)?;
        total_subslots = total_subslots.saturating_add(slot.topology.subslot_count());
        if total_subslots > usize::from(u16::MAX) {
            return Err(format!(
                "unit {unit_slug:?}: expanded skill subslot count exceeds {}",
                u16::MAX
            ));
        }
        if matches!(skill.delivery, SkillDelivery::Projectile { .. })
            && slot.topology.indices.is_empty()
        {
            return Err(format!(
                "{ctx}: `projectile` delivery cannot mount on empty `topology.indices`"
            ));
        }
        if matches!(skill.delivery, SkillDelivery::GateProduction { .. })
            && !matches!(slot.scheduling, SlotScheduling::TransientPreemptive { .. })
        {
            return Err(format!(
                "{ctx}: `gate_production` delivery requires `scheduling.kind = \"transient_preemptive\"`"
            ));
        }

        let policy = slot.effective_policy();
        if let RangeSource::MainPlusOffset { offset } = policy.range_source {
            check_finite(offset, &ctx, "policy.range_source.offset")?;
            if slot.role() == SkillSlotRole::Main || slot.joins_main_group() {
                return Err(format!(
                    "{ctx}: `policy.range_source = main_plus_offset` is only allowed on non-join_group extra slots"
                ));
            }
        }
        if let Some(ov) = &slot.overrides {
            if !slot.joins_main_group() {
                return Err(format!(
                    "{ctx}: `overrides` is only allowed on `scheduling.kind = \"join_group\"`"
                ));
            }
            check_finite(ov.range_offset, &ctx, "overrides.range_offset")?;
            if let Some(angle) = ov.attack_half_angle {
                check_non_neg(angle, &ctx, "overrides.attack_half_angle")?;
                if angle > 360.0 {
                    return Err(format!(
                        "{ctx}: `overrides.attack_half_angle` ({angle}) exceeds 360"
                    ));
                }
            }
        }

        if matches!(skill.delivery, SkillDelivery::Sweep { .. })
            && slot.role() != SkillSlotRole::Main
        {
            return Err(format!(
                "{ctx}: `sweep` delivery is only allowed on `main` slot"
            ));
        }
        if matches!(
            skill.cadence.gate,
            Some(CadenceGate::AroundEnemyCount { .. })
        ) && !matches!(slot.scheduling, SlotScheduling::TransientPreemptive { .. })
        {
            return Err(format!(
                "{ctx}: `around_enemy_count` gate requires `scheduling.kind = \"transient_preemptive\"`"
            ));
        }

        match slot.role() {
            SkillSlotRole::Main => {
                if !slot.unlock.is_always() {
                    return Err(format!(
                        "{ctx}: `main` slot must have `unlock = \"always\"`"
                    ));
                }
                if slot.initial_state != SlotInitialState::Active {
                    return Err(format!(
                        "{ctx}: `main` slot must have `initial_state = \"active\"`"
                    ));
                }
                if slot.deferred_on_travel {
                    return Err(format!(
                        "{ctx}: `main` slot cannot set `deferred_on_travel`"
                    ));
                }
                if skill.rate_of_main().is_some() {
                    return Err(format!(
                        "{ctx}: `main` slot cannot use `damage.amount.kind = \"rate_of_main\"`"
                    ));
                }
            }
            SkillSlotRole::Extra => {
                if let SlotUnlock::Tech { tech } = &slot.unlock
                    && !unit.technologies.contains_key(tech)
                {
                    return Err(format!(
                        "{ctx}: `unlock.tech` references unknown tech {unit_slug}.{tech}"
                    ));
                }
                if skill.rate_of_main().is_some()
                    && !matches!(
                        main_skill.damage_effect().map(|d| &d.amount),
                        Some(DamageAmount::Flat { .. })
                    )
                {
                    return Err(format!(
                        "{ctx}: `rate_of_main` requires host main slot to declare flat damage"
                    ));
                }
            }
        }

        match &slot.scheduling {
            SlotScheduling::Primary
            | SlotScheduling::Independent
            | SlotScheduling::FsmControlled => {}
            SlotScheduling::JoinGroup { target_slot } => {
                let target = &unit.skill_slots[target_slot];
                if target.role() != SkillSlotRole::Main
                    || target.topology.layout != WeaponLayout::Group
                {
                    return Err(format!(
                        "{ctx}: `join_group.target_slot` must reference a `main` slot with `layout = \"group\"`"
                    ));
                }
                if slot.topology.layout != WeaponLayout::Group
                    || slot.topology.effective_per_skill() != target.topology.effective_per_skill()
                    || slot.topology.fusillade != target.topology.fusillade
                    || slot.topology.allow_same_target != target.topology.allow_same_target
                {
                    return Err(format!(
                        "{ctx}: `join_group` topology (`layout`/`per_skill`/`fusillade`/`allow_same_target`) must match target slot"
                    ));
                }
                if policy.modifiers.hit_callbacks != HitCallbackScope::Main {
                    return Err(format!(
                        "{ctx}: `join_group` slot requires `policy.modifiers.hit_callbacks = \"main\"`"
                    ));
                }
            }
            SlotScheduling::SideArm {
                anchor_slot,
                search_range,
                fire_delay,
            } => {
                let anchor = unit.skill_slots.get(anchor_slot).ok_or_else(|| {
                    format!("{ctx}: `side_arm.anchor_slot` references unknown slot {anchor_slot:?}")
                })?;
                if anchor.role() != SkillSlotRole::Main {
                    return Err(format!(
                        "{ctx}: `side_arm.anchor_slot` must reference a `main` slot"
                    ));
                }
                if !side_arm_anchors.insert(anchor_slot.as_str()) {
                    return Err(format!(
                        "{ctx}: anchor slot {anchor_slot:?} cannot bind more than one `side_arm`"
                    ));
                }
                check_non_neg(*search_range, &ctx, "scheduling.search_range")?;
                check_non_neg(*fire_delay, &ctx, "scheduling.fire_delay")?;
            }
            SlotScheduling::TransientPreemptive { preempts } => {
                let target = unit.skill_slots.get(preempts).ok_or_else(|| {
                    format!("{ctx}: `transient_preemptive.preempts` references unknown slot {preempts:?}")
                })?;
                if target.role() != SkillSlotRole::Main {
                    return Err(format!(
                        "{ctx}: `transient_preemptive.preempts` must reference a `main` slot"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_structure_slots(
    ctx: &str,
    slots: &BTreeMap<String, SkillSlotSpec>,
    rules: &PackRules,
) -> Result<(), String> {
    if slots.len() > 1 {
        return Err(format!("{ctx}: structures allow at most 1 skill slot"));
    }
    for (slot_id, slot) in slots {
        if !is_valid_skill_slug(slot_id) {
            return Err(format!("{ctx}: invalid slot_id {slot_id:?}"));
        }
        let sctx = format!("{ctx} slot {slot_id:?}");
        if slot.role() != SkillSlotRole::Main {
            return Err(format!(
                "{sctx}: structures only allow `scheduling.kind = \"primary\"`"
            ));
        }
        if !slot.unlock.is_always()
            || slot.initial_state != SlotInitialState::Active
            || slot.deferred_on_travel
        {
            return Err(format!(
                "{sctx}: structure slot violates unlock/state/scheduling whitelist"
            ));
        }
        validate_topology(&slot.topology, &sctx)?;
        if !matches!(
            slot.topology.layout,
            WeaponLayout::Single | WeaponLayout::Standalone
        ) || slot.topology.indices.len() != 1
            || slot.topology.effective_per_skill() != 1
        {
            return Err(format!(
                "{sctx}: structure slot requires single/standalone topology with 1 weapon index"
            ));
        }
        let skill = slot
            .skill
            .as_ref()
            .ok_or_else(|| format!("{sctx}: structure slot must declare inline `skill`"))?;
        validate_skill_spec(&sctx, skill, rules)?;
        let tm = &skill.cadence.timing;
        if tm.prepare != 0.0 || tm.attack_point != 0.0 || tm.backswing != 0.0 || tm.cooling != 0.0 {
            return Err(format!(
                "{sctx}: structure skill requires zero prepare/attack_point/backswing/cooling"
            ));
        }
        if skill.impact.wave.is_some() || skill.is_self_destruct() {
            return Err(format!(
                "{sctx}: structure skill cannot declare wave or self_destruct"
            ));
        }
        let SkillDelivery::Projectile {
            count: 1,
            target_offset_radius,
            evenly_allocate_targets: false,
            pre_flight_height,
            ..
        } = skill.delivery
        else {
            return Err(format!(
                "{sctx}: structure skill requires single non-scattered projectile delivery"
            ));
        };
        if target_offset_radius != 0.0 || pre_flight_height != 0.0 {
            return Err(format!(
                "{sctx}: structure skill requires zero target_offset_radius and pre_flight_height"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::too_many_lines)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::behaviors::{BehaviorSet, FsmMachineSpec};
    use crate::pack::ModPack;

    fn reference_rules() -> PackRules {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        ModPack::load(dir)
            .expect("reference pack loads")
            .rules
            .as_ref()
            .clone()
    }

    fn base_instant_skill(damage: i64) -> SkillSpec {
        SkillSpec {
            targeting: SkillTargeting {
                targets: AttackTargets {
                    ground: true,
                    air: false,
                },
                min_range: 0.0,
                range: 80.0,
                attack_half_angle: 30.0,
                lock_target: true,
                quick_switch_target: true,
                melee: false,
                crosses_shields: false,
                extra_shield_range: 0.0,
            },
            cadence: SkillCadence {
                timing: AttackTiming {
                    interval: 2.0,
                    interval_offset: 0.0,
                    prepare: 0.1,
                    attack_point: 0.1,
                    backswing: 0.0,
                    cooling: 0.1,
                },
                magazine: None,
                gate: None,
            },
            delivery: SkillDelivery::Instant,
            impact: SkillImpact::default(),
            effects: SkillEffects {
                on_cast: Vec::new(),
                on_hit: vec![SkillEffectEntry::Damage(DamageEffect {
                    amount: DamageAmount::Flat { value: damage },
                    shield_override: None,
                    ignites_oil: false,
                })],
            },
        }
    }

    fn sample_slot(
        order: i32,
        skill: Option<SkillSpec>,
        scheduling: SlotScheduling,
        indices: Vec<i32>,
    ) -> SkillSlotSpec {
        SkillSlotSpec {
            order,
            unlock: SlotUnlock::Always,
            initial_state: SlotInitialState::Active,
            deferred_on_travel: false,
            scheduling,
            topology: SlotTopology {
                layout: WeaponLayout::Single,
                indices,
                per_skill: None,
                fusillade: None,
                allow_same_target: None,
                mount: WeaponMount::Default,
                rotation_speed: None,
                fixed_to_body: false,
                arcs: None,
                default_rotation_search: false,
            },
            overrides: None,
            policy: None,
            skill,
        }
    }

    #[test]
    fn deny_unknown_fields_rejects_legacy_inline_weapon_schemas() {
        let rules = reference_rules();

        for legacy_key in ["attack", "extra_weapons", "main_skill", "explosion", "id"] {
            let mut unit_val = serde_json::to_value(&rules.units["sniper"]).expect("to_value");
            unit_val
                .as_object_mut()
                .expect("object")
                .insert(legacy_key.to_owned(), serde_json::json!(null));
            let err = serde_json::from_value::<UnitSpec>(unit_val)
                .expect_err("legacy unit field must be rejected")
                .to_string();
            assert!(err.contains("unknown field"), "{legacy_key}: {err}");
        }

        let err = serde_json::from_value::<SlotPolicySpec>(serde_json::json!({
            "ammo_pool": "main_ammo"
        }))
        .expect_err("legacy ammo_pool field must be rejected")
        .to_string();
        assert!(err.contains("unknown field"), "{err}");
    }

    #[test]
    fn rejects_invalid_slugs_missing_inline_skills_and_slot_invariants() {
        // Invalid slot_id.
        let mut rules = reference_rules();
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "Bad-Slot".to_owned(),
            sample_slot(
                10,
                Some(base_instant_skill(100)),
                SlotScheduling::Independent,
                vec![1],
            ),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("invalid slot_id"), "{err}");

        // Non-join_group slot missing inline skill.
        let mut rules = reference_rules();
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill = None;
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("must declare inline `skill`"), "{err}");

        // Dangling unlock tech.
        let mut rules = reference_rules();
        let mut extra = sample_slot(
            10,
            Some(base_instant_skill(100)),
            SlotScheduling::Independent,
            vec![1],
        );
        extra.unlock = SlotUnlock::Tech {
            tech: "missing_tech".to_owned(),
        };
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .insert("aux".to_owned(), extra);
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("unknown tech"), "{err}");

        // Duplicate slot order.
        let mut rules = reference_rules();
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "aux".to_owned(),
            sample_slot(
                0,
                Some(base_instant_skill(100)),
                SlotScheduling::Independent,
                vec![1],
            ),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("duplicate `skill_slots` order"), "{err}");

        // Zero main slots.
        let mut rules = reference_rules();
        rules.units.get_mut("sniper").unwrap().skill_slots.clear();
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("missing required `scheduling.kind = \"primary\"`"),
            "{err}"
        );

        // Two main slots.
        let mut rules = reference_rules();
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "main_two".to_owned(),
            sample_slot(
                1,
                Some(base_instant_skill(100)),
                SlotScheduling::Primary,
                vec![1],
            ),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("more than one `scheduling.kind = \"primary\"`"),
            "{err}"
        );

        // Non-always main unlock.
        let mut rules = reference_rules();
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .unlock = SlotUnlock::Tech {
            tech: "long_barrel".to_owned(),
        };
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("`main` slot must have `unlock = \"always\"`"),
            "{err}"
        );

        // `deferred_on_travel` on main slot.
        let mut rules = reference_rules();
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .deferred_on_travel = true;
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("deferred_on_travel"), "{err}");
    }

    #[test]
    fn rejects_join_group_and_topology_violations() {
        // `join_group` declaring inline `skill` rejected.
        let mut rules = reference_rules();
        {
            let main = rules
                .units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap();
            main.topology.layout = WeaponLayout::Group;
            main.topology.per_skill = Some(1);
            main.topology.fusillade = Some(true);
            main.topology.allow_same_target = Some(false);
        }
        let mut jg = sample_slot(
            10,
            Some(base_instant_skill(50)),
            SlotScheduling::JoinGroup {
                target_slot: "main".to_owned(),
            },
            vec![1],
        );
        jg.topology.layout = WeaponLayout::Group;
        jg.topology.per_skill = Some(1);
        jg.topology.fusillade = Some(true);
        jg.topology.allow_same_target = Some(false);
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .insert("wing".to_owned(), jg.clone());
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("must omit inline `skill`"), "{err}");

        // `join_group` with `main_plus_offset` range source rejected.
        jg.skill = None;
        jg.policy = Some(SlotPolicySpec {
            range_source: Some(RangeSource::MainPlusOffset { offset: 10.0 }),
            ..SlotPolicySpec::default()
        });
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .insert("wing".to_owned(), jg);
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("main_plus_offset"), "{err}");

        // `overrides` on non-`join_group` rejected.
        let mut rules = reference_rules();
        let mut extra = sample_slot(
            10,
            Some(base_instant_skill(100)),
            SlotScheduling::Independent,
            vec![1],
        );
        extra.overrides = Some(SlotOverrides {
            range_offset: 5.0,
            attack_half_angle: None,
        });
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .insert("aux".to_owned(), extra);
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("`overrides` is only allowed"), "{err}");

        // `projectile` mounted on empty `topology.indices` rejected.
        let mut rules = reference_rules();
        {
            let main = rules
                .units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap();
            main.topology.indices.clear();
            main.topology.per_skill = None;
        }
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("empty `topology.indices`"), "{err}");
    }

    #[test]
    fn rejects_delivery_impact_and_effect_matrix_violations() {
        // `gate_production` with `on_hit` rejected.
        let mut rules = reference_rules();
        let mut gp = base_instant_skill(10);
        gp.delivery = SkillDelivery::GateProduction {
            line: ProductionLineSpec {
                unit: "trooper".to_owned(),
                level: ProductionLevel::Fixed(1),
                max_batch: 1,
                max_alive: 1,
                per_time: 1,
                interval: 1.0,
                appear: 0.0,
                frame: ProductionFrame::Parent,
                offsets: vec![ProductionOffset { x: 0.0, y: 0.0 }],
            },
        };
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "bad_gp".to_owned(),
            sample_slot(
                10,
                Some(gp),
                SlotScheduling::TransientPreemptive {
                    preempts: "main".to_owned(),
                },
                vec![1],
            ),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("`gate_production` requires empty `effects.on_hit`"),
            "{err}"
        );

        // `impact.wave` on `projectile` rejected.
        let mut rules = reference_rules();
        let sniper_skill = rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap();
        sniper_skill.impact.splash_radius = 10.0;
        sniper_skill.impact.wave = Some(ImpactWave {
            interval: 0.2,
            step_radius: 5.0,
        });
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("`impact.wave` is only allowed on `instant`"),
            "{err}"
        );

        // `self_destruct` with non-empty `on_hit` rejected.
        let mut rules = reference_rules();
        let mut sd = base_instant_skill(10);
        sd.impact.splash_radius = 12.0;
        sd.effects.on_cast.push(SkillEffectEntry::SelfDestruct {
            explosion: SelfDestructExplosion {
                attack_base: 0,
                amount: ExplosionAmount::Flat { value: 500 },
                friendly_fire: false,
                dead_fire: None,
            },
        });
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "bad_sd".to_owned(),
            sample_slot(10, Some(sd), SlotScheduling::Independent, vec![1]),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("`self_destruct` requires empty `effects.on_hit`"),
            "{err}"
        );

        // `rate_of_main` on main slot rejected.
        let mut rules = reference_rules();
        let mut rom = base_instant_skill(0);
        rom.effects.on_hit = vec![SkillEffectEntry::Damage(DamageEffect {
            amount: DamageAmount::RateOfMain { rate: 1.0 },
            shield_override: None,
            ignites_oil: false,
        })];
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill = Some(rom);
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("rate_of_main"), "{err}");

        // `sweep` on extra slot rejected.
        let mut rules = reference_rules();
        let mut sw = base_instant_skill(100);
        sw.delivery = SkillDelivery::Sweep {
            perpendicular: false,
            length: 40,
            width: 5,
            sweeps: 1,
            damage_times: 2,
            damage_interval: 0.5,
            damage_delay: 0.0,
            hit_caps: Vec::new(),
        };
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "aux".to_owned(),
            sample_slot(10, Some(sw), SlotScheduling::Independent, vec![1]),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(
            err.contains("`sweep` delivery is only allowed on `main`"),
            "{err}"
        );

        // `around_enemy_count` without `transient_preemptive` rejected.
        let mut rules = reference_rules();
        let mut around = base_instant_skill(100);
        around.cadence.gate = Some(CadenceGate::AroundEnemyCount {
            select_radius: 15.0,
            target_count: 1,
        });
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "aux".to_owned(),
            sample_slot(10, Some(around), SlotScheduling::Independent, vec![1]),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("transient_preemptive"), "{err}");

        // `fog` terrain missing `buff` rejected.
        let mut rules = reference_rules();
        let mut fog = base_instant_skill(0);
        fog.impact.splash_radius = 20.0;
        fog.effects.on_hit = vec![SkillEffectEntry::SpawnTerrain(SpawnTerrainEffect {
            kind: SkillTerrainKind::Fog,
            radius: None,
            life_time: None,
            fire_life_time: None,
            rounds: 1,
            buff: None,
        })];
        rules.units.get_mut("sniper").unwrap().skill_slots.insert(
            "bad_fog".to_owned(),
            sample_slot(10, Some(fog), SlotScheduling::Independent, vec![1]),
        );
        let err = validate_pack_skills(&rules).unwrap_err();
        assert!(err.contains("`fog` terrain requires"), "{err}");
    }

    #[test]
    fn validates_fsm_slot_bindings_for_gated_and_locked_slots() {
        let mut rules = reference_rules();
        let mut gated_slot = sample_slot(
            10,
            Some(base_instant_skill(500)),
            SlotScheduling::FsmControlled,
            vec![1],
        );
        gated_slot.initial_state = SlotInitialState::Gated;
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .insert("punch".to_owned(), gated_slot);
        validate_pack_skills(&rules).expect("static skill catalog is valid");

        // 0 bound authorizers -> fail-closed.
        let empty = BehaviorSet::default();
        let err = empty.compile_for_rules(&rules).unwrap_err();
        assert!(
            err.contains("must bind exactly 1 `slot_start_check`"),
            "{err}"
        );

        let make_auth = |id: &str| -> FsmMachineSpec {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "bind": { "kind": "slot", "slot": "punch" },
                "initial": "ready",
                "states": [{ "name": "ready" }],
                "transitions": [{
                    "on": "slot_start_check",
                    "from": ["ready"],
                    "actions": [{ "op": "authorize_slot_start" }]
                }]
            }))
            .expect("valid fsm spec")
        };

        // Exactly 1 authorizer -> succeeds.
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .behaviors
            .push(make_auth("auth_one"));
        BehaviorSet::from_rules(&rules)
            .expect("build")
            .compile_for_rules(&rules)
            .expect("single slot_start_check authorizer passes");

        // 2 authorizers -> fail-closed.
        rules
            .units
            .get_mut("sniper")
            .unwrap()
            .behaviors
            .push(make_auth("auth_two"));
        let err = BehaviorSet::from_rules(&rules)
            .expect("build")
            .compile_for_rules(&rules)
            .unwrap_err();
        assert!(err.contains("found 2"), "{err}");

        // `locked` slot without any bound FSM -> fail-closed.
        let mut rules_locked = reference_rules();
        let mut locked_slot = sample_slot(
            10,
            Some(base_instant_skill(300)),
            SlotScheduling::Independent,
            vec![1],
        );
        locked_slot.initial_state = SlotInitialState::Locked;
        rules_locked
            .units
            .get_mut("sniper")
            .unwrap()
            .skill_slots
            .insert("blade_slot".to_owned(), locked_slot);
        let err = BehaviorSet::default()
            .compile_for_rules(&rules_locked)
            .unwrap_err();
        assert!(err.contains("requires a bound FSM machine"), "{err}");
    }

    #[test]
    fn resolves_unit_skill_slots_deterministically_and_expands_policy_presets() {
        let mut rules = reference_rules();
        {
            let slots = &mut rules.units.get_mut("sniper").unwrap().skill_slots;
            let main = slots.get_mut("main").unwrap();
            main.topology.layout = WeaponLayout::Group;
            main.topology.indices = vec![0, 1];
            main.topology.per_skill = Some(1);
            main.topology.fusillade = Some(true);
            main.topology.allow_same_target = Some(false);

            let mut jg = sample_slot(
                30,
                None,
                SlotScheduling::JoinGroup {
                    target_slot: "main".to_owned(),
                },
                vec![2],
            );
            jg.topology.layout = WeaponLayout::Group;
            jg.topology.per_skill = Some(1);
            jg.topology.fusillade = Some(true);
            jg.topology.allow_same_target = Some(false);
            slots.insert("wing".to_owned(), jg);

            let mut tech_extra = sample_slot(
                10,
                Some(base_instant_skill(100)),
                SlotScheduling::Independent,
                vec![3],
            );
            tech_extra.unlock = SlotUnlock::Tech {
                tech: "long_barrel".to_owned(),
            };
            slots.insert("aa_pod".to_owned(), tech_extra);

            let always_extra = sample_slot(
                20,
                Some(base_instant_skill(200)),
                SlotScheduling::Independent,
                vec![4],
            );
            slots.insert("aux_gun".to_owned(), always_extra);
        }
        validate_pack_skills(&rules).expect("synthetic catalog validates");
        let ids = ResolvedIds::resolve(&rules, None).expect("resolve ids");
        let tech_id = ids.technology_id("sniper", "long_barrel").unwrap();

        // Without tech: main(0), main(1), wing(join_group, order 30), aux_gun(order 20).
        let base_slots = resolve_unit_skill_slots(&rules, &ids, "sniper", &HashSet::new());
        let summary: Vec<(&str, u16, bool)> = base_slots
            .iter()
            .map(|s| (s.slot_id, s.subslot_index, s.joins_main_group))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("main", 0, false),
                ("main", 1, false),
                ("wing", 0, true),
                ("aux_gun", 0, false),
            ]
        );

        // With tech: aa_pod (order 10) sorts before aux_gun (order 20), both after join_group.
        let researched = HashSet::from([tech_id]);
        let tech_slots = resolve_unit_skill_slots(&rules, &ids, "sniper", &researched);
        let summary: Vec<(&str, u16, bool)> = tech_slots
            .iter()
            .map(|s| (s.slot_id, s.subslot_index, s.joins_main_group))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("main", 0, false),
                ("main", 1, false),
                ("wing", 0, true),
                ("aa_pod", 0, false),
                ("aux_gun", 0, false),
            ]
        );

        // Policy preset defaults and explicit sparse patch.
        let main_policy = rules.units["sniper"].skill_slots["main"].effective_policy();
        assert_eq!(
            main_policy.modifiers,
            ResolvedModifierPolicy::from_preset(ModifierPreset::Main)
        );

        let mut patched = sample_slot(
            40,
            Some(base_instant_skill(200)),
            SlotScheduling::Independent,
            vec![5],
        );
        patched.policy = Some(SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                equipment: Some(EquipmentModifierScope::None),
                invert_air: Some(false),
                ..ModifierPolicyPatch::default()
            })),
            ..SlotPolicySpec::default()
        });
        let eff = patched.effective_policy();
        assert_eq!(eff.modifiers.attributes, AttributeChannelScope::Own);
        assert_eq!(eff.modifiers.equipment, EquipmentModifierScope::None);
        assert!(!eff.modifiers.invert_air);

        // Main-channel presets expand deterministically.
        let corrected = ResolvedModifierPolicy::from_preset(ModifierPreset::MainCorrected);
        assert_eq!(corrected.hit_callbacks, HitCallbackScope::CorrectedMain);
        assert_eq!(corrected.skill_effects, SkillEffectScope::Main);
        let shared = ResolvedModifierPolicy::from_preset(ModifierPreset::MainCorrectedShared);
        assert_eq!(shared.hit_callbacks, HitCallbackScope::CorrectedMain);
        assert_eq!(shared.skill_effects, SkillEffectScope::MainAndExtra);
    }
}
