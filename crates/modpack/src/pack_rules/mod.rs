//! Clean-room `ModPack` v2 rules schema, decimal-to-Q32 quantization,
//! compatibility ID/alias maps, and deterministic ID synthesis.
//!
//! Implements the runtime rules schema specified in `docs/spec/modpack/pack.md`,
//! `docs/spec/modpack/unit.md`, and `docs/spec/modpack/skills.md`.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::behaviors::BehaviorTemplate;
use crate::skills::is_valid_skill_slug;

mod compat;
mod effects;
mod entities;
mod modes;
#[cfg(test)]
mod perks_variants_tests;
mod tactics;
#[cfg(test)]
mod tests;
mod world;

pub use compat::*;
pub use effects::*;
pub use entities::*;
pub use modes::*;
pub use tactics::*;
pub use world::*;

/// Parses a canonical `<unit>.<variant>` variant reference.
///
/// Both segments must be valid entity slugs and no extra `.` separators are
/// permitted.
#[must_use]
pub fn parse_variant_ref(raw: &str) -> Option<(&str, &str)> {
    let (unit, variant) = raw.split_once('.')?;
    if variant.contains('.') || !is_valid_skill_slug(unit) || !is_valid_skill_slug(variant) {
        return None;
    }
    Some((unit, variant))
}

/// Formats a canonical `<unit>.<variant>` variant reference.
#[must_use]
pub fn format_variant_ref(unit: &str, variant: &str) -> String {
    format!("{unit}.{variant}")
}

/// Current supported `ModPack` rules schema version.
pub const PACK_RULES_SCHEMA_VERSION: u32 = 2;

/// `2^32` as exact IEEE-754 `f64` for Q32.32 scaling.
const Q32_SCALE: f64 = 4_294_967_296.0;

/// Maximum magnitude in Q32.32 that fits safely in `i64`.
const Q32_MAX_ABS: f64 = 2_147_483_647.0;

// ============================================================================
// Serde helpers
// ============================================================================

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_false(v: &bool) -> bool {
    !*v
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_true(v: &bool) -> bool {
    *v
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_one_f64(v: &f64) -> bool {
    (*v - 1.0).abs() == 0.0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
pub(super) fn is_one_u32(v: &u32) -> bool {
    *v == 1
}

pub(super) const fn default_true() -> bool {
    true
}

pub(super) const fn default_one_u32() -> u32 {
    1
}

pub(super) const fn default_one_f64() -> f64 {
    1.0
}

// ============================================================================
// Decimal -> Q32.32 Quantization
// ============================================================================

/// Validates that a JSON decimal field is finite.
///
/// # Errors
///
/// Returns an error if `v` is `NaN` or infinite.
pub fn validate_finite_f64(field: &str, v: f64) -> Result<f64, String> {
    if !v.is_finite() {
        return Err(format!("non-finite decimal value in `{field}`"));
    }
    Ok(v)
}

/// Converts a readable decimal rule value to a Q32.32 fixed-point integer by
/// scaling by `2^32` and truncating toward zero (`trunc(v * 2^32) as i64`).
///
/// # Errors
///
/// Returns an error if `v` is non-finite or overflows signed Q32.32.
#[allow(
    clippy::cast_possible_truncation,
    reason = "explicit range guard ensures scaled value fits in i64"
)]
pub fn decimal_to_q32_trunc(v: f64) -> Result<i64, String> {
    if !v.is_finite() || v.abs() > Q32_MAX_ABS {
        return Err(format!("decimal value {v} out of Q32.32 range"));
    }
    Ok((v * Q32_SCALE).trunc() as i64)
}

/// Converts a readable decimal rule value to a Q32.32 fixed-point integer by
/// scaling by `2^32` and rounding half away from zero (`round(v * 2^32) as i64`).
///
/// # Errors
///
/// Returns an error if `v` is non-finite or overflows signed Q32.32.
#[allow(
    clippy::cast_possible_truncation,
    reason = "explicit range guard ensures scaled value fits in i64"
)]
pub fn decimal_to_q32_round(v: f64) -> Result<i64, String> {
    if !v.is_finite() || v.abs() > Q32_MAX_ABS {
        return Err(format!("decimal value {v} out of Q32.32 range"));
    }
    Ok((v * Q32_SCALE).round() as i64)
}

/// Converts an integer metre or unit value to Q32.32 (`v << 32`).
#[must_use]
pub const fn int_to_q32(v: i64) -> i64 {
    v << 32
}

// ============================================================================
// ScalarOrByLevel<T>
// ============================================================================

/// Rule parameter declared either as a single level-independent value or a
/// 1-based level-indexed array (`[lv1, lv2, ...]`, clamped at the tail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarOrByLevel<T> {
    Scalar(T),
    ByLevel(Vec<T>),
}

impl<T: Copy> ScalarOrByLevel<T> {
    /// Returns the value for 1-based `level`, clamping past the tail.
    #[must_use]
    pub fn at_level(&self, level: usize) -> Option<T> {
        match self {
            Self::Scalar(v) => Some(*v),
            Self::ByLevel(list) => {
                if list.is_empty() {
                    return None;
                }
                let idx = level.saturating_sub(1).min(list.len() - 1);
                Some(list[idx])
            }
        }
    }

    /// Returns the level-1 (or scalar) value.
    #[must_use]
    pub fn first(&self) -> Option<T> {
        self.at_level(1)
    }

    /// Returns whether all entries are present (non-empty for arrays).
    #[must_use]
    pub fn is_non_empty(&self) -> bool {
        match self {
            Self::Scalar(_) => true,
            Self::ByLevel(list) => !list.is_empty(),
        }
    }
}

// ============================================================================
// Root PackRules (ModPack v2)
// ============================================================================

fn deserialize_units_map<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, UnitSpec>, D::Error> {
    crate::skills::deserialize_named_map(deserializer, "unit")
}

fn deserialize_structures_map<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, StructureSpec>, D::Error> {
    crate::skills::deserialize_named_map(deserializer, "structure")
}

/// Source table from which a combat side modifier was auto-derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SideModifierOrigin {
    Perk,
    FacilityUpgrade,
    FacilityAction,
}

impl SideModifierOrigin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Perk => "perk",
            Self::FacilityUpgrade => "facility_upgrade",
            Self::FacilityAction => "facility_action",
        }
    }
}

/// Borrowed combat side-modifier entry auto-derived from a perk,
/// tower-hosted facility upgrade, or tower-hosted facility action with
/// non-empty combat effects.
#[derive(Debug, Clone)]
pub struct SideModifierRef<'a> {
    pub slug: String,
    pub origin: SideModifierOrigin,
    pub filter: Option<Cow<'a, UnitFilter>>,
    pub effects: &'a [Effect],
    pub deferred: bool,
}

/// Complete, merged, schema-validated `ModPack` v2 rules document.
///
/// Assembled either from a `rules/` directory tree or parsed directly from a
/// single merged `rules_file` / exported RPC catalog JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackRules {
    pub schema_version: u32,
    /// Optional compatibility build identifier populated on export/inline JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub world: WorldSpec,
    #[serde(deserialize_with = "deserialize_units_map")]
    pub units: BTreeMap<String, UnitSpec>,
    #[serde(deserialize_with = "deserialize_structures_map")]
    pub structures: BTreeMap<String, StructureSpec>,
    #[serde(default)]
    pub contraptions: BTreeMap<String, ContraptionSpec>,
    #[serde(default)]
    pub equipments: BTreeMap<String, EquipmentSpec>,
    #[serde(default)]
    pub perks: BTreeMap<String, PerkSpec>,
    #[serde(default)]
    pub tactics: BTreeMap<String, TacticSpec>,
    /// Optional compile-time typed behavior templates (`rules/behaviors/*.fsm`),
    /// discriminated by `"kind": "skill"` (default) vs `"kind": "movement"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub behaviors: BTreeMap<String, BehaviorTemplate>,
    pub maps: BTreeMap<String, MapSpec>,
    #[serde(default)]
    pub modes: BTreeMap<String, ModeRulesSpec>,
}

impl PackRules {
    /// Parses, expands any single-layer templates, and validates a merged
    /// `ModPack` v2 rules JSON string.
    ///
    /// # Errors
    ///
    /// Returns an error if JSON decoding, template expansion, or cross-table
    /// validation fails.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let mut value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("invalid ModPack v2 rules JSON: {error}"))?;
        crate::pack::expand_rules_templates(&mut value)?;
        let rules: Self = serde_json::from_value(value)
            .map_err(|error| format!("invalid ModPack v2 rules JSON: {error}"))?;
        rules.validate()?;
        Ok(rules)
    }

    /// Resolves and compiles `unit_slug`'s optional locomotion specification
    /// against `self.behaviors` (requiring `"kind": "movement"`).
    ///
    /// # Errors
    ///
    /// Returns an error if the unit references an unknown or non-movement
    /// behavior template, passes invalid parameters, or produces an invalid
    /// movement state machine.
    pub fn resolve_unit_locomotion(
        &self,
        unit_slug: &str,
    ) -> Result<Option<crate::behaviors::CompiledMovementMachine>, String> {
        let Some(loco) = self
            .units
            .get(unit_slug)
            .and_then(|unit| unit.locomotion.as_ref())
        else {
            return Ok(None);
        };
        loco.resolve(&format!("unit {unit_slug:?}"), &self.behaviors)
            .map(Some)
    }

    /// Returns the sole configured game mode, or `Ok(None)` when no mode is
    /// defined. Fails closed when multiple modes are present rather than
    /// implicitly picking one by iteration order or hardcoded slug.
    ///
    /// # Errors
    ///
    /// Returns an error if more than one mode is configured.
    pub fn single_mode(&self) -> Result<Option<(&str, &ModeRulesSpec)>, String> {
        match self.modes.len() {
            0 => Ok(None),
            1 => Ok(self.modes.iter().next().map(|(k, v)| (k.as_str(), v))),
            _ => {
                let names: Vec<&str> = self.modes.keys().map(String::as_str).collect();
                Err(format!(
                    "pack rules define multiple modes ({}); explicit mode selection is required",
                    names.join(", ")
                ))
            }
        }
    }

    /// Returns the sole configured match mode rules, or `None` when zero or
    /// multiple modes are configured.
    #[must_use]
    pub fn primary_mode(&self) -> Option<&ModeRulesSpec> {
        (self.modes.len() == 1)
            .then(|| self.modes.values().next())
            .flatten()
    }

    /// Derived read-only index of every tower-hosted facility action across all
    /// `kind: "tower"` structures, keyed by globally unique action slug.
    #[must_use]
    pub fn facility_actions(&self) -> BTreeMap<&str, (&str, &FacilityActionSpec)> {
        let mut out = BTreeMap::new();
        for (structure_slug, structure) in &self.structures {
            if let StructureSpec::Tower { actions, .. } = structure {
                for (action_slug, action) in actions {
                    out.insert(action_slug.as_str(), (structure_slug.as_str(), action));
                }
            }
        }
        out
    }

    /// Derived read-only index of every tower-hosted facility upgrade across all
    /// `kind: "tower"` structures, keyed by globally unique upgrade slug.
    #[must_use]
    pub fn facility_upgrades(&self) -> BTreeMap<&str, (&str, &FacilityUpgradeSpec)> {
        let mut out = BTreeMap::new();
        for (structure_slug, structure) in &self.structures {
            if let StructureSpec::Tower { upgrades, .. } = structure {
                for (upgrade_slug, upgrade) in upgrades {
                    out.insert(upgrade_slug.as_str(), (structure_slug.as_str(), upgrade));
                }
            }
        }
        out
    }

    /// Looks up a single tower-hosted facility action by slug, returning its
    /// owning tower slug and specification.
    #[must_use]
    pub fn facility_action(&self, slug: &str) -> Option<(&str, &FacilityActionSpec)> {
        for (structure_slug, structure) in &self.structures {
            if let StructureSpec::Tower { actions, .. } = structure
                && let Some(action) = actions.get(slug)
            {
                return Some((structure_slug.as_str(), action));
            }
        }
        None
    }

    /// Looks up a single tower-hosted facility upgrade by slug, returning its
    /// owning tower slug and specification.
    #[must_use]
    pub fn facility_upgrade(&self, slug: &str) -> Option<(&str, &FacilityUpgradeSpec)> {
        for (structure_slug, structure) in &self.structures {
            if let StructureSpec::Tower { upgrades, .. } = structure
                && let Some(upgrade) = upgrades.get(slug)
            {
                return Some((structure_slug.as_str(), upgrade));
            }
        }
        None
    }

    /// Looks up a unit-owned variant by `(unit_slug, variant_slug)`.
    #[must_use]
    pub fn variant(&self, unit_slug: &str, variant_slug: &str) -> Option<&VariantSpec> {
        self.units.get(unit_slug)?.variants.get(variant_slug)
    }

    /// Looks up a unit-owned variant by its canonical `<unit>.<variant>` reference.
    #[must_use]
    pub fn variant_by_ref(&self, raw: &str) -> Option<(&str, &str, &VariantSpec)> {
        let (unit_slug, variant_slug) = parse_variant_ref(raw)?;
        let (unit_key, unit) = self.units.get_key_value(unit_slug)?;
        let (variant_key, variant) = unit.variants.get_key_value(variant_slug)?;
        Some((unit_key.as_str(), variant_key.as_str(), variant))
    }

    /// Iterates every `(unit_slug, variant_slug, &VariantSpec)` across all units
    /// in deterministic `(unit_slug, variant_slug)` order.
    pub fn all_variants(&self) -> impl Iterator<Item = (&str, &str, &VariantSpec)> {
        self.units.iter().flat_map(|(unit_slug, unit)| {
            unit.variants.iter().map(move |(variant_slug, variant)| {
                (unit_slug.as_str(), variant_slug.as_str(), variant)
            })
        })
    }

    /// Auto-derives the combat side-modifier catalog from every perk,
    /// tower-hosted facility upgrade, and tower-hosted facility action that
    /// declares combat effects. Unit variants are compiled separately under
    /// `Side.variants`. Fails closed on any cross-table combat slug collision.
    ///
    /// # Errors
    ///
    /// Returns an error if the same combat modifier slug appears in more than
    /// one source table.
    pub fn side_modifiers(&self) -> Result<BTreeMap<String, SideModifierRef<'_>>, String> {
        let mut out: BTreeMap<String, SideModifierRef<'_>> = BTreeMap::new();
        for (slug, spec) in &self.perks {
            if !spec.has_combat_presence() {
                continue;
            }
            out.insert(
                slug.clone(),
                SideModifierRef {
                    slug: slug.clone(),
                    origin: SideModifierOrigin::Perk,
                    filter: spec.filter.as_ref().map(Cow::Borrowed),
                    effects: &spec.effects,
                    deferred: spec.deferred,
                },
            );
        }
        for (slug, (_, upgrade)) in self.facility_upgrades() {
            if upgrade.effects.is_empty() {
                continue;
            }
            if let Some(prev) = out.insert(
                slug.to_owned(),
                SideModifierRef {
                    slug: slug.to_owned(),
                    origin: SideModifierOrigin::FacilityUpgrade,
                    filter: None,
                    effects: &upgrade.effects,
                    deferred: false,
                },
            ) {
                return Err(format!(
                    "duplicate combat side modifier slug {slug:?} across {} and {}",
                    prev.origin.as_str(),
                    SideModifierOrigin::FacilityUpgrade.as_str()
                ));
            }
        }
        for (slug, (_, action)) in self.facility_actions() {
            if action.effects.is_empty() {
                continue;
            }
            if let Some(prev) = out.insert(
                slug.to_owned(),
                SideModifierRef {
                    slug: slug.to_owned(),
                    origin: SideModifierOrigin::FacilityAction,
                    filter: action.filter.as_ref().map(Cow::Borrowed),
                    effects: &action.effects,
                    deferred: false,
                },
            ) {
                return Err(format!(
                    "duplicate combat side modifier slug {slug:?} across {} and {}",
                    prev.origin.as_str(),
                    SideModifierOrigin::FacilityAction.as_str()
                ));
            }
        }
        Ok(out)
    }

    /// Looks up a single auto-derived combat side modifier by slug.
    #[must_use]
    pub fn side_modifier(&self, slug: &str) -> Option<SideModifierRef<'_>> {
        if let Some((key, spec)) = self.perks.get_key_value(slug)
            && spec.has_combat_presence()
        {
            return Some(SideModifierRef {
                slug: key.clone(),
                origin: SideModifierOrigin::Perk,
                filter: spec.filter.as_ref().map(Cow::Borrowed),
                effects: &spec.effects,
                deferred: spec.deferred,
            });
        }
        for structure in self.structures.values() {
            let StructureSpec::Tower {
                actions, upgrades, ..
            } = structure
            else {
                continue;
            };
            if let Some((key, upgrade)) = upgrades.get_key_value(slug)
                && !upgrade.effects.is_empty()
            {
                return Some(SideModifierRef {
                    slug: key.clone(),
                    origin: SideModifierOrigin::FacilityUpgrade,
                    filter: None,
                    effects: &upgrade.effects,
                    deferred: false,
                });
            }
            if let Some((key, action)) = actions.get_key_value(slug)
                && !action.effects.is_empty()
            {
                return Some(SideModifierRef {
                    slug: key.clone(),
                    origin: SideModifierOrigin::FacilityAction,
                    filter: action.filter.as_ref().map(Cow::Borrowed),
                    effects: &action.effects,
                    deferred: false,
                });
            }
        }
        None
    }

    /// Returns whether `slug` names a known perk, facility upgrade, or
    /// facility action with no combat presence (purely economic).
    #[must_use]
    pub fn is_economy_only_side_entity(&self, slug: &str) -> bool {
        self.perks
            .get(slug)
            .is_some_and(|spec| !spec.has_combat_presence())
            || self
                .facility_upgrade(slug)
                .is_some_and(|(_, upg)| upg.effects.is_empty())
            || self
                .facility_action(slug)
                .is_some_and(|(_, act)| act.effects.is_empty())
    }

    /// Validates cross-table slug references, finite decimal ranges, and
    /// `skills.md` / `unit.md` invariants.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    #[allow(clippy::too_many_lines)]
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != PACK_RULES_SCHEMA_VERSION {
            return Err(format!(
                "unsupported pack rules schema_version {}, expected {PACK_RULES_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if self.world.tick_rate == 0 {
            return Err("world.tick_rate must be > 0".to_owned());
        }
        if self.world.max_fight_ticks == 0 {
            return Err("world.max_fight_ticks must be > 0".to_owned());
        }
        if self.world.default_research_limit == 0 {
            return Err("world.default_research_limit must be > 0".to_owned());
        }
        let _ = decimal_to_q32_trunc(self.world.super_deployment.travel_time)?;
        let _ = decimal_to_q32_trunc(self.world.super_deployment.life_rate)?;
        let _ = decimal_to_q32_trunc(self.world.core_score_rates.support)?;
        let _ = decimal_to_q32_trunc(self.world.core_score_rates.rebirth)?;
        let _ = decimal_to_q32_trunc(self.world.core_score_rates.team_changed)?;
        let _ = decimal_to_q32_trunc(self.world.ground_fire.interval)?;
        let _ = decimal_to_q32_trunc(self.world.experience.assist_kill_exp_rate)?;
        if self.units.is_empty() {
            return Err("pack rules must define at least one unit".to_owned());
        }
        if self.maps.is_empty() {
            return Err("pack rules must define at least one map".to_owned());
        }

        for (slug, tpl) in &self.behaviors {
            tpl.validate(slug)?;
        }

        for (slug, unit) in &self.units {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid unit slug {slug:?}"));
            }
            if unit.max_level == 0 || i32::try_from(unit.max_level).is_err() {
                return Err(format!(
                    "unit {slug:?} max_level must be in 1..={} (got {})",
                    i32::MAX,
                    unit.max_level
                ));
            }
            if unit.experience.upgrade_exp.is_empty() {
                return Err(format!(
                    "unit {slug:?} experience.upgrade_exp must not be empty"
                ));
            }
            if unit.experience.loot_exp.is_empty() {
                return Err(format!(
                    "unit {slug:?} experience.loot_exp must not be empty"
                ));
            }
            if unit.formation.members == 0 {
                return Err(format!("unit {slug:?} formation.members must be > 0"));
            }
            validate_finite_f64("formation.footprint.width", unit.formation.footprint.width)?;
            validate_finite_f64("formation.footprint.depth", unit.formation.footprint.depth)?;
            if unit.deployable {
                let w = unit.formation.footprint.width;
                let d = unit.formation.footprint.depth;
                if w <= 0.0
                    || d <= 0.0
                    || (w - w.round()).abs() > 1e-9
                    || (d - d.round()).abs() > 1e-9
                {
                    return Err(format!(
                        "deployable unit {slug:?} formation.footprint ({w}, {d}) must be positive whole metres"
                    ));
                }
            }
            if let Some(price) = unit.price {
                if price.supply < 0 {
                    return Err(format!("unit {slug:?} price.supply must be >= 0"));
                }
                if price.unlock_supply < 0 {
                    return Err(format!("unit {slug:?} price.unlock_supply must be >= 0"));
                }
                if let Some(upg) = price.upgrade_supply
                    && upg < 0
                {
                    return Err(format!("unit {slug:?} price.upgrade_supply must be >= 0"));
                }
            }
            if !unit.core_score.is_non_empty() {
                return Err(format!("unit {slug:?} core_score must not be empty"));
            }
            validate_finite_f64("unit.collision_radius", unit.collision_radius)?;
            validate_finite_f64("unit.move_speed", unit.move_speed)?;
            validate_finite_f64("unit.rotate_speed", unit.rotate_speed)?;
            if let Some(locomotion) = &unit.locomotion {
                let resolved = locomotion.resolve(&format!("unit {slug:?}"), &self.behaviors)?;
                if let Some(main_slot) = unit
                    .skill_slots
                    .values()
                    .find(|s| matches!(s.scheduling, crate::skills::SlotScheduling::Primary))
                    && let Some(skill) = main_slot.skill.as_ref()
                {
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "skill ranges are validated finite metres quantized to millimetres"
                    )]
                    let range_mm = (skill.range * 1_000.0).round() as i64;
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "skill ranges are validated finite metres quantized to millimetres"
                    )]
                    let min_range_mm = (skill.min_range * 1_000.0).round() as i64;
                    if let Some(exit_range) = resolved.exit_range() {
                        #[allow(
                            clippy::cast_possible_truncation,
                            reason = "exit_range is validated positive finite metres quantized to millimetres"
                        )]
                        let exit_range_mm = (exit_range * 1_000.0).round() as i64;
                        if min_range_mm > 0 && exit_range_mm <= min_range_mm {
                            return Err(format!(
                                "unit {slug:?}.locomotion exit_range ({exit_range}) must be > positive main skill min_range ({})",
                                skill.min_range
                            ));
                        }
                    }
                    if unit.mech_search
                        && main_slot.topology.layout != crate::skills::WeaponLayout::Single
                        && range_mm.saturating_sub(1_000) <= min_range_mm
                    {
                        return Err(format!(
                            "unit {slug:?} self-searching reach (range {} - 1.0) must be > main skill min_range ({})",
                            skill.range, skill.min_range
                        ));
                    }
                }
            }
            for (tech_slug, tech) in &unit.technologies {
                if !is_valid_skill_slug(tech_slug) {
                    return Err(format!(
                        "unit {slug:?} declares invalid technology slug {tech_slug:?}"
                    ));
                }
                for effect in &tech.effects {
                    effect.validate_with_templates(
                        &format!("unit {slug} technology {tech_slug}"),
                        &self.behaviors,
                    )?;
                    self.validate_effect_refs(
                        effect,
                        &format!("unit {slug} technology {tech_slug}"),
                    )?;
                }
            }
            for (variant_slug, variant) in &unit.variants {
                if !is_valid_skill_slug(variant_slug) {
                    return Err(format!(
                        "unit {slug:?} declares invalid variant slug {variant_slug:?}"
                    ));
                }
                let who = format!("unit {slug} variant {variant_slug}");
                if let Some(supply) = variant.supply
                    && supply < 0
                {
                    return Err(format!("{who}: supply must be >= 0 (got {supply})"));
                }
                if let Some(economy) = &variant.economy {
                    for target_unit in &economy.units {
                        if !self.units.contains_key(target_unit) {
                            return Err(format!(
                                "{who}: economy.units references unknown unit {target_unit:?}"
                            ));
                        }
                        if target_unit != slug {
                            return Err(format!(
                                "{who}: economy.units references unit {target_unit:?}, contradicting owning unit {slug:?}"
                            ));
                        }
                    }
                }
                if let Some(filter) = &variant.filter {
                    filter.validate(self, &who)?;
                    if filter.non_unit {
                        return Err(format!(
                            "{who}: unit variant filter cannot set `non_unit: true`"
                        ));
                    }
                    for target_unit in &filter.units {
                        if target_unit != slug {
                            return Err(format!(
                                "{who}: filter.units references unit {target_unit:?}, contradicting owning unit {slug:?}"
                            ));
                        }
                    }
                }
                for effect in &variant.effects {
                    effect.validate_with_templates(&who, &self.behaviors)?;
                    self.validate_effect_refs(effect, &who)?;
                }
            }
        }

        let mut seen_action_owners: BTreeMap<&str, &str> = BTreeMap::new();
        let mut seen_upgrade_owners: BTreeMap<&str, &str> = BTreeMap::new();
        for (slug, structure) in &self.structures {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid structure slug {slug:?}"));
            }
            match structure {
                StructureSpec::Tower {
                    footprint,
                    max_life,
                    exp,
                    radius,
                    levels,
                    destroyed_buff,
                    actions,
                    upgrades,
                    ..
                } => {
                    self.validate_tower_structure(
                        slug,
                        *footprint,
                        *max_life,
                        *exp,
                        *radius,
                        levels,
                        *destroyed_buff,
                        actions,
                        upgrades,
                        &mut seen_action_owners,
                        &mut seen_upgrade_owners,
                    )?;
                }
                StructureSpec::Fortification {
                    segment_offsets,
                    radius,
                    rotate_speed,
                    ..
                } => {
                    if segment_offsets.is_empty() {
                        return Err(format!(
                            "fortification {slug:?} segment_offsets must not be empty"
                        ));
                    }
                    validate_finite_f64("fortification.radius", *radius)?;
                    validate_finite_f64("fortification.rotate_speed", *rotate_speed)?;
                }
            }
        }

        for (slug, contraption) in &self.contraptions {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid contraption slug {slug:?}"));
            }
            match contraption {
                ContraptionSpec::Shield { radius, .. } => {
                    let _ = decimal_to_q32_trunc(*radius)?;
                }
                ContraptionSpec::Missile {
                    trigger_range,
                    splash_radius,
                    speed,
                    buff,
                    ..
                } => {
                    let _ = decimal_to_q32_trunc(*trigger_range)?;
                    let _ = decimal_to_q32_trunc(*splash_radius)?;
                    let _ = decimal_to_q32_trunc(*speed)?;
                    if let Some(b) = buff {
                        b.validate(&format!("contraption {slug}"))?;
                    }
                }
                ContraptionSpec::Interceptor {
                    path_radius,
                    intercept,
                    ..
                } => {
                    validate_finite_f64("interceptor.path_radius", *path_radius)?;
                    intercept.validate(&format!("contraption {slug}"))?;
                }
            }
        }

        for (slug, equip) in &self.equipments {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid equipment slug {slug:?}"));
            }
            if let Some(card) = equip.card
                && card.supply < 0
            {
                return Err(format!(
                    "equipment {slug:?} card.supply must be >= 0 (got {})",
                    card.supply
                ));
            }
            if let Some(filter) = &equip.filter {
                filter.validate(self, &format!("equipment {slug}"))?;
            }
            for effect in &equip.effects {
                effect.validate_with_templates(&format!("equipment {slug}"), &self.behaviors)?;
                self.validate_effect_refs(effect, &format!("equipment {slug}"))?;
            }
        }

        for (slug, perk) in &self.perks {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid perk slug {slug:?}"));
            }
            match (perk.core_hp_delta, perk.supply) {
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "perk {slug:?} cannot declare both `core_hp_delta` and `supply`"
                    ));
                }
                (None, None) => {
                    return Err(format!(
                        "perk {slug:?} must declare exactly one of `core_hp_delta` or `supply`"
                    ));
                }
                (None, Some(supply)) if supply < 0 => {
                    return Err(format!("perk {slug:?} supply must be >= 0 (got {supply})"));
                }
                (Some(_), None) | (None, Some(_)) => {}
            }
            if let Some(economy) = &perk.economy {
                for unit in &economy.units {
                    if !self.units.contains_key(unit) {
                        return Err(format!(
                            "perk {slug:?} economy.units references unknown unit {unit:?}"
                        ));
                    }
                }
            }
            let allow_on_acquire = perk.core_hp_delta.is_none();
            for grant in &perk.grants {
                grant.validate(self, &format!("perk {slug:?}"), allow_on_acquire)?;
            }
            if let Some(filter) = &perk.filter {
                filter.validate(self, &format!("perk {slug}"))?;
            }
            for effect in &perk.effects {
                effect.validate_with_templates(&format!("perk {slug}"), &self.behaviors)?;
                self.validate_effect_refs(effect, &format!("perk {slug}"))?;
            }
        }

        let _ = self.side_modifiers()?;

        for (slug, tactic) in &self.tactics {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid tactic slug {slug:?}"));
            }
            if let Some(card) = tactic.card
                && card.supply < 0
            {
                return Err(format!(
                    "tactic {slug:?} card.supply must be >= 0 (got {})",
                    card.supply
                ));
            }
            tactic.validate(&self.units, &format!("tactic {slug}"))?;
        }

        // Enforce unique canonical card identities across flat ordinary card
        // namespaces (`perks` with `supply`, `equipments` with `card`,
        // `tactics` with `card`). Variants use `<unit>.<variant>` and cannot
        // collide with flat slugs.
        let mut ordinary_flat_slugs: BTreeMap<&str, &str> = BTreeMap::new();
        for (slug, perk) in &self.perks {
            if perk.supply.is_some() {
                ordinary_flat_slugs.insert(slug.as_str(), "perk");
            }
        }
        for (slug, equip) in &self.equipments {
            if equip.card.is_some()
                && let Some(prev) = ordinary_flat_slugs.insert(slug.as_str(), "equipment")
            {
                return Err(format!(
                    "duplicate ordinary card identity {slug:?} across {prev} and equipment"
                ));
            }
        }
        for (slug, tactic) in &self.tactics {
            if tactic.card.is_some()
                && let Some(prev) = ordinary_flat_slugs.insert(slug.as_str(), "tactic")
            {
                return Err(format!(
                    "duplicate ordinary card identity {slug:?} across {prev} and tactic"
                ));
            }
        }

        for (map_slug, map) in &self.maps {
            self.validate_map(map_slug, map)?;
        }

        for (mode_slug, mode) in &self.modes {
            if !mode.scripts.contains_key("mode.star") {
                return Err(format!("mode {mode_slug:?}: missing mode.star"));
            }
            for (name, source) in &mode.scripts {
                if !name.strip_suffix(".star").is_some_and(is_valid_skill_slug)
                    || source.trim().is_empty()
                {
                    return Err(format!(
                        "mode {mode_slug:?}: invalid or empty script {name:?}"
                    ));
                }
            }
            if !is_valid_skill_slug(mode_slug) {
                return Err(format!("invalid mode slug {mode_slug:?}"));
            }
            if !mode
                .opening
                .scenarios
                .contains_key(&mode.opening.default_scenario)
            {
                return Err(format!(
                    "mode {mode_slug:?}: default_scenario {:?} does not exist in scenarios",
                    mode.opening.default_scenario
                ));
            }
            for (starter_slug, starter) in &mode.opening.starters {
                if matches!(starter_slug.as_str(), "true" | "false" | "null") {
                    return Err(format!(
                        "mode {mode_slug:?} starter slug {starter_slug:?} is a reserved literal"
                    ));
                }
                for unit in &starter.units {
                    if !self.units.contains_key(unit) {
                        return Err(format!(
                            "mode {mode_slug:?} starter {starter_slug:?} references unknown unit {unit:?}"
                        ));
                    }
                }
            }
            for spec_slug in mode.opening.specialists.keys() {
                let Some(perk) = self.perks.get(spec_slug) else {
                    return Err(format!(
                        "mode {mode_slug:?} opening.specialists references unknown perk {spec_slug:?}"
                    ));
                };
                if !perk.is_opening() {
                    return Err(format!(
                        "mode {mode_slug:?} opening.specialists entry {spec_slug:?} must be an opening perk with `core_hp_delta`"
                    ));
                }
            }
            for (sc_slug, sc) in &mode.opening.scenarios {
                if !is_valid_skill_slug(sc_slug) {
                    return Err(format!(
                        "mode {mode_slug:?}: invalid scenario slug {sc_slug:?}"
                    ));
                }
                let Some(map) = self.maps.get(&sc.map) else {
                    return Err(format!(
                        "mode {mode_slug:?} scenario {sc_slug:?} references unknown map {:?}",
                        sc.map
                    ));
                };
                if let Some([s0, s1]) =
                    sc.slots
                        .as_ref()
                        .or(mode.opening.scenario_defaults.slots.as_ref())
                {
                    if s0 == s1 {
                        return Err(format!(
                            "mode {mode_slug:?} scenario {sc_slug:?} binds duplicate slot {s0:?}"
                        ));
                    }
                    for slot in [s0, s1] {
                        if !map.slots.contains_key(slot) {
                            return Err(format!(
                                "mode {mode_slug:?} scenario {sc_slug:?} binds unknown slot {slot:?} on map {:?}",
                                sc.map
                            ));
                        }
                    }
                }
            }
            for (group_slug, entries) in &mode.opening.opening_structures {
                if !is_valid_skill_slug(group_slug) {
                    return Err(format!(
                        "mode {mode_slug:?}: invalid opening_structures slug {group_slug:?}"
                    ));
                }
                for entry in entries {
                    if !self.structures.contains_key(&entry.structure) {
                        return Err(format!(
                            "mode {mode_slug:?} opening_structures.{group_slug} references unknown structure {:?}",
                            entry.structure
                        ));
                    }
                }
            }
            for (card_slug, card) in &mode.reinforcements.cards {
                if card.earliest < 0 || card.latest < 0 {
                    return Err(format!(
                        "mode {mode_slug:?} reinforcement card {card_slug:?} earliest/latest must be >= 0"
                    ));
                }
                if card_slug.contains('.') {
                    let Some((_, _, variant)) = self.variant_by_ref(card_slug) else {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} references unknown unit variant"
                        ));
                    };
                    if variant.supply.is_none() {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} references variant without `supply`"
                        ));
                    }
                } else {
                    if self.perks.get(card_slug).is_some_and(PerkSpec::is_opening) {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} cannot reference an opening perk"
                        ));
                    }
                    let equip = self.equipments.get(card_slug);
                    let perk = self.perks.get(card_slug);
                    let tactic = self.tactics.get(card_slug);
                    let table_hits = usize::from(equip.is_some())
                        + usize::from(perk.is_some())
                        + usize::from(tactic.is_some());
                    if table_hits == 0 {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} does not exist in equipments, perks, variants, or tactics"
                        ));
                    }
                    if table_hits > 1 {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} is ambiguous across multiple entity tables"
                        ));
                    }
                    if perk.is_some_and(|p| p.supply.is_none()) {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} references perk without `supply`"
                        ));
                    }
                    if equip.is_some_and(|e| e.card.is_none()) {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} references equipment without `card`"
                        ));
                    }
                    if tactic.is_some_and(|t| t.card.is_none()) {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} references tactic without `card`"
                        ));
                    }
                }
                for unit in &card.absent_units {
                    if !self.units.contains_key(unit) {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcement card {card_slug:?} absent_units references unknown unit {unit:?}"
                        ));
                    }
                }
                if let Some(share) = &card.supply_share {
                    for unit in &share.units {
                        if !self.units.contains_key(unit) {
                            return Err(format!(
                                "mode {mode_slug:?} reinforcement card {card_slug:?} supply_share references unknown unit {unit:?}"
                            ));
                        }
                    }
                }
            }
            for unit_card in &mode.reinforcements.unit_cards {
                let Some(spec) = self.units.get(&unit_card.unit) else {
                    return Err(format!(
                        "mode {mode_slug:?} unit_card {:?} references unknown unit {:?}",
                        unit_card.slug, unit_card.unit
                    ));
                };
                if !spec.deployable {
                    return Err(format!(
                        "mode {mode_slug:?} unit_card {:?} references non-deployable unit {:?}",
                        unit_card.slug, unit_card.unit
                    ));
                }
                if unit_card.squads <= 0 {
                    return Err(format!(
                        "mode {mode_slug:?} unit_card {:?} squads must be >= 1 (got {})",
                        unit_card.slug, unit_card.squads
                    ));
                }
                if unit_card.level < 1
                    || u32::try_from(unit_card.level)
                        .ok()
                        .is_none_or(|lvl| lvl > spec.max_level)
                {
                    return Err(format!(
                        "mode {mode_slug:?} unit_card {:?} level {} for unit {:?} is out of 1..={} range",
                        unit_card.slug, unit_card.level, unit_card.unit, spec.max_level
                    ));
                }
            }
            for (spec_slug, unit_slugs) in &mode.reinforcements.prevented {
                if !self.perks.contains_key(spec_slug) && self.variant_by_ref(spec_slug).is_none() {
                    return Err(format!(
                        "mode {mode_slug:?} reinforcements.prevented references unknown perk or variant {spec_slug:?}"
                    ));
                }
                for unit in unit_slugs {
                    if !self.units.contains_key(unit) {
                        return Err(format!(
                            "mode {mode_slug:?} reinforcements.prevented[{spec_slug:?}] references unknown unit {unit:?}"
                        ));
                    }
                }
            }
            for unit_slug in mode.reinforcements.unit_cost_overrides.keys() {
                if !self.units.contains_key(unit_slug) {
                    return Err(format!(
                        "mode {mode_slug:?} reinforcements.unit_cost_overrides references unknown unit {unit_slug:?}"
                    ));
                }
            }
            for (pool_slug, pool) in &mode.reinforcements.pools {
                if !is_valid_skill_slug(pool_slug) {
                    return Err(format!(
                        "mode {mode_slug:?}: invalid reinforcement pool slug {pool_slug:?}"
                    ));
                }
                if !pool.decline_supply.is_empty() && pool.decline_supply.len() != pool.rounds.len()
                {
                    return Err(format!(
                        "mode {mode_slug:?} pool {pool_slug:?}: decline_supply length must match rounds length"
                    ));
                }
                if pool.decline_supply.is_empty() {
                    for round in &pool.rounds {
                        if !mode.reinforcements.unit_decline_supply.contains_key(round) {
                            return Err(format!(
                                "mode {mode_slug:?} pool {pool_slug:?}: missing unit_decline_supply entry for round {round}"
                            ));
                        }
                    }
                }
            }
        }

        // Validate all inline skill_slots across units and fortifications.
        crate::skills::validate_pack_skills(self)?;

        Ok(())
    }

    fn validate_effect_refs(&self, effect: &Effect, who: &str) -> Result<(), String> {
        match effect {
            Effect::BuffTrigger(trigger) => {
                if let Some(filter) = &trigger.filter {
                    filter.validate(self, who)?;
                }
                for excluded in &trigger.buff.exclude_units {
                    if !self.units.contains_key(excluded) {
                        return Err(format!(
                            "{who}: buff {:?} exclude_units references unknown unit {excluded:?}",
                            trigger.buff.slug
                        ));
                    }
                }
                if let Some(summon) = &trigger.buff.on_death_summon
                    && summon.unit != "self"
                    && !self.units.contains_key(&summon.unit)
                {
                    return Err(format!(
                        "{who}: buff {:?} on_death_summon references unknown unit {:?}",
                        trigger.buff.slug, summon.unit
                    ));
                }
                if let Some(terrain) = &trigger.spawn_terrain {
                    for excluded in &terrain.buff.exclude_units {
                        if !self.units.contains_key(excluded) {
                            return Err(format!(
                                "{who}: terrain buff {:?} exclude_units references unknown unit {excluded:?}",
                                terrain.buff.slug
                            ));
                        }
                    }
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                {
                    for excluded in &buff.exclude_units {
                        if !self.units.contains_key(excluded) {
                            return Err(format!(
                                "{who}: secondary_splash buff {:?} exclude_units references unknown unit {excluded:?}",
                                buff.slug
                            ));
                        }
                    }
                }
            }
            Effect::Behavior(beh) => {
                let mut err = None;
                beh.visit_inline_buffs(|buff| {
                    if err.is_some() {
                        return;
                    }
                    for excluded in &buff.exclude_units {
                        if !self.units.contains_key(excluded) {
                            err = Some(format!(
                                "{who}: behavior buff {:?} exclude_units references unknown unit {excluded:?}",
                                buff.slug
                            ));
                            return;
                        }
                    }
                });
                if let Some(e) = err {
                    return Err(e);
                }
            }
            Effect::Production(prod) => self.validate_production_effect_refs(prod, who)?,
            _ => {}
        }
        Ok(())
    }

    fn validate_production_effect_refs(
        &self,
        prod: &ProductionEffect,
        who: &str,
    ) -> Result<(), String> {
        let (unit, level) = match &prod.trigger {
            ProductionTrigger::Builtin(BuiltinProductionTrigger::Periodic)
            | ProductionTrigger::MachineEvent(_) => match &prod.spec {
                Some(spec) => (spec.unit.as_str(), spec.level),
                None => return Ok(()),
            },
            ProductionTrigger::Builtin(BuiltinProductionTrigger::OnDeath) => {
                match prod.unit.as_deref() {
                    Some(unit) => (
                        unit,
                        prod.level
                            .unwrap_or(crate::skills::ProductionLevel::Fixed(1)),
                    ),
                    None => return Ok(()),
                }
            }
        };
        let Some(target) = self.units.get(unit) else {
            return Err(format!(
                "{who}: production references unknown unit {unit:?}"
            ));
        };
        validate_production_level(level, unit, target.max_level, who)
    }

    /// Collects every distinct buff slug declared anywhere in these rules
    /// (tower levels, inline unit/fortification skills, contraption
    /// missiles, tactics, tower actions/upgrades, and unified `effects[]`).
    #[must_use]
    pub fn collect_all_buff_slugs(&self) -> BTreeSet<String> {
        let mut slugs = BTreeSet::new();

        for unit in self.units.values() {
            for slot in unit.skill_slots.values() {
                if let Some(skill) = &slot.skill {
                    for buff in skill.all_buffs() {
                        slugs.insert(buff.slug.clone());
                    }
                    if let crate::skills::SkillDelivery::ControlBeam { keeps_buffs, .. } =
                        &skill.delivery
                    {
                        for s in keeps_buffs {
                            slugs.insert(s.clone());
                        }
                    }
                }
            }
            for tech in unit.technologies.values() {
                collect_effect_buff_slugs(&tech.effects, &mut slugs);
            }
            for variant in unit.variants.values() {
                collect_effect_buff_slugs(&variant.effects, &mut slugs);
            }
        }
        for equip in self.equipments.values() {
            collect_effect_buff_slugs(&equip.effects, &mut slugs);
        }
        for perk in self.perks.values() {
            collect_effect_buff_slugs(&perk.effects, &mut slugs);
        }
        for structure in self.structures.values() {
            match structure {
                StructureSpec::Tower {
                    levels,
                    actions,
                    upgrades,
                    ..
                } => {
                    for lvl in levels {
                        slugs.insert(lvl.loss_buff.clone());
                    }
                    for action in actions.values() {
                        collect_effect_buff_slugs(&action.effects, &mut slugs);
                    }
                    for upgrade in upgrades.values() {
                        collect_effect_buff_slugs(&upgrade.effects, &mut slugs);
                    }
                }
                StructureSpec::Fortification { skill_slots, .. } => {
                    for slot in skill_slots.values() {
                        if let Some(skill) = &slot.skill {
                            for buff in skill.all_buffs() {
                                slugs.insert(buff.slug.clone());
                            }
                        }
                    }
                }
            }
        }
        for contraption in self.contraptions.values() {
            if let ContraptionSpec::Missile { buff: Some(b), .. } = contraption {
                slugs.insert(b.slug.clone());
            }
        }
        for tpl in self.behaviors.values() {
            tpl.visit_buffs(|b| {
                slugs.insert(b.slug.clone());
            });
        }
        for power in self.tactics.values() {
            match &power.effect {
                TacticEffectSpec::Damage { buff: Some(b), .. }
                | TacticEffectSpec::Terrain { buff: Some(b), .. }
                | TacticEffectSpec::Buff { buff: b, .. } => {
                    slugs.insert(b.slug.clone());
                }
                _ => {}
            }
        }
        slugs
    }

    /// Collects every distinct buff slug whose [`BuffSpec`] disables
    /// technology (`disable_technology == true`).
    #[must_use]
    pub fn collect_emp_buff_slugs(&self) -> BTreeSet<String> {
        let mut slugs = BTreeSet::new();

        for unit in self.units.values() {
            for slot in unit.skill_slots.values() {
                if let Some(skill) = &slot.skill {
                    for b in skill.all_buffs() {
                        record_emp_buff(b, &mut slugs);
                    }
                }
            }
            for tech in unit.technologies.values() {
                collect_effect_emp_buff_slugs(&tech.effects, &mut slugs);
            }
            for variant in unit.variants.values() {
                collect_effect_emp_buff_slugs(&variant.effects, &mut slugs);
            }
        }
        for equip in self.equipments.values() {
            collect_effect_emp_buff_slugs(&equip.effects, &mut slugs);
        }
        for perk in self.perks.values() {
            collect_effect_emp_buff_slugs(&perk.effects, &mut slugs);
        }
        for structure in self.structures.values() {
            match structure {
                StructureSpec::Tower {
                    actions, upgrades, ..
                } => {
                    for action in actions.values() {
                        collect_effect_emp_buff_slugs(&action.effects, &mut slugs);
                    }
                    for upgrade in upgrades.values() {
                        collect_effect_emp_buff_slugs(&upgrade.effects, &mut slugs);
                    }
                }
                StructureSpec::Fortification { skill_slots, .. } => {
                    for slot in skill_slots.values() {
                        if let Some(skill) = &slot.skill {
                            for b in skill.all_buffs() {
                                record_emp_buff(b, &mut slugs);
                            }
                        }
                    }
                }
            }
        }
        for contraption in self.contraptions.values() {
            if let ContraptionSpec::Missile { buff: Some(b), .. } = contraption {
                record_emp_buff(b, &mut slugs);
            }
        }
        for tpl in self.behaviors.values() {
            tpl.visit_buffs(|b| record_emp_buff(b, &mut slugs));
        }
        for power in self.tactics.values() {
            match &power.effect {
                TacticEffectSpec::Damage { buff: Some(b), .. }
                | TacticEffectSpec::Terrain { buff: Some(b), .. }
                | TacticEffectSpec::Buff { buff: b, .. } => record_emp_buff(b, &mut slugs),
                _ => {}
            }
        }
        slugs
    }

    fn validate_map(&self, map_slug: &str, map: &MapSpec) -> Result<(), String> {
        if !is_valid_skill_slug(map_slug) {
            return Err(format!("invalid map slug {map_slug:?}"));
        }
        validate_map_regions_and_slots(map_slug, map)?;
        self.validate_map_structures_and_crystals(map_slug, map)
    }

    fn validate_map_structures_and_crystals(
        &self,
        map_slug: &str,
        map: &MapSpec,
    ) -> Result<(), String> {
        let mut occupied_positions = BTreeSet::new();
        for (struct_id, placed) in &map.structures {
            if !is_valid_skill_slug(struct_id) {
                return Err(format!(
                    "map {map_slug:?} defines invalid structure instance slug {struct_id:?}"
                ));
            }
            if !map.slots.contains_key(&placed.slot) {
                return Err(format!(
                    "map {map_slug:?} structure {struct_id:?} references unknown slot {:?}",
                    placed.slot
                ));
            }
            if !matches!(
                self.structures.get(&placed.structure_type),
                Some(StructureSpec::Tower { .. })
            ) {
                return Err(format!(
                    "map {map_slug:?} structure {struct_id:?} references non-tower structure {:?}",
                    placed.structure_type
                ));
            }
            if !occupied_positions.insert((placed.x, placed.y)) {
                return Err(format!(
                    "map {map_slug:?} places multiple structures at ({}, {})",
                    placed.x, placed.y
                ));
            }
        }
        if !map.structure_order.is_empty() {
            let mut seen = BTreeSet::new();
            for struct_id in &map.structure_order {
                if !map.structures.contains_key(struct_id) {
                    return Err(format!(
                        "map {map_slug:?} structure_order references unknown structure {struct_id:?}"
                    ));
                }
                if !seen.insert(struct_id.as_str()) {
                    return Err(format!(
                        "map {map_slug:?} structure_order duplicates structure {struct_id:?}"
                    ));
                }
            }
            if seen.len() != map.structures.len() {
                return Err(format!(
                    "map {map_slug:?} structure_order lists {} entries, expected exact permutation of {} structures",
                    seen.len(),
                    map.structures.len()
                ));
            }
        }
        for (idx, crystal) in map.crystals.iter().enumerate() {
            if crystal.radius < 0 {
                return Err(format!(
                    "map {map_slug:?} crystals[{idx}] radius must be >= 0"
                ));
            }
            if !(1..=16).contains(&crystal.collider_priority) {
                return Err(format!(
                    "map {map_slug:?} crystals[{idx}] collider_priority {} must be in 1..=16",
                    crystal.collider_priority
                ));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_tower_structure<'a>(
        &self,
        slug: &'a str,
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        radius: f64,
        levels: &[TowerLevelSpec],
        destroyed_buff: TowerDestroyedBuffSpec,
        actions: &'a BTreeMap<String, FacilityActionSpec>,
        upgrades: &'a BTreeMap<String, FacilityUpgradeSpec>,
        seen_action_owners: &mut BTreeMap<&'a str, &'a str>,
        seen_upgrade_owners: &mut BTreeMap<&'a str, &'a str>,
    ) -> Result<(), String> {
        if footprint.width <= 0 || footprint.depth <= 0 {
            return Err(format!(
                "tower {slug:?} footprint width and depth must be > 0"
            ));
        }
        if max_life <= 0 {
            return Err(format!("tower {slug:?} max_life must be > 0"));
        }
        if exp < 0 {
            return Err(format!("tower {slug:?} exp must be >= 0"));
        }
        validate_finite_f64("tower.radius", radius)?;
        if radius < 0.0 {
            return Err(format!("tower {slug:?} radius must be >= 0"));
        }
        validate_tower_levels(slug, levels, destroyed_buff)?;
        self.validate_tower_actions(slug, actions, seen_action_owners)?;
        self.validate_tower_upgrades(slug, upgrades, seen_upgrade_owners)?;
        Ok(())
    }

    fn validate_tower_actions<'a>(
        &self,
        tower_slug: &'a str,
        actions: &'a BTreeMap<String, FacilityActionSpec>,
        seen_owners: &mut BTreeMap<&'a str, &'a str>,
    ) -> Result<(), String> {
        for (action_slug, action) in actions {
            if !is_valid_skill_slug(action_slug) {
                return Err(format!(
                    "tower {tower_slug:?} declares invalid action slug {action_slug:?}"
                ));
            }
            if let Some(prev) = seen_owners.insert(action_slug.as_str(), tower_slug) {
                return Err(format!(
                    "duplicate facility action slug {action_slug:?} declared on towers {prev:?} and {tower_slug:?}"
                ));
            }
            if action.supply < 0 {
                return Err(format!(
                    "tower {tower_slug:?} action {action_slug:?} supply must be >= 0"
                ));
            }
            if let Some(econ) = action.economy {
                if econ.is_empty() {
                    return Err(format!(
                        "tower {tower_slug:?} action {action_slug:?} economy block must declare at least one non-zero field"
                    ));
                }
                if econ.shop_buy_count < 0
                    || econ.shop_unit_level < 0
                    || econ.granted < 0
                    || econ.owed < 0
                {
                    return Err(format!(
                        "tower {tower_slug:?} action {action_slug:?} economy fields must be >= 0"
                    ));
                }
            }
            let who = format!("tower {tower_slug} action {action_slug}");
            if let Some(filter) = &action.filter {
                filter.validate(self, &who)?;
            }
            for effect in &action.effects {
                effect.validate_with_templates(&who, &self.behaviors)?;
                self.validate_effect_refs(effect, &who)?;
            }
        }
        Ok(())
    }

    fn validate_tower_upgrades<'a>(
        &self,
        tower_slug: &'a str,
        upgrades: &'a BTreeMap<String, FacilityUpgradeSpec>,
        seen_owners: &mut BTreeMap<&'a str, &'a str>,
    ) -> Result<(), String> {
        let mut predecessors: BTreeMap<&str, &str> = BTreeMap::new();
        for (upgrade_slug, upgrade) in upgrades {
            if !is_valid_skill_slug(upgrade_slug) {
                return Err(format!(
                    "tower {tower_slug:?} declares invalid upgrade slug {upgrade_slug:?}"
                ));
            }
            if let Some(prev) = seen_owners.insert(upgrade_slug.as_str(), tower_slug) {
                return Err(format!(
                    "duplicate facility upgrade slug {upgrade_slug:?} declared on towers {prev:?} and {tower_slug:?}"
                ));
            }
            if upgrade.supply < 0 {
                return Err(format!(
                    "tower {tower_slug:?} upgrade {upgrade_slug:?} supply must be >= 0"
                ));
            }
            if let Some(succ) = &upgrade.successor {
                if !upgrades.contains_key(succ) {
                    return Err(format!(
                        "tower {tower_slug:?} upgrade {upgrade_slug:?} successor {succ:?} does not exist on tower {tower_slug:?}"
                    ));
                }
                if let Some(other) = predecessors.insert(succ.as_str(), upgrade_slug.as_str()) {
                    return Err(format!(
                        "tower {tower_slug:?} upgrade {succ:?} has multiple predecessors ({other:?} and {upgrade_slug:?})"
                    ));
                }
            }
            let who = format!("tower {tower_slug} upgrade {upgrade_slug}");
            let mut seen_tactics = BTreeSet::new();
            for grant in &upgrade.grants {
                grant.validate(self, &who, true)?;
                match (grant.timing, &grant.payload) {
                    (GrantTiming::OnAcquire, GrantPayload::Tactic { tactic }) => {
                        if !seen_tactics.insert(tactic.as_str()) {
                            return Err(format!(
                                "{who}: duplicate tactic grant {tactic:?} on a single facility upgrade"
                            ));
                        }
                    }
                    _ => {
                        return Err(format!(
                            "{who}: facility upgrade grants only support `on: \"acquire\"` with `tactic`"
                        ));
                    }
                }
            }
            for effect in &upgrade.effects {
                effect.validate_with_templates(&who, &self.behaviors)?;
                self.validate_effect_refs(effect, &who)?;
            }
        }
        for start in upgrades.keys() {
            let mut visited = BTreeSet::new();
            let mut cursor = Some(start.as_str());
            while let Some(node) = cursor {
                if !visited.insert(node) {
                    return Err(format!(
                        "tower {tower_slug:?} upgrade successor chain contains a cycle at {node:?}"
                    ));
                }
                cursor = upgrades.get(node).and_then(|u| u.successor.as_deref());
            }
        }
        Ok(())
    }
}

fn validate_tower_levels(
    slug: &str,
    levels: &[TowerLevelSpec],
    destroyed_buff: TowerDestroyedBuffSpec,
) -> Result<(), String> {
    if levels.is_empty() {
        return Err(format!("tower {slug:?} must define at least one level"));
    }
    if levels.len() > usize::from(u8::MAX) + 1 {
        return Err(format!(
            "tower {slug:?} defines {} levels, exceeding u8 level index range",
            levels.len()
        ));
    }
    for (idx, lvl) in levels.iter().enumerate() {
        if lvl.life_add < 0 {
            return Err(format!(
                "tower {slug:?} levels[{idx}].life_add must be >= 0"
            ));
        }
        if !is_valid_skill_slug(&lvl.loss_buff) {
            return Err(format!(
                "tower {slug:?} levels[{idx}] has invalid loss_buff slug {:?}",
                lvl.loss_buff
            ));
        }
        let duration_q32 = decimal_to_q32_trunc(lvl.loss_duration)
            .map_err(|e| format!("tower {slug:?} levels[{idx}].loss_duration: {e}"))?;
        if duration_q32 < 0 {
            return Err(format!(
                "tower {slug:?} levels[{idx}].loss_duration must be >= 0"
            ));
        }
        // Combat logic runs at 20 Hz (0.05 s/tick), so loss_duration must be
        // representable at exact tick precision within `u32` ticks.
        let ticks = lvl.loss_duration * 20.0;
        if !ticks.is_finite()
            || ticks > f64::from(u32::MAX)
            || (ticks - ticks.round()).abs() > 1.0e-9
        {
            return Err(format!(
                "tower {slug:?} levels[{idx}].loss_duration {} must be a multiple of 0.05 s (20 Hz logic ticks)",
                lvl.loss_duration
            ));
        }
        if idx == 0 {
            if lvl.supply.is_some() {
                return Err(format!(
                    "tower {slug:?} base levels[0] must not specify a strengthen supply cost"
                ));
            }
        } else {
            let Some(cost) = lvl.supply else {
                return Err(format!(
                    "tower {slug:?} levels[{idx}] must specify a strengthen supply cost"
                ));
            };
            if cost < 0 {
                return Err(format!("tower {slug:?} levels[{idx}].supply must be >= 0"));
            }
        }
    }
    let _ = decimal_to_q32_trunc(destroyed_buff.move_speed_rate)
        .map_err(|e| format!("tower {slug:?} destroyed_buff.move_speed_rate: {e}"))?;
    let _ = decimal_to_q32_trunc(destroyed_buff.damage_rate)
        .map_err(|e| format!("tower {slug:?} destroyed_buff.damage_rate: {e}"))?;
    let _ = decimal_to_q32_trunc(destroyed_buff.amplify_damage_rate)
        .map_err(|e| format!("tower {slug:?} destroyed_buff.amplify_damage_rate: {e}"))?;
    Ok(())
}

fn validate_map_regions_and_slots(map_slug: &str, map: &MapSpec) -> Result<(), String> {
    if map.regions.is_empty() {
        return Err(format!("map {map_slug:?} must define at least one region"));
    }
    for (region_slug, region) in &map.regions {
        if !is_valid_skill_slug(region_slug) {
            return Err(format!(
                "map {map_slug:?} defines invalid region slug {region_slug:?}"
            ));
        }
        if region.width <= 0 || region.height <= 0 {
            return Err(format!(
                "map {map_slug:?} region {region_slug:?} width ({}) and height ({}) must be > 0",
                region.width, region.height
            ));
        }
        if region.x.checked_add(region.width).is_none()
            || region.y.checked_add(region.height).is_none()
        {
            return Err(format!(
                "map {map_slug:?} region {region_slug:?} bounds overflow i64"
            ));
        }
    }
    if map.slots.is_empty() {
        return Err(format!("map {map_slug:?} must define at least one slot"));
    }
    for (slot_slug, slot) in &map.slots {
        if !is_valid_skill_slug(slot_slug) {
            return Err(format!(
                "map {map_slug:?} defines invalid slot slug {slot_slug:?}"
            ));
        }
        if slot.regions.is_empty() {
            return Err(format!(
                "map {map_slug:?} slot {slot_slug:?} must reference at least one region"
            ));
        }
        let mut seen_regions = BTreeSet::new();
        for region_slug in &slot.regions {
            if !map.regions.contains_key(region_slug) {
                return Err(format!(
                    "map {map_slug:?} slot {slot_slug:?} references unknown region {region_slug:?}"
                ));
            }
            if !seen_regions.insert(region_slug.as_str()) {
                return Err(format!(
                    "map {map_slug:?} slot {slot_slug:?} duplicates region {region_slug:?}"
                ));
            }
        }
    }
    Ok(())
}

fn collect_effect_buff_slugs(effects: &[Effect], slugs: &mut BTreeSet<String>) {
    for effect in effects {
        match effect {
            Effect::BuffTrigger(trigger) => {
                slugs.insert(trigger.buff.slug.clone());
                if let Some(terrain) = &trigger.spawn_terrain {
                    slugs.insert(terrain.buff.slug.clone());
                }
            }
            Effect::BuffImmunity(immunity) => {
                for slug in &immunity.ignore_buff_slugs {
                    slugs.insert(slug.clone());
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                {
                    slugs.insert(buff.slug.clone());
                }
            }
            Effect::Behavior(beh) => {
                beh.visit_inline_buffs(|b| {
                    slugs.insert(b.slug.clone());
                });
            }
            _ => {}
        }
    }
}

fn collect_effect_emp_buff_slugs(effects: &[Effect], slugs: &mut BTreeSet<String>) {
    for effect in effects {
        match effect {
            Effect::BuffTrigger(trigger) => {
                record_emp_buff(&trigger.buff, slugs);
                if let Some(terrain) = &trigger.spawn_terrain {
                    record_emp_buff(&terrain.buff, slugs);
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                {
                    record_emp_buff(buff, slugs);
                }
            }
            Effect::Behavior(beh) => {
                beh.visit_inline_buffs(|b| record_emp_buff(b, slugs));
            }
            _ => {}
        }
    }
}

fn record_emp_buff(b: &BuffSpec, slugs: &mut BTreeSet<String>) {
    if b.disable_technology {
        slugs.insert(b.slug.clone());
    }
}
