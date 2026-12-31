//! Inline `ModPack` v2 weapon/skill pipelines and host `skill_slots` contracts.
//!
//! Implements the schema, preset resolution, deterministic slot expansion, and
//! fail-closed static validation specified in `docs/spec/modpack/skills.md`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::pack_rules::{
    AttackTargets, AttackTiming, BuffSpec, DeadFire, ExplosionDamage, PackRules, ResolvedIds,
    StructureSpec, SweepHitCap, TerrainKind, TerrainSpec, UnitSpec, WeaponArc, WeaponMount,
};

#[path = "skills_wire.rs"]
mod wire;

pub use wire::{
    AuthorWeaponSpec, DamageShorthand, DeliveryOrMain, MountsSpec, RangeSpec, TimingOrMain,
};
pub(crate) use wire::{
    TechSpecWire, VariantSpecWire, deserialize_named_map, expand_structure_weapons,
    expand_unit_weapons, project_structure_weapons, project_unit_weapons,
};

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(crate) fn is_true(value: &bool) -> bool {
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
pub(crate) fn is_zero_f64(value: &f64) -> bool {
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

pub(crate) const fn default_true() -> bool {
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

/// Validates a canonical `skills.md` identifier (`^[a-z][a-z0-9_]{0,63}$`),
/// excluding YAML reserved boolean/null literals (`true`, `false`, `null`).
#[must_use]
pub fn is_valid_skill_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        && !matches!(slug, "true" | "false" | "null")
}

// ============================================================================
// SkillSpec (flattened inline weapon skill definition)
// ============================================================================

/// Flattened static weapon/skill specification attached to a [`SkillSlotSpec`].
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "weapon targeting and impact flags are independent catalog properties"
)]
pub struct SkillSpec {
    pub targets: AttackTargets,
    pub min_range: f64,
    pub range: f64,
    pub attack_half_angle: f64,
    pub lock_target: bool,
    pub quick_switch_target: bool,
    pub melee: bool,
    pub crosses_shields: bool,
    pub extra_shield_range: f64,
    pub timing: AttackTiming,
    pub delivery: SkillDelivery,
    pub origin: ImpactOrigin,
    pub splash_radius: f64,
    pub windup_interrupt: WindupInterrupt,
    pub retained_reaches_stealth: bool,
    pub shield_blocks_center: bool,
    pub wave: Option<ImpactWave>,
    /// Optional per-cycle damage multiplier table indexed by the attacking
    /// member's 0-based `attack_count` (clamped to the last entry).
    pub damage_multipliers: Vec<f64>,
    pub on_cast: Vec<SkillEffectEntry>,
    pub on_hit: Vec<SkillEffectEntry>,
}

impl SkillSpec {
    /// Returns the single `on_hit` damage effect, if declared.
    #[must_use]
    pub fn damage_effect(&self) -> Option<&DamageEffect> {
        self.on_hit.iter().find_map(|entry| match entry {
            SkillEffectEntry::Damage(dmg) => Some(dmg),
            _ => None,
        })
    }

    /// Returns the single direct `on_hit` buff effect, if declared.
    #[must_use]
    pub fn direct_buff_effect(&self) -> Option<&BuffSpec> {
        self.on_hit.iter().find_map(|entry| match entry {
            SkillEffectEntry::ApplyBuff { buff } => Some(buff),
            _ => None,
        })
    }

    /// Returns the single `on_hit` terrain spawn effect, if declared.
    #[must_use]
    pub fn terrain_effect(&self) -> Option<&SpawnTerrainEffect> {
        self.on_hit.iter().find_map(|entry| match entry {
            SkillEffectEntry::SpawnTerrain(terrain) => Some(terrain),
            _ => None,
        })
    }

    /// Returns the `on_cast` self-destruct explosion block, if declared.
    #[must_use]
    pub fn self_destruct_effect(&self) -> Option<&SelfDestructExplosion> {
        self.on_cast.iter().find_map(|entry| match entry {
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
        self.on_cast
            .iter()
            .chain(self.on_hit.iter())
            .filter_map(|entry| match entry {
                SkillEffectEntry::ApplyBuff { buff } => Some(buff),
                SkillEffectEntry::SpawnTerrain(terrain) => terrain.buff.as_ref(),
                _ => None,
            })
    }
}

/// Physical delivery mechanism carrying a skill's attack to its impact point.
///
/// Unit deliveries (`instant`, `laser`) serialize as strings and accept either
/// strings or `{"type": ...}` objects on deserialization.
#[derive(Debug, Clone, PartialEq)]
pub enum SkillDelivery {
    Projectile {
        count: u32,
        release_interval: f64,
        speed: f64,
        target_offset_radius: f64,
        evenly_allocate_targets: bool,
        extra_search_range: f64,
        pre_flight_height: f64,
        simulated_motion: bool,
        interceptible: bool,
        max_life: i64,
        projectile_strength: i32,
    },
    Instant,
    Laser,
    ControlBeam {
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

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum SkillDeliveryTagged {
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
    Laser,
    ControlBeam {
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

impl Serialize for SkillDelivery {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Instant => serializer.serialize_str("instant"),
            Self::Laser => serializer.serialize_str("laser"),
            Self::Projectile {
                count,
                release_interval,
                speed,
                target_offset_radius,
                evenly_allocate_targets,
                extra_search_range,
                pre_flight_height,
                simulated_motion,
                interceptible,
                max_life,
                projectile_strength,
            } => SkillDeliveryTagged::Projectile {
                count: *count,
                release_interval: *release_interval,
                speed: *speed,
                target_offset_radius: *target_offset_radius,
                evenly_allocate_targets: *evenly_allocate_targets,
                extra_search_range: *extra_search_range,
                pre_flight_height: *pre_flight_height,
                simulated_motion: *simulated_motion,
                interceptible: *interceptible,
                max_life: *max_life,
                projectile_strength: *projectile_strength,
            }
            .serialize(serializer),
            Self::ControlBeam { keeps_buffs } => SkillDeliveryTagged::ControlBeam {
                keeps_buffs: keeps_buffs.clone(),
            }
            .serialize(serializer),
            Self::Sweep {
                perpendicular,
                length,
                width,
                sweeps,
                damage_times,
                damage_interval,
                damage_delay,
                hit_caps,
            } => SkillDeliveryTagged::Sweep {
                perpendicular: *perpendicular,
                length: *length,
                width: *width,
                sweeps: *sweeps,
                damage_times: *damage_times,
                damage_interval: *damage_interval,
                damage_delay: *damage_delay,
                hit_caps: hit_caps.clone(),
            }
            .serialize(serializer),
            Self::GateProduction { line } => {
                SkillDeliveryTagged::GateProduction { line: line.clone() }.serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for SkillDelivery {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Some(s) = value.as_str() {
            return match s {
                "instant" => Ok(Self::Instant),
                "laser" => Ok(Self::Laser),
                other => Err(de::Error::custom(format!(
                    "invalid string delivery {other:?}: expected \"instant\", \"laser\", or a tagged delivery object"
                ))),
            };
        }
        let tagged: SkillDeliveryTagged =
            serde_json::from_value(value).map_err(de::Error::custom)?;
        Ok(match tagged {
            SkillDeliveryTagged::Projectile {
                count,
                release_interval,
                speed,
                target_offset_radius,
                evenly_allocate_targets,
                extra_search_range,
                pre_flight_height,
                simulated_motion,
                interceptible,
                max_life,
                projectile_strength,
            } => Self::Projectile {
                count,
                release_interval,
                speed,
                target_offset_radius,
                evenly_allocate_targets,
                extra_search_range,
                pre_flight_height,
                simulated_motion,
                interceptible,
                max_life,
                projectile_strength,
            },
            SkillDeliveryTagged::Instant => Self::Instant,
            SkillDeliveryTagged::Laser => Self::Laser,
            SkillDeliveryTagged::ControlBeam { keeps_buffs } => Self::ControlBeam { keeps_buffs },
            SkillDeliveryTagged::Sweep {
                perpendicular,
                length,
                width,
                sweeps,
                damage_times,
                damage_interval,
                damage_delay,
                hit_caps,
            } => Self::Sweep {
                perpendicular,
                length,
                width,
                sweeps,
                damage_times,
                damage_interval,
                damage_delay,
                hit_caps,
            },
            SkillDeliveryTagged::GateProduction { line } => Self::GateProduction { line },
        })
    }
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
pub(crate) fn is_default_impact_origin(value: &ImpactOrigin) -> bool {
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
pub(crate) fn is_default_windup_interrupt(value: &WindupInterrupt) -> bool {
    *value == WindupInterrupt::TargetAndAngle
}

/// Expanding wave parameters on an `instant` impact.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactWave {
    pub interval: f64,
    pub step_radius: f64,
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

impl SkillTerrainKind {
    /// Converts this weapon terrain kind to the shared [`TerrainKind`].
    #[must_use]
    pub const fn to_terrain_kind(self) -> TerrainKind {
        match self {
            Self::Fire => TerrainKind::Fire,
            Self::Oil => TerrainKind::Oil,
            Self::Fog => TerrainKind::Fog,
            Self::Acid => TerrainKind::Acid,
        }
    }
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

impl SpawnTerrainEffect {
    /// Validates and compiles this weapon terrain effect into a shared
    /// single-round [`TerrainSpec`].
    ///
    /// # Errors
    ///
    /// Returns an error if radius, duration, `rounds`, oil `fire_life_time`
    /// quantization, or required kind-specific fields fail validation.
    pub fn to_terrain_spec(&self, default_splash: f64, ctx: &str) -> Result<TerrainSpec, String> {
        let radius = match self.radius {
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
        if self.rounds != 1 {
            return Err(format!(
                "{ctx}: `spawn_terrain.rounds` must be 1 (unit weapons cannot persist terrain across rounds, got {})",
                self.rounds
            ));
        }
        match self.kind {
            SkillTerrainKind::Fire => {
                if self.life_time.is_none() {
                    return Err(format!("{ctx}: `fire` terrain requires `life_time`"));
                }
            }
            SkillTerrainKind::Oil => {
                if self.fire_life_time.is_none() {
                    return Err(format!("{ctx}: `oil` terrain requires `fire_life_time`"));
                }
                if self.buff.is_none() {
                    return Err(format!("{ctx}: `oil` terrain requires `buff`"));
                }
            }
            SkillTerrainKind::Fog => {
                if self.buff.is_none() {
                    return Err(format!("{ctx}: `fog` terrain requires `buff`"));
                }
            }
            SkillTerrainKind::Acid => {}
        }
        TerrainSpec::validate_and_compile(
            &format!("{ctx}.spawn_terrain"),
            self.kind.to_terrain_kind(),
            radius,
            self.life_time,
            self.fire_life_time,
            self.rounds,
            1,
            0.0,
            self.buff.as_ref(),
        )
    }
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
// Host Mounting: Skill Slots (rules/entities/{units,structures}/*.yaml)
// ============================================================================

/// Slot role within its host (`"main"` or `"extra"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSlotRole {
    Main,
    Extra,
}

/// Unlock condition for a skill slot (`"always"`, `{"tech": "<tech_slug>"}`,
/// or `{"variant": "<variant_slug>"}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SlotUnlock {
    #[default]
    Always,
    Tech {
        tech: String,
    },
    Variant {
        variant: String,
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
            Self::Tech { tech } => Some(tech.as_str()),
            Self::Always | Self::Variant { .. } => None,
        }
    }

    #[must_use]
    pub fn variant_slug(&self) -> Option<&str> {
        match self {
            Self::Variant { variant } => Some(variant.as_str()),
            Self::Always | Self::Tech { .. } => None,
        }
    }
}

impl Serialize for SlotUnlock {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct TechUnlock<'a> {
            tech: &'a str,
        }
        #[derive(Serialize)]
        struct VariantUnlock<'a> {
            variant: &'a str,
        }
        match self {
            Self::Always => serializer.serialize_str("always"),
            Self::Tech { tech } => TechUnlock { tech }.serialize(serializer),
            Self::Variant { variant } => VariantUnlock { variant }.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SlotUnlock {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = SlotUnlock;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "\"always\", {\"tech\": \"<tech_slug>\"}, or {\"variant\": \"<variant_slug>\"}",
                )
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
                let mut variant: Option<String> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "tech" => {
                            if tech.is_some() {
                                return Err(de::Error::duplicate_field("tech"));
                            }
                            tech = Some(map.next_value()?);
                        }
                        "variant" => {
                            if variant.is_some() {
                                return Err(de::Error::duplicate_field("variant"));
                            }
                            variant = Some(map.next_value()?);
                        }
                        _ => return Err(de::Error::unknown_field(&key, &["tech", "variant"])),
                    }
                }
                match (tech, variant) {
                    (Some(tech), None) => Ok(SlotUnlock::Tech { tech }),
                    (None, Some(variant)) => Ok(SlotUnlock::Variant { variant }),
                    (Some(_), Some(_)) => Err(de::Error::custom(
                        "unlock object cannot specify both `tech` and `variant`",
                    )),
                    (None, None) => Err(de::Error::custom(
                        "unlock object must specify either `tech` or `variant`",
                    )),
                }
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Cross-slot macro scheduling strategy (always serialized as a `snake_case` string).
///
/// The host's primary slot is fixed to `"main"`, so `join_group` and
/// `transient_preemptive` always bind to `"main"` without redundant slot refs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotScheduling {
    Primary,
    Independent,
    JoinGroup,
    TransientPreemptive,
    FsmControlled,
}

/// Group firing coordination policy (orthogonal to targeting).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupFiringPolicy {
    /// Non-core members start once any group member is attacking, then time independently.
    Each,
    /// Core member paces all blows; siblings fire synchronously when a valid target exists.
    Fusillade,
    /// Two-member turn-taking: core yields turn to secondary after `fire_delay` seconds.
    Alternating { fire_delay: f64 },
}

/// Group sibling target-selection policy (orthogonal to firing cadence).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupTargetingPolicy {
    /// Members prefer distinct targets, optionally falling back to a shared target.
    Spread {
        #[serde(default)]
        allow_same_target: bool,
    },
    /// Secondary member searches within `search_range` metres of the main lock (same domain),
    /// falling back to the main lock when no distinct candidate qualifies.
    AroundMainTarget { search_range: f64 },
}

/// Declarative group coordination policy separating firing cadence from targeting.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupPolicySpec {
    pub firing: GroupFiringPolicy,
    pub targeting: GroupTargetingPolicy,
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

/// Direct-attribute modifier group of a weapon slot, selected by each
/// modifier effect's `skill_scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierGroup {
    Main,
    Extra,
    Isolated,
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
    pub group: Option<ModifierGroup>,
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
    pub group: ModifierGroup,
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
                group: ModifierGroup::Main,
                skill_effects: SkillEffectScope::Main,
                hit_callbacks: HitCallbackScope::Main,
                range_channel: RangeChannelScope::Main,
                invert_air: true,
            },
            ModifierPreset::MainCorrected => Self {
                group: ModifierGroup::Main,
                skill_effects: SkillEffectScope::Main,
                hit_callbacks: HitCallbackScope::CorrectedMain,
                range_channel: RangeChannelScope::Main,
                invert_air: true,
            },
            ModifierPreset::MainCorrectedShared => Self {
                group: ModifierGroup::Main,
                skill_effects: SkillEffectScope::MainAndExtra,
                hit_callbacks: HitCallbackScope::CorrectedMain,
                range_channel: RangeChannelScope::Main,
                invert_air: true,
            },
            ModifierPreset::Extra => Self {
                group: ModifierGroup::Extra,
                skill_effects: SkillEffectScope::Extra,
                hit_callbacks: HitCallbackScope::Extra,
                range_channel: RangeChannelScope::Extra,
                invert_air: true,
            },
            ModifierPreset::Isolated => Self {
                group: ModifierGroup::Isolated,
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
            group: match patch.group {
                Some(v) => v,
                None => self.group,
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

/// Sparse slot policy block for modifier-callback/effect routing overrides.
///
/// Range source is declared directly on the weapon via `range: {"main_plus": N}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotPolicySpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<ModifierPolicySpec>,
}

impl SlotPolicySpec {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.modifiers.is_none()
    }
}

/// Fully resolved slot policy after filling role/scheduling defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSlotPolicy {
    pub modifiers: ResolvedModifierPolicy,
    pub range_source: RangeSource,
}

/// One normalized skill slot on a unit or fortification host.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillSlotSpec {
    pub order: i32,
    pub unlock: SlotUnlock,
    pub initially_locked: bool,
    pub deferred_on_travel: bool,
    pub scheduling: SlotScheduling,
    pub topology: SlotTopology,
    pub range_source: RangeSource,
    pub group: Option<GroupPolicySpec>,
    pub overrides: Option<SlotOverrides>,
    /// Direct-attribute modifier group override (`main`, `extra`, or `isolated`).
    /// Defaults to `main` for primary / `join_group` slots and `extra` for other slots.
    pub modifier_group: Option<ModifierGroup>,
    pub policy: Option<SlotPolicySpec>,
    /// Inline skill specification; required unless `scheduling` is `join_group`,
    /// in which case it must be omitted (inheriting the host's `main` skill).
    pub skill: Option<SkillSpec>,
}

impl Serialize for SkillSlotSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AuthorWeaponSpec::from_slot(self, wire::WeaponOrigin::ExplicitSlot, false)
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SkillSlotSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let author = AuthorWeaponSpec::deserialize(deserializer)?;
        author
            .expand("<slot>", wire::WeaponOrigin::ExplicitSlot, None, true, None)
            .map_err(de::Error::custom)
    }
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
        matches!(self.scheduling, SlotScheduling::JoinGroup)
    }

    /// Effective group coordination policy if declared explicitly or implied by
    /// `topology.layout == WeaponLayout::Group`.
    #[must_use]
    pub fn effective_group_policy(&self) -> Option<GroupPolicySpec> {
        if let Some(group) = self.group {
            return Some(group);
        }
        (self.topology.layout == WeaponLayout::Group).then(|| GroupPolicySpec {
            firing: if self.topology.fusillade == Some(true) {
                GroupFiringPolicy::Fusillade
            } else {
                GroupFiringPolicy::Each
            },
            targeting: GroupTargetingPolicy::Spread {
                allow_same_target: self.topology.allow_same_target.unwrap_or(false),
            },
        })
    }

    /// Resolves `policy`, `modifier_group`, and `range_source` with role/scheduling defaults applied.
    #[must_use]
    pub fn effective_policy(&self) -> ResolvedSlotPolicy {
        let default_preset = if self.role() == SkillSlotRole::Main || self.joins_main_group() {
            ModifierPreset::Main
        } else {
            ModifierPreset::Extra
        };
        let mut modifiers = match self.policy.as_ref().and_then(|p| p.modifiers) {
            None => ResolvedModifierPolicy::from_preset(default_preset),
            Some(ModifierPolicySpec::Preset(preset)) => ResolvedModifierPolicy::from_preset(preset),
            Some(ModifierPolicySpec::Explicit(patch)) => {
                ResolvedModifierPolicy::from_preset(default_preset).apply_patch(patch)
            }
        };
        if let Some(group) = self.modifier_group {
            modifiers.group = group;
        }
        ResolvedSlotPolicy {
            modifiers,
            range_source: self.range_source,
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
/// Order: main slot subslots -> all unlocked extra and `join_group` slots in
/// ascending declaration `order`, matching runtime MCFR skill slot indices.
#[must_use]
pub fn resolve_unit_skill_slots<'a, S: std::hash::BuildHasher>(
    rules: &'a PackRules,
    ids: &ResolvedIds,
    unit_slug: &str,
    researched_techs: &HashSet<i32, S>,
) -> Vec<ResolvedSkillSlot<'a>> {
    let no_variants: HashSet<i32> = HashSet::new();
    resolve_unit_skill_slots_with_variants(rules, ids, unit_slug, researched_techs, &no_variants)
}

/// Resolves the deterministic runtime skill slot table for `unit_slug` under
/// researched technology IDs `researched_techs` and active variant IDs
/// `active_variants`.
#[must_use]
pub fn resolve_unit_skill_slots_with_variants<
    'a,
    S1: std::hash::BuildHasher,
    S2: std::hash::BuildHasher,
>(
    rules: &'a PackRules,
    ids: &ResolvedIds,
    unit_slug: &str,
    researched_techs: &HashSet<i32, S1>,
    active_variants: &HashSet<i32, S2>,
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
            SlotUnlock::Variant { variant } => {
                let variant_id = ids.variant_id(unit_slug, variant)?;
                let emp_immune = unit.variants.get(variant).is_some_and(|v| v.emp_immune);
                active_variants
                    .contains(&variant_id)
                    .then_some(UnlockedExtra {
                        slot_id: slot_id.as_str(),
                        slot_spec: slot,
                        tech_slug: Some(variant.as_str()),
                        tech_id: Some(variant_id),
                        emp_immune,
                    })
            }
        })
        .collect();
    unlocked_extras.sort_by_key(|extra| extra.slot_spec.order);

    for extra in unlocked_extras {
        if extra.slot_spec.joins_main_group() {
            if let Some(skill) = main_skill {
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
        } else if let Some(skill) = extra.slot_spec.skill.as_ref() {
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
fn validate_skill_spec(
    ctx: &str,
    skill: &SkillSpec,
    range_source: RangeSource,
    rules: &PackRules,
) -> Result<(), String> {
    let is_gate_prod = matches!(skill.delivery, SkillDelivery::GateProduction { .. });
    if !is_gate_prod && !skill.targets.ground && !skill.targets.air {
        return Err(format!("{ctx}: `targets` cannot be \"none\""));
    }
    check_non_neg(skill.min_range, ctx, "min_range")?;
    match range_source {
        RangeSource::Own => {
            check_non_neg(skill.range, ctx, "range")?;
            if skill.min_range > skill.range {
                return Err(format!(
                    "{ctx}: `min_range` ({}) exceeds `range` ({})",
                    skill.min_range, skill.range
                ));
            }
        }
        RangeSource::MainPlusOffset { offset } => {
            check_finite(offset, ctx, "range.main_plus")?;
        }
    }
    check_non_neg(skill.attack_half_angle, ctx, "attack_half_angle")?;
    if skill.attack_half_angle > 360.0 {
        return Err(format!(
            "{ctx}: `attack_half_angle` ({}) exceeds 360",
            skill.attack_half_angle
        ));
    }
    check_non_neg(skill.extra_shield_range, ctx, "extra_shield_range")?;

    let tm = &skill.timing;
    check_non_neg(tm.interval, ctx, "timing.interval")?;
    check_non_neg(tm.interval_offset, ctx, "timing.interval_offset")?;
    check_non_neg(tm.prepare, ctx, "timing.prepare")?;
    check_non_neg(tm.attack_point, ctx, "timing.attack_point")?;
    check_non_neg(tm.backswing, ctx, "timing.backswing")?;
    check_non_neg(tm.cooling, ctx, "timing.cooling")?;
    let allows_zero_interval = is_gate_prod
        || (matches!(skill.delivery, SkillDelivery::Instant) && skill.is_self_destruct());
    if !allows_zero_interval && tm.interval <= 0.0 {
        return Err(format!("{ctx}: `timing.interval` must be > 0"));
    }

    for &m in &skill.damage_multipliers {
        check_pos(m, ctx, "damage_multipliers[]")?;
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
        SkillDelivery::Laser => {
            if skill.damage_multipliers.is_empty() {
                return Err(format!(
                    "{ctx}: `laser` delivery requires non-empty `damage_multipliers`"
                ));
            }
            if skill.damage_effect().is_none() {
                return Err(format!("{ctx}: `laser` delivery requires `on_hit` damage"));
            }
        }
        SkillDelivery::ControlBeam { keeps_buffs } => {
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
            if !skill.on_hit.is_empty() {
                return Err(format!("{ctx}: `gate_production` requires empty `on_hit`"));
            }
            let Some(target) = rules.units.get(&line.unit) else {
                return Err(format!(
                    "{ctx}: `gate_production.line.unit` references unknown unit {:?}",
                    line.unit
                ));
            };
            crate::pack_rules::validate_production_level(
                line.level,
                &line.unit,
                target.max_level,
                &format!("{ctx}.gate_production.line"),
            )?;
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

    check_non_neg(skill.splash_radius, ctx, "splash_radius")?;
    if let Some(wave) = skill.wave {
        if !matches!(skill.delivery, SkillDelivery::Instant) {
            return Err(format!(
                "{ctx}: `wave` is only allowed on `instant` delivery"
            ));
        }
        if skill.splash_radius <= 0.0 {
            return Err(format!("{ctx}: `wave` requires `splash_radius > 0`"));
        }
        check_pos(wave.interval, ctx, "wave.interval")?;
        check_pos(wave.step_radius, ctx, "wave.step_radius")?;
    }

    // Validate effects per phase.
    let mut self_destruct_count = 0usize;
    for entry in &skill.on_cast {
        match entry {
            SkillEffectEntry::Damage(_) => {
                return Err(format!(
                    "{ctx}: `damage` effect is only allowed in `on_hit`"
                ));
            }
            SkillEffectEntry::ApplyBuff { buff } => validate_buff(buff, ctx)?,
            SkillEffectEntry::SpawnTerrain(terrain) => {
                validate_terrain(terrain, skill.splash_radius, ctx)?;
            }
            SkillEffectEntry::SelfDestruct { explosion } => {
                self_destruct_count += 1;
                if !matches!(skill.delivery, SkillDelivery::Instant) {
                    return Err(format!(
                        "{ctx}: `self_destruct` requires `delivery = \"instant\"`"
                    ));
                }
                if skill.splash_radius <= 0.0 {
                    return Err(format!(
                        "{ctx}: `self_destruct` requires `splash_radius > 0`"
                    ));
                }
                if !skill.on_hit.is_empty() {
                    return Err(format!("{ctx}: `self_destruct` requires empty `on_hit`"));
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
    for entry in &skill.on_hit {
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
                validate_terrain(terrain, skill.splash_radius, ctx)?;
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
            "{ctx}: `on_hit` allows at most one damage, one apply_buff, and one spawn_terrain"
        ));
    }
    Ok(())
}

fn validate_terrain(
    terrain: &SpawnTerrainEffect,
    default_splash: f64,
    ctx: &str,
) -> Result<(), String> {
    if let Some(buff) = &terrain.buff {
        validate_buff(buff, ctx)?;
    }
    let _ = terrain.to_terrain_spec(default_splash, ctx)?;
    Ok(())
}

fn validate_group_policy(group: &GroupPolicySpec, ctx: &str) -> Result<(), String> {
    if let GroupFiringPolicy::Alternating { fire_delay } = group.firing {
        check_non_neg(fire_delay, ctx, "group.firing.fire_delay")?;
    }
    if let GroupTargetingPolicy::AroundMainTarget { search_range } = group.targeting {
        check_non_neg(search_range, ctx, "group.targeting.search_range")?;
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

/// Validates every unit's inline `skill_slots` and every fortification's
/// inline `skill_slots`.
///
/// # Errors
///
/// Returns an error naming the first violated invariant from
/// `docs/spec/modpack/skills.md`.
#[allow(clippy::too_many_lines)]
pub fn validate_pack_skills(rules: &PackRules) -> Result<(), String> {
    for (unit_slug, unit) in &rules.units {
        validate_unit_slots(unit_slug, unit, rules)?;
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
                "unit {unit_slug:?} slot {slot_id:?}: duplicate weapon slot order {}",
                slot.order
            ));
        }
        if slot.role() == SkillSlotRole::Main {
            if slot_id != "main" {
                return Err(format!(
                    "unit {unit_slug:?} slot {slot_id:?}: primary weapon slot must be named \"main\""
                ));
            }
            if main_slot_id.replace(slot_id.as_str()).is_some() {
                return Err(format!(
                    "unit {unit_slug:?}: declared more than one `scheduling = \"primary\"` slot"
                ));
            }
        }
    }
    let Some(main_id) = main_slot_id else {
        return Err(format!(
            "unit {unit_slug:?}: missing required `scheduling = \"primary\"` main weapon"
        ));
    };
    let main_slot = &unit.skill_slots[main_id];
    let main_skill = main_slot.skill.as_ref().ok_or_else(|| {
        format!("unit {unit_slug:?} slot {main_id:?}: `main` slot must declare weapon skill")
    })?;

    let mut alternating_bound = false;
    let mut total_subslots = 0usize;
    for (slot_id, slot) in &unit.skill_slots {
        let ctx = format!("unit {unit_slug:?} slot {slot_id:?}");
        let skill = if slot.scheduling == SlotScheduling::JoinGroup {
            if slot.skill.is_some() {
                return Err(format!(
                    "{ctx}: `join_group` slot must omit inline skill (inherits \"main\")"
                ));
            }
            main_skill
        } else {
            let inline = slot
                .skill
                .as_ref()
                .ok_or_else(|| format!("{ctx}: non-join_group slot must declare inline skill"))?;
            validate_skill_spec(&ctx, inline, slot.range_source, rules)?;
            inline
        };

        validate_topology(&slot.topology, &ctx)?;
        if let Some(group) = &slot.group {
            validate_group_policy(group, &ctx)?;
            if !slot.joins_main_group() && slot.topology.layout != WeaponLayout::Group {
                return Err(format!(
                    "{ctx}: `group` policy is only allowed on `group` layout or `join_group` slots"
                ));
            }
        }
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
                "{ctx}: `projectile` delivery cannot mount on empty `mounts`"
            ));
        }
        if matches!(skill.delivery, SkillDelivery::GateProduction { .. })
            && slot.scheduling != SlotScheduling::TransientPreemptive
        {
            return Err(format!(
                "{ctx}: `gate_production` delivery requires `scheduling = \"transient_preemptive\"`"
            ));
        }

        let policy = slot.effective_policy();
        if let RangeSource::MainPlusOffset { offset } = policy.range_source {
            check_finite(offset, &ctx, "range.main_plus")?;
            if slot.role() == SkillSlotRole::Main || slot.joins_main_group() {
                return Err(format!(
                    "{ctx}: `range.main_plus` on `range_source` is only allowed on non-join_group extra slots"
                ));
            }
        }
        if let Some(ov) = &slot.overrides {
            if !slot.joins_main_group() {
                return Err(format!(
                    "{ctx}: `overrides` is only allowed on `scheduling = \"join_group\"`"
                ));
            }
            check_finite(ov.range_offset, &ctx, "range.main_plus")?;
            if let Some(angle) = ov.attack_half_angle {
                check_non_neg(angle, &ctx, "attack_half_angle")?;
                if angle > 360.0 {
                    return Err(format!("{ctx}: `attack_half_angle` ({angle}) exceeds 360"));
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

        match slot.role() {
            SkillSlotRole::Main => {
                if !slot.unlock.is_always() {
                    return Err(format!(
                        "{ctx}: `main` slot must have `unlock = \"always\"`"
                    ));
                }
                if slot.initially_locked {
                    return Err(format!("{ctx}: `main` slot cannot set `initially_locked`"));
                }
                if slot.deferred_on_travel {
                    return Err(format!(
                        "{ctx}: `main` slot cannot set `deferred_on_travel`"
                    ));
                }
                if skill.rate_of_main().is_some() {
                    return Err(format!(
                        "{ctx}: `main` slot cannot use `rate_of_main` damage"
                    ));
                }
            }
            SkillSlotRole::Extra => {
                match &slot.unlock {
                    SlotUnlock::Always => {}
                    SlotUnlock::Tech { tech } => {
                        if !unit.technologies.contains_key(tech) {
                            return Err(format!(
                                "{ctx}: `unlock.tech` references unknown tech {unit_slug}.{tech}"
                            ));
                        }
                    }
                    SlotUnlock::Variant { variant } => {
                        if !unit.variants.contains_key(variant) {
                            return Err(format!(
                                "{ctx}: `unlock.variant` references unknown variant {unit_slug}.{variant}"
                            ));
                        }
                    }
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

        match slot.scheduling {
            SlotScheduling::Primary
            | SlotScheduling::Independent
            | SlotScheduling::FsmControlled
            | SlotScheduling::TransientPreemptive => {}
            SlotScheduling::JoinGroup => {
                if slot.deferred_on_travel {
                    return Err(format!(
                        "{ctx}: `join_group` slot does not support `deferred_on_travel`"
                    ));
                }
                if slot.initially_locked {
                    return Err(format!(
                        "{ctx}: `join_group` slot cannot set `initially_locked`"
                    ));
                }
                if slot.topology.indices.is_empty() {
                    return Err(format!(
                        "{ctx}: `join_group` slot requires non-empty `mounts`"
                    ));
                }
                if slot.topology.effective_per_skill() != main_slot.topology.effective_per_skill() {
                    return Err(format!(
                        "{ctx}: `join_group` mounts `per_skill` must match main slot"
                    ));
                }
                match main_slot.topology.layout {
                    WeaponLayout::Group => {
                        if slot.topology.layout != WeaponLayout::Group
                            || slot.topology.fusillade != main_slot.topology.fusillade
                            || slot.topology.allow_same_target
                                != main_slot.topology.allow_same_target
                        {
                            return Err(format!(
                                "{ctx}: `join_group` mounts (`layout`/`per_skill`/`fusillade`/`allow_same_target`) must match main slot"
                            ));
                        }
                    }
                    WeaponLayout::Single => {
                        let Some(group) = &slot.group else {
                            return Err(format!(
                                "{ctx}: `join_group` extending a `single` main slot requires an explicit `group` policy"
                            ));
                        };
                        if matches!(group.firing, GroupFiringPolicy::Alternating { .. }) {
                            if slot.topology.subslot_count() != 1
                                || main_slot.topology.subslot_count() != 1
                            {
                                return Err(format!(
                                    "{ctx}: `alternating` group requires exactly 1 core member and 1 joined member"
                                ));
                            }
                            if alternating_bound {
                                return Err(format!(
                                    "{ctx}: main slot cannot bind more than one `alternating` join_group slot"
                                ));
                            }
                            alternating_bound = true;
                        }
                    }
                    WeaponLayout::Standalone => {
                        return Err(format!(
                            "{ctx}: `join_group` cannot extend a `standalone` main slot"
                        ));
                    }
                }
                if !matches!(
                    policy.modifiers.hit_callbacks,
                    HitCallbackScope::Main | HitCallbackScope::CorrectedMain
                ) {
                    return Err(format!(
                        "{ctx}: `join_group` slot requires main hit callbacks"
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
        if slot.role() != SkillSlotRole::Main || slot_id != "main" {
            return Err(format!(
                "{sctx}: structures only allow primary slot \"main\""
            ));
        }
        if !slot.unlock.is_always() || slot.initially_locked || slot.deferred_on_travel {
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
            .ok_or_else(|| format!("{sctx}: structure slot must declare weapon skill"))?;
        validate_skill_spec(&sctx, skill, slot.range_source, rules)?;
        let tm = &skill.timing;
        if tm.prepare != 0.0 || tm.attack_point != 0.0 || tm.backswing != 0.0 || tm.cooling != 0.0 {
            return Err(format!(
                "{sctx}: structure skill requires zero prepare/attack_point/backswing/cooling"
            ));
        }
        if skill.wave.is_some() || skill.is_self_destruct() {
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
#[path = "skills_tests.rs"]
mod tests;
