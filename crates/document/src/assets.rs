//! Visual asset manifest (`assets/manifest.json`) and localization (`assets/i18n/`)
//! parsing, strict validation, RFC 7396 overlay merging, and source-pack path rebasing.
//!
//! Implements the `assets/` contract specified in `docs/spec/document/pack.md`.
//! Pure simulation loading (`ModPack::load_dir` / `ModPack::load_with_overlays`)
//! performs zero asset file I/O; hosts that render visuals or localized text opt
//! in explicitly via [`ModPack::load_assets`] or [`LoadedAssets::load_with_overlays`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::pack::{
    PackKind, PackManifest, PackSource, ensure_overlay_non_empty, merge_json_patch,
    validate_relative_path,
};

/// Current supported `assets/manifest.json` schema version.
pub const ASSETS_SCHEMA_VERSION: u32 = 1;

/// A resource path rebased to the declaring `ModPack` root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    /// Canonical `id` of the base pack or overlay pack that declared this path.
    pub pack_id: String,
    /// Normalized forward-slash path relative to the declaring pack's root
    /// directory (for example `"assets/icons/brawler.png"`).
    pub path: String,
}

/// Reusable asset bundle category (`AssetBundleRef.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetBundleKind {
    Atlas,
    Models,
    Icons,
    Font,
}

/// Reusable asset bundle declaration (`bundles.<bundle_key>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetBundleRef {
    pub kind: AssetBundleKind,
    pub src: AssetRef,
}

/// Canonical attack-path category for `defaults.skills`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillPathKind {
    Projectile,
    Direct,
    Laser,
    Sweep,
    Around,
    ControlBeam,
    Suicide,
    Support,
}

/// Namespaced visual effect preset binding (`builtin:<name>` or `custom:<ns>/<name>`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VfxRef {
    pub preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

/// Declarative animation timing and type binding for a skill or state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimSpec {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windup_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

/// Model mesh and optional rig binding for a unit or building.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub src: AssetRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rig: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_rig: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
}

/// Visual and animation binding for a skill slot or custom state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillBindingVisual {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anim: Option<AnimSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfx: Option<VfxRef>,
}

/// Pack-level fallback visual presets indexed by skill path kind, terrain, or shield.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultsVisualSpec {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<SkillPathKind, SkillBindingVisual>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub terrains: BTreeMap<String, VfxRef>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shields: BTreeMap<String, VfxRef>,
}

/// Unit presentation spec (`manifest.units.<unit_key>`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UnitVisualSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portrait: Option<AssetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<AssetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, SkillBindingVisual>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub states: BTreeMap<String, BTreeMap<String, SkillBindingVisual>>,
}

/// Modifier presentation spec shared by technologies and equipments.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModifierVisualSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<AssetRef>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub visual_overrides: BTreeMap<String, Value>,
}

/// Technology presentation spec (`manifest.technologies.<unit_key>.<tech_key>`).
pub type TechVisualSpec = ModifierVisualSpec;

/// Commander battle skill presentation spec (`manifest.commander_skills.<skill_key>`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillVisualSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<AssetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegraph: Option<VfxRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfx: Option<VfxRef>,
}

/// Icon and portrait presentation spec for officers and energy tower skills.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IconVisualSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portrait: Option<AssetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<AssetRef>,
}

/// Tower, construction, and interceptor presentation spec (`manifest.buildings.<key>`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildingVisualSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<AssetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfx: Option<VfxRef>,
}

/// Buff status presentation spec (`manifest.buffs.<buff_key>`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuffVisualSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<AssetRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfx: Option<VfxRef>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub visual_overrides: BTreeMap<String, Value>,
}

/// Strict schema for a merged and source-pack-rebased `assets/manifest.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetsManifest {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, AssetRef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bundles: BTreeMap<String, AssetBundleRef>,
    #[serde(default)]
    pub defaults: DefaultsVisualSpec,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub units: BTreeMap<String, UnitVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub technologies: BTreeMap<String, BTreeMap<String, TechVisualSpec>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub equipments: BTreeMap<String, ModifierVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commander_skills: BTreeMap<String, SkillVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub officers: BTreeMap<String, IconVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub energy_tower_skills: BTreeMap<String, IconVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buildings: BTreeMap<String, BuildingVisualSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buffs: BTreeMap<String, BuffVisualSpec>,
}

impl AssetsManifest {
    /// Parses, rebases, and validates a raw `assets/manifest.json` string for a
    /// single pack.
    ///
    /// `manifest_dir_rel` is the directory containing the manifest relative to
    /// the pack root (for example `"assets"` for `"assets/manifest.json"`, or
    /// `""` when the manifest sits at the pack root).
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON is malformed, contains unknown fields,
    /// violates path safety, or fails schema/identifier validation.
    pub fn from_json(pack_id: &str, manifest_dir_rel: &str, text: &str) -> Result<Self, String> {
        let dir_rel = normalize_manifest_dir(manifest_dir_rel)?;
        let mut value: Value = serde_json::from_str(text)
            .map_err(|error| format!("invalid assets manifest JSON: {error}"))?;
        validate_layer_schema_version(&value)?;
        rebase_manifest_value(&mut value, pack_id, &dir_rel)?;
        let manifest: Self = serde_json::from_value(value)
            .map_err(|error| format!("invalid assets manifest: {error}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Validates all schema, identifier, and path invariants of the manifest.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != ASSETS_SCHEMA_VERSION {
            return Err(format!(
                "unsupported assets manifest schema_version {}, expected {ASSETS_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        for (locale, asset) in &self.i18n {
            validate_non_empty_key("i18n", locale)?;
            validate_asset_ref(&format!("i18n.{locale}"), asset)?;
        }
        for (key, bundle) in &self.bundles {
            validate_non_empty_key("bundles", key)?;
            validate_asset_ref(&format!("bundles.{key}.src"), &bundle.src)?;
        }
        self.validate_defaults()?;
        self.validate_units()?;
        self.validate_modifiers()?;
        self.validate_misc_entities()?;
        Ok(())
    }

    fn validate_defaults(&self) -> Result<(), String> {
        for (path_kind, binding) in &self.defaults.skills {
            validate_skill_binding(&format!("defaults.skills.{path_kind:?}"), binding)?;
        }
        for (key, vfx) in &self.defaults.terrains {
            validate_non_empty_key("defaults.terrains", key)?;
            validate_vfx(&format!("defaults.terrains.{key}"), vfx)?;
        }
        for (key, vfx) in &self.defaults.shields {
            validate_non_empty_key("defaults.shields", key)?;
            validate_vfx(&format!("defaults.shields.{key}"), vfx)?;
        }
        Ok(())
    }

    fn validate_units(&self) -> Result<(), String> {
        for (unit_key, unit) in &self.units {
            validate_non_empty_key("units", unit_key)?;
            if let Some(portrait) = &unit.portrait {
                validate_asset_ref(&format!("units.{unit_key}.portrait"), portrait)?;
            }
            if let Some(icon) = &unit.icon {
                validate_asset_ref(&format!("units.{unit_key}.icon"), icon)?;
            }
            if let Some(model) = &unit.model {
                validate_model(&format!("units.{unit_key}.model"), model)?;
            }
            for (skill_key, binding) in &unit.skills {
                validate_non_empty_key(&format!("units.{unit_key}.skills"), skill_key)?;
                validate_skill_binding(&format!("units.{unit_key}.skills.{skill_key}"), binding)?;
            }
            for (machine, states) in &unit.states {
                validate_non_empty_key(&format!("units.{unit_key}.states"), machine)?;
                for (state_key, binding) in states {
                    validate_non_empty_key(
                        &format!("units.{unit_key}.states.{machine}"),
                        state_key,
                    )?;
                    validate_skill_binding(
                        &format!("units.{unit_key}.states.{machine}.{state_key}"),
                        binding,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn validate_modifiers(&self) -> Result<(), String> {
        for (unit_key, techs) in &self.technologies {
            validate_non_empty_key("technologies", unit_key)?;
            for (tech_key, spec) in techs {
                validate_non_empty_key(&format!("technologies.{unit_key}"), tech_key)?;
                validate_modifier(&format!("technologies.{unit_key}.{tech_key}"), spec)?;
            }
        }
        for (equip_key, spec) in &self.equipments {
            validate_non_empty_key("equipments", equip_key)?;
            validate_modifier(&format!("equipments.{equip_key}"), spec)?;
        }
        for (buff_key, spec) in &self.buffs {
            validate_non_empty_key("buffs", buff_key)?;
            let ctx = format!("buffs.{buff_key}");
            if let Some(icon) = &spec.icon {
                validate_asset_ref(&format!("{ctx}.icon"), icon)?;
            }
            if let Some(vfx) = &spec.vfx {
                validate_vfx(&format!("{ctx}.vfx"), vfx)?;
            }
            validate_override_keys(&format!("{ctx}.visual_overrides"), &spec.visual_overrides)?;
        }
        Ok(())
    }

    fn validate_misc_entities(&self) -> Result<(), String> {
        for (skill_key, spec) in &self.commander_skills {
            validate_non_empty_key("commander_skills", skill_key)?;
            let ctx = format!("commander_skills.{skill_key}");
            if let Some(icon) = &spec.icon {
                validate_asset_ref(&format!("{ctx}.icon"), icon)?;
            }
            if let Some(telegraph) = &spec.telegraph {
                validate_vfx(&format!("{ctx}.telegraph"), telegraph)?;
            }
            if let Some(vfx) = &spec.vfx {
                validate_vfx(&format!("{ctx}.vfx"), vfx)?;
            }
        }
        for (officer_key, spec) in &self.officers {
            validate_non_empty_key("officers", officer_key)?;
            validate_icon_spec(&format!("officers.{officer_key}"), spec)?;
        }
        for (skill_key, spec) in &self.energy_tower_skills {
            validate_non_empty_key("energy_tower_skills", skill_key)?;
            validate_icon_spec(&format!("energy_tower_skills.{skill_key}"), spec)?;
        }
        for (building_key, spec) in &self.buildings {
            validate_non_empty_key("buildings", building_key)?;
            let ctx = format!("buildings.{building_key}");
            if let Some(icon) = &spec.icon {
                validate_asset_ref(&format!("{ctx}.icon"), icon)?;
            }
            if let Some(model) = &spec.model {
                validate_model(&format!("{ctx}.model"), model)?;
            }
            if let Some(vfx) = &spec.vfx {
                validate_vfx(&format!("{ctx}.vfx"), vfx)?;
            }
        }
        Ok(())
    }

    /// Visits every rebased [`AssetRef`] referenced by this manifest in
    /// deterministic order.
    pub fn visit_asset_refs<'a>(&'a self, mut visit: impl FnMut(&str, &'a AssetRef)) {
        for (locale, asset) in &self.i18n {
            visit(&format!("i18n.{locale}"), asset);
        }
        for (key, bundle) in &self.bundles {
            visit(&format!("bundles.{key}.src"), &bundle.src);
        }
        for (unit_key, unit) in &self.units {
            if let Some(portrait) = &unit.portrait {
                visit(&format!("units.{unit_key}.portrait"), portrait);
            }
            if let Some(icon) = &unit.icon {
                visit(&format!("units.{unit_key}.icon"), icon);
            }
            if let Some(model) = &unit.model {
                visit(&format!("units.{unit_key}.model.src"), &model.src);
            }
        }
        for (unit_key, techs) in &self.technologies {
            for (tech_key, spec) in techs {
                if let Some(icon) = &spec.icon {
                    visit(&format!("technologies.{unit_key}.{tech_key}.icon"), icon);
                }
            }
        }
        for (key, spec) in &self.equipments {
            if let Some(icon) = &spec.icon {
                visit(&format!("equipments.{key}.icon"), icon);
            }
        }
        for (key, spec) in &self.commander_skills {
            if let Some(icon) = &spec.icon {
                visit(&format!("commander_skills.{key}.icon"), icon);
            }
        }
        for (key, spec) in &self.officers {
            if let Some(portrait) = &spec.portrait {
                visit(&format!("officers.{key}.portrait"), portrait);
            }
            if let Some(icon) = &spec.icon {
                visit(&format!("officers.{key}.icon"), icon);
            }
        }
        for (key, spec) in &self.energy_tower_skills {
            if let Some(portrait) = &spec.portrait {
                visit(&format!("energy_tower_skills.{key}.portrait"), portrait);
            }
            if let Some(icon) = &spec.icon {
                visit(&format!("energy_tower_skills.{key}.icon"), icon);
            }
        }
        for (key, spec) in &self.buildings {
            if let Some(icon) = &spec.icon {
                visit(&format!("buildings.{key}.icon"), icon);
            }
            if let Some(model) = &spec.model {
                visit(&format!("buildings.{key}.model.src"), &model.src);
            }
        }
        for (key, spec) in &self.buffs {
            if let Some(icon) = &spec.icon {
                visit(&format!("buffs.{key}.icon"), icon);
            }
        }
    }
}

/// Localized display text for a single entity or technology.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct I18nEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<String>,
}

/// Strict schema for one locale file (`assets/i18n/<locale>.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct I18nLocaleTable {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub units: BTreeMap<String, I18nEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub technologies: BTreeMap<String, BTreeMap<String, I18nEntry>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub equipments: BTreeMap<String, I18nEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub commander_skills: BTreeMap<String, I18nEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub officers: BTreeMap<String, I18nEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub energy_tower_skills: BTreeMap<String, I18nEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub buildings: BTreeMap<String, I18nEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub buffs: BTreeMap<String, I18nEntry>,
}

/// Entity table domain in [`I18nCatalog`] (non-nested domains).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum I18nDomain {
    Unit,
    Equipment,
    CommanderSkill,
    Officer,
    EnergyTowerSkill,
    Building,
    Buff,
}

/// Text slot inside an [`I18nEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum I18nField {
    Name,
    Summary,
    Effect,
    Description,
    Codex,
}

impl I18nEntry {
    /// Returns the non-empty text for `field`, if present.
    #[must_use]
    pub fn field(&self, field: I18nField) -> Option<&str> {
        let raw = match field {
            I18nField::Name => self.name.as_deref(),
            I18nField::Summary => self.summary.as_deref(),
            I18nField::Effect => self.effect.as_deref(),
            I18nField::Description => self.description.as_deref(),
            I18nField::Codex => self.codex.as_deref(),
        };
        raw.filter(|text| !text.is_empty())
    }
}

/// Merged multi-locale localization catalog loaded from `assets/i18n/`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct I18nCatalog {
    pub locales: BTreeMap<String, I18nLocaleTable>,
}

impl I18nCatalog {
    /// Returns the table for an exact locale tag, if loaded.
    #[must_use]
    pub fn locale(&self, locale: &str) -> Option<&I18nLocaleTable> {
        self.locales.get(locale)
    }

    /// Looks up an exact-locale entry in a flat entity domain.
    #[must_use]
    pub fn entry(&self, locale: &str, domain: I18nDomain, key: &str) -> Option<&I18nEntry> {
        let table = self.locales.get(locale)?;
        match domain {
            I18nDomain::Unit => table.units.get(key),
            I18nDomain::Equipment => table.equipments.get(key),
            I18nDomain::CommanderSkill => table.commander_skills.get(key),
            I18nDomain::Officer => table.officers.get(key),
            I18nDomain::EnergyTowerSkill => table.energy_tower_skills.get(key),
            I18nDomain::Building => table.buildings.get(key),
            I18nDomain::Buff => table.buffs.get(key),
        }
    }

    /// Looks up an exact-locale technology entry (`technologies.<unit_key>.<tech_key>`).
    #[must_use]
    pub fn tech_entry(&self, locale: &str, unit_key: &str, tech_key: &str) -> Option<&I18nEntry> {
        self.locales
            .get(locale)?
            .technologies
            .get(unit_key)?
            .get(tech_key)
    }

    /// Resolves a text field using the deterministic fallback chain
    /// `target locale -> "en"`.
    #[must_use]
    pub fn resolve_field(
        &self,
        locale: &str,
        domain: I18nDomain,
        key: &str,
        field: I18nField,
    ) -> Option<&str> {
        if let Some(text) = self.entry(locale, domain, key).and_then(|e| e.field(field)) {
            return Some(text);
        }
        if locale != "en" {
            return self.entry("en", domain, key).and_then(|e| e.field(field));
        }
        None
    }

    /// Resolves a technology text field using the deterministic fallback chain
    /// `target locale -> "en"`.
    #[must_use]
    pub fn resolve_tech_field(
        &self,
        locale: &str,
        unit_key: &str,
        tech_key: &str,
        field: I18nField,
    ) -> Option<&str> {
        if let Some(text) = self
            .tech_entry(locale, unit_key, tech_key)
            .and_then(|e| e.field(field))
        {
            return Some(text);
        }
        if locale != "en" {
            return self
                .tech_entry("en", unit_key, tech_key)
                .and_then(|e| e.field(field));
        }
        None
    }

    /// Resolves an entity display name using the deterministic fallback chain:
    /// `target locale -> "en" -> prettify_key(key)`.
    #[must_use]
    pub fn resolve_name(&self, locale: &str, domain: I18nDomain, key: &str) -> String {
        self.resolve_field(locale, domain, key, I18nField::Name)
            .map_or_else(|| prettify_key(key), str::to_owned)
    }

    /// Resolves a technology display name using the deterministic fallback chain:
    /// `target locale -> "en" -> prettify_key(tech_key)`.
    #[must_use]
    pub fn resolve_tech_name(&self, locale: &str, unit_key: &str, tech_key: &str) -> String {
        self.resolve_tech_field(locale, unit_key, tech_key, I18nField::Name)
            .map_or_else(|| prettify_key(tech_key), str::to_owned)
    }

    /// Resolves an entity text field (`target locale -> "en"`) and interpolates
    /// `{field}` placeholders from `params`. Unmatched placeholders are kept
    /// verbatim.
    #[must_use]
    pub fn render_field(
        &self,
        locale: &str,
        domain: I18nDomain,
        key: &str,
        field: I18nField,
        params: &BTreeMap<String, String>,
    ) -> Option<String> {
        let template = self.resolve_field(locale, domain, key, field)?;
        Some(interpolate_template(template, params))
    }

    /// Resolves a technology text field (`target locale -> "en"`) and
    /// interpolates `{field}` placeholders from `params`.
    #[must_use]
    pub fn render_tech_field(
        &self,
        locale: &str,
        unit_key: &str,
        tech_key: &str,
        field: I18nField,
        params: &BTreeMap<String, String>,
    ) -> Option<String> {
        let template = self.resolve_tech_field(locale, unit_key, tech_key, field)?;
        Some(interpolate_template(template, params))
    }
}

/// One in-memory asset layer passed to [`LoadedAssets::from_json_layers`].
#[derive(Clone, Copy, Debug)]
pub struct AssetLayerInput<'a> {
    pub pack_id: &'a str,
    pub manifest_dir_rel: &'a str,
    pub manifest_json: &'a str,
    pub i18n_files: &'a BTreeMap<String, String>,
}

/// Merged, validated, and source-pack-rebased visual and localization assets
/// loaded from a `ModPack` and its overlays.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedAssets {
    pub manifest: AssetsManifest,
    pub i18n: I18nCatalog,
    /// Mapping from declaring pack `id` to its root directory on disk (empty
    /// for in-memory assets loaded via [`LoadedAssets::from_json`]).
    pub pack_roots: BTreeMap<String, PathBuf>,
}

impl LoadedAssets {
    /// Loads and validates assets from a single base `ModPack` directory.
    /// Returns `Ok(None)` when the pack declares no `assets_manifest`.
    ///
    /// # Errors
    ///
    /// Returns an error if the pack manifest, assets manifest, any referenced
    /// i18n JSON, or any referenced asset file is missing or invalid.
    pub fn load_dir(base_dir: impl AsRef<Path>) -> Result<Option<Self>, String> {
        Self::load_with_overlays(base_dir, &[] as &[&Path])
    }

    /// Loads, RFC 7396-merges, rebases, and fail-closed validates assets across
    /// a base `ModPack` directory and ordered overlay directories.
    ///
    /// Returns `Ok(None)` when neither the base pack nor any overlay declares
    /// `assets_manifest`.
    ///
    /// # Errors
    ///
    /// Returns an error if any pack manifest, `assets/manifest.json`, i18n file,
    /// identifier, path safety rule, or referenced asset file fails validation.
    pub fn load_with_overlays(
        base_dir: impl AsRef<Path>,
        overlay_dirs: &[impl AsRef<Path>],
    ) -> Result<Option<Self>, String> {
        let layers = collect_pack_layers(base_dir.as_ref(), overlay_dirs)?;
        Self::load_from_layers(layers)
    }

    /// Loads, RFC 7396-merges, rebases, and validates `assets/` across a base
    /// `.mpack` byte slice and ordered overlay `.mpack` byte slices (for WASM
    /// and in-memory consumers).
    ///
    /// # Errors
    ///
    /// Returns an error if any archive, manifest, `assets/manifest.json`, i18n
    /// file, or referenced asset entry fails validation.
    #[cfg(feature = "archive-memory")]
    pub fn load_mpack_bytes(
        base_bytes: &[u8],
        overlay_bytes: &[&[u8]],
    ) -> Result<Option<Self>, String> {
        let mut layers = Vec::with_capacity(1 + overlay_bytes.len());
        let mut base_source = PackSource::from_mpack_bytes("base.mpack", base_bytes.to_vec())?;
        let base_manifest = PackManifest::from_source(&mut base_source)?;
        layers.push((base_manifest, base_source));
        for (idx, bytes) in overlay_bytes.iter().enumerate() {
            let mut source =
                PackSource::from_mpack_bytes(format!("overlay-{idx}.mpack"), (*bytes).to_vec())?;
            let manifest = PackManifest::from_source(&mut source)?;
            layers.push((manifest, source));
        }
        Self::load_from_layers(layers)
    }

    fn load_from_layers(
        mut layers: Vec<(PackManifest, PackSource)>,
    ) -> Result<Option<Self>, String> {
        if !layers
            .iter()
            .any(|(manifest, _)| manifest.assets_manifest.is_some())
        {
            return Ok(None);
        }

        let mut merged_manifest = Value::Object(Map::new());
        let mut merged_i18n: BTreeMap<String, Value> = BTreeMap::new();
        let mut pack_roots: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut asset_boundaries: BTreeMap<String, AssetBoundary> = BTreeMap::new();

        for (pack_manifest, source) in &mut layers {
            merge_asset_layer(
                pack_manifest,
                source,
                &mut merged_manifest,
                &mut merged_i18n,
                &mut pack_roots,
                &mut asset_boundaries,
            )?;
        }

        let loaded = finalize_loaded_assets(merged_manifest, merged_i18n, pack_roots)?;
        loaded.verify_source_files(&asset_boundaries, &layers)?;
        Ok(Some(loaded))
    }

    /// Parses, rebases, and validates an in-memory `assets/manifest.json` and
    /// locale JSON payloads without filesystem access (for WASM, RPC, and tests).
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest or any locale JSON fails validation, or
    /// if a locale declared in `manifest.i18n` is missing from `i18n_files`.
    pub fn from_json(
        pack_id: &str,
        manifest_dir_rel: &str,
        manifest_json: &str,
        i18n_files: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Self::from_json_layers(&[AssetLayerInput {
            pack_id,
            manifest_dir_rel,
            manifest_json,
            i18n_files,
        }])
    }

    /// Parses, RFC 7396-merges, rebases, and validates ordered in-memory asset
    /// layers (base pack + overlays) without filesystem access.
    ///
    /// Call [`LoadedAssets::verify_files_with`] afterwards if the host provides
    /// a backing file index/store to verify existence of binary assets.
    ///
    /// # Errors
    ///
    /// Returns an error if `layers` is empty, pack IDs duplicate, or any layer's
    /// manifest or `i18n` JSON fails schema, path-safety, or identifier validation.
    pub fn from_json_layers(layers: &[AssetLayerInput<'_>]) -> Result<Self, String> {
        if layers.is_empty() {
            return Err("at least one asset layer is required".to_owned());
        }
        let mut seen_ids = BTreeSet::new();
        let mut merged_manifest = Value::Object(Map::new());
        let mut merged_i18n: BTreeMap<String, Value> = BTreeMap::new();

        for layer in layers {
            if layer.pack_id.trim().is_empty() {
                return Err("asset layer pack_id must not be empty".to_owned());
            }
            if !seen_ids.insert(layer.pack_id) {
                return Err(format!(
                    "duplicate pack id {:?} in in-memory asset stack",
                    layer.pack_id
                ));
            }
            let dir_rel = normalize_manifest_dir(layer.manifest_dir_rel)?;
            let mut layer_value: Value = serde_json::from_str(layer.manifest_json)
                .map_err(|error| format!("invalid assets manifest JSON: {error}"))?;
            validate_layer_schema_version(&layer_value)?;
            merge_in_memory_i18n_layer(&layer_value, layer.i18n_files, &mut merged_i18n)?;
            rebase_manifest_value(&mut layer_value, layer.pack_id, &dir_rel)?;
            merge_json_patch(&mut merged_manifest, layer_value);
        }

        finalize_loaded_assets(merged_manifest, merged_i18n, BTreeMap::new())
    }

    /// Verifies that every surviving [`AssetRef`] exists according to a
    /// caller-supplied file-index predicate (useful for in-memory/WASM carriers).
    ///
    /// # Errors
    ///
    /// Returns an error naming the first missing `(pack_id, path)`.
    pub fn verify_files_with(
        &self,
        mut exists: impl FnMut(&AssetRef) -> bool,
    ) -> Result<(), String> {
        let mut missing_error: Option<String> = None;
        self.manifest.visit_asset_refs(|field_path, asset_ref| {
            if missing_error.is_none() && !exists(asset_ref) {
                missing_error = Some(format!(
                    "missing asset file for `{field_path}` in pack {:?}: {}",
                    asset_ref.pack_id, asset_ref.path
                ));
            }
        });
        if let Some(error) = missing_error {
            return Err(error);
        }
        Ok(())
    }

    fn verify_source_files(
        &self,
        asset_boundaries: &BTreeMap<String, AssetBoundary>,
        #[cfg_attr(not(feature = "archive-memory"), allow(unused_variables))] layers: &[(
            PackManifest,
            PackSource,
        )],
    ) -> Result<(), String> {
        let mut missing_error: Option<String> = None;
        self.manifest.visit_asset_refs(|field_path, asset_ref| {
            if missing_error.is_some() {
                return;
            }
            let Some(boundary) = asset_boundaries.get(&asset_ref.pack_id) else {
                missing_error = Some(format!(
                    "asset `{field_path}` missing containment boundary for pack {:?}",
                    asset_ref.pack_id
                ));
                return;
            };
            let ctx = format!("asset `{field_path}` in pack {:?}", asset_ref.pack_id);
            match boundary {
                AssetBoundary::Dir { root, asset_dir } => {
                    let full_path = root.join(&asset_ref.path);
                    if let Err(error) = resolve_contained_file(asset_dir, &full_path, &ctx) {
                        missing_error = Some(error);
                    }
                }
                #[cfg(feature = "archive-memory")]
                AssetBoundary::Archive { manifest_dir_rel } => {
                    let Some((_, source)) = layers
                        .iter()
                        .find(|(manifest, _)| manifest.id == asset_ref.pack_id)
                    else {
                        missing_error = Some(format!(
                            "asset `{field_path}` references unknown source pack {:?}",
                            asset_ref.pack_id
                        ));
                        return;
                    };
                    let rel = Path::new(&asset_ref.path);
                    if !manifest_dir_rel.as_os_str().is_empty()
                        && !rel.starts_with(manifest_dir_rel)
                    {
                        missing_error = Some(format!(
                            "{ctx}: path {} escapes allowed directory {}",
                            rel.display(),
                            manifest_dir_rel.display()
                        ));
                        return;
                    }
                    if !source.has_file(rel) {
                        missing_error = Some(format!(
                            "missing asset file for {ctx}: {} in {}",
                            rel.display(),
                            source.path().display()
                        ));
                    }
                }
            }
        });
        if let Some(error) = missing_error {
            return Err(error);
        }
        Ok(())
    }

    /// Resolves a rebased [`AssetRef`] to an absolute filesystem path under its
    /// declaring source pack root.
    #[must_use]
    pub fn resolve_path(&self, asset: &AssetRef) -> Option<PathBuf> {
        self.pack_roots
            .get(&asset.pack_id)
            .map(|root| root.join(&asset.path))
    }
}

/// Converts a `snake_case` or `kebab-case` semantic key into Title Case for the
/// final localization fallback (for example `"double_burst"` -> `"Double Burst"`).
#[must_use]
pub fn prettify_key(key: &str) -> String {
    let mut words = Vec::new();
    for segment in key.split(['_', '-']) {
        if segment.is_empty() {
            continue;
        }
        let mut chars = segment.chars();
        if let Some(first) = chars.next() {
            let mut word = String::new();
            for upper in first.to_uppercase() {
                word.push(upper);
            }
            word.push_str(chars.as_str());
            words.push(word);
        }
    }
    if words.is_empty() {
        key.to_owned()
    } else {
        words.join(" ")
    }
}

/// Replaces `{field}` placeholders in `template` using `params`.
///
/// Unmatched placeholders, empty `{}` braces, and unclosed braces are preserved
/// verbatim; plain static text passes through unchanged.
#[must_use]
pub fn interpolate_template(template: &str, params: &BTreeMap<String, String>) -> String {
    interpolate_template_with(template, |key| params.get(key).cloned())
}

/// Replaces `{field}` placeholders in `template` by looking up keys (including
/// dotted paths like `attack.base_damage`) in a JSON `Value`.
///
/// Strings, numbers, and booleans are formatted cleanly; objects, arrays,
/// `null`, and missing keys leave the original `{field}` placeholder intact.
#[must_use]
pub fn interpolate_template_value(template: &str, context: &Value) -> String {
    interpolate_template_with(template, |key| lookup_json_scalar(context, key))
}

/// Replaces `{field}` placeholders in `template` using a caller-supplied lookup
/// closure.
#[must_use]
pub fn interpolate_template_with<F>(template: &str, mut lookup: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            output.push_str(&rest[open..]);
            return output;
        };
        let inside = &after_open[..close];
        if let Some(nested_open) = inside.find('{') {
            output.push('{');
            output.push_str(&inside[..nested_open]);
            rest = &after_open[nested_open..];
            continue;
        }
        if is_valid_placeholder_key(inside)
            && let Some(replacement) = lookup(inside)
        {
            output.push_str(&replacement);
        } else {
            output.push('{');
            output.push_str(inside);
            output.push('}');
        }
        rest = &after_open[close + 1..];
    }
    output.push_str(rest);
    output
}

fn is_valid_placeholder_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn lookup_json_scalar(context: &Value, key: &str) -> Option<String> {
    let target = if let Some(direct) = context.get(key) {
        direct
    } else {
        let mut current = context;
        for segment in key.split('.') {
            current = current.get(segment)?;
        }
        current
    };
    match target {
        Value::String(text) => Some(text.clone()),
        Value::Number(num) => Some(num.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

fn finalize_loaded_assets(
    merged_manifest: Value,
    merged_i18n: BTreeMap<String, Value>,
    pack_roots: BTreeMap<String, PathBuf>,
) -> Result<LoadedAssets, String> {
    let manifest: AssetsManifest = serde_json::from_value(merged_manifest)
        .map_err(|error| format!("invalid merged assets manifest: {error}"))?;
    manifest.validate()?;

    let mut locales = BTreeMap::new();
    for (locale, value) in merged_i18n {
        let table: I18nLocaleTable = serde_json::from_value(value)
            .map_err(|error| format!("invalid merged i18n table for locale {locale:?}: {error}"))?;
        locales.insert(locale, table);
    }

    Ok(LoadedAssets {
        manifest,
        i18n: I18nCatalog { locales },
        pack_roots,
    })
}

fn resolve_contained_file(
    boundary_dir: &Path,
    target: &Path,
    context: &str,
) -> Result<PathBuf, String> {
    let canonical_boundary = fs::canonicalize(boundary_dir).map_err(|error| {
        format!(
            "{context}: cannot resolve boundary directory {}: {error}",
            boundary_dir.display()
        )
    })?;
    let canonical_target = fs::canonicalize(target).map_err(|error| {
        format!(
            "missing asset file for {context}: {} ({error})",
            target.display()
        )
    })?;
    if !canonical_target.starts_with(&canonical_boundary) {
        return Err(format!(
            "{context}: resolved path {} escapes allowed directory {}",
            canonical_target.display(),
            canonical_boundary.display()
        ));
    }
    if !canonical_target.is_file() {
        return Err(format!(
            "missing asset file for {context}: {} is not a regular file",
            canonical_target.display()
        ));
    }
    Ok(canonical_target)
}

enum AssetBoundary {
    Dir {
        root: PathBuf,
        asset_dir: PathBuf,
    },
    #[cfg(feature = "archive-memory")]
    Archive {
        manifest_dir_rel: PathBuf,
    },
}

/// Validates a standalone pack or overlay source's `assets_manifest` (if
/// declared), returning `Ok(true)` when assets are present and valid.
#[cfg(feature = "archive")]
pub(crate) fn validate_single_source_assets(
    source: &mut PackSource,
    manifest: &PackManifest,
) -> Result<bool, String> {
    if manifest.assets_manifest.is_none() {
        return Ok(false);
    }
    let mut merged_manifest = Value::Object(Map::new());
    let mut merged_i18n: BTreeMap<String, Value> = BTreeMap::new();
    let mut pack_roots: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut asset_boundaries: BTreeMap<String, AssetBoundary> = BTreeMap::new();
    merge_asset_layer(
        manifest,
        source,
        &mut merged_manifest,
        &mut merged_i18n,
        &mut pack_roots,
        &mut asset_boundaries,
    )?;
    let loaded = finalize_loaded_assets(merged_manifest, merged_i18n, pack_roots)?;
    let mut missing_error: Option<String> = None;
    loaded.manifest.visit_asset_refs(|field_path, asset_ref| {
        if missing_error.is_some() {
            return;
        }
        let Some(boundary) = asset_boundaries.get(&asset_ref.pack_id) else {
            return;
        };
        let ctx = format!("asset `{field_path}` in pack {:?}", asset_ref.pack_id);
        match boundary {
            AssetBoundary::Dir { root, asset_dir } => {
                if let Err(error) =
                    resolve_contained_file(asset_dir, &root.join(&asset_ref.path), &ctx)
                {
                    missing_error = Some(error);
                }
            }
            AssetBoundary::Archive { manifest_dir_rel } => {
                let rel = Path::new(&asset_ref.path);
                if !manifest_dir_rel.as_os_str().is_empty() && !rel.starts_with(manifest_dir_rel) {
                    missing_error = Some(format!(
                        "{ctx}: path {} escapes allowed directory {}",
                        rel.display(),
                        manifest_dir_rel.display()
                    ));
                    return;
                }
                if !source.has_file(rel) {
                    missing_error = Some(format!(
                        "missing asset file for {ctx}: {} in {}",
                        rel.display(),
                        source.path().display()
                    ));
                }
            }
        }
    });
    if let Some(error) = missing_error {
        return Err(error);
    }
    Ok(true)
}

fn collect_pack_layers(
    base_dir: &Path,
    overlay_dirs: &[impl AsRef<Path>],
) -> Result<Vec<(PackManifest, PackSource)>, String> {
    let mut base_source = PackSource::open(base_dir)?;
    let base_manifest = PackManifest::from_source(&mut base_source)?;
    if base_manifest.kind != PackKind::Pack {
        return Err(format!(
            "{}: expected base pack (`kind: \"pack\"`), found `kind: \"overlay\"`",
            base_source.path().display()
        ));
    }

    let mut layers = Vec::with_capacity(1 + overlay_dirs.len());
    let mut seen_ids = BTreeSet::new();
    seen_ids.insert(base_manifest.id.clone());
    let base_id = base_manifest.id.clone();
    layers.push((base_manifest, base_source));

    for overlay_ref in overlay_dirs {
        let mut overlay_source = PackSource::open(overlay_ref.as_ref())?;
        let overlay_manifest = PackManifest::from_source(&mut overlay_source)?;
        if overlay_manifest.kind != PackKind::Overlay {
            return Err(format!(
                "{}: expected overlay pack (`kind: \"overlay\"`), found `kind: \"pack\"`",
                overlay_source.path().display()
            ));
        }
        if let Some(expected_base) = &overlay_manifest.extends
            && expected_base != &base_id
        {
            return Err(format!(
                "overlay {:?} extends {:?}, but base pack id is {:?}",
                overlay_manifest.id, expected_base, base_id
            ));
        }
        if !seen_ids.insert(overlay_manifest.id.clone()) {
            return Err(format!(
                "duplicate pack id {:?} in overlay stack",
                overlay_manifest.id
            ));
        }
        ensure_overlay_non_empty(&overlay_source, &overlay_manifest)?;
        layers.push((overlay_manifest, overlay_source));
    }
    Ok(layers)
}

fn merge_asset_layer(
    pack_manifest: &PackManifest,
    source: &mut PackSource,
    merged_manifest: &mut Value,
    merged_i18n: &mut BTreeMap<String, Value>,
    pack_roots: &mut BTreeMap<String, PathBuf>,
    asset_boundaries: &mut BTreeMap<String, AssetBoundary>,
) -> Result<(), String> {
    let Some(manifest_rel_raw) = &pack_manifest.assets_manifest else {
        return Ok(());
    };
    let manifest_rel = validate_relative_path("assets_manifest", manifest_rel_raw)?;
    let manifest_dir_rel = manifest_rel
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let (text, boundary, label) = match source {
        PackSource::Dir(root) => {
            let manifest_path = root.join(&manifest_rel);
            let canonical_manifest = resolve_contained_file(
                root,
                &manifest_path,
                &format!("`assets_manifest` in pack {:?}", pack_manifest.id),
            )?;
            let asset_boundary =
                fs::canonicalize(manifest_path.parent().unwrap_or(root)).map_err(|error| {
                    format!(
                        "cannot resolve assets directory for pack {:?}: {error}",
                        pack_manifest.id
                    )
                })?;
            if !asset_boundary.starts_with(root.as_path()) {
                return Err(format!(
                    "`assets_manifest` directory {} escapes pack root {}",
                    asset_boundary.display(),
                    root.display()
                ));
            }
            let text = fs::read_to_string(&canonical_manifest).map_err(|error| {
                format!("cannot read {}: {error}", canonical_manifest.display())
            })?;
            let label = canonical_manifest.display().to_string();
            let boundary = AssetBoundary::Dir {
                root: root.clone(),
                asset_dir: asset_boundary,
            };
            (text, boundary, label)
        }
        #[cfg(feature = "archive-memory")]
        PackSource::Archive(archive) => {
            let text = archive.read_text(&manifest_rel)?;
            let label = format!("{} ({})", manifest_rel.display(), archive.path().display());
            let boundary = AssetBoundary::Archive {
                manifest_dir_rel: manifest_dir_rel.clone(),
            };
            (text, boundary, label)
        }
    };

    let mut layer_value: Value =
        serde_json::from_str(&text).map_err(|error| format!("invalid JSON in {label}: {error}"))?;
    validate_layer_schema_version(&layer_value).map_err(|error| format!("{label}: {error}"))?;

    merge_source_i18n_layer(
        source,
        &boundary,
        &manifest_dir_rel,
        &layer_value,
        merged_i18n,
    )
    .map_err(|error| format!("{label}: {error}"))?;
    rebase_manifest_value(&mut layer_value, &pack_manifest.id, &manifest_dir_rel)
        .map_err(|error| format!("{label}: {error}"))?;

    merge_json_patch(merged_manifest, layer_value);
    pack_roots.insert(pack_manifest.id.clone(), source.path().to_path_buf());
    asset_boundaries.insert(pack_manifest.id.clone(), boundary);
    Ok(())
}

fn normalize_manifest_dir(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw == "." {
        return Ok(PathBuf::new());
    }
    validate_relative_path("assets_manifest_dir", raw)
}

fn validate_layer_schema_version(value: &Value) -> Result<(), String> {
    let Some(obj) = value.as_object() else {
        return Err("assets manifest must be a JSON object".to_owned());
    };
    let Some(version) = obj.get("schema_version") else {
        return Err("missing required field `schema_version`".to_owned());
    };
    let Some(version_u64) = version.as_u64() else {
        return Err(format!(
            "invalid `schema_version` {version}, expected integer {ASSETS_SCHEMA_VERSION}"
        ));
    };
    if version_u64 != u64::from(ASSETS_SCHEMA_VERSION) {
        return Err(format!(
            "unsupported assets manifest schema_version {version_u64}, expected {ASSETS_SCHEMA_VERSION}"
        ));
    }
    Ok(())
}

fn merge_source_i18n_layer(
    source: &mut PackSource,
    boundary: &AssetBoundary,
    manifest_dir_rel: &Path,
    layer_value: &Value,
    merged_i18n: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    merge_i18n_layer_with(layer_value, merged_i18n, |locale, rel_raw| {
        let field = format!("i18n.{locale}");
        let rebased = rebase_relative_path(&field, manifest_dir_rel, rel_raw)?;
        let (text, label) = match (source.path().to_path_buf(), boundary) {
            (_, AssetBoundary::Dir { root, asset_dir }) => {
                let full_path = root.join(&rebased);
                let canonical = resolve_contained_file(asset_dir, &full_path, &field)?;
                let text = fs::read_to_string(&canonical).map_err(|error| {
                    format!("cannot read i18n file {}: {error}", canonical.display())
                })?;
                (text, canonical.display().to_string())
            }
            #[cfg(feature = "archive-memory")]
            (archive_path, AssetBoundary::Archive { manifest_dir_rel }) => {
                let rel = Path::new(&rebased);
                if !manifest_dir_rel.as_os_str().is_empty() && !rel.starts_with(manifest_dir_rel) {
                    return Err(format!(
                        "{field}: path {} escapes allowed directory {}",
                        rel.display(),
                        manifest_dir_rel.display()
                    ));
                }
                let text = source.read_text(rel)?;
                (text, format!("{rebased} ({})", archive_path.display()))
            }
        };
        let locale_value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("invalid JSON in {label}: {error}"))?;
        if !locale_value.is_object() {
            return Err(format!("{label}: expected a JSON object"));
        }
        Ok(locale_value)
    })
}

fn merge_in_memory_i18n_layer(
    layer_value: &Value,
    i18n_files: &BTreeMap<String, String>,
    merged_i18n: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    merge_i18n_layer_with(layer_value, merged_i18n, |locale, _rel_raw| {
        let text = i18n_files.get(locale).ok_or_else(|| {
            format!("missing in-memory i18n payload for declared locale {locale:?}")
        })?;
        let locale_value: Value = serde_json::from_str(text)
            .map_err(|error| format!("invalid i18n JSON for locale {locale:?}: {error}"))?;
        if !locale_value.is_object() {
            return Err(format!("i18n.{locale}: expected a JSON object"));
        }
        Ok(locale_value)
    })
}

fn merge_i18n_layer_with(
    layer_value: &Value,
    merged_i18n: &mut BTreeMap<String, Value>,
    mut load_locale: impl FnMut(&str, &str) -> Result<Value, String>,
) -> Result<(), String> {
    let Some(i18n_val) = layer_value.as_object().and_then(|obj| obj.get("i18n")) else {
        return Ok(());
    };
    if i18n_val.is_null() {
        merged_i18n.clear();
        return Ok(());
    }
    let Some(i18n_map) = i18n_val.as_object() else {
        return Err(
            "`i18n` must be a JSON object mapping locale tags to relative paths".to_owned(),
        );
    };
    for (locale, entry) in i18n_map {
        validate_non_empty_key("i18n", locale)?;
        if entry.is_null() {
            merged_i18n.remove(locale);
            continue;
        }
        let Some(rel_raw) = entry.as_str() else {
            return Err(format!(
                "i18n.{locale}: expected relative path string or null"
            ));
        };
        let locale_value = load_locale(locale, rel_raw)?;
        let slot = merged_i18n
            .entry(locale.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        merge_json_patch(slot, locale_value);
    }
    Ok(())
}

fn rebase_manifest_value(
    value: &mut Value,
    pack_id: &str,
    manifest_dir_rel: &Path,
) -> Result<(), String> {
    let Some(root) = value.as_object_mut() else {
        return Err("assets manifest must be a JSON object".to_owned());
    };

    if let Some(i18n) = root.get_mut("i18n") {
        rebase_string_map(i18n, "i18n", pack_id, manifest_dir_rel)?;
    }
    if let Some(bundles) = root.get_mut("bundles") {
        rebase_object_map(bundles, "bundles", |ctx, obj| {
            rebase_optional_field(obj, "src", ctx, pack_id, manifest_dir_rel)
        })?;
    }
    if let Some(units) = root.get_mut("units") {
        rebase_object_map(units, "units", |ctx, obj| {
            rebase_optional_field(obj, "portrait", ctx, pack_id, manifest_dir_rel)?;
            rebase_optional_field(obj, "icon", ctx, pack_id, manifest_dir_rel)?;
            rebase_model_src(obj, ctx, pack_id, manifest_dir_rel)
        })?;
    }
    if let Some(technologies) = root.get_mut("technologies") {
        rebase_technologies_section(technologies, pack_id, manifest_dir_rel)?;
    }
    for (section, fields) in [
        ("equipments", &["icon"][..]),
        ("commander_skills", &["icon"][..]),
        ("officers", &["portrait", "icon"][..]),
        ("energy_tower_skills", &["portrait", "icon"][..]),
        ("buffs", &["icon"][..]),
    ] {
        if let Some(map_val) = root.get_mut(section) {
            rebase_object_map(map_val, section, |ctx, obj| {
                for field in fields {
                    rebase_optional_field(obj, field, ctx, pack_id, manifest_dir_rel)?;
                }
                Ok(())
            })?;
        }
    }
    if let Some(buildings) = root.get_mut("buildings") {
        rebase_object_map(buildings, "buildings", |ctx, obj| {
            rebase_optional_field(obj, "icon", ctx, pack_id, manifest_dir_rel)?;
            rebase_model_src(obj, ctx, pack_id, manifest_dir_rel)
        })?;
    }
    Ok(())
}

fn rebase_technologies_section(
    technologies: &mut Value,
    pack_id: &str,
    manifest_dir_rel: &Path,
) -> Result<(), String> {
    rebase_object_map(technologies, "technologies", |unit_ctx, unit_map| {
        for (tech_key, tech_val) in unit_map.iter_mut() {
            if tech_val.is_null() {
                continue;
            }
            let Some(tech_obj) = tech_val.as_object_mut() else {
                return Err(format!(
                    "{unit_ctx}.{tech_key}: expected JSON object or null"
                ));
            };
            rebase_optional_field(
                tech_obj,
                "icon",
                &format!("{unit_ctx}.{tech_key}"),
                pack_id,
                manifest_dir_rel,
            )?;
        }
        Ok(())
    })
}

fn rebase_model_src(
    owner_obj: &mut Map<String, Value>,
    owner_ctx: &str,
    pack_id: &str,
    manifest_dir_rel: &Path,
) -> Result<(), String> {
    if let Some(model) = owner_obj.get_mut("model") {
        if model.is_null() {
            return Ok(());
        }
        let Some(model_obj) = model.as_object_mut() else {
            return Err(format!("{owner_ctx}.model: expected JSON object or null"));
        };
        rebase_optional_field(
            model_obj,
            "src",
            &format!("{owner_ctx}.model"),
            pack_id,
            manifest_dir_rel,
        )?;
    }
    Ok(())
}

fn rebase_string_map(
    value: &mut Value,
    context: &str,
    pack_id: &str,
    manifest_dir_rel: &Path,
) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    let Some(map) = value.as_object_mut() else {
        return Err(format!("{context}: expected JSON object or null"));
    };
    for (key, slot) in map.iter_mut() {
        rebase_path_slot(slot, &format!("{context}.{key}"), pack_id, manifest_dir_rel)?;
    }
    Ok(())
}

fn rebase_object_map(
    value: &mut Value,
    context: &str,
    mut on_entry: impl FnMut(&str, &mut Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    let Some(map) = value.as_object_mut() else {
        return Err(format!("{context}: expected JSON object or null"));
    };
    for (key, entry) in map.iter_mut() {
        if entry.is_null() {
            continue;
        }
        let Some(obj) = entry.as_object_mut() else {
            return Err(format!("{context}.{key}: expected JSON object or null"));
        };
        on_entry(&format!("{context}.{key}"), obj)?;
    }
    Ok(())
}

fn rebase_optional_field(
    obj: &mut Map<String, Value>,
    field: &str,
    context: &str,
    pack_id: &str,
    manifest_dir_rel: &Path,
) -> Result<(), String> {
    if let Some(slot) = obj.get_mut(field) {
        rebase_path_slot(
            slot,
            &format!("{context}.{field}"),
            pack_id,
            manifest_dir_rel,
        )?;
    }
    Ok(())
}

fn rebase_path_slot(
    slot: &mut Value,
    field_path: &str,
    pack_id: &str,
    manifest_dir_rel: &Path,
) -> Result<(), String> {
    if slot.is_null() {
        return Ok(());
    }
    let Some(raw) = slot.as_str() else {
        return Err(format!(
            "{field_path}: expected relative path string or null"
        ));
    };
    let rebased = rebase_relative_path(field_path, manifest_dir_rel, raw)?;
    *slot = json!({
        "pack_id": pack_id,
        "path": rebased,
    });
    Ok(())
}

fn rebase_relative_path(
    field_path: &str,
    manifest_dir_rel: &Path,
    raw: &str,
) -> Result<String, String> {
    let normalized = validate_relative_path(field_path, raw)?;
    let joined = if manifest_dir_rel.as_os_str().is_empty() {
        normalized
    } else {
        manifest_dir_rel.join(normalized)
    };
    path_to_forward_slashes(field_path, &joined)
}

fn path_to_forward_slashes(field_path: &str, path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(segment) => {
                let text = segment
                    .to_str()
                    .ok_or_else(|| format!("{field_path}: path is not valid UTF-8"))?;
                parts.push(text);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{field_path}: path escapes pack root: {}",
                    path.display()
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(format!(
            "{field_path}: path must point inside the pack directory"
        ));
    }
    Ok(parts.join("/"))
}

fn validate_non_empty_key(section: &str, key: &str) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err(format!("{section}: key must not be empty"));
    }
    Ok(())
}

fn validate_asset_ref(context: &str, asset: &AssetRef) -> Result<(), String> {
    if asset.pack_id.trim().is_empty() {
        return Err(format!("{context}: source pack_id must not be empty"));
    }
    let _ = validate_relative_path(context, &asset.path)?;
    Ok(())
}

fn validate_icon_spec(context: &str, spec: &IconVisualSpec) -> Result<(), String> {
    if let Some(portrait) = &spec.portrait {
        validate_asset_ref(&format!("{context}.portrait"), portrait)?;
    }
    if let Some(icon) = &spec.icon {
        validate_asset_ref(&format!("{context}.icon"), icon)?;
    }
    Ok(())
}

fn validate_modifier(context: &str, spec: &ModifierVisualSpec) -> Result<(), String> {
    if let Some(icon) = &spec.icon {
        validate_asset_ref(&format!("{context}.icon"), icon)?;
    }
    validate_override_keys(
        &format!("{context}.visual_overrides"),
        &spec.visual_overrides,
    )?;
    Ok(())
}

fn validate_override_keys(
    context: &str,
    overrides: &BTreeMap<String, Value>,
) -> Result<(), String> {
    for key in overrides.keys() {
        if key.trim().is_empty() {
            return Err(format!("{context}: override target path must not be empty"));
        }
    }
    Ok(())
}

fn validate_skill_binding(context: &str, binding: &SkillBindingVisual) -> Result<(), String> {
    if let Some(anim) = &binding.anim {
        validate_anim(&format!("{context}.anim"), anim)?;
    }
    if let Some(vfx) = &binding.vfx {
        validate_vfx(&format!("{context}.vfx"), vfx)?;
    }
    Ok(())
}

fn validate_anim(context: &str, anim: &AnimSpec) -> Result<(), String> {
    if anim.kind.trim().is_empty() {
        return Err(format!("{context}.type must not be empty"));
    }
    for (field, seconds) in [("windup_s", anim.windup_s), ("duration_s", anim.duration_s)] {
        if let Some(val) = seconds
            && (!val.is_finite() || val < 0.0)
        {
            return Err(format!(
                "{context}.{field} must be a finite non-negative number"
            ));
        }
    }
    Ok(())
}

fn validate_model(context: &str, model: &ModelRef) -> Result<(), String> {
    validate_asset_ref(&format!("{context}.src"), &model.src)?;
    if let Some(scale) = model.scale
        && (!scale.is_finite() || scale <= 0.0)
    {
        return Err(format!("{context}.scale must be a finite positive number"));
    }
    match (&model.rig, &model.fallback_rig) {
        (Some(rig), fallback_rig) => validate_namespaced_id(
            &format!("{context}.rig"),
            "fallback_rig",
            rig,
            fallback_rig.as_deref(),
        ),
        (None, Some(fallback_rig)) => Err(format!(
            "{context}.fallback_rig ({fallback_rig:?}) cannot be set without `rig`"
        )),
        (None, None) => Ok(()),
    }
}

fn validate_vfx(context: &str, vfx: &VfxRef) -> Result<(), String> {
    validate_namespaced_id(
        &format!("{context}.preset"),
        "fallback",
        &vfx.preset,
        vfx.fallback.as_deref(),
    )
}

fn validate_namespaced_id(
    context: &str,
    fallback_field: &str,
    value: &str,
    fallback: Option<&str>,
) -> Result<(), String> {
    if let Some(name) = value.strip_prefix("builtin:") {
        if !is_valid_id_segment(name) {
            return Err(format!(
                "{context}: invalid builtin identifier {value:?} (expected `builtin:<name>`)"
            ));
        }
        if let Some(fb) = fallback {
            validate_builtin_fallback(context, fallback_field, value, fb)?;
        }
        return Ok(());
    }
    if let Some(custom) = value.strip_prefix("custom:") {
        let Some((namespace, name)) = custom.split_once('/') else {
            return Err(format!(
                "{context}: invalid custom identifier {value:?} (expected `custom:<namespace>/<name>`)"
            ));
        };
        if !is_valid_id_segment(namespace) || !is_valid_id_segment(name) || name.contains('/') {
            return Err(format!(
                "{context}: invalid custom identifier {value:?} (expected `custom:<namespace>/<name>`)"
            ));
        }
        let Some(fb) = fallback else {
            return Err(format!(
                "{context}: custom identifier {value:?} requires a `builtin:*` `{fallback_field}`"
            ));
        };
        validate_builtin_fallback(context, fallback_field, value, fb)?;
        return Ok(());
    }
    Err(format!(
        "{context}: invalid identifier {value:?}; expected `builtin:<name>` or `custom:<namespace>/<name>`"
    ))
}

fn validate_builtin_fallback(
    context: &str,
    fallback_field: &str,
    owner: &str,
    fallback: &str,
) -> Result<(), String> {
    let Some(name) = fallback.strip_prefix("builtin:") else {
        return Err(format!(
            "{context}: `{fallback_field}` {fallback:?} for {owner:?} must be a `builtin:<name>` identifier"
        ));
    };
    if !is_valid_id_segment(name) {
        return Err(format!(
            "{context}: invalid builtin `{fallback_field}` {fallback:?} for {owner:?}"
        ));
    }
    Ok(())
}

fn is_valid_id_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModPack;

    fn repo_packs_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs")
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write file");
    }

    #[test]
    fn loads_reference_pack_assets_and_resolves_i18n() {
        let pack = ModPack::load_dir(repo_packs_dir().join("reference"))
            .expect("reference pack loads cleanly");
        assert!(pack.has_assets());
        let assets = pack
            .load_assets()
            .expect("reference assets load cleanly")
            .expect("reference pack declares assets_manifest");

        assert_eq!(assets.manifest.schema_version, ASSETS_SCHEMA_VERSION);
        assert_eq!(assets.manifest.units.len(), 6);
        assert!(assets.manifest.units.contains_key("brawler"));
        assert!(assets.manifest.units.contains_key("sniper"));
        assert!(
            assets
                .manifest
                .technologies
                .get("sniper")
                .is_some_and(|techs| techs.contains_key("double_burst"))
        );
        assert!(
            assets
                .manifest
                .technologies
                .get("tank")
                .is_some_and(|techs| techs.contains_key("high_explosive"))
        );

        assert_eq!(
            assets.manifest.i18n["en"],
            AssetRef {
                pack_id: "reference".to_owned(),
                path: "assets/i18n/en.json".to_owned(),
            }
        );
        assert!(
            assets
                .resolve_path(&assets.manifest.i18n["en"])
                .unwrap()
                .is_file()
        );
        assert_eq!(
            assets.i18n.resolve_name("en", I18nDomain::Unit, "sniper"),
            "Sniper"
        );
        assert_eq!(
            assets.i18n.resolve_name("zh", I18nDomain::Unit, "sniper"),
            "狙击手"
        );
        assert_eq!(
            assets.i18n.resolve_name("ja", I18nDomain::Unit, "sniper"),
            "Sniper"
        );
        assert_eq!(
            assets
                .i18n
                .resolve_name("ja", I18nDomain::Unit, "plasma_drifter"),
            "Plasma Drifter"
        );
    }

    #[test]
    fn pure_asset_overlay_preserves_catalog_and_fingerprint_and_rebases_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_dir = repo_packs_dir().join("reference");
        let skin_overlay = tmp.path().join("reference-hd-skin");

        write_file(
            &skin_overlay.join("pack.json"),
            r#"{
                "schema_version": 1,
                "kind": "overlay",
                "id": "reference-hd-skin",
                "version": "1.0.0",
                "extends": "reference",
                "assets_manifest": "skin/manifest.json"
            }"#,
        );
        write_file(
            &skin_overlay.join("skin/manifest.json"),
            r#"{
                "schema_version": 1,
                "i18n": {
                    "en": "i18n/en.json"
                },
                "units": {
                    "sniper": {
                        "portrait": "icons/sniper_hd.png",
                        "model": {
                            "src": "models/sniper_hd.glb",
                            "rig": "custom:studio/rail_turret",
                            "fallback_rig": "builtin:turret",
                            "scale": 1.15
                        }
                    }
                }
            }"#,
        );
        write_file(
            &skin_overlay.join("skin/i18n/en.json"),
            r#"{"units":{"sniper":{"name":"HD Sniper"}}}"#,
        );
        write_file(&skin_overlay.join("skin/icons/sniper_hd.png"), "png-bytes");
        write_file(&skin_overlay.join("skin/models/sniper_hd.glb"), "glb-bytes");

        let base_pack = ModPack::load_dir(&base_dir).expect("base pack");
        let overlaid_pack =
            ModPack::load_with_overlays(&base_dir, &[&skin_overlay]).expect("overlaid pack");

        // Pure asset overlay must leave rules catalog and blake3 fingerprint 100% identical.
        assert_eq!(overlaid_pack.fingerprint, base_pack.fingerprint);
        assert_eq!(overlaid_pack.catalog, base_pack.catalog);
        assert_eq!(overlaid_pack.overlays.len(), 1);
        assert_eq!(overlaid_pack.overlays[0].id, "reference-hd-skin");

        let assets = overlaid_pack
            .load_assets()
            .expect("merged assets load")
            .expect("assets present");
        let sniper = &assets.manifest.units["sniper"];
        assert_eq!(
            sniper.portrait.as_ref().expect("portrait"),
            &AssetRef {
                pack_id: "reference-hd-skin".to_owned(),
                path: "skin/icons/sniper_hd.png".to_owned(),
            }
        );
        let model = sniper.model.as_ref().expect("model");
        assert_eq!(
            model.src,
            AssetRef {
                pack_id: "reference-hd-skin".to_owned(),
                path: "skin/models/sniper_hd.glb".to_owned(),
            }
        );
        assert_eq!(model.rig.as_deref(), Some("custom:studio/rail_turret"));
        assert_eq!(model.fallback_rig.as_deref(), Some("builtin:turret"));
        assert_eq!(model.scale, Some(1.15));
        assert_eq!(
            assets.resolve_path(sniper.portrait.as_ref().unwrap()),
            Some(
                fs::canonicalize(&skin_overlay)
                    .unwrap()
                    .join("skin/icons/sniper_hd.png")
            )
        );

        assert!(assets.manifest.units.contains_key("brawler"));
        assert_eq!(
            assets.i18n.resolve_name("en", I18nDomain::Unit, "sniper"),
            "HD Sniper"
        );
        assert_eq!(
            assets.i18n.resolve_name("en", I18nDomain::Unit, "brawler"),
            "Brawler"
        );
        assert_eq!(
            assets.i18n.resolve_name("zh", I18nDomain::Unit, "sniper"),
            "狙击手"
        );
    }

    fn setup_multi_overlay_fixture(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let base_dir = root.join("base_pack");
        let ov1_dir = root.join("overlay_models");
        let ov2_dir = root.join("overlay_icons");

        write_file(
            &base_dir.join("pack.json"),
            r#"{"schema_version":1,"kind":"pack","id":"base-pack","version":"1.0.0","assets_manifest":"assets/manifest.json"}"#,
        );
        write_file(
            &base_dir.join("assets/manifest.json"),
            r#"{
                "schema_version": 1,
                "i18n": { "en": "i18n/en.json", "zh": "i18n/zh.json" },
                "bundles": { "shared": { "kind": "icons", "src": "icons/atlas.png" } },
                "units": {
                    "brawler": {
                        "portrait": "icons/brawler.png",
                        "model": { "src": "models/brawler.glb", "rig": "builtin:standing" }
                    },
                    "sniper": {
                        "portrait": "icons/sniper.png",
                        "model": { "src": "models/sniper.glb", "rig": "builtin:turret" }
                    }
                }
            }"#,
        );
        write_file(
            &base_dir.join("assets/i18n/en.json"),
            r#"{"units":{"brawler":{"name":"Base Brawler","summary":"Melee"},"sniper":{"name":"Base Sniper"}}}"#,
        );
        write_file(
            &base_dir.join("assets/i18n/zh.json"),
            r#"{"units":{"brawler":{"name":"基础格斗"}}}"#,
        );
        for rel in [
            "assets/icons/atlas.png",
            "assets/icons/brawler.png",
            "assets/icons/sniper.png",
            "assets/models/brawler.glb",
            "assets/models/sniper.glb",
        ] {
            write_file(&base_dir.join(rel), "asset-bytes");
        }

        write_file(
            &ov1_dir.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"overlay-models","version":"1.0.0","extends":"base-pack","assets_manifest":"assets/manifest.json"}"#,
        );
        write_file(
            &ov1_dir.join("assets/manifest.json"),
            r#"{"schema_version":1,"units":{"sniper":{"model":{"src":"models/sniper_v2.glb"}}}}"#,
        );
        write_file(&ov1_dir.join("assets/models/sniper_v2.glb"), "sniper-v2");

        write_file(
            &ov2_dir.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"overlay-icons","version":"1.0.0","extends":"base-pack","assets_manifest":"theme/manifest.json"}"#,
        );
        write_file(
            &ov2_dir.join("theme/manifest.json"),
            r#"{
                "schema_version": 1,
                "i18n": { "en": "i18n/en_patch.json", "zh": null },
                "units": {
                    "brawler": { "portrait": "img/brawler_neon.png" },
                    "sniper": { "portrait": null }
                }
            }"#,
        );
        write_file(
            &ov2_dir.join("theme/i18n/en_patch.json"),
            r#"{"units":{"brawler":{"summary":null,"name":"Neon Brawler"}}}"#,
        );
        write_file(&ov2_dir.join("theme/img/brawler_neon.png"), "neon-icon");
        (base_dir, ov1_dir, ov2_dir)
    }

    #[test]
    fn multi_overlay_rfc7396_merge_rebases_paths_across_pack_roots_and_supports_null_delete() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (base_dir, ov1_dir, ov2_dir) = setup_multi_overlay_fixture(tmp.path());

        let loaded = ModPack::load_assets_with_overlays(&base_dir, &[&ov1_dir, &ov2_dir])
            .expect("multi-overlay assets load")
            .expect("assets present");

        assert_eq!(
            loaded.manifest.bundles["shared"],
            AssetBundleRef {
                kind: AssetBundleKind::Icons,
                src: AssetRef {
                    pack_id: "base-pack".to_owned(),
                    path: "assets/icons/atlas.png".to_owned(),
                },
            }
        );
        assert_eq!(
            loaded.manifest.units["brawler"].portrait,
            Some(AssetRef {
                pack_id: "overlay-icons".to_owned(),
                path: "theme/img/brawler_neon.png".to_owned(),
            })
        );
        assert_eq!(
            loaded.manifest.units["brawler"]
                .model
                .as_ref()
                .map(|m| &m.src),
            Some(&AssetRef {
                pack_id: "base-pack".to_owned(),
                path: "assets/models/brawler.glb".to_owned(),
            })
        );
        assert_eq!(loaded.manifest.units["sniper"].portrait, None);
        let sniper_model = loaded.manifest.units["sniper"].model.as_ref().unwrap();
        assert_eq!(
            sniper_model.src,
            AssetRef {
                pack_id: "overlay-models".to_owned(),
                path: "assets/models/sniper_v2.glb".to_owned(),
            }
        );
        assert_eq!(sniper_model.rig.as_deref(), Some("builtin:turret"));

        assert_eq!(
            loaded.resolve_path(&loaded.manifest.bundles["shared"].src),
            Some(
                fs::canonicalize(&base_dir)
                    .unwrap()
                    .join("assets/icons/atlas.png")
            )
        );
        assert_eq!(
            loaded.resolve_path(loaded.manifest.units["brawler"].portrait.as_ref().unwrap()),
            Some(
                fs::canonicalize(&ov2_dir)
                    .unwrap()
                    .join("theme/img/brawler_neon.png")
            )
        );
        assert_eq!(
            loaded.resolve_path(&sniper_model.src),
            Some(
                fs::canonicalize(&ov1_dir)
                    .unwrap()
                    .join("assets/models/sniper_v2.glb")
            )
        );

        assert!(loaded.i18n.locale("zh").is_none());
        assert_eq!(
            loaded.i18n.resolve_name("en", I18nDomain::Unit, "brawler"),
            "Neon Brawler"
        );
        assert_eq!(
            loaded
                .i18n
                .resolve_field("en", I18nDomain::Unit, "brawler", I18nField::Summary),
            None
        );
        assert_eq!(
            loaded.i18n.resolve_name("en", I18nDomain::Unit, "sniper"),
            "Base Sniper"
        );
    }

    #[test]
    fn overlay_can_supply_assets_for_base_pack_without_assets_and_handles_in_memory_layers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_dir = tmp.path().join("rules_only_base");
        let skin_dir = tmp.path().join("pure_skin");

        write_file(
            &base_dir.join("pack.json"),
            r#"{"schema_version":1,"kind":"pack","id":"rules-only","version":"1.0.0"}"#,
        );
        assert_eq!(
            LoadedAssets::load_dir(&base_dir).expect("no assets returns None"),
            None
        );

        write_file(
            &skin_dir.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"pure-skin","version":"1.0.0","extends":"rules-only","assets_manifest":"manifest.json"}"#,
        );
        write_file(
            &skin_dir.join("manifest.json"),
            r#"{"schema_version":1,"units":{"sniper":{"portrait":"sniper.png"}}}"#,
        );
        write_file(&skin_dir.join("sniper.png"), "png");

        let loaded = LoadedAssets::load_with_overlays(&base_dir, &[&skin_dir])
            .expect("asset overlay on rules-only base succeeds")
            .expect("assets present");
        assert_eq!(
            loaded.manifest.units["sniper"].portrait,
            Some(AssetRef {
                pack_id: "pure-skin".to_owned(),
                path: "sniper.png".to_owned(),
            })
        );
        assert_eq!(
            loaded.resolve_path(loaded.manifest.units["sniper"].portrait.as_ref().unwrap()),
            Some(fs::canonicalize(&skin_dir).unwrap().join("sniper.png"))
        );

        let err = LoadedAssets::load_with_overlays(&base_dir, &[&skin_dir, &skin_dir])
            .expect_err("duplicate pack id rejected");
        assert!(err.contains("duplicate pack id"), "{err}");

        // In-memory multi-layer carrier merges, rebases, and supports optional file index check.
        let base_i18n = BTreeMap::from([(
            "en".to_owned(),
            r#"{"units":{"sniper":{"name":"Base Sniper"}}}"#.to_owned(),
        )]);
        let ov_i18n = BTreeMap::from([(
            "en".to_owned(),
            r#"{"units":{"sniper":{"name":"Mem Sniper"}}}"#.to_owned(),
        )]);
        let mem = LoadedAssets::from_json_layers(&[
            AssetLayerInput {
                pack_id: "base",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"},"units":{"sniper":{"portrait":"icons/sniper.png"}}}"#,
                i18n_files: &base_i18n,
            },
            AssetLayerInput {
                pack_id: "skin",
                manifest_dir_rel: "theme",
                manifest_json: r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"},"units":{"sniper":{"icon":"icons/sniper_sm.png"}}}"#,
                i18n_files: &ov_i18n,
            },
        ])
        .expect("in-memory multi-layer assets load");
        assert_eq!(
            mem.manifest.units["sniper"]
                .portrait
                .as_ref()
                .unwrap()
                .pack_id,
            "base"
        );
        assert_eq!(
            mem.manifest.units["sniper"].icon.as_ref().unwrap().pack_id,
            "skin"
        );
        assert_eq!(
            mem.i18n.resolve_name("en", I18nDomain::Unit, "sniper"),
            "Mem Sniper"
        );
        let err = mem
            .verify_files_with(|asset| asset.pack_id == "base")
            .expect_err("missing skin file in index fails closed");
        assert!(err.contains("skin"), "{err}");
    }

    #[test]
    fn simulation_loading_performs_zero_asset_io_while_explicit_asset_load_fails_closed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_dir = repo_packs_dir().join("reference");
        let broken_overlay = tmp.path().join("broken-assets");

        write_file(
            &broken_overlay.join("pack.json"),
            r#"{
                "schema_version": 1,
                "kind": "overlay",
                "id": "broken-assets",
                "version": "1.0.0",
                "extends": "reference",
                "assets_manifest": "assets/missing_manifest.json"
            }"#,
        );

        let pack = ModPack::load_with_overlays(&base_dir, &[&broken_overlay])
            .expect("simulation load must ignore missing asset files");
        assert_eq!(
            pack.fingerprint,
            ModPack::load_dir(&base_dir).expect("base").fingerprint
        );

        let err = pack
            .load_assets()
            .expect_err("explicit asset load must fail on missing manifest");
        assert!(err.contains("missing_manifest.json"), "{err}");

        write_file(
            &broken_overlay.join("assets/missing_manifest.json"),
            r#"{
                "schema_version": 1,
                "units": {
                    "sniper": { "portrait": "icons/does_not_exist.png" }
                }
            }"#,
        );
        let err = pack
            .load_assets()
            .expect_err("dangling asset path must fail closed");
        assert!(err.contains("does_not_exist.png"), "{err}");
        assert!(err.contains("broken-assets"), "{err}");
    }

    #[test]
    fn rejects_custom_identifier_without_builtin_fallback_or_fallback_rig() {
        let missing_vfx_fallback = r#"{
            "schema_version": 1,
            "units": {
                "sniper": {
                    "skills": {
                        "main": {
                            "vfx": { "preset": "custom:acme/hyper_beam" }
                        }
                    }
                }
            }
        }"#;
        let err = AssetsManifest::from_json("test", "assets", missing_vfx_fallback).unwrap_err();
        assert!(err.contains("requires a `builtin:*` `fallback`"), "{err}");

        let missing_rig_fallback = r#"{
            "schema_version": 1,
            "units": {
                "sniper": {
                    "model": {
                        "src": "models/sniper.glb",
                        "rig": "custom:acme/spider_legs"
                    }
                }
            }
        }"#;
        let err = AssetsManifest::from_json("test", "assets", missing_rig_fallback).unwrap_err();
        assert!(
            err.contains("requires a `builtin:*` `fallback_rig`"),
            "{err}"
        );

        let bad_fallback_ns = r#"{
            "schema_version": 1,
            "units": {
                "sniper": {
                    "model": {
                        "src": "models/sniper.glb",
                        "rig": "custom:acme/spider_legs",
                        "fallback_rig": "custom:other/legs"
                    }
                }
            }
        }"#;
        let err = AssetsManifest::from_json("test", "assets", bad_fallback_ns).unwrap_err();
        assert!(err.contains("must be a `builtin:<name>`"), "{err}");

        let valid_custom = r#"{
            "schema_version": 1,
            "units": {
                "sniper": {
                    "model": {
                        "src": "models/sniper.glb",
                        "rig": "custom:acme/spider_legs",
                        "fallback_rig": "builtin:standing",
                        "scale": 1.0
                    },
                    "skills": {
                        "main": {
                            "vfx": {
                                "preset": "custom:acme/hyper_beam",
                                "fallback": "builtin:beam"
                            }
                        }
                    }
                }
            }
        }"#;
        assert!(AssetsManifest::from_json("test", "assets", valid_custom).is_ok());
    }

    #[test]
    fn rejects_path_traversal_absolute_paths_and_unknown_fields() {
        for bad_path in [
            "../secret.png",
            "icons/../../escape.png",
            "/etc/passwd",
            r"icons\windows.png",
            "",
        ] {
            let json = format!(
                r#"{{"schema_version":1,"units":{{"sniper":{{"portrait":{bad_path:?}}}}}}}"#
            );
            let err = AssetsManifest::from_json("test", "assets", &json).unwrap_err();
            assert!(
                err.contains("units.sniper.portrait"),
                "expected portrait path error for {bad_path:?}, got: {err}"
            );
        }

        let unknown_top = r#"{"schema_version":1,"extra_field":true}"#;
        let err = AssetsManifest::from_json("test", "assets", unknown_top).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");

        let unknown_unit = r#"{"schema_version":1,"units":{"sniper":{"hp":1500}}}"#;
        let err = AssetsManifest::from_json("test", "assets", unknown_unit).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");

        let bad_version = r#"{"schema_version":2}"#;
        let err = AssetsManifest::from_json("test", "assets", bad_version).unwrap_err();
        assert!(
            err.contains("unsupported assets manifest schema_version"),
            "{err}"
        );

        let spoofed_ref = r#"{"schema_version":1,"units":{"sniper":{"portrait":{"pack_id":"other","path":"x.png"}}}}"#;
        let err = AssetsManifest::from_json("test", "assets", spoofed_ref).unwrap_err();
        assert!(err.contains("expected relative path string"), "{err}");

        let mut i18n_files = BTreeMap::new();
        i18n_files.insert("en".to_owned(), r#"{"bogus_section":{}}"#.to_owned());
        let err = LoadedAssets::from_json(
            "test",
            "assets",
            r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"}}"#,
            &i18n_files,
        )
        .unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
    }

    #[test]
    fn interpolates_i18n_templates_and_applies_deterministic_fallback_chain() {
        let mut i18n_files = BTreeMap::new();
        i18n_files.insert(
            "en".to_owned(),
            r#"{
                "units": {
                    "sniper": { "name": "Sniper", "summary": "Long-range precision unit" }
                },
                "technologies": {
                    "sniper": {
                        "double_burst": {
                            "name": "Double Burst",
                            "effect": "Fires {projectile_count} projectiles per volley (range {attack.range}, bonus {missing_param})."
                        }
                    }
                }
            }"#
            .to_owned(),
        );
        i18n_files.insert(
            "zh".to_owned(),
            r#"{
                "technologies": {
                    "sniper": {
                        "double_burst": {
                            "name": "双发连射",
                            "effect": "主武器单次齐射额外发射 {projectile_count} 枚弹药。"
                        }
                    }
                }
            }"#
            .to_owned(),
        );

        let loaded = LoadedAssets::from_json(
            "reference",
            "assets",
            r#"{"schema_version":1,"i18n":{"en":"i18n/en.json","zh":"i18n/zh.json"}}"#,
            &i18n_files,
        )
        .expect("in-memory assets load");

        let mut params = BTreeMap::new();
        params.insert("projectile_count".to_owned(), "2".to_owned());
        params.insert("attack.range".to_owned(), "140".to_owned());

        assert_eq!(
            loaded
                .i18n
                .resolve_tech_name("zh", "sniper", "double_burst"),
            "双发连射"
        );
        assert_eq!(
            loaded.i18n.render_tech_field(
                "zh",
                "sniper",
                "double_burst",
                I18nField::Effect,
                &params
            ),
            Some("主武器单次齐射额外发射 2 枚弹药。".to_owned())
        );

        assert_eq!(
            loaded.i18n.resolve_name("zh", I18nDomain::Unit, "sniper"),
            "Sniper"
        );
        assert_eq!(
            loaded.i18n.render_tech_field(
                "fr",
                "sniper",
                "double_burst",
                I18nField::Effect,
                &params
            ),
            Some("Fires 2 projectiles per volley (range 140, bonus {missing_param}).".to_owned())
        );

        assert_eq!(
            loaded
                .i18n
                .resolve_tech_name("zh", "tank", "high_explosive"),
            "High Explosive"
        );
        assert_eq!(prettify_key("energy-tower_skill"), "Energy Tower Skill");

        assert_eq!(interpolate_template("Static text", &params), "Static text");
        assert_eq!(
            interpolate_template("Unclosed {projectile_count", &params),
            "Unclosed {projectile_count"
        );
        assert_eq!(interpolate_template("Empty {}", &params), "Empty {}");
        assert_eq!(
            interpolate_template("Outer {nested {projectile_count}}", &params),
            "Outer {nested 2}"
        );
        let json_ctx = json!({ "projectile_count": 3, "attack": { "range": 140 } });
        assert_eq!(
            interpolate_template_value("Count={projectile_count}, Range={attack.range}", &json_ctx),
            "Count=3, Range=140"
        );
    }

    #[test]
    fn rfc7396_strips_nulls_on_new_locale_and_rejects_malformed_sections_and_resolves_relative_roots()
     {
        // New locale containing RFC 7396 null tombstones strips them instead of failing deserialization.
        let i18n_with_nulls = BTreeMap::from([(
            "en".to_owned(),
            r#"{"units":{"obsolete":null,"sniper":{"name":"Sniper","summary":null}}}"#.to_owned(),
        )]);
        let loaded = LoadedAssets::from_json(
            "test",
            "assets",
            r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"}}"#,
            &i18n_with_nulls,
        )
        .expect("RFC 7396 null tombstones in a new locale must be stripped");
        assert!(
            loaded
                .i18n
                .entry("en", I18nDomain::Unit, "obsolete")
                .is_none()
        );
        assert_eq!(
            loaded.i18n.resolve_name("en", I18nDomain::Unit, "sniper"),
            "Sniper"
        );
        assert_eq!(
            loaded
                .i18n
                .resolve_field("en", I18nDomain::Unit, "sniper", I18nField::Summary),
            None
        );

        // Malformed non-object section in layer 0 fails closed even if layer 1 overwrites it.
        let empty = BTreeMap::new();
        let err = LoadedAssets::from_json_layers(&[
            AssetLayerInput {
                pack_id: "base",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"units":[]}"#,
                i18n_files: &empty,
            },
            AssetLayerInput {
                pack_id: "overlay",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"units":{}}"#,
                i18n_files: &empty,
            },
        ])
        .expect_err("non-object units section must fail closed during rebasing");
        assert!(err.contains("units: expected JSON object or null"), "{err}");

        // Loading via a relative pack path still yields canonical absolute pack_roots and resolve_path.
        let rel_ref = Path::new("../../packs/reference");
        assert!(rel_ref.is_relative());
        let pack = ModPack::load_dir(rel_ref).expect("relative pack dir loads");
        let ref_assets = pack
            .load_assets()
            .expect("deferred load_assets succeeds")
            .expect("assets present");
        let resolved_en = ref_assets
            .resolve_path(&ref_assets.manifest.i18n["en"])
            .expect("resolves en.json");
        assert!(
            resolved_en.is_absolute(),
            "resolve_path must return an absolute path, got {}",
            resolved_en.display()
        );
        assert!(resolved_en.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_escaping_pack_or_assets_directory() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("secret.txt");
        write_file(&outside, r#"{"units":{"sniper":{"name":"Secret"}}}"#);

        // 1. Portrait symlink escaping assets directory into pack root (or outside tmp).
        let pack_a = tmp.path().join("pack_a");
        write_file(
            &pack_a.join("pack.json"),
            r#"{"schema_version":1,"kind":"pack","id":"pack-a","version":"1.0.0","assets_manifest":"assets/manifest.json"}"#,
        );
        write_file(
            &pack_a.join("assets/manifest.json"),
            r#"{"schema_version":1,"units":{"sniper":{"portrait":"icons/escape.png"}}}"#,
        );
        fs::create_dir_all(pack_a.join("assets/icons")).expect("mkdir");
        symlink(&outside, pack_a.join("assets/icons/escape.png")).expect("symlink");
        let err = LoadedAssets::load_dir(&pack_a).expect_err("escaping asset symlink rejected");
        assert!(err.contains("escapes allowed directory"), "{err}");

        // Even a symlink inside pack root (e.g. pointing to ../pack.json outside assets/) is rejected.
        fs::remove_file(pack_a.join("assets/icons/escape.png")).expect("rm");
        symlink(
            pack_a.join("pack.json"),
            pack_a.join("assets/icons/escape.png"),
        )
        .expect("symlink");
        let err = LoadedAssets::load_dir(&pack_a)
            .expect_err("asset symlink escaping assets/ dir rejected");
        assert!(err.contains("escapes allowed directory"), "{err}");

        // 2. i18n symlink escaping assets directory.
        let pack_b = tmp.path().join("pack_b");
        write_file(
            &pack_b.join("pack.json"),
            r#"{"schema_version":1,"kind":"pack","id":"pack-b","version":"1.0.0","assets_manifest":"assets/manifest.json"}"#,
        );
        write_file(
            &pack_b.join("assets/manifest.json"),
            r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"}}"#,
        );
        fs::create_dir_all(pack_b.join("assets/i18n")).expect("mkdir");
        symlink(&outside, pack_b.join("assets/i18n/en.json")).expect("symlink");
        let err = LoadedAssets::load_dir(&pack_b).expect_err("escaping i18n symlink rejected");
        assert!(err.contains("escapes allowed directory"), "{err}");

        // 3. assets_manifest symlink itself escaping pack root.
        let pack_c = tmp.path().join("pack_c");
        write_file(
            &pack_c.join("pack.json"),
            r#"{"schema_version":1,"kind":"pack","id":"pack-c","version":"1.0.0","assets_manifest":"assets/manifest.json"}"#,
        );
        fs::create_dir_all(pack_c.join("assets")).expect("mkdir");
        symlink(&outside, pack_c.join("assets/manifest.json")).expect("symlink");
        let err = LoadedAssets::load_dir(&pack_c).expect_err("escaping manifest symlink rejected");
        assert!(err.contains("escapes allowed directory"), "{err}");
    }
}
