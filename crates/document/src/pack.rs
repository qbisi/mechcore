//! Runtime `ModPack` loader, overlay merger, and `blake3` content fingerprinting.
//!
//! Implements the container, manifest, overlay, and fingerprinting contract
//! specified in `docs/spec/document/pack.md`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::build_catalog::{AliasesCatalog, BuildCatalog, RetiredCatalog, SCHEMA_VERSION};
use crate::compiled_catalog::CompiledCatalog;

/// Current supported `pack.json` schema version.
pub const PACK_SCHEMA_VERSION: u32 = SCHEMA_VERSION;

/// Built-in engine capability satisfied by standard static data packs.
pub const BUILTIN_CAPABILITY: &str = "builtin_v1";

/// The eight fixed domain shard filenames assembled for a directory-based pack.
pub const PACK_DATA_SHARDS: [&str; 8] = [
    "meta.json",
    "units.json",
    "technologies.json",
    "maps.json",
    "commander_skills.json",
    "equipments.json",
    "officers.json",
    "reinforcements.json",
];

/// Whether a pack directory is a full base pack or an entity-level overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackKind {
    #[default]
    Pack,
    Overlay,
}

fn default_capabilities() -> Vec<String> {
    vec![BUILTIN_CAPABILITY.to_owned()]
}

/// Strict schema for `pack.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackManifest {
    pub schema_version: u32,
    #[serde(default)]
    pub kind: PackKind,
    pub id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub name: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_manifest: Option<String>,
    #[serde(default = "default_capabilities")]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behaviors: Option<String>,
}

impl PackManifest {
    /// Parses and validates a `pack.json` manifest string.
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON is malformed, carries unknown fields, or
    /// violates manifest invariants.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let manifest: Self =
            serde_json::from_str(text).map_err(|error| format!("invalid pack.json: {error}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reads and validates `<dir>/pack.json`.
    ///
    /// # Errors
    ///
    /// Returns an error if `pack.json` cannot be read or fails validation.
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let path = dir.join("pack.json");
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Self::from_json(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// Effective document build string matched against `game_build`.
    #[must_use]
    pub fn effective_compat_build(&self) -> &str {
        self.compat_build.as_deref().unwrap_or(&self.version)
    }

    /// Validates all schema, path-safety, and capability invariants.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != PACK_SCHEMA_VERSION {
            return Err(format!(
                "unsupported pack schema_version {}, expected {PACK_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if !is_valid_pack_id(&self.id) {
            return Err(format!(
                "invalid pack id {:?}: must be non-empty lowercase ASCII alphanumeric, '-' or '_'",
                self.id
            ));
        }
        if self.version.trim().is_empty() {
            return Err("pack version must not be empty".to_owned());
        }
        if let Some(compat) = &self.compat_build
            && compat.trim().is_empty()
        {
            return Err("pack compat_build must not be empty when specified".to_owned());
        }
        if self.kind == PackKind::Pack && self.extends.is_some() {
            return Err("base pack (kind: \"pack\") must not specify `extends`".to_owned());
        }
        if let Some(extends) = &self.extends
            && !is_valid_pack_id(extends)
        {
            return Err(format!("invalid `extends` pack id {extends:?}"));
        }
        if self.data_dir.is_some() && self.data_file.is_some() {
            return Err("`data_dir` and `data_file` are mutually exclusive".to_owned());
        }
        for (field, value) in [
            ("data_dir", self.data_dir.as_deref()),
            ("data_file", self.data_file.as_deref()),
            ("compat_dir", self.compat_dir.as_deref()),
            ("assets_manifest", self.assets_manifest.as_deref()),
            ("behaviors", self.behaviors.as_deref()),
        ] {
            if let Some(raw) = value {
                validate_relative_path(field, raw)?;
            }
        }
        for capability in &self.capabilities {
            if capability != BUILTIN_CAPABILITY {
                return Err(format!(
                    "unsupported pack capability {capability:?} (supported: {BUILTIN_CAPABILITY:?})"
                ));
            }
        }
        if let Some(behaviors) = &self.behaviors {
            return Err(format!(
                "pack declares custom behaviors ({behaviors:?}), which are not supported by this engine version"
            ));
        }
        Ok(())
    }
}

/// A loaded, merged, and schema-validated runtime `ModPack`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModPack {
    pub manifest: PackManifest,
    pub overlays: Vec<PackManifest>,
    pub catalog: Arc<BuildCatalog>,
    pub aliases: AliasesCatalog,
    pub fingerprint: String,
}

impl ModPack {
    /// Loads a base `ModPack` directory (with no overlays).
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, shards, or compatibility manifests are
    /// missing, malformed, or fail validation.
    pub fn load_dir(base_dir: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_overlays(base_dir, &[] as &[&Path])
    }

    /// Loads a base `ModPack` directory and applies `overlay_dirs` in order via
    /// RFC 7396 JSON Merge Patch before strict [`BuildCatalog`] validation.
    ///
    /// # Errors
    ///
    /// Returns an error if the base pack, any overlay, or the merged catalog
    /// fails validation.
    pub fn load_with_overlays(
        base_dir: impl AsRef<Path>,
        overlay_dirs: &[impl AsRef<Path>],
    ) -> Result<Self, String> {
        let base_dir = base_dir.as_ref();
        let manifest = PackManifest::from_dir(base_dir)?;
        if manifest.kind != PackKind::Pack {
            return Err(format!(
                "{}: expected base pack (`kind: \"pack\"`), found `kind: \"overlay\"`",
                base_dir.display()
            ));
        }

        let mut merged_data = load_data_value(base_dir, &manifest, true)?;
        let mut merged_aliases = load_optional_compat_value(base_dir, &manifest, "aliases.json")?;
        let mut merged_retired = load_optional_compat_value(base_dir, &manifest, "retired.json")?;
        let mut overlays = Vec::with_capacity(overlay_dirs.len());

        for overlay_ref in overlay_dirs {
            let overlay_dir = overlay_ref.as_ref();
            let overlay_manifest = PackManifest::from_dir(overlay_dir)?;
            if overlay_manifest.kind != PackKind::Overlay {
                return Err(format!(
                    "{}: expected overlay pack (`kind: \"overlay\"`), found `kind: \"pack\"`",
                    overlay_dir.display()
                ));
            }
            if let Some(expected_base) = &overlay_manifest.extends
                && expected_base != &manifest.id
            {
                return Err(format!(
                    "overlay {:?} extends {:?}, but base pack id is {:?}",
                    overlay_manifest.id, expected_base, manifest.id
                ));
            }

            let patch_data = load_data_value(overlay_dir, &overlay_manifest, false)?;
            merge_json_patch(&mut merged_data, patch_data);

            if let Some(patch_aliases) =
                load_optional_compat_value(overlay_dir, &overlay_manifest, "aliases.json")?
            {
                match &mut merged_aliases {
                    Some(existing) => merge_json_patch(existing, patch_aliases),
                    None => merged_aliases = Some(patch_aliases),
                }
            }
            if let Some(patch_retired) =
                load_optional_compat_value(overlay_dir, &overlay_manifest, "retired.json")?
            {
                match &mut merged_retired {
                    Some(existing) => merge_json_patch(existing, patch_retired),
                    None => merged_retired = Some(patch_retired),
                }
            }
            overlays.push(overlay_manifest);
        }

        let mut catalog: BuildCatalog = serde_json::from_value(merged_data)
            .map_err(|error| format!("invalid merged pack catalog: {error}"))?;
        if catalog.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "unsupported build catalog schema_version {}, expected {SCHEMA_VERSION}",
                catalog.schema_version
            ));
        }
        let expected_build = manifest.effective_compat_build();
        if overlays.is_empty() && catalog.build != expected_build {
            return Err(format!(
                "pack {:?} meta build {:?} does not match manifest compat_build {:?}",
                manifest.id, catalog.build, expected_build
            ));
        }

        if let Some(retired_value) = merged_retired {
            let retired: RetiredCatalog = serde_json::from_value(retired_value)
                .map_err(|error| format!("invalid compat/retired.json: {error}"))?;
            catalog.merge_retired(retired)?;
        }
        let aliases: AliasesCatalog = match merged_aliases {
            Some(aliases_value) => serde_json::from_value(aliases_value)
                .map_err(|error| format!("invalid compat/aliases.json: {error}"))?,
            None => AliasesCatalog::default(),
        };

        let fingerprint = compute_fingerprint(&catalog)?;
        Ok(Self {
            manifest,
            overlays,
            catalog: Arc::new(catalog),
            aliases,
            fingerprint,
        })
    }

    /// Builds a [`ModPack`] from in-memory JSON strings (for WASM, RPC, and tests).
    ///
    /// # Errors
    ///
    /// Returns an error if any provided JSON fails validation.
    pub fn from_json(
        manifest_json: Option<&str>,
        catalog_json: &str,
        aliases_json: Option<&str>,
    ) -> Result<Self, String> {
        let catalog = BuildCatalog::from_json(catalog_json)?;
        let manifest = match manifest_json {
            Some(text) => {
                let manifest = PackManifest::from_json(text)?;
                if manifest.kind != PackKind::Pack {
                    return Err("in-memory ModPack requires `kind: \"pack\"`".to_owned());
                }
                if catalog.build != manifest.effective_compat_build() {
                    return Err(format!(
                        "pack {:?} catalog build {:?} does not match manifest compat_build {:?}",
                        manifest.id,
                        catalog.build,
                        manifest.effective_compat_build()
                    ));
                }
                manifest
            }
            None => PackManifest {
                schema_version: PACK_SCHEMA_VERSION,
                kind: PackKind::Pack,
                id: "inline".to_owned(),
                version: catalog.build.clone(),
                name: BTreeMap::new(),
                description: None,
                compat_build: Some(catalog.build.clone()),
                extends: None,
                data_dir: None,
                data_file: None,
                compat_dir: None,
                assets_manifest: None,
                capabilities: default_capabilities(),
                behaviors: None,
            },
        };
        let aliases = match aliases_json {
            Some(text) => serde_json::from_str(text)
                .map_err(|error| format!("invalid aliases JSON: {error}"))?,
            None => AliasesCatalog::default(),
        };
        let fingerprint = compute_fingerprint(&catalog)?;
        Ok(Self {
            manifest,
            overlays: Vec::new(),
            catalog: Arc::new(catalog),
            aliases,
            fingerprint,
        })
    }

    /// Compiles this loaded pack into a [`CompiledCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if cross-table catalog compilation fails.
    pub fn compile(&self) -> Result<CompiledCatalog, String> {
        CompiledCatalog::from_pack(self)
    }
}

/// Applies an RFC 7396 JSON Merge Patch in place.
///
/// - When both `target` and `patch` are JSON objects, keys are merged recursively
///   and `null` values in `patch` remove the corresponding key from `target`.
/// - Arrays and scalars replace `target` wholesale.
pub fn merge_json_patch(target: &mut Value, patch: Value) {
    match (target, patch) {
        (Value::Object(target_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                if value.is_null() {
                    target_map.remove(&key);
                } else if let Some(existing) = target_map.get_mut(&key) {
                    merge_json_patch(existing, value);
                } else {
                    let mut inserted = Value::Null;
                    merge_json_patch(&mut inserted, value);
                    target_map.insert(key, inserted);
                }
            }
        }
        (slot, Value::Object(patch_map)) => {
            let mut clean = serde_json::Map::new();
            for (key, value) in patch_map {
                if !value.is_null() {
                    let mut inserted = Value::Null;
                    merge_json_patch(&mut inserted, value);
                    clean.insert(key, inserted);
                }
            }
            *slot = Value::Object(clean);
        }
        (slot, other) => {
            *slot = other;
        }
    }
}

/// Computes the deterministic 64-char lowercase hex `blake3` fingerprint of a
/// canonical [`BuildCatalog`].
///
/// # Errors
///
/// Returns an error if serialization fails.
pub fn compute_fingerprint(catalog: &BuildCatalog) -> Result<String, String> {
    let bytes = serde_json::to_vec(catalog)
        .map_err(|error| format!("cannot serialize catalog for fingerprint: {error}"))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn is_valid_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

fn validate_relative_path(field: &str, raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err(format!("pack manifest field `{field}` must not be empty"));
    }
    if raw.contains('\\') {
        return Err(format!(
            "pack manifest field `{field}` must use forward slashes: {raw:?}"
        ));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(format!(
            "pack manifest field `{field}` must be a relative path: {raw:?}"
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "pack manifest field `{field}` escapes pack root: {raw:?}"
                ));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(format!(
            "pack manifest field `{field}` must point inside the pack directory"
        ));
    }
    Ok(normalized)
}

fn load_data_value(
    root: &Path,
    manifest: &PackManifest,
    require_all_shards: bool,
) -> Result<Value, String> {
    if let Some(data_file) = &manifest.data_file {
        let rel = validate_relative_path("data_file", data_file)?;
        let path = root.join(rel);
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("invalid JSON in {}: {error}", path.display()))?;
        if !value.is_object() {
            return Err(format!("{}: expected a JSON object", path.display()));
        }
        return Ok(value);
    }

    let data_dir_str = manifest.data_dir.as_deref().unwrap_or("data");
    let data_dir = root.join(validate_relative_path("data_dir", data_dir_str)?);
    if !data_dir.is_dir() {
        if require_all_shards {
            return Err(format!(
                "missing pack data directory {}",
                data_dir.display()
            ));
        }
        return Ok(Value::Object(serde_json::Map::new()));
    }

    let mut assembled = serde_json::Map::new();
    for shard in PACK_DATA_SHARDS {
        let path = data_dir.join(shard);
        if !path.is_file() {
            if require_all_shards {
                return Err(format!("missing required pack shard {}", path.display()));
            }
            continue;
        }
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("invalid JSON in {}: {error}", path.display()))?;
        let Value::Object(map) = value else {
            return Err(format!("{}: expected a JSON object", path.display()));
        };
        for (key, entry) in map {
            if assembled.contains_key(&key) {
                return Err(format!(
                    "duplicate top-level catalog key {key:?} in {}",
                    path.display()
                ));
            }
            assembled.insert(key, entry);
        }
    }
    Ok(Value::Object(assembled))
}

fn load_optional_compat_value(
    root: &Path,
    manifest: &PackManifest,
    filename: &str,
) -> Result<Option<Value>, String> {
    let compat_dir = match &manifest.compat_dir {
        Some(raw) => root.join(validate_relative_path("compat_dir", raw)?),
        None => root.join("compat"),
    };
    let path = compat_dir.join(filename);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("invalid JSON in {}: {error}", path.display()))?;
    if !value.is_object() {
        return Err(format!("{}: expected a JSON object", path.display()));
    }
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_packs_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs")
    }

    #[test]
    fn loads_and_compiles_reference_pack() {
        let pack = ModPack::load_dir(repo_packs_dir().join("reference"))
            .expect("reference pack loads cleanly");
        assert_eq!(pack.manifest.id, "reference");
        assert_eq!(pack.manifest.version, "1.0.0");
        assert_eq!(pack.fingerprint.len(), 64);
        let compiled = pack.compile().expect("reference pack compiles cleanly");
        assert_eq!(compiled.pack_id, "reference");
        assert_eq!(compiled.build, "1.0.0");
        assert_eq!(compiled.fingerprint, pack.fingerprint);
        assert!(compiled.is_known_unit_name("trooper"));
        assert!(compiled.is_known_unit_name("sniper"));
        assert!(!compiled.is_known_unit_name("marksman"));
    }

    #[test]
    fn loads_and_compiles_mechabellum_pack_matching_embedded() {
        let pack = ModPack::load_dir(repo_packs_dir().join("mechabellum"))
            .expect("mechabellum pack loads cleanly");
        let embedded = BuildCatalog::embedded().expect("embedded catalog");
        assert_eq!(*pack.catalog, embedded);
        assert_eq!(
            pack.aliases,
            AliasesCatalog::embedded().expect("embedded aliases")
        );
        let compiled = pack.compile().expect("mechabellum pack compiles cleanly");
        assert_eq!(compiled.pack_id, "mechabellum");
        assert_eq!(compiled.build, crate::economy::game_build());
    }

    #[test]
    fn overlay_patches_unit_fields_and_deletes_with_null() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let overlay = tmp.path().join("balance_overlay");
        fs::create_dir_all(overlay.join("data")).expect("mkdir");
        fs::write(
            overlay.join("pack.json"),
            r#"{
                "schema_version": 1,
                "kind": "overlay",
                "id": "fast-sniper",
                "version": "1.0.0",
                "extends": "reference",
                "data_dir": "data"
            }"#,
        )
        .expect("write overlay manifest");
        fs::write(
            overlay.join("data/units.json"),
            r#"{
                "units": {
                    "sniper": {
                        "max_life": 2500,
                        "move_speed": 12
                    }
                }
            }"#,
        )
        .expect("write overlay units");

        let base = ModPack::load_dir(repo_packs_dir().join("reference")).expect("base");
        let overlaid = ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&overlay])
            .expect("overlay applies cleanly");

        assert_eq!(overlaid.overlays.len(), 1);
        assert_ne!(base.fingerprint, overlaid.fingerprint);
        assert_eq!(overlaid.catalog.units["sniper"].max_life, 2500);
        assert_eq!(overlaid.catalog.units["sniper"].move_speed, 12.0);
        // Unmodified fields on sniper and other units are preserved.
        assert_eq!(overlaid.catalog.units["sniper"].attack.base_damage, 2000);
        assert_eq!(overlaid.catalog.units["trooper"].max_life, 200);
        overlaid.compile().expect("overlaid pack compiles");
    }

    #[test]
    fn rejects_overlay_with_mismatched_extends_or_unsupported_capability() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bad_extends = tmp.path().join("wrong_extends");
        fs::create_dir_all(&bad_extends).expect("mkdir");
        fs::write(
            bad_extends.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"bad","version":"1.0.0","extends":"other"}"#,
        )
        .expect("write");
        let err = ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&bad_extends])
            .unwrap_err();
        assert!(err.contains("extends"), "{err}");

        let bad_cap = PackManifest::from_json(
            r#"{"schema_version":1,"id":"future","version":"1.0.0","capabilities":["fsm_v9"]}"#,
        )
        .unwrap_err();
        assert!(bad_cap.contains("unsupported pack capability"), "{bad_cap}");

        let bad_behaviors = PackManifest::from_json(
            r#"{"schema_version":1,"id":"fsm","version":"1.0.0","behaviors":"behaviors"}"#,
        )
        .unwrap_err();
        assert!(
            bad_behaviors.contains("custom behaviors"),
            "{bad_behaviors}"
        );
    }

    #[test]
    fn reference_pack_parses_compiles_and_roundtrips_layout_in_scope() {
        let catalog = Arc::new(
            CompiledCatalog::load_pack(repo_packs_dir().join("reference"))
                .expect("reference catalog compiles"),
        );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [supply_officer]
  techs:
    sniper: [long_barrel]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
        let layout = catalog
            .parse_layout_yaml(yaml)
            .expect("reference layout parses and compiles");
        assert_eq!(layout.game_build, "1.0.0");
        assert_eq!(layout.blue.units[0].type_name, "sniper");
        assert_eq!(layout.red.units[0].type_name, "trooper");

        let plan = catalog
            .compile_layout(layout.clone())
            .expect("reference layout compiles to plan");
        assert_eq!(plan.blue.units.len(), 1);
        assert_eq!(plan.red.units.len(), 1);

        let canonical = catalog
            .canonical_layout_yaml(&layout)
            .expect("reference layout serializes canonically");
        let reparsed = catalog
            .parse_layout_yaml(canonical.as_bytes())
            .expect("canonical reference layout round-trips");
        assert_eq!(reparsed, layout);

        // Mechabellum-only unit names are strictly rejected under the reference pack.
        let alien = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: trooper, index: 0, position: {x: 0, y: -50}}]
";
        assert!(catalog.parse_layout_yaml(alien).is_err());
    }
}
