//! Runtime `ModPack` v2 loader, RFC 7396 overlay merger, and `blake3` content
//! fingerprinting.
//!
//! Implements the container, manifest, `rules/` tree assembly, overlay merge,
//! and fingerprinting contract specified in `docs/spec/modpack/pack.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets::LoadedAssets;
use crate::behaviors::BehaviorSet;
#[cfg(feature = "archive-memory")]
use crate::pack_archive::PackArchive;
#[cfg(feature = "archive")]
use crate::pack_archive::count_pack_dir_files;
use crate::pack_rules::{AliasesCatalog, NativeIds, PACK_RULES_SCHEMA_VERSION, PackRules};

/// Current supported `pack.json` schema version.
pub const PACK_SCHEMA_VERSION: u32 = PACK_RULES_SCHEMA_VERSION;

/// Built-in engine capability satisfied by standard `ModPack` v2 static rule packs.
pub const BUILTIN_CAPABILITY: &str = "builtin_v2";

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

impl PackKind {
    /// Returns the lowercase human-readable label (`"pack"` or `"overlay"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pack => "pack",
            Self::Overlay => "overlay",
        }
    }
}

fn default_capabilities() -> Vec<String> {
    vec![BUILTIN_CAPABILITY.to_owned()]
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_pack_kind(kind: &PackKind) -> bool {
    *kind == PackKind::Pack
}

/// Strict schema for `ModPack` v2 `pack.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackManifest {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "is_default_pack_kind")]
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
    pub rules_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_manifest: Option<String>,
    #[serde(default = "default_capabilities")]
    pub capabilities: Vec<String>,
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
    /// `.mpack` archive when the `archive-memory` feature is enabled).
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
        if !crate::pack_profile::is_valid_identifier(&self.id) {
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
            && !crate::pack_profile::is_valid_identifier(extends)
        {
            return Err(format!("invalid `extends` pack id {extends:?}"));
        }
        if self.rules_dir.is_some() && self.rules_file.is_some() {
            return Err("`rules_dir` and `rules_file` are mutually exclusive".to_owned());
        }
        for (field, value) in [
            ("rules_dir", self.rules_dir.as_deref()),
            ("rules_file", self.rules_file.as_deref()),
            ("compat_dir", self.compat_dir.as_deref()),
            ("assets_manifest", self.assets_manifest.as_deref()),
        ] {
            if let Some(raw) = value {
                validate_relative_path(field, raw)?;
            }
        }
        for capability in &self.capabilities {
            match capability.as_str() {
                BUILTIN_CAPABILITY => {}
                _ => {
                    return Err(format!(
                        "unsupported pack capability {capability:?} (supported: {BUILTIN_CAPABILITY:?})"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Unified read-only handle over a pack directory or `.mpack` archive.
pub(crate) enum PackSource {
    Dir(PathBuf),
    #[cfg(feature = "archive-memory")]
    Archive(Box<PackArchive>),
}

impl PackSource {
    #[cfg(feature = "archive-memory")]
    pub(crate) fn from_mpack_bytes(
        label: impl Into<PathBuf>,
        bytes: Vec<u8>,
    ) -> Result<Self, String> {
        let archive = PackArchive::from_bytes(label.into(), bytes)?;
        Ok(Self::Archive(Box::new(archive)))
    }

    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let canonical = fs::canonicalize(path)
            .map_err(|error| format!("cannot resolve pack path {}: {error}", path.display()))?;
        if canonical.is_dir() {
            return Ok(Self::Dir(canonical));
        }
        if canonical.is_file() {
            #[cfg(feature = "archive-memory")]
            {
                let archive = PackArchive::open(canonical)?;
                return Ok(Self::Archive(Box::new(archive)));
            }
            #[cfg(not(feature = "archive-memory"))]
            {
                return Err(format!(
                    "pack path {} is a file; enable the `archive-memory` or `archive` feature to load .mpack archives",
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
            #[cfg(feature = "archive-memory")]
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
            #[cfg(feature = "archive-memory")]
            Self::Archive(archive) => archive.read_text(rel_path),
        }
    }

    pub(crate) fn has_file(&self, rel_path: &Path) -> bool {
        match self {
            Self::Dir(root) => root.join(rel_path).is_file(),
            #[cfg(feature = "archive-memory")]
            Self::Archive(archive) => archive.has_file(rel_path),
        }
    }

    pub(crate) fn has_dir(&self, rel_path: &Path) -> bool {
        match self {
            Self::Dir(root) => root.join(rel_path).is_dir(),
            #[cfg(feature = "archive-memory")]
            Self::Archive(archive) => archive.has_dir(rel_path),
        }
    }

    pub(crate) fn list_json_files(&self, rel_dir: &Path) -> Result<Vec<PathBuf>, String> {
        match self {
            Self::Dir(root) => {
                let full_dir = root.join(rel_dir);
                let entries = fs::read_dir(&full_dir).map_err(|error| {
                    format!("cannot read directory {}: {error}", full_dir.display())
                })?;
                let mut files = Vec::new();
                for entry in entries {
                    let entry = entry.map_err(|error| {
                        format!("cannot list directory {}: {error}", full_dir.display())
                    })?;
                    let path = entry.path();
                    if path.is_file()
                        && path.extension().and_then(|ext| ext.to_str()) == Some("json")
                        && let Some(name) = path.file_name()
                    {
                        files.push(rel_dir.join(name));
                    }
                }
                files.sort();
                Ok(files)
            }
            #[cfg(feature = "archive-memory")]
            Self::Archive(archive) => archive.list_json_files(rel_dir),
        }
    }

    pub(crate) fn list_subdirs(&self, rel_dir: &Path) -> Result<Vec<String>, String> {
        match self {
            Self::Dir(root) => {
                let full_dir = root.join(rel_dir);
                let entries = fs::read_dir(&full_dir).map_err(|error| {
                    format!("cannot read directory {}: {error}", full_dir.display())
                })?;
                let mut dirs = Vec::new();
                for entry in entries {
                    let entry = entry.map_err(|error| {
                        format!("cannot list directory {}: {error}", full_dir.display())
                    })?;
                    let path = entry.path();
                    if path.is_dir() {
                        let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
                            format!("non-UTF-8 directory name in {}", full_dir.display())
                        })?;
                        dirs.push(name.to_owned());
                    }
                }
                dirs.sort();
                Ok(dirs)
            }
            #[cfg(feature = "archive-memory")]
            Self::Archive(archive) => archive.list_subdirs(rel_dir),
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

#[cfg(feature = "archive-memory")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct PackSourceBytes {
    base: Vec<u8>,
    overlays: Vec<Vec<u8>>,
}

/// A loaded, merged, and schema-validated runtime `ModPack` v2.
#[derive(Clone, Debug, PartialEq)]
pub struct ModPack {
    pub manifest: PackManifest,
    pub overlays: Vec<PackManifest>,
    pub rules: Arc<PackRules>,
    pub native_ids: Option<Arc<NativeIds>>,
    pub aliases: AliasesCatalog,
    pub behaviors: Arc<BehaviorSet>,
    pub fingerprint: String,
    source_dirs: Option<PackSourceDirs>,
    #[cfg(feature = "archive-memory")]
    source_bytes: Option<PackSourceBytes>,
}

impl ModPack {
    /// Loads a base `ModPack` from a directory or `.mpack` archive (with no
    /// overlays).
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, rules tree, or compatibility files are
    /// missing, malformed, or fail validation.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_overlays(path, &[] as &[&Path])
    }

    /// Loads a base `ModPack` (directory or `.mpack` archive) and applies
    /// `overlay_dirs` (directories or `.mpack` archives) in order via RFC 7396
    /// JSON Merge Patch before strict [`PackRules`] validation.
    ///
    /// # Errors
    ///
    /// Returns an error if the base pack, any overlay, or the merged rules
    /// fail validation.
    pub fn load_with_overlays(
        base_dir: impl AsRef<Path>,
        overlay_dirs: &[impl AsRef<Path>],
    ) -> Result<Self, String> {
        let base_source = PackSource::open(base_dir.as_ref())?;
        let base_path = base_source.path().to_path_buf();
        let mut overlay_sources = Vec::with_capacity(overlay_dirs.len());
        let mut canonical_overlay_dirs = Vec::with_capacity(overlay_dirs.len());
        for overlay_ref in overlay_dirs {
            let source = PackSource::open(overlay_ref.as_ref())?;
            canonical_overlay_dirs.push(source.path().to_path_buf());
            overlay_sources.push(source);
        }
        let mut pack = Self::load_from_sources(base_source, overlay_sources)?;
        pack.source_dirs = Some(PackSourceDirs {
            base_dir: base_path,
            overlay_dirs: canonical_overlay_dirs,
        });
        Ok(pack)
    }

    /// Loads a base `.mpack` archive and ordered overlay `.mpack` archives
    /// purely from in-memory byte slices (works in `wasm32-unknown-unknown`
    /// with zero filesystem access).
    ///
    /// # Errors
    ///
    /// Returns an error if any archive, manifest, rules file, or behavior
    /// specification fails validation.
    #[cfg(feature = "archive-memory")]
    pub fn load_mpack_bytes(base_bytes: &[u8], overlay_bytes: &[&[u8]]) -> Result<Self, String> {
        let base_owned = base_bytes.to_vec();
        let overlays_owned: Vec<Vec<u8>> = overlay_bytes.iter().map(|b| (*b).to_vec()).collect();
        let base_source = PackSource::from_mpack_bytes("base.mpack", base_owned.clone())?;
        let mut overlay_sources = Vec::with_capacity(overlays_owned.len());
        for (idx, bytes) in overlays_owned.iter().enumerate() {
            overlay_sources.push(PackSource::from_mpack_bytes(
                format!("overlay-{idx}.mpack"),
                bytes.clone(),
            )?);
        }
        let mut pack = Self::load_from_sources(base_source, overlay_sources)?;
        pack.source_bytes = Some(PackSourceBytes {
            base: base_owned,
            overlays: overlays_owned,
        });
        Ok(pack)
    }

    #[allow(clippy::too_many_lines)]
    fn load_from_sources(
        mut base_source: PackSource,
        overlay_sources: Vec<PackSource>,
    ) -> Result<Self, String> {
        let base_path = base_source.path().to_path_buf();
        let manifest = PackManifest::from_source(&mut base_source)?;
        if manifest.kind != PackKind::Pack {
            return Err(format!(
                "{}: expected base pack (`kind: \"pack\"`), found `kind: \"overlay\"`",
                base_path.display()
            ));
        }

        let mut merged_rules = load_base_rules_value(&mut base_source, &manifest)?;
        let mut merged_native_ids =
            load_optional_compat_value(&mut base_source, &manifest, "native_ids.json")?;
        let mut merged_aliases =
            load_optional_compat_value(&mut base_source, &manifest, "aliases.json")?;
        let mut overlays = Vec::with_capacity(overlay_sources.len());
        let mut seen_ids = BTreeSet::new();
        seen_ids.insert(manifest.id.clone());

        for mut overlay_source in overlay_sources {
            let overlay_manifest =
                load_overlay_manifest(&mut overlay_source, &manifest.id, &mut seen_ids)?;

            if let Some(patch_rules) =
                load_overlay_rules_value(&mut overlay_source, &overlay_manifest)?
            {
                merge_json_patch(&mut merged_rules, patch_rules);
            }
            merge_optional_patch(
                &mut merged_native_ids,
                load_optional_compat_value(
                    &mut overlay_source,
                    &overlay_manifest,
                    "native_ids.json",
                )?,
            );
            merge_optional_patch(
                &mut merged_aliases,
                load_optional_compat_value(&mut overlay_source, &overlay_manifest, "aliases.json")?,
            );
            overlays.push(overlay_manifest);
        }

        let rules: PackRules = serde_json::from_value(merged_rules)
            .map_err(|error| format!("invalid merged pack rules: {error}"))?;
        rules.validate()?;
        let behaviors = BehaviorSet::from_rules(&rules)?;
        let _ = behaviors.compile_for_rules(&rules)?;

        let native_ids: Option<Arc<NativeIds>> = match merged_native_ids {
            Some(value) => {
                let parsed: NativeIds = serde_json::from_value(value)
                    .map_err(|error| format!("invalid compat/native_ids.json: {error}"))?;
                Some(Arc::new(parsed))
            }
            None => None,
        };
        let aliases: AliasesCatalog = match merged_aliases {
            Some(value) => serde_json::from_value(value)
                .map_err(|error| format!("invalid compat/aliases.json: {error}"))?,
            None => AliasesCatalog::default(),
        };

        let fingerprint = compute_fingerprint(&rules, native_ids.as_deref(), &behaviors)?;
        Ok(Self {
            manifest,
            overlays,
            rules: Arc::new(rules),
            native_ids,
            aliases,
            behaviors: Arc::new(behaviors),
            fingerprint,
            source_dirs: None,
            #[cfg(feature = "archive-memory")]
            source_bytes: None,
        })
    }

    /// Builds a `ModPack` from in-memory JSON strings.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, rules, or aliases fail validation.
    pub fn from_json(
        manifest_json: Option<&str>,
        rules_json: &str,
        aliases_json: Option<&str>,
    ) -> Result<Self, String> {
        Self::from_json_with_compat(manifest_json, rules_json, None, aliases_json)
    }

    /// Builds a `ModPack` from in-memory JSON strings, including optional
    /// `compat/native_ids.json` and `compat/aliases.json`.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, rules, native IDs, or aliases fail validation.
    pub fn from_json_with_compat(
        manifest_json: Option<&str>,
        rules_json: &str,
        native_ids_json: Option<&str>,
        aliases_json: Option<&str>,
    ) -> Result<Self, String> {
        let mut rules = PackRules::from_json(rules_json)?;
        let rules_build = rules.build.take();
        let manifest = if let Some(text) = manifest_json {
            let manifest = PackManifest::from_json(text)?;
            if manifest.kind != PackKind::Pack {
                return Err("in-memory ModPack requires `kind: \"pack\"`".to_owned());
            }
            if let Some(ref b) = rules_build
                && b != manifest.effective_compat_build()
            {
                return Err(format!(
                    "pack {:?} rules build {b:?} does not match manifest compat_build {:?}",
                    manifest.id,
                    manifest.effective_compat_build()
                ));
            }
            manifest
        } else {
            let ver = rules_build.unwrap_or_else(|| "1.0.0".to_owned());
            let caps = default_capabilities();
            PackManifest {
                schema_version: PACK_SCHEMA_VERSION,
                kind: PackKind::Pack,
                id: "inline".to_owned(),
                version: ver.clone(),
                name: BTreeMap::new(),
                description: None,
                compat_build: Some(ver),
                extends: None,
                rules_dir: None,
                rules_file: None,
                compat_dir: None,
                assets_manifest: None,
                capabilities: caps,
            }
        };
        let native_ids: Option<Arc<NativeIds>> = match native_ids_json {
            Some(text) => {
                Some(Arc::new(serde_json::from_str(text).map_err(|error| {
                    format!("invalid native_ids JSON: {error}")
                })?))
            }
            None => None,
        };
        let aliases: AliasesCatalog = match aliases_json {
            Some(text) => serde_json::from_str(text)
                .map_err(|error| format!("invalid aliases JSON: {error}"))?,
            None => AliasesCatalog::default(),
        };
        Self::from_validated_parts(manifest, rules, native_ids, aliases)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn from_manifest_and_rules(
        manifest: PackManifest,
        rules: PackRules,
    ) -> Result<Self, String> {
        manifest.validate()?;
        rules.validate()?;
        Self::from_validated_parts(manifest, rules, None, AliasesCatalog::default())
    }

    fn from_validated_parts(
        manifest: PackManifest,
        rules: PackRules,
        native_ids: Option<Arc<NativeIds>>,
        aliases: AliasesCatalog,
    ) -> Result<Self, String> {
        let behaviors = BehaviorSet::from_rules(&rules)?;
        let _ = behaviors.compile_for_rules(&rules)?;
        let fingerprint = compute_fingerprint(&rules, native_ids.as_deref(), &behaviors)?;
        Ok(Self {
            manifest,
            overlays: Vec::new(),
            rules: Arc::new(rules),
            native_ids,
            aliases,
            behaviors: Arc::new(behaviors),
            fingerprint,
            source_dirs: None,
            #[cfg(feature = "archive-memory")]
            source_bytes: None,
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
    /// # Errors
    ///
    /// Returns an error if this `ModPack` was constructed in-memory while
    /// declaring `assets_manifest`, or if any asset manifest, i18n file, or
    /// referenced asset file fails validation.
    pub fn load_assets(&self) -> Result<Option<LoadedAssets>, String> {
        if !self.has_assets() {
            return Ok(None);
        }
        if let Some(sources) = &self.source_dirs {
            return LoadedAssets::load_with_overlays(&sources.base_dir, &sources.overlay_dirs);
        }
        #[cfg(feature = "archive-memory")]
        if let Some(bytes) = &self.source_bytes {
            let overlay_slices: Vec<&[u8]> = bytes.overlays.iter().map(Vec::as_slice).collect();
            return LoadedAssets::load_mpack_bytes(&bytes.base, &overlay_slices);
        }
        Err(
            "cannot load disk assets for an in-memory ModPack; use LoadedAssets::from_json"
                .to_owned(),
        )
    }
}

/// Applies an RFC 7396 JSON Merge Patch in place.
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
/// merged `ModPack` v2 rule set (plus optional `compat/native_ids.json`).
///
/// # Errors
///
/// Returns an error if serialization fails.
pub fn compute_fingerprint(
    rules: &PackRules,
    native_ids: Option<&NativeIds>,
    _behaviors: &BehaviorSet,
) -> Result<String, String> {
    let mut base_rules = rules.clone();
    base_rules.build = None;
    let rules_bytes = serde_json::to_vec(&base_rules)
        .map_err(|error| format!("cannot serialize rules for fingerprint: {error}"))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&rules_bytes);
    if let Some(native) = native_ids {
        let native_bytes = serde_json::to_vec(native)
            .map_err(|error| format!("cannot serialize native_ids for fingerprint: {error}"))?;
        hasher.update(b"\0native_ids\0");
        hasher.update(&native_bytes);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

pub(crate) fn path_to_forward_slashes(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 path component in {}", path.display()))?;
                parts.push(text);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path escapes pack root: {}", path.display()));
            }
        }
    }
    Ok(parts.join("/"))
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
    let has_declared_payload = manifest.rules_dir.is_some()
        || manifest.rules_file.is_some()
        || manifest.compat_dir.is_some()
        || manifest.assets_manifest.is_some();
    let has_implicit_payload =
        source.has_dir(Path::new("rules")) || source.has_dir(Path::new("compat"));
    if !has_declared_payload && !has_implicit_payload {
        return Err(format!(
            "overlay {:?} is empty: must declare `rules_dir`, `rules_file`, `compat_dir`, or `assets_manifest`, or provide a `rules/` or `compat/` directory",
            manifest.id
        ));
    }
    Ok(())
}

pub(crate) fn load_overlay_manifest(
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

fn load_base_rules_value(
    source: &mut PackSource,
    manifest: &PackManifest,
) -> Result<Value, String> {
    if let Some(rules_file) = &manifest.rules_file {
        let rel = validate_relative_path("rules_file", rules_file)?;
        return read_json_object_from_source(source, &rel);
    }

    let rules_dir_str = manifest.rules_dir.as_deref().unwrap_or("rules");
    let rules_dir = validate_relative_path("rules_dir", rules_dir_str)?;
    if !source.has_dir(&rules_dir) {
        return Err(format!(
            "missing pack rules directory {} in {}",
            rules_dir.display(),
            source.path().display()
        ));
    }
    load_rules_tree_from_source(source, &rules_dir, true)
}

pub(crate) fn load_overlay_rules_value(
    source: &mut PackSource,
    manifest: &PackManifest,
) -> Result<Option<Value>, String> {
    if let Some(rules_file) = &manifest.rules_file {
        let rel = validate_relative_path("rules_file", rules_file)?;
        return read_json_object_from_source(source, &rel).map(Some);
    }

    if let Some(rules_dir_str) = &manifest.rules_dir {
        let rules_dir = validate_relative_path("rules_dir", rules_dir_str)?;
        if !source.has_dir(&rules_dir) {
            return Err(format!(
                "missing overlay pack rules directory {} in {}",
                rules_dir.display(),
                source.path().display()
            ));
        }
        return load_rules_tree_from_source(source, &rules_dir, false).map(Some);
    }

    let implicit_rules_dir = Path::new("rules");
    if !source.has_dir(implicit_rules_dir) {
        return Ok(None);
    }
    load_rules_tree_from_source(source, implicit_rules_dir, false).map(Some)
}

fn read_json_value_from_source(source: &mut PackSource, rel_path: &Path) -> Result<Value, String> {
    let text = source.read_text(rel_path)?;
    serde_json::from_str(&text).map_err(|error| {
        format!(
            "invalid JSON in {} ({}): {error}",
            rel_path.display(),
            source.path().display()
        )
    })
}

fn read_json_object_from_source(source: &mut PackSource, rel_path: &Path) -> Result<Value, String> {
    let value = read_json_value_from_source(source, rel_path)?;
    if !value.is_object() {
        return Err(format!(
            "{} ({}): expected a JSON object",
            rel_path.display(),
            source.path().display()
        ));
    }
    Ok(value)
}

fn file_stem_string(rel_path: &Path) -> Result<String, String> {
    rel_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("invalid UTF-8 file stem in {}", rel_path.display()))
}

fn load_entity_dir(
    source: &mut PackSource,
    rel_dir: &Path,
    required: bool,
    allow_null_tombstone: bool,
) -> Result<Option<serde_json::Map<String, Value>>, String> {
    if !source.has_dir(rel_dir) {
        if required {
            return Err(format!(
                "missing required rules directory {} in {}",
                rel_dir.display(),
                source.path().display()
            ));
        }
        return Ok(None);
    }
    let files = source.list_json_files(rel_dir)?;
    if required && files.is_empty() {
        return Err(format!(
            "required rules directory {} in {} contains no .json files",
            rel_dir.display(),
            source.path().display()
        ));
    }
    let mut map = serde_json::Map::new();
    for file_rel in files {
        let stem = file_stem_string(&file_rel)?;
        let val = if allow_null_tombstone {
            read_json_value_from_source(source, &file_rel)?
        } else {
            read_json_object_from_source(source, &file_rel)?
        };
        if !(val.is_object() || allow_null_tombstone && val.is_null()) {
            return Err(format!(
                "{} ({}): expected JSON object{}",
                file_rel.display(),
                source.path().display(),
                if allow_null_tombstone { " or null" } else { "" }
            ));
        }
        map.insert(stem, val);
    }
    Ok(Some(map))
}

#[allow(clippy::too_many_lines)]
fn load_rules_tree_from_source(
    source: &mut PackSource,
    rules_dir: &Path,
    is_base: bool,
) -> Result<Value, String> {
    let mut assembled = serde_json::Map::new();
    if is_base {
        assembled.insert(
            "schema_version".to_owned(),
            Value::from(PACK_RULES_SCHEMA_VERSION),
        );
    }

    // Optional compile-time typed behavior templates (`rules/behaviors/*.json`,
    // discriminated by `"kind": "skill"` (default) vs `"kind": "movement"`).
    let behaviors_dir = rules_dir.join("behaviors");
    if source.has_dir(&behaviors_dir)
        && let Some(sub) = source.list_subdirs(&behaviors_dir)?.into_iter().next()
    {
        return Err(format!(
            "{}: unexpected subdirectory {sub:?} under {} (nested directories are not supported)",
            source.path().display(),
            behaviors_dir.display()
        ));
    }
    if let Some(behaviors) = load_entity_dir(source, &behaviors_dir, false, !is_base)? {
        assembled.insert("behaviors".to_owned(), Value::Object(behaviors));
    }

    // 1. world.json
    let world_rel = rules_dir.join("world.json");
    if source.has_file(&world_rel) {
        assembled.insert(
            "world".to_owned(),
            read_json_object_from_source(source, &world_rel)?,
        );
    } else if is_base {
        return Err(format!(
            "missing required rules file {} in {}",
            world_rel.display(),
            source.path().display()
        ));
    }

    // 2. entities/{units,structures,contraptions}/*.json
    if let Some(units) =
        load_entity_dir(source, &rules_dir.join("entities/units"), is_base, !is_base)?
    {
        assembled.insert("units".to_owned(), Value::Object(units));
    }
    if let Some(structures) = load_entity_dir(
        source,
        &rules_dir.join("entities/structures"),
        is_base,
        !is_base,
    )? {
        assembled.insert("structures".to_owned(), Value::Object(structures));
    }
    if let Some(contraptions) = load_entity_dir(
        source,
        &rules_dir.join("entities/contraptions"),
        false,
        !is_base,
    )? {
        assembled.insert("contraptions".to_owned(), Value::Object(contraptions));
    }

    // 3. maps/*.json
    if let Some(maps) = load_entity_dir(source, &rules_dir.join("maps"), is_base, !is_base)? {
        assembled.insert("maps".to_owned(), Value::Object(maps));
    }

    // 4. tactics/{equipments,specialists,powers,facilities}.json
    let tactics_dir = rules_dir.join("tactics");
    let eq_rel = tactics_dir.join("equipments.json");
    if source.has_file(&eq_rel) {
        let mut obj = expect_object(read_json_object_from_source(source, &eq_rel)?)?;
        if let Some(v) = obj.remove("equipments") {
            assembled.insert("equipments".to_owned(), v);
        }
        if !obj.is_empty() {
            return Err(format!(
                "{}: unexpected top-level keys {:?} in tactics/equipments.json",
                source.path().display(),
                obj.keys().collect::<Vec<_>>()
            ));
        }
    }
    let sp_rel = tactics_dir.join("specialists.json");
    if source.has_file(&sp_rel) {
        let mut obj = expect_object(read_json_object_from_source(source, &sp_rel)?)?;
        if let Some(v) = obj.remove("specialists") {
            assembled.insert("specialists".to_owned(), v);
        }
        if !obj.is_empty() {
            return Err(format!(
                "{}: unexpected top-level keys {:?} in tactics/specialists.json",
                source.path().display(),
                obj.keys().collect::<Vec<_>>()
            ));
        }
    }
    let pw_rel = tactics_dir.join("powers.json");
    if source.has_file(&pw_rel) {
        let mut obj = expect_object(read_json_object_from_source(source, &pw_rel)?)?;
        if let Some(v) = obj.remove("powers") {
            assembled.insert("powers".to_owned(), v);
        }
        if !obj.is_empty() {
            return Err(format!(
                "{}: unexpected top-level keys {:?} in tactics/powers.json",
                source.path().display(),
                obj.keys().collect::<Vec<_>>()
            ));
        }
    }
    let fac_rel = tactics_dir.join("facilities.json");
    if source.has_file(&fac_rel) {
        let mut obj = expect_object(read_json_object_from_source(source, &fac_rel)?)?;
        if let Some(v) = obj.remove("actions") {
            assembled.insert("facility_actions".to_owned(), v);
        }
        if let Some(v) = obj.remove("upgrades") {
            assembled.insert("facility_upgrades".to_owned(), v);
        }
        if !obj.is_empty() {
            return Err(format!(
                "{}: unexpected top-level keys {:?} in tactics/facilities.json",
                source.path().display(),
                obj.keys().collect::<Vec<_>>()
            ));
        }
    }

    // 5. modes/<mode>/{economy,opening,reinforcements}.json
    let modes_root = rules_dir.join("modes");
    if source.has_dir(&modes_root) {
        let mode_names = source.list_subdirs(&modes_root)?;
        let mut modes_map = serde_json::Map::new();
        for mode_name in mode_names {
            let mode_dir = modes_root.join(&mode_name);
            let mut mode_obj = serde_json::Map::new();
            for section in ["economy", "opening", "reinforcements"] {
                let sec_rel = mode_dir.join(format!("{section}.json"));
                if source.has_file(&sec_rel) {
                    mode_obj.insert(
                        section.to_owned(),
                        read_json_object_from_source(source, &sec_rel)?,
                    );
                } else if is_base {
                    return Err(format!(
                        "missing required mode rules file {} in {}",
                        sec_rel.display(),
                        source.path().display()
                    ));
                }
            }
            if !mode_obj.is_empty() {
                modes_map.insert(mode_name, Value::Object(mode_obj));
            }
        }
        if !modes_map.is_empty() {
            assembled.insert("modes".to_owned(), Value::Object(modes_map));
        }
    }

    Ok(Value::Object(assembled))
}

fn expect_object(value: Value) -> Result<serde_json::Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("expected a JSON object".to_owned()),
    }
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

    fn sandbox_dir() -> &'static Path {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("tempdir");
            crate::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
            tmp
        })
        .path()
    }

    #[cfg(feature = "mechabellum-tests")]
    fn repo_packs_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs")
    }

    #[test]
    fn loads_reference_pack() {
        let pack = ModPack::load(sandbox_dir()).expect("reference pack loads cleanly");
        assert_eq!(pack.manifest.id, "reference");
        assert_eq!(pack.manifest.version, "1.0.0");
        assert_eq!(pack.fingerprint.len(), 64);
        assert!(pack.native_ids.is_none());
        let ids = crate::pack_rules::ResolvedIds::resolve(&pack.rules, pack.native_ids.as_deref())
            .expect("reference pack resolves ids");
        let _ = crate::pack_rules::derive_semantic_bindings(&pack.rules, &ids);
        assert!(pack.rules.units.contains_key("trooper"));
        assert!(pack.rules.units.contains_key("sniper"));
        assert!(!pack.rules.units.contains_key("marksman"));
    }

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn loads_mechabellum_pack() {
        let pack = ModPack::load(repo_packs_dir().join("mechabellum"))
            .expect("mechabellum pack loads cleanly");
        assert_eq!(pack.manifest.id, "mechabellum");
        assert_ne!(pack.manifest.effective_compat_build(), "");
        assert_eq!(pack.rules.units.len(), 35);
        let ids = crate::pack_rules::ResolvedIds::resolve(&pack.rules, pack.native_ids.as_deref())
            .expect("mechabellum pack resolves ids");
        let _ = crate::pack_rules::derive_semantic_bindings(&pack.rules, &ids);
    }

    #[test]
    fn overlay_patches_unit_fields_and_deletes_with_null() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let overlay = tmp.path().join("balance_overlay");
        fs::create_dir_all(overlay.join("rules/entities/units")).expect("mkdir");
        fs::write(
            overlay.join("pack.json"),
            r#"{
                "schema_version": 2,
                "kind": "overlay",
                "id": "fast-sniper",
                "version": "1.0.0",
                "extends": "reference",
                "rules_dir": "rules"
            }"#,
        )
        .expect("write overlay manifest");
        fs::write(
            overlay.join("rules/entities/units/sniper.json"),
            r#"{
                "max_life": 2500,
                "move_speed": 12
            }"#,
        )
        .expect("write overlay sniper");
        fs::write(
            overlay.join("rules/entities/units/guardian.json"),
            r#"{
                "price": {
                    "unlock_supply": null
                }
            }"#,
        )
        .expect("write overlay guardian");

        let base = ModPack::load(sandbox_dir()).expect("base");
        let overlaid = ModPack::load_with_overlays(sandbox_dir(), &[&overlay])
            .expect("overlay applies cleanly");

        assert_eq!(overlaid.overlays.len(), 1);
        assert_ne!(base.fingerprint, overlaid.fingerprint);
        assert_eq!(overlaid.rules.units["sniper"].max_life, 2500);
        assert_eq!(overlaid.rules.units["sniper"].move_speed, 12.0);
        // RFC 7396 null deletes unlock_supply back to default 0.
        assert!(base.rules.units["guardian"].price.unwrap().unlock_supply > 0);
        assert_eq!(
            overlaid.rules.units["guardian"]
                .price
                .unwrap()
                .unlock_supply,
            0
        );
        // Unmodified fields on sniper and other units are preserved.
        assert_eq!(
            overlaid.rules.units["sniper"]
                .main_skill()
                .unwrap()
                .2
                .static_base_damage(),
            base.rules.units["sniper"]
                .main_skill()
                .unwrap()
                .2
                .static_base_damage()
        );
        assert_eq!(
            overlaid.rules.units["trooper"].max_life,
            base.rules.units["trooper"].max_life
        );
        crate::pack_rules::ResolvedIds::resolve(&overlaid.rules, overlaid.native_ids.as_deref())
            .expect("overlaid pack resolves ids");
    }

    #[test]
    fn rejects_overlay_with_mismatched_extends_or_unsupported_capability() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bad_extends = tmp.path().join("wrong_extends");
        fs::create_dir_all(&bad_extends).expect("mkdir");
        fs::write(
            bad_extends.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"bad","version":"1.0.0","extends":"other","rules_dir":"rules"}"#,
        )
        .expect("write");
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&bad_extends]).unwrap_err();
        assert!(err.contains("extends"), "{err}");

        // Truly empty overlay fails closed.
        let empty_dir = tmp.path().join("empty_overlay");
        fs::create_dir_all(&empty_dir).expect("mkdir");
        fs::write(
            empty_dir.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"empty","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        let empty_err = ModPack::load_with_overlays(sandbox_dir(), &[&empty_dir]).unwrap_err();
        assert!(empty_err.contains("is empty"), "{empty_err}");
        let assets_empty_err =
            LoadedAssets::load_with_overlays(sandbox_dir(), &[&empty_dir]).unwrap_err();
        assert!(assets_empty_err.contains("is empty"), "{assets_empty_err}");

        // Pure asset-only overlay is accepted.
        let asset_only = PackManifest::from_json(
            r#"{"schema_version":2,"kind":"overlay","id":"hd-skin","version":"1.0.0","extends":"reference","assets_manifest":"assets/manifest.json"}"#,
        )
        .expect("asset-only overlay manifest is valid");
        assert_eq!(asset_only.kind, PackKind::Overlay);
        assert_eq!(
            asset_only.assets_manifest.as_deref(),
            Some("assets/manifest.json")
        );

        // Overlay declaring missing rules_dir fails closed.
        let missing_rules = tmp.path().join("missing_rules");
        fs::create_dir_all(&missing_rules).expect("mkdir");
        fs::write(
            missing_rules.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"missing-rules","version":"1.0.0","extends":"reference","rules_dir":"rules"}"#,
        )
        .expect("write");
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&missing_rules]).unwrap_err();
        assert!(
            err.contains("missing overlay pack rules directory"),
            "{err}"
        );

        let bad_cap = PackManifest::from_json(
            r#"{"schema_version":2,"id":"future","version":"1.0.0","capabilities":["fsm_v9"]}"#,
        )
        .unwrap_err();
        assert!(bad_cap.contains("unsupported pack capability"), "{bad_cap}");

        let old_schema =
            PackManifest::from_json(r#"{"schema_version":1,"id":"legacy","version":"1.0.0"}"#)
                .unwrap_err();
        assert!(
            old_schema.contains("unsupported pack schema_version"),
            "{old_schema}"
        );
    }

    #[test]
    fn rejects_legacy_behaviors_capability_and_unit_field_and_supports_typed_templates() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // Legacy `behaviors_v2` capability remains strictly rejected.
        let legacy_cap = PackManifest::from_json(
            r#"{"schema_version":2,"id":"legacy_beh","version":"1.0.0","capabilities":["builtin_v2","behaviors_v2"]}"#,
        )
        .unwrap_err();
        assert!(
            legacy_cap.contains("unsupported pack capability"),
            "{legacy_cap}"
        );

        // Legacy v1-style `{ "machine": {} }` inside rules/behaviors/ fails closed via deny_unknown_fields.
        let legacy_beh_overlay = tmp.path().join("legacy_beh_overlay");
        fs::create_dir_all(legacy_beh_overlay.join("rules/behaviors")).expect("mkdir");
        fs::write(
            legacy_beh_overlay.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"legacy-beh","version":"1.0.0","extends":"reference","rules_dir":"rules"}"#,
        )
        .expect("write");
        fs::write(
            legacy_beh_overlay.join("rules/behaviors/cloak.json"),
            r#"{"machine":{}}"#,
        )
        .expect("write");
        let beh_err =
            ModPack::load_with_overlays(sandbox_dir(), &[&legacy_beh_overlay]).unwrap_err();
        assert!(beh_err.contains("unknown field `machine`"), "{beh_err}");

        // Overlay injecting legacy unit behaviors[] fails closed via deny_unknown_fields.
        let legacy_unit_beh = tmp.path().join("legacy_unit_beh");
        fs::create_dir_all(legacy_unit_beh.join("rules/entities/units")).expect("mkdir");
        fs::write(
            legacy_unit_beh.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"legacy-unit-beh","version":"1.0.0","extends":"reference","rules_dir":"rules"}"#,
        )
        .expect("write");
        fs::write(
            legacy_unit_beh.join("rules/entities/units/sniper.json"),
            r#"{"behaviors":[]}"#,
        )
        .expect("write");
        let unit_beh_err =
            ModPack::load_with_overlays(sandbox_dir(), &[&legacy_unit_beh]).unwrap_err();
        assert!(
            unit_beh_err.contains("unknown field `behaviors`"),
            "{unit_beh_err}"
        );

        // Unexpected subdirectories under rules/behaviors/ fail closed.
        let bad_sub = tmp.path().join("bad_sub");
        fs::create_dir_all(bad_sub.join("rules/behaviors/unknown_kind")).expect("mkdir");
        fs::write(
            bad_sub.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"bad-sub","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        let bad_sub_err = ModPack::load_with_overlays(sandbox_dir(), &[&bad_sub]).unwrap_err();
        assert!(
            bad_sub_err.contains("unexpected subdirectory"),
            "{bad_sub_err}"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn movement_behavior_template_overlays_merge_delete_and_bind_units() {
        let tmp = tempfile::tempdir().expect("tempdir");

        let add_move = tmp.path().join("add_move");
        fs::create_dir_all(add_move.join("rules/behaviors")).expect("mkdir");
        fs::create_dir_all(add_move.join("rules/entities/units")).expect("mkdir");
        fs::write(
            add_move.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"add-move","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            add_move.join("rules/behaviors/leap.json"),
            r#"{
                "kind": "movement",
                "params": {"enter": "seconds", "exit": "seconds", "range": "meters"},
                "initial": "grounded",
                "states": {
                    "grounded": {},
                    "leaping": {
                        "phase": "transitioning",
                        "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                        "on_enter": [
                            {"kind": "start_timer", "duration": {"param": "enter"}},
                            {"kind": "emit_event", "event": "leap_start"}
                        ]
                    },
                    "airborne": {
                        "phase": "active",
                        "export_states": ["airborne"],
                        "overlays": [
                            {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "leap"}},
                            {"type": "suppress_main_attack"}
                        ]
                    },
                    "landing": {
                        "phase": "transitioning",
                        "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                        "on_enter": [
                            {"kind": "start_timer", "duration": {"param": "exit"}},
                            {"kind": "emit_event", "event": "land_start"}
                        ]
                    }
                },
                "transitions": [
                    {"from": "grounded", "on": "enter_moving", "to": "leaping"},
                    {"from": "leaping", "on": "timer_complete", "to": "airborne"},
                    {"from": "airborne", "on": "leave_moving", "to": "landing"},
                    {"from": "landing", "on": "timer_complete", "to": "grounded"}
                ],
                "exposed_actions": {
                    "scale_leap": {"op": "scale_active_timer", "allowed_on_event": "leap_start"}
                },
                "arrival": {"exit_range": {"param": "range"}}
            }"#,
        )
        .expect("write");
        fs::write(
            add_move.join("rules/entities/units/brawler.json"),
            r#"{"locomotion": {"template": "leap", "params": {"enter": 0.5, "exit": 1.0, "range": 15}}}"#,
        )
        .expect("write");

        let patch_move = tmp.path().join("patch_move");
        fs::create_dir_all(patch_move.join("rules/behaviors")).expect("mkdir");
        fs::write(
            patch_move.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"patch-move","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            patch_move.join("rules/behaviors/leap.json"),
            r#"{"states": {"airborne": {"overlays": [{"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "leap"}}, {"type": "visibility", "visibility": "stealth"}, {"type": "suppress_main_attack"}]}}}"#,
        )
        .expect("write");

        let delete_move = tmp.path().join("delete_move");
        fs::create_dir_all(delete_move.join("rules/behaviors")).expect("mkdir");
        fs::write(
            delete_move.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"delete-move","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(delete_move.join("rules/behaviors/leap.json"), "null").expect("write");

        let base = ModPack::load(sandbox_dir()).expect("base");
        let with_move = ModPack::load_with_overlays(sandbox_dir(), &[&add_move])
            .expect("overlay adds movement template and binds brawler");
        assert!(
            with_move
                .rules
                .behaviors
                .get("leap")
                .is_some_and(|tpl| tpl.as_movement().is_some())
        );
        assert!(
            with_move
                .behaviors
                .movement_templates()
                .contains_key("leap")
        );
        assert!(!with_move.behaviors.templates().contains_key("leap"));
        assert_ne!(base.fingerprint, with_move.fingerprint);
        let resolved = with_move
            .rules
            .resolve_unit_locomotion("brawler")
            .expect("resolves")
            .expect("locomotion present");
        assert_eq!(resolved.active_visibility(), None);
        assert_eq!(resolved.exit_range(), Some(15.0));

        let patched = ModPack::load_with_overlays(sandbox_dir(), &[&add_move, &patch_move])
            .expect("overlay patches movement template via RFC 7396");
        assert_ne!(with_move.fingerprint, patched.fingerprint);
        assert_eq!(
            patched
                .rules
                .resolve_unit_locomotion("brawler")
                .unwrap()
                .unwrap()
                .active_visibility(),
            Some(crate::pack_rules::LocomotionVisibility::Stealth)
        );

        let delete_err =
            ModPack::load_with_overlays(sandbox_dir(), &[&add_move, &delete_move]).unwrap_err();
        assert!(
            delete_err.contains("unknown movement behavior template"),
            "{delete_err}"
        );

        // Any subdirectory under `rules/behaviors/` (including legacy `movement/`)
        // must fail closed instead of being silently ignored.
        let nested_move = tmp.path().join("nested_move");
        fs::create_dir_all(nested_move.join("rules/behaviors/movement")).expect("mkdir");
        fs::write(
            nested_move.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"nested-move","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            nested_move.join("rules/behaviors/movement/leap.json"),
            r#"{"kind":"movement","enter":0.5,"exit":0.5}"#,
        )
        .expect("write");
        let nested_err = ModPack::load_with_overlays(sandbox_dir(), &[&nested_move]).unwrap_err();
        assert!(
            nested_err.contains("unexpected subdirectory \"movement\""),
            "{nested_err}"
        );
    }

    #[test]
    fn typed_behavior_template_overlays_merge_delete_and_affect_fingerprint() {
        let tmp = tempfile::tempdir().expect("tempdir");

        let add_tpl = tmp.path().join("add_tpl");
        fs::create_dir_all(add_tpl.join("rules/behaviors")).expect("mkdir");
        fs::write(
            add_tpl.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"add-tpl","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            add_tpl.join("rules/behaviors/custom_stance.json"),
            r#"{
                "params": {"bonus": "rate"},
                "initial": "ready",
                "states": {"ready": {"overlays": [{"type": "stat_modifiers", "damage_rate": {"param": "bonus"}}]}},
                "transitions": []
            }"#,
        )
        .expect("write");

        let patch_tpl = tmp.path().join("patch_tpl");
        fs::create_dir_all(patch_tpl.join("rules/behaviors")).expect("mkdir");
        fs::write(
            patch_tpl.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"patch-tpl","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            patch_tpl.join("rules/behaviors/custom_stance.json"),
            r#"{"emp_policy": "reset"}"#,
        )
        .expect("write");

        let delete_tpl = tmp.path().join("delete_tpl");
        fs::create_dir_all(delete_tpl.join("rules/behaviors")).expect("mkdir");
        fs::write(
            delete_tpl.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"delete-tpl","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            delete_tpl.join("rules/behaviors/custom_stance.json"),
            "null",
        )
        .expect("write");

        let base = ModPack::load(sandbox_dir()).expect("base");
        let with_tpl = ModPack::load_with_overlays(sandbox_dir(), &[&add_tpl])
            .expect("overlay adds typed template");
        assert!(with_tpl.rules.behaviors.contains_key("custom_stance"));
        assert_ne!(base.fingerprint, with_tpl.fingerprint);

        let patched = ModPack::load_with_overlays(sandbox_dir(), &[&add_tpl, &patch_tpl])
            .expect("overlay patches template via RFC 7396");
        assert_eq!(
            patched.rules.behaviors["custom_stance"]
                .as_skill()
                .expect("skill template")
                .emp_policy,
            crate::behaviors::BehaviorEmpPolicy::Reset
        );
        assert_ne!(with_tpl.fingerprint, patched.fingerprint);

        let deleted = ModPack::load_with_overlays(sandbox_dir(), &[&add_tpl, &delete_tpl])
            .expect("overlay deletes template with null tombstone");
        assert!(!deleted.rules.behaviors.contains_key("custom_stance"));
        assert_eq!(deleted.fingerprint, base.fingerprint);

        // Deleting a template still referenced by a unit technology fails closed.
        let delete_used = tmp.path().join("delete_used");
        fs::create_dir_all(delete_used.join("rules/behaviors")).expect("mkdir");
        fs::write(
            delete_used.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"delete-used","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            delete_used.join("rules/behaviors/dynamic_rvo_spacing.json"),
            "null",
        )
        .expect("write");
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&delete_used]).unwrap_err();
        assert!(err.contains("unknown behavior template"), "{err}");
    }

    #[test]
    fn implicit_rules_and_compat_overlays_respect_rfc7396() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // Implicit `rules/` overlay (omitting `rules_dir` in pack.json) works cleanly.
        let implicit_rules = tmp.path().join("implicit_rules_overlay");
        fs::create_dir_all(implicit_rules.join("rules/entities/units")).expect("mkdir");
        fs::write(
            implicit_rules.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"implicit-rules","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            implicit_rules.join("rules/entities/units/sniper.json"),
            r#"{"max_life":2200}"#,
        )
        .expect("write");
        let patched = ModPack::load_with_overlays(sandbox_dir(), &[&implicit_rules])
            .expect("implicit rules/ overlay loads");
        assert_eq!(patched.rules.units["sniper"].max_life, 2200);

        // Implicit `compat/` overlay works cleanly and does not change fingerprint.
        let implicit_compat = tmp.path().join("implicit_compat_overlay");
        fs::create_dir_all(implicit_compat.join("compat")).expect("mkdir");
        fs::write(
            implicit_compat.join("pack.json"),
            r#"{"schema_version":2,"kind":"overlay","id":"implicit-compat","version":"1.0.0","extends":"reference"}"#,
        )
        .expect("write");
        fs::write(
            implicit_compat.join("compat/aliases.json"),
            r#"{"units":{"old_sniper":"sniper","obsolete_alias":null}}"#,
        )
        .expect("write");
        let base = ModPack::load(sandbox_dir()).expect("base");
        let compat_loaded = ModPack::load_with_overlays(sandbox_dir(), &[&implicit_compat])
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
    }
}
