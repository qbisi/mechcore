//! Runtime `ModPack` loader, overlay merger, and `blake3` content fingerprinting.
//!
//! Implements the container, manifest, overlay, and fingerprinting contract
//! specified in `docs/spec/document/pack.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets::LoadedAssets;
use crate::build_catalog::{AliasesCatalog, BuildCatalog, RetiredCatalog, SCHEMA_VERSION};
use crate::compiled_catalog::CompiledCatalog;
#[cfg(feature = "archive")]
use crate::pack_archive::{PackArchive, count_pack_dir_files};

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
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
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

    /// Reads and validates `<dir>/pack.json` (or top-level `pack.json` inside a
    /// `.mpack` archive when the `archive` feature is enabled).
    ///
    /// # Errors
    ///
    /// Returns an error if `pack.json` cannot be read or fails validation.
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let mut source = PackSource::open(dir)?;
        Self::from_source(&mut source)
    }

    pub(crate) fn from_source(source: &mut PackSource) -> Result<Self, String> {
        let text = source.read_text(Path::new("pack.json"))?;
        Self::from_json(&text).map_err(|error| format!("{}: {error}", source.path().display()))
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

/// Unified read-only handle over a pack directory or `.mpack` archive.
pub(crate) enum PackSource {
    Dir(PathBuf),
    #[cfg(feature = "archive")]
    Archive(Box<PackArchive>),
}

impl PackSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let canonical = fs::canonicalize(path)
            .map_err(|error| format!("cannot resolve pack path {}: {error}", path.display()))?;
        if canonical.is_dir() {
            return Ok(Self::Dir(canonical));
        }
        if canonical.is_file() {
            #[cfg(feature = "archive")]
            {
                let archive = PackArchive::open(canonical)?;
                return Ok(Self::Archive(Box::new(archive)));
            }
            #[cfg(not(feature = "archive"))]
            {
                return Err(format!(
                    "pack path {} is a file; enable the `archive` feature to load .mpack archives",
                    canonical.display()
                ));
            }
        }
        Err(format!(
            "pack path {} is neither a directory nor a regular file",
            canonical.display()
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Dir(path) => path,
            #[cfg(feature = "archive")]
            Self::Archive(archive) => archive.path(),
        }
    }

    pub(crate) fn read_text(&mut self, rel_path: &Path) -> Result<String, String> {
        match self {
            Self::Dir(root) => {
                let full = root.join(rel_path);
                fs::read_to_string(&full)
                    .map_err(|error| format!("cannot read {}: {error}", full.display()))
            }
            #[cfg(feature = "archive")]
            Self::Archive(archive) => archive.read_text(rel_path),
        }
    }

    pub(crate) fn has_file(&self, rel_path: &Path) -> bool {
        match self {
            Self::Dir(root) => root.join(rel_path).is_file(),
            #[cfg(feature = "archive")]
            Self::Archive(archive) => archive.has_file(rel_path),
        }
    }

    pub(crate) fn has_dir(&self, rel_path: &Path) -> bool {
        match self {
            Self::Dir(root) => root.join(rel_path).is_dir(),
            #[cfg(feature = "archive")]
            Self::Archive(archive) => archive.has_dir(rel_path),
        }
    }

    #[cfg(feature = "archive")]
    pub(crate) fn file_count(&self) -> Result<usize, String> {
        match self {
            Self::Dir(root) => count_pack_dir_files(root),
            Self::Archive(archive) => Ok(archive.file_count()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PackSourceDirs {
    base_dir: PathBuf,
    overlay_dirs: Vec<PathBuf>,
}

/// A loaded, merged, and schema-validated runtime `ModPack`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModPack {
    pub manifest: PackManifest,
    pub overlays: Vec<PackManifest>,
    pub catalog: Arc<BuildCatalog>,
    pub aliases: AliasesCatalog,
    pub fingerprint: String,
    source_dirs: Option<PackSourceDirs>,
}

impl ModPack {
    /// Loads a base `ModPack` from a directory or `.mpack` archive (with no
    /// overlays).
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, shards, or compatibility manifests are
    /// missing, malformed, or fail validation.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_overlays(path, &[] as &[&Path])
    }

    /// Loads a base `ModPack` directory or `.mpack` archive (with no overlays).
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, shards, or compatibility manifests are
    /// missing, malformed, or fail validation.
    pub fn load_dir(base_dir: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_overlays(base_dir, &[] as &[&Path])
    }

    /// Loads a base `ModPack` (directory or `.mpack` archive) and applies
    /// `overlay_dirs` (directories or `.mpack` archives) in order via RFC 7396
    /// JSON Merge Patch before strict [`BuildCatalog`] validation.
    ///
    /// # Errors
    ///
    /// Returns an error if the base pack, any overlay, or the merged catalog
    /// fails validation.
    pub fn load_with_overlays(
        base_dir: impl AsRef<Path>,
        overlay_dirs: &[impl AsRef<Path>],
    ) -> Result<Self, String> {
        let mut base_source = PackSource::open(base_dir.as_ref())?;
        let base_path = base_source.path().to_path_buf();
        let manifest = PackManifest::from_source(&mut base_source)?;
        if manifest.kind != PackKind::Pack {
            return Err(format!(
                "{}: expected base pack (`kind: \"pack\"`), found `kind: \"overlay\"`",
                base_path.display()
            ));
        }

        let mut merged_data = load_base_data_value(&mut base_source, &manifest)?;
        let mut merged_aliases =
            load_optional_compat_value(&mut base_source, &manifest, "aliases.json")?;
        let mut merged_retired =
            load_optional_compat_value(&mut base_source, &manifest, "retired.json")?;
        let mut overlays = Vec::with_capacity(overlay_dirs.len());
        let mut canonical_overlay_dirs = Vec::with_capacity(overlay_dirs.len());
        let mut seen_ids = BTreeSet::new();
        seen_ids.insert(manifest.id.clone());
        let mut has_rule_overlay = false;

        for overlay_ref in overlay_dirs {
            let mut overlay_source = PackSource::open(overlay_ref.as_ref())?;
            let overlay_path = overlay_source.path().to_path_buf();
            let overlay_manifest =
                load_overlay_manifest(&mut overlay_source, &manifest.id, &mut seen_ids)?;

            if let Some(patch_data) =
                load_overlay_data_value(&mut overlay_source, &overlay_manifest)?
            {
                has_rule_overlay = true;
                merge_json_patch(&mut merged_data, patch_data);
            }
            merge_optional_patch(
                &mut merged_aliases,
                load_optional_compat_value(&mut overlay_source, &overlay_manifest, "aliases.json")?,
            );
            if let Some(patch_retired) =
                load_optional_compat_value(&mut overlay_source, &overlay_manifest, "retired.json")?
            {
                merge_optional_patch(&mut merged_retired, Some(patch_retired));
            }
            overlays.push(overlay_manifest);
            canonical_overlay_dirs.push(overlay_path);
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
        if !has_rule_overlay && catalog.build != expected_build {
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
        let source_dirs = Some(PackSourceDirs {
            base_dir: base_path,
            overlay_dirs: canonical_overlay_dirs,
        });
        Ok(Self {
            manifest,
            overlays,
            catalog: Arc::new(catalog),
            aliases,
            fingerprint,
            source_dirs,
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
            source_dirs: None,
        })
    }

    /// Returns `true` if the base pack or any loaded overlay declares an
    /// `assets_manifest`.
    #[must_use]
    pub fn has_assets(&self) -> bool {
        self.manifest.assets_manifest.is_some()
            || self
                .overlays
                .iter()
                .any(|overlay| overlay.assets_manifest.is_some())
    }

    /// Explicitly loads, merges, rebases, and fail-closed validates the
    /// `assets/` manifest and localization tables for this pack stack.
    ///
    /// Returns `Ok(None)` when neither the base pack nor any overlay declares
    /// `assets_manifest`. Pure simulation loading never calls this method and
    /// performs zero asset file I/O.
    ///
    /// # Errors
    ///
    /// Returns an error if this `ModPack` was constructed in-memory while
    /// declaring `assets_manifest`, or if any asset manifest, i18n file, or
    /// referenced asset file fails validation.
    pub fn load_assets(&self) -> Result<Option<LoadedAssets>, String> {
        if !self.has_assets() {
            return Ok(None);
        }
        let Some(sources) = &self.source_dirs else {
            return Err(
                "cannot load disk assets for an in-memory ModPack; use LoadedAssets::from_json"
                    .to_owned(),
            );
        };
        LoadedAssets::load_with_overlays(&sources.base_dir, &sources.overlay_dirs)
    }

    /// Explicitly loads, RFC 7396-merges, rebases, and validates `assets/`
    /// across a base `ModPack` directory and ordered overlay directories.
    ///
    /// # Errors
    ///
    /// Returns an error if any pack manifest, `assets/manifest.json`, i18n
    /// file, or referenced resource fails validation.
    pub fn load_assets_with_overlays(
        base_dir: impl AsRef<Path>,
        overlay_dirs: &[impl AsRef<Path>],
    ) -> Result<Option<LoadedAssets>, String> {
        LoadedAssets::load_with_overlays(base_dir, overlay_dirs)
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

pub(crate) fn validate_relative_path(field: &str, raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err(format!("pack manifest field `{field}` must not be empty"));
    }
    if raw.contains('\0') {
        return Err(format!(
            "pack manifest field `{field}` must not contain NUL bytes: {raw:?}"
        ));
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

pub(crate) fn ensure_overlay_non_empty(
    source: &PackSource,
    manifest: &PackManifest,
) -> Result<(), String> {
    let has_declared_payload = manifest.data_dir.is_some()
        || manifest.data_file.is_some()
        || manifest.compat_dir.is_some()
        || manifest.assets_manifest.is_some();
    let has_implicit_payload =
        source.has_dir(Path::new("data")) || source.has_dir(Path::new("compat"));
    if !has_declared_payload && !has_implicit_payload {
        return Err(format!(
            "overlay {:?} is empty: must declare `data_dir`, `data_file`, `compat_dir`, or `assets_manifest`, or provide a `data/` or `compat/` directory",
            manifest.id
        ));
    }
    Ok(())
}

fn load_overlay_manifest(
    source: &mut PackSource,
    base_id: &str,
    seen_ids: &mut BTreeSet<String>,
) -> Result<PackManifest, String> {
    let overlay_manifest = PackManifest::from_source(source)?;
    if overlay_manifest.kind != PackKind::Overlay {
        return Err(format!(
            "{}: expected overlay pack (`kind: \"overlay\"`), found `kind: \"pack\"`",
            source.path().display()
        ));
    }
    if let Some(expected_base) = &overlay_manifest.extends
        && expected_base != base_id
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
    ensure_overlay_non_empty(source, &overlay_manifest)?;
    Ok(overlay_manifest)
}

fn merge_optional_patch(target: &mut Option<Value>, patch: Option<Value>) {
    if let Some(patch_val) = patch {
        let slot = target.get_or_insert_with(|| Value::Object(serde_json::Map::new()));
        merge_json_patch(slot, patch_val);
    }
}

fn load_base_data_value(source: &mut PackSource, manifest: &PackManifest) -> Result<Value, String> {
    if let Some(data_file) = &manifest.data_file {
        let rel = validate_relative_path("data_file", data_file)?;
        return read_json_object_from_source(source, &rel);
    }

    let data_dir_str = manifest.data_dir.as_deref().unwrap_or("data");
    let data_dir = validate_relative_path("data_dir", data_dir_str)?;
    if !source.has_dir(&data_dir) {
        return Err(format!(
            "missing pack data directory {} in {}",
            data_dir.display(),
            source.path().display()
        ));
    }
    load_shards_from_source(source, &data_dir, true)
}

pub(crate) fn load_overlay_data_value(
    source: &mut PackSource,
    manifest: &PackManifest,
) -> Result<Option<Value>, String> {
    if let Some(data_file) = &manifest.data_file {
        let rel = validate_relative_path("data_file", data_file)?;
        return read_json_object_from_source(source, &rel).map(Some);
    }

    if let Some(data_dir_str) = &manifest.data_dir {
        let data_dir = validate_relative_path("data_dir", data_dir_str)?;
        if !source.has_dir(&data_dir) {
            return Err(format!(
                "missing overlay pack data directory {} in {}",
                data_dir.display(),
                source.path().display()
            ));
        }
        return load_shards_from_source(source, &data_dir, false).map(Some);
    }

    let implicit_data_dir = Path::new("data");
    if !source.has_dir(implicit_data_dir) {
        return Ok(None);
    }
    load_shards_from_source(source, implicit_data_dir, false).map(Some)
}

fn read_json_object_from_source(source: &mut PackSource, rel_path: &Path) -> Result<Value, String> {
    let text = source.read_text(rel_path)?;
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        format!(
            "invalid JSON in {} ({}): {error}",
            rel_path.display(),
            source.path().display()
        )
    })?;
    if !value.is_object() {
        return Err(format!(
            "{} ({}): expected a JSON object",
            rel_path.display(),
            source.path().display()
        ));
    }
    Ok(value)
}

fn load_shards_from_source(
    source: &mut PackSource,
    data_dir: &Path,
    require_all_shards: bool,
) -> Result<Value, String> {
    let mut assembled = serde_json::Map::new();
    for shard in PACK_DATA_SHARDS {
        let rel = data_dir.join(shard);
        if !source.has_file(&rel) {
            if require_all_shards {
                return Err(format!(
                    "missing required pack shard {} in {}",
                    rel.display(),
                    source.path().display()
                ));
            }
            continue;
        }
        let Value::Object(map) = read_json_object_from_source(source, &rel)? else {
            unreachable!("read_json_object_from_source verifies JSON object");
        };
        for (key, entry) in map {
            if assembled.contains_key(&key) {
                return Err(format!(
                    "duplicate top-level catalog key {key:?} in {} ({})",
                    rel.display(),
                    source.path().display()
                ));
            }
            assembled.insert(key, entry);
        }
    }
    Ok(Value::Object(assembled))
}

pub(crate) fn load_optional_compat_value(
    source: &mut PackSource,
    manifest: &PackManifest,
    filename: &str,
) -> Result<Option<Value>, String> {
    let compat_dir = match &manifest.compat_dir {
        Some(raw) => {
            let dir = validate_relative_path("compat_dir", raw)?;
            if !source.has_dir(&dir) {
                return Err(format!(
                    "missing pack compat directory {} in {}",
                    dir.display(),
                    source.path().display()
                ));
            }
            dir
        }
        None => PathBuf::from("compat"),
    };
    let rel = compat_dir.join(filename);
    if !source.has_file(&rel) {
        return Ok(None);
    }
    read_json_object_from_source(source, &rel).map(Some)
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

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn loads_and_compiles_mechabellum_pack() {
        let compiled = CompiledCatalog::test_mechabellum();
        assert_eq!(compiled.pack_id, "mechabellum");
        assert_ne!(compiled.build, "");
        assert_eq!(compiled.units.len(), 35);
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
            r#"{"schema_version":1,"kind":"overlay","id":"bad","version":"1.0.0","extends":"other","data_dir":"data"}"#,
        )
        .expect("write");
        let err = ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&bad_extends])
            .unwrap_err();
        assert!(err.contains("extends"), "{err}");

        // Truly empty overlay directory (no declared payload and no implicit data/ or compat/) fails closed.
        let empty_dir = tmp.path().join("empty_overlay");
        fs::create_dir_all(&empty_dir).expect("mkdir");
        fs::write(
            empty_dir.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"empty","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        let empty_err =
            ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&empty_dir])
                .unwrap_err();
        assert!(empty_err.contains("is empty"), "{empty_err}");
        let assets_empty_err =
            ModPack::load_assets_with_overlays(repo_packs_dir().join("reference"), &[&empty_dir])
                .unwrap_err();
        assert!(assets_empty_err.contains("is empty"), "{assets_empty_err}");

        // Pure asset-only overlay is accepted by manifest validation.
        let asset_only = PackManifest::from_json(
            r#"{"schema_version":1,"kind":"overlay","id":"hd-skin","version":"1.0.0","extends":"reference","assets_manifest":"assets/manifest.json"}"#,
        )
        .expect("asset-only overlay manifest is valid");
        assert_eq!(asset_only.kind, PackKind::Overlay);
        assert_eq!(
            asset_only.assets_manifest.as_deref(),
            Some("assets/manifest.json")
        );

        // Overlay declaring missing data_dir fails closed.
        let missing_data = tmp.path().join("missing_data");
        fs::create_dir_all(&missing_data).expect("mkdir");
        fs::write(
            missing_data.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"missing-data","version":"1.0.0","extends":"reference","data_dir":"data"}"#,
        )
        .expect("write");
        let err = ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&missing_data])
            .unwrap_err();
        assert!(err.contains("missing overlay pack data directory"), "{err}");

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
    fn implicit_data_and_compat_overlays_respect_rfc7396_and_build_checks() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // Implicit `data/` overlay (omitting `data_dir` in pack.json) works cleanly.
        let implicit_data = tmp.path().join("implicit_data_overlay");
        fs::create_dir_all(implicit_data.join("data")).expect("mkdir");
        fs::write(
            implicit_data.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"implicit-data","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            implicit_data.join("data/units.json"),
            r#"{"units":{"sniper":{"max_life":2200}}}"#,
        )
        .expect("write");
        let patched =
            ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&implicit_data])
                .expect("implicit data/ overlay loads");
        assert_eq!(patched.catalog.units["sniper"].max_life, 2200);

        // Implicit `compat/` overlay (omitting `compat_dir` in pack.json) works cleanly and
        // strips RFC 7396 null tombstones even when the base pack has no `compat/aliases.json`.
        let implicit_compat = tmp.path().join("implicit_compat_overlay");
        fs::create_dir_all(implicit_compat.join("compat")).expect("mkdir");
        fs::write(
            implicit_compat.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"implicit-compat","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            implicit_compat.join("compat/aliases.json"),
            r#"{"units":{"old_sniper":"sniper","obsolete_alias":null}}"#,
        )
        .expect("write");
        let base = ModPack::load_dir(repo_packs_dir().join("reference")).expect("base");
        let compat_loaded =
            ModPack::load_with_overlays(repo_packs_dir().join("reference"), &[&implicit_compat])
                .expect("implicit compat/ overlay loads");
        assert_eq!(compat_loaded.fingerprint, base.fingerprint);
        assert_eq!(
            compat_loaded
                .aliases
                .units
                .get("old_sniper")
                .map(String::as_str),
            Some("sniper")
        );
        assert!(!compat_loaded.aliases.units.contains_key("obsolete_alias"));

        // A compat-only `retired.json` overlay must not bypass `catalog.build` mismatch checks.
        let bad_build_base = tmp.path().join("bad_build_base");
        fs::create_dir_all(bad_build_base.join("data")).expect("mkdir");
        let ref_dir = repo_packs_dir().join("reference");
        for shard in PACK_DATA_SHARDS {
            fs::copy(
                ref_dir.join("data").join(shard),
                bad_build_base.join("data").join(shard),
            )
            .expect("copy shard");
        }
        fs::write(
            bad_build_base.join("pack.json"),
            r#"{"schema_version":1,"kind":"pack","id":"bad-build","version":"2.0.0","data_dir":"data"}"#,
        )
        .expect("write base manifest");
        let retired_only = tmp.path().join("retired_only_overlay");
        fs::create_dir_all(retired_only.join("compat")).expect("mkdir");
        fs::write(
            retired_only.join("pack.json"),
            r#"{"schema_version":1,"kind":"overlay","id":"retired-only","version":"1.0.0","extends":"bad-build","compat_dir":"compat"}"#,
        )
        .expect("write retired overlay manifest");
        fs::write(retired_only.join("compat/retired.json"), "{}").expect("write retired");
        let err = ModPack::load_with_overlays(&bad_build_base, &[&retired_only])
            .expect_err("retired-only overlay must not mask base build mismatch");
        assert!(
            err.contains("does not match manifest compat_build"),
            "{err}"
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

        // Unknown unit names are strictly rejected under the reference pack.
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
