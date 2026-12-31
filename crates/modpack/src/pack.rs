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
use crate::compiled::CompiledRules;
#[cfg(feature = "archive-memory")]
use crate::pack_archive::PackArchive;
#[cfg(feature = "archive")]
use crate::pack_archive::count_pack_dir_files;
use crate::pack_rules::{AliasesCatalog, NativeIds, PACK_RULES_SCHEMA_VERSION, PackRules};

/// Current supported `pack.yaml` schema version.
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

/// Strict schema for `ModPack` v2 `pack.yaml` (and in-memory manifest JSON).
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
    /// Parses and validates an in-memory JSON manifest string.
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON is malformed, carries unknown fields, or
    /// violates manifest invariants.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let manifest: Self = serde_json::from_str(text)
            .map_err(|error| format!("invalid pack manifest JSON: {error}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parses and validates a restricted YAML `pack.yaml` manifest string.
    ///
    /// # Errors
    ///
    /// Returns an error if the YAML is invalid under L1-C, carries unknown
    /// fields, or violates manifest invariants.
    pub fn from_yaml(source: &str, text: &str) -> Result<Self, String> {
        let value = crate::yaml::parse_str(source, text)?;
        if !value.is_object() {
            return Err(format!("{source}: expected a YAML mapping"));
        }
        let manifest: Self = serde_json::from_value(value)
            .map_err(|error| format!("invalid pack.yaml ({source}): {error}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reads and validates `<dir>/pack.yaml` (or top-level `pack.yaml` inside a
    /// `.mpack` archive when the `archive-memory` feature is enabled).
    ///
    /// # Errors
    ///
    /// Returns an error if `pack.yaml` cannot be read or fails validation.
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let mut source = PackSource::open(dir)?;
        Self::from_source(&mut source)
    }

    pub(crate) fn from_source(source: &mut PackSource) -> Result<Self, String> {
        let has_yaml = source.has_file(Path::new("pack.yaml"));
        let has_json = source.has_file(Path::new("pack.json"));
        if has_json {
            return Err(if has_yaml {
                format!(
                    "{}: conflicting `pack.yaml` and obsolete `pack.json` at pack root (remove `pack.json`)",
                    source.path().display()
                )
            } else {
                format!(
                    "{}: obsolete `pack.json` is not supported; migrate to `pack.yaml`",
                    source.path().display()
                )
            });
        }
        let text = source.read_text(Path::new("pack.yaml"))?;
        Self::from_yaml(&format!("{} (pack.yaml)", source.path().display()), &text)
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

    pub(crate) fn list_files(
        &self,
        rel_dir: &Path,
        extension: Option<&str>,
    ) -> Result<Vec<PathBuf>, String> {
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
                        && extension.is_none_or(|ext| path.extension().is_some_and(|e| e == ext))
                        && let Some(name) = path.file_name()
                    {
                        files.push(rel_dir.join(name));
                    }
                }
                files.sort();
                Ok(files)
            }
            #[cfg(feature = "archive-memory")]
            Self::Archive(archive) => archive.list_files(rel_dir, extension),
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
#[derive(Clone, Debug)]
pub struct ModPack {
    pub manifest: PackManifest,
    pub overlays: Vec<PackManifest>,
    pub rules: Arc<PackRules>,
    pub native_ids: Option<Arc<NativeIds>>,
    pub aliases: AliasesCatalog,
    pub behaviors: Arc<BehaviorSet>,
    pub fingerprint: String,
    compiled: Arc<CompiledRules>,
    source_dirs: Option<PackSourceDirs>,
    #[cfg(feature = "archive-memory")]
    source_bytes: Option<PackSourceBytes>,
}

impl PartialEq for ModPack {
    fn eq(&self, other: &Self) -> bool {
        self.manifest == other.manifest
            && self.overlays == other.overlays
            && self.rules == other.rules
            && self.native_ids == other.native_ids
            && self.aliases == other.aliases
            && self.behaviors == other.behaviors
            && self.fingerprint == other.fingerprint
            && self.source_dirs == other.source_dirs
            && {
                #[cfg(feature = "archive-memory")]
                {
                    self.source_bytes == other.source_bytes
                }
                #[cfg(not(feature = "archive-memory"))]
                {
                    true
                }
            }
    }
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
    /// purely from in-memory byte slices with zero filesystem access.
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
        mut overlay_sources: Vec<PackSource>,
    ) -> Result<Self, String> {
        let base_path = base_source.path().to_path_buf();
        let manifest = PackManifest::from_source(&mut base_source)?;
        if manifest.kind != PackKind::Pack {
            return Err(format!(
                "{}: expected base pack (`kind: \"pack\"`), found `kind: \"overlay\"`",
                base_path.display()
            ));
        }

        let mut overlays = Vec::with_capacity(overlay_sources.len());
        let mut seen_ids = BTreeSet::new();
        seen_ids.insert(manifest.id.clone());

        for overlay_source in &mut overlay_sources {
            let overlay_manifest =
                load_overlay_manifest(overlay_source, &manifest.id, &mut seen_ids)?;
            overlays.push(overlay_manifest);
        }

        let mut merged_rules = load_base_rules_value(&mut base_source, &manifest)?;
        let mut merged_native_ids =
            load_optional_compat_value(&mut base_source, &manifest, "native_ids")?;
        let mut merged_aliases =
            load_optional_compat_value(&mut base_source, &manifest, "aliases")?;

        for (mut overlay_source, overlay_manifest) in overlay_sources.into_iter().zip(&overlays) {
            if let Some(patch_rules) =
                load_overlay_rules_value(&mut overlay_source, overlay_manifest)?
            {
                reject_overlay_schema_version_patch(&patch_rules, overlay_manifest, "rules patch")?;
                merge_rules(&mut merged_rules, patch_rules);
            }
            merge_optional_patch(
                &mut merged_native_ids,
                load_optional_compat_value(&mut overlay_source, overlay_manifest, "native_ids")?,
            );
            merge_optional_patch(
                &mut merged_aliases,
                load_optional_compat_value(&mut overlay_source, overlay_manifest, "aliases")?,
            );
        }

        expand_rules_templates(&mut merged_rules)?;
        let rules: PackRules = serde_json::from_value(merged_rules)
            .map_err(|error| format!("invalid merged pack rules: {error}"))?;
        rules.validate()?;

        let native_ids: Option<Arc<NativeIds>> = match merged_native_ids {
            Some(value) => {
                let parsed: NativeIds = serde_json::from_value(value)
                    .map_err(|error| format!("invalid compat/native_ids.yaml: {error}"))?;
                Some(Arc::new(parsed))
            }
            None => None,
        };
        let aliases: AliasesCatalog = match merged_aliases {
            Some(value) => serde_json::from_value(value)
                .map_err(|error| format!("invalid compat/aliases.yaml: {error}"))?,
            None => AliasesCatalog::default(),
        };

        Self::finalize(manifest, overlays, rules, native_ids, aliases)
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
    /// `native_ids` and `aliases` compat JSON tables.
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
        let (manifest, rules) = if let Some(text) = manifest_json {
            let manifest = PackManifest::from_json(text)?;
            if manifest.kind != PackKind::Pack {
                return Err("in-memory ModPack requires `kind: \"pack\"`".to_owned());
            }
            let mut rules_val: Value = serde_json::from_str(rules_json)
                .map_err(|error| format!("invalid ModPack v2 rules JSON: {error}"))?;
            reconcile_manifest_rules_schema_version(
                &mut rules_val,
                &manifest,
                &format!("pack {:?}", manifest.id),
            )?;
            expand_rules_templates(&mut rules_val)?;
            let mut rules: PackRules = serde_json::from_value(rules_val)
                .map_err(|error| format!("invalid ModPack v2 rules JSON: {error}"))?;
            rules.validate()?;
            let rules_build = rules.build.take();
            if let Some(ref b) = rules_build
                && b != manifest.effective_compat_build()
            {
                return Err(format!(
                    "pack {:?} rules build {b:?} does not match manifest compat_build {:?}",
                    manifest.id,
                    manifest.effective_compat_build()
                ));
            }
            (manifest, rules)
        } else {
            let mut rules = PackRules::from_json(rules_json)?;
            let rules_build = rules.build.take();
            let ver = rules_build.unwrap_or_else(|| "1.0.0".to_owned());
            let caps = default_capabilities();
            let manifest = PackManifest {
                schema_version: rules.schema_version,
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
            };
            (manifest, rules)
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
        if rules.schema_version != manifest.schema_version {
            return Err(format!(
                "pack {:?}: rules `schema_version` ({}) does not match manifest `schema_version` ({})",
                manifest.id, rules.schema_version, manifest.schema_version
            ));
        }
        Self::from_validated_parts(manifest, rules, None, AliasesCatalog::default())
    }

    fn from_validated_parts(
        manifest: PackManifest,
        rules: PackRules,
        native_ids: Option<Arc<NativeIds>>,
        aliases: AliasesCatalog,
    ) -> Result<Self, String> {
        Self::finalize(manifest, Vec::new(), rules, native_ids, aliases)
    }

    /// Single shared compilation path across directory, overlay, `.mpack`
    /// archive, `rules_file`, and in-memory JSON construction.
    fn finalize(
        manifest: PackManifest,
        overlays: Vec<PackManifest>,
        rules: PackRules,
        native_ids: Option<Arc<NativeIds>>,
        aliases: AliasesCatalog,
    ) -> Result<Self, String> {
        let behaviors = BehaviorSet::from_rules(&rules)?;
        let compiled_behaviors = Arc::new(behaviors.compile_for_rules(&rules)?);
        let fingerprint = compute_fingerprint(&rules, native_ids.as_deref(), &behaviors)?;
        let rules = Arc::new(rules);
        let build = manifest.effective_compat_build().to_owned();
        let compiled = Arc::new(CompiledRules::from_validated_parts(
            Arc::clone(&rules),
            native_ids.clone(),
            manifest.id.clone(),
            manifest.version.clone(),
            build,
            fingerprint.clone(),
            aliases.clone(),
            compiled_behaviors,
        )?);
        Ok(Self {
            manifest,
            overlays,
            rules,
            native_ids,
            aliases,
            behaviors: Arc::new(behaviors),
            fingerprint,
            compiled,
            source_dirs: None,
            #[cfg(feature = "archive-memory")]
            source_bytes: None,
        })
    }

    fn compiled_cache_matches(&self) -> bool {
        let native_matches = match (&self.compiled.native_ids, &self.native_ids) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        Arc::ptr_eq(&self.compiled.rules, &self.rules)
            && native_matches
            && self.compiled.pack_id == self.manifest.id
            && self.compiled.pack_version == self.manifest.version
            && self.compiled.build == self.manifest.effective_compat_build()
            && self.compiled.aliases == self.aliases
    }

    /// Returns the shared immutable [`CompiledRules`] built once for this pack.
    ///
    /// Unmutated packs return the cached `Arc<CompiledRules>` in O(1) without
    /// recompilation. If public fields (`rules`, `native_ids`, `manifest`, or
    /// `aliases`) were mutated after loading, recompiles and validates the
    /// updated state so callers never observe stale tables.
    ///
    /// # Errors
    ///
    /// Returns an error if mutated pack fields fail validation or compilation.
    pub fn try_compiled_rules(&self) -> Result<Arc<CompiledRules>, String> {
        if self.compiled_cache_matches() {
            return Ok(Arc::clone(&self.compiled));
        }
        let behaviors = BehaviorSet::from_rules(&self.rules)?;
        let compiled_behaviors = Arc::new(behaviors.compile_for_rules(&self.rules)?);
        let fingerprint = compute_fingerprint(&self.rules, self.native_ids.as_deref(), &behaviors)?;
        let build = self.manifest.effective_compat_build().to_owned();
        CompiledRules::from_validated_parts(
            Arc::clone(&self.rules),
            self.native_ids.clone(),
            self.manifest.id.clone(),
            self.manifest.version.clone(),
            build,
            fingerprint,
            self.aliases.clone(),
            compiled_behaviors,
        )
        .map(Arc::new)
    }

    /// Returns the shared immutable [`CompiledRules`] built once for this pack.
    ///
    /// # Panics
    ///
    /// Panics if public fields were mutated into an invalid state after loading;
    /// use [`Self::try_compiled_rules`] when handling potentially mutated packs.
    #[must_use]
    pub fn compiled_rules(&self) -> Arc<CompiledRules> {
        self.try_compiled_rules()
            .expect("mutated ModPack failed CompiledRules compilation")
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

// Behavior templates are atomic. Recursive merge would retain obsolete states and parameters.
fn merge_rules(target: &mut Value, patch: Value) {
    if let Some(templates) = patch.get("behaviors").and_then(Value::as_object)
        && let Some(old) = target.get_mut("behaviors").and_then(Value::as_object_mut)
    {
        for name in templates.keys() {
            old.remove(name);
        }
    }
    merge_json_patch(target, patch);
}

fn behavior_sources(
    source: &mut PackSource,
    dir: &Path,
    overlay: bool,
) -> Result<Option<serde_json::Map<String, Value>>, String> {
    if !source.has_dir(dir) {
        return Ok(None);
    }
    let mut templates = serde_json::Map::new();
    for path in source.list_files(dir, None)? {
        let slug = file_stem_string(&path)?;
        if path.extension().is_none_or(|ext| ext != "fsm")
            || !crate::skills::is_valid_skill_slug(&slug)
        {
            return Err(format!(
                "{}: expected a <slug>.fsm behavior source",
                path.display()
            ));
        }
        let text = source.read_text(&path)?;
        let value = if overlay && text.trim() == "delete" {
            Value::Null
        } else {
            crate::behaviors::dsl::parse(&text)
                .map_err(|e| format!("{} ({}): {e}", path.display(), source.path().display()))?
        };
        if templates.insert(slug, value).is_some() {
            return Err(format!("{}: duplicate template", path.display()));
        }
    }
    Ok(Some(templates))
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
/// merged `ModPack` v2 rule set (plus optional `compat/native_ids.yaml`).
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
    let has_implicit_payload = source.has_dir(Path::new("rules"))
        || source.has_dir(Path::new("modes"))
        || source.has_dir(Path::new("compat"));
    if !has_declared_payload && !has_implicit_payload {
        return Err(format!(
            "overlay {:?} is empty: must declare `rules_dir`, `rules_file`, `compat_dir`, or `assets_manifest`, or provide a `rules/`, `modes/`, or `compat/` directory",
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

fn reconcile_manifest_rules_schema_version(
    value: &mut Value,
    manifest: &PackManifest,
    context: &str,
) -> Result<(), String> {
    let Some(obj) = value.as_object_mut() else {
        return Err(format!("{context}: expected a JSON object"));
    };
    let expected = u64::from(manifest.schema_version);
    if let Some(raw) = obj.get("schema_version") {
        if raw.as_u64() != Some(expected) {
            return Err(format!(
                "{context}: rules `schema_version` ({raw}) does not match manifest `schema_version` ({})",
                manifest.schema_version
            ));
        }
    } else {
        obj.insert(
            "schema_version".to_owned(),
            Value::from(manifest.schema_version),
        );
    }
    Ok(())
}

fn reject_overlay_schema_version_patch(
    patch: &Value,
    manifest: &PackManifest,
    source_label: &str,
) -> Result<(), String> {
    if let Some(raw) = patch.as_object().and_then(|obj| obj.get("schema_version")) {
        let action = if raw.is_null() { "delete" } else { "overwrite" };
        return Err(format!(
            "overlay {:?} ({source_label}) must not {action} root `schema_version`",
            manifest.id
        ));
    }
    Ok(())
}

fn load_base_rules_value(
    source: &mut PackSource,
    manifest: &PackManifest,
) -> Result<Value, String> {
    if let Some(rules_file) = &manifest.rules_file {
        let rel = validate_relative_path("rules_file", rules_file)?;
        let mut value = read_json_object_from_source(source, &rel)?;
        reconcile_manifest_rules_schema_version(
            &mut value,
            manifest,
            &format!("{} ({})", rel.display(), source.path().display()),
        )?;
        return Ok(value);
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
    load_rules_tree_from_source(source, &rules_dir, Some(manifest.schema_version))
}

pub(crate) fn load_overlay_rules_value(
    source: &mut PackSource,
    manifest: &PackManifest,
) -> Result<Option<Value>, String> {
    if let Some(rules_file) = &manifest.rules_file {
        let rel = validate_relative_path("rules_file", rules_file)?;
        let patch = read_json_object_from_source(source, &rel)?;
        reject_overlay_schema_version_patch(&patch, manifest, &rel.display().to_string())?;
        return Ok(Some(patch));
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
        return load_rules_tree_from_source(source, &rules_dir, None).map(Some);
    }

    let implicit_rules_dir = Path::new("rules");
    if !source.has_dir(implicit_rules_dir) && !source.has_dir(Path::new("modes")) {
        return Ok(None);
    }
    load_rules_tree_from_source(source, implicit_rules_dir, None).map(Some)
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

fn read_yaml_value_from_source(source: &mut PackSource, rel_path: &Path) -> Result<Value, String> {
    let text = source.read_text(rel_path)?;
    let label = format!("{} ({})", rel_path.display(), source.path().display());
    crate::yaml::parse_str(&label, &text)
}

fn read_yaml_object_from_source(source: &mut PackSource, rel_path: &Path) -> Result<Value, String> {
    let value = read_yaml_value_from_source(source, rel_path)?;
    if !value.is_object() {
        return Err(format!(
            "{} ({}): expected a YAML mapping",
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

fn contains_inline_machine(value: &Value) -> bool {
    match value {
        Value::Object(obj) => {
            let inline = |node: &Value| {
                node.get("states").is_some()
                    || node.get("transitions").is_some()
                    || node.get("initial").is_some()
            };
            (obj.get("type").is_some_and(|t| t == "behavior") && inline(value))
                || obj
                    .get("behaviors")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(inline))
                || obj.get("locomotion").is_some_and(inline)
                || obj.values().any(contains_inline_machine)
        }
        Value::Array(v) => v.iter().any(contains_inline_machine),
        _ => false,
    }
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
    let files = source.list_files(rel_dir, None)?;
    if required && files.is_empty() {
        return Err(format!(
            "required rules directory {} in {} contains no .yaml files",
            rel_dir.display(),
            source.path().display()
        ));
    }
    let mut map = serde_json::Map::new();
    for file_rel in files {
        if file_rel.extension().and_then(|ext| ext.to_str()) != Some("yaml") {
            return Err(format!(
                "{} ({}): entity filename must use lowercase `.yaml` suffix",
                file_rel.display(),
                source.path().display()
            ));
        }
        let stem = file_stem_string(&file_rel)?;
        if !crate::skills::is_valid_skill_slug(&stem) {
            return Err(format!(
                "{} ({}): invalid entity filename slug {stem:?}",
                file_rel.display(),
                source.path().display()
            ));
        }
        if map.contains_key(&stem) {
            return Err(format!(
                "{} ({}): duplicate entity slug {stem:?} in {}",
                file_rel.display(),
                source.path().display(),
                rel_dir.display()
            ));
        }
        let val = if allow_null_tombstone {
            read_yaml_value_from_source(source, &file_rel)?
        } else {
            read_yaml_object_from_source(source, &file_rel)?
        };
        if !(val.is_object() || allow_null_tombstone && val.is_null()) {
            return Err(format!(
                "{} ({}): expected YAML mapping{}",
                file_rel.display(),
                source.path().display(),
                if allow_null_tombstone { " or null" } else { "" }
            ));
        }
        if contains_inline_machine(&val) {
            return Err(format!(
                "{}: inline behavior source is not supported, reference a .fsm template",
                file_rel.display()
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
    base_schema_version: Option<u32>,
) -> Result<Value, String> {
    let is_base = base_schema_version.is_some();
    let mut assembled = serde_json::Map::new();
    if let Some(schema_version) = base_schema_version {
        assembled.insert("schema_version".to_owned(), Value::from(schema_version));
    }

    if source.has_dir(&rules_dir.join("modes")) {
        return Err("modes/ belongs at the pack root".into());
    }
    for stem in ["equipments", "specialists", "powers", "facilities"] {
        for ext in ["json", "yaml"] {
            let file = format!("{stem}.{ext}");
            if source.has_file(&rules_dir.join("tactics").join(&file)) {
                let hint = if stem == "facilities" {
                    "define actions and upgrades on tower structures under entities/structures/"
                } else {
                    "use one file per entity under entities/"
                };
                return Err(format!("obsolete tactics/{file}: {hint}"));
            }
        }
    }

    // Optional compile-time typed behavior templates (`rules/behaviors/*.fsm`,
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
    if let Some(behaviors) = behavior_sources(source, &behaviors_dir, !is_base)? {
        assembled.insert("behaviors".to_owned(), Value::Object(behaviors));
    }

    // 1. world.yaml
    if source.has_file(&rules_dir.join("world.json")) {
        return Err(format!(
            "obsolete {} in {}: migrate to world.yaml",
            rules_dir.join("world.json").display(),
            source.path().display()
        ));
    }
    let world_rel = rules_dir.join("world.yaml");
    if source.has_file(&world_rel) {
        assembled.insert(
            "world".to_owned(),
            read_yaml_object_from_source(source, &world_rel)?,
        );
    } else if is_base {
        return Err(format!(
            "missing required rules file {} in {}",
            world_rel.display(),
            source.path().display()
        ));
    }

    // 2. entities/{units,structures,contraptions}/*.yaml (+ structures/templates/*.yaml)
    let mut templates = serde_json::Map::new();
    if let Some(units) =
        load_entity_dir(source, &rules_dir.join("entities/units"), is_base, !is_base)?
    {
        assembled.insert("units".to_owned(), Value::Object(units));
    }
    let structures_dir = rules_dir.join("entities/structures");
    if let Some(struct_templates) = load_optional_templates_dir(source, &structures_dir, !is_base)?
    {
        templates.insert("structures".to_owned(), Value::Object(struct_templates));
    }
    if let Some(structures) = load_entity_dir(source, &structures_dir, is_base, !is_base)? {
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

    // 3. maps/*.yaml (+ maps/templates/*.yaml)
    let maps_dir = rules_dir.join("maps");
    if let Some(map_templates) = load_optional_templates_dir(source, &maps_dir, !is_base)? {
        templates.insert("maps".to_owned(), Value::Object(map_templates));
    }
    if let Some(maps) = load_entity_dir(source, &maps_dir, is_base, !is_base)? {
        assembled.insert("maps".to_owned(), Value::Object(maps));
    }
    if !templates.is_empty() {
        assembled.insert("templates".to_owned(), Value::Object(templates));
    }

    if source.has_dir(&rules_dir.join("entities/specialists")) {
        return Err(
            "obsolete entities/specialists/: move opening/general perks to entities/perks/ and unit variants to entities/units/<unit>.yaml"
                .into(),
        );
    }

    for key in ["equipments", "perks", "tactics"] {
        if let Some(rows) = load_entity_dir(
            source,
            &rules_dir.join("entities").join(key),
            false,
            !is_base,
        )? {
            assembled.insert(key.to_owned(), Value::Object(rows));
        }
    }

    // 5. modes/<mode>/*.star (and overlay modes/<mode>.star `delete` tombstones)
    let modes_root = Path::new("modes");
    if source.has_dir(modes_root) {
        let mut modes_map = serde_json::Map::new();
        for file_rel in source.list_files(modes_root, None)? {
            let ext = file_rel.extension().and_then(|ext| ext.to_str());
            if ext == Some("yaml") {
                return Err(format!(
                    "{} ({}): obsolete YAML mode tombstone under modes/; use modes/<slug>.star containing `delete` in overlays",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            if is_base {
                return Err(format!(
                    "{} ({}): unexpected file under modes/ (modes must be subdirectories)",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            if ext != Some("star") {
                return Err(format!(
                    "{} ({}): unexpected file under modes/ (overlay mode tombstones must be <slug>.star containing `delete`)",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            let stem = file_stem_string(&file_rel)?;
            if !crate::skills::is_valid_skill_slug(&stem) {
                return Err(format!(
                    "{} ({}): invalid mode tombstone slug {stem:?}",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            let text = source.read_text(&file_rel)?;
            if text.trim() != "delete" {
                return Err(format!(
                    "{} ({}): unexpected file under modes/ (overlay mode tombstones must contain only `delete`)",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            if modes_map.contains_key(&stem) {
                return Err(format!(
                    "{} ({}): duplicate mode tombstone slug {stem:?} under modes/",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            modes_map.insert(stem, Value::Null);
        }
        let mode_names = source.list_subdirs(modes_root)?;
        for mode_name in mode_names {
            if !crate::skills::is_valid_skill_slug(&mode_name) {
                return Err(format!(
                    "{}: invalid mode directory slug {mode_name:?} under modes/",
                    source.path().display()
                ));
            }
            if modes_map.contains_key(&mode_name) {
                return Err(format!(
                    "{}: mode {mode_name:?} has both a directory and a delete tombstone under modes/",
                    source.path().display()
                ));
            }
            let mode_dir = modes_root.join(&mode_name);
            if let Some(sub) = source.list_subdirs(&mode_dir)?.into_iter().next() {
                return Err(format!(
                    "{}: unexpected subdirectory {sub:?} under {}",
                    source.path().display(),
                    mode_dir.display()
                ));
            }
            let mut scripts = serde_json::Map::new();
            for file_rel in source.list_files(&mode_dir, None)? {
                let file_name = file_rel
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| format!("invalid UTF-8 filename in {}", file_rel.display()))?;
                if matches!(
                    file_name,
                    "mode.yaml" | "economy.yaml" | "opening.yaml" | "reinforcements.yaml"
                ) {
                    return Err(format!(
                        "{} ({}): obsolete YAML mode file {file_name:?}; mode configuration belongs in .star scripts",
                        file_rel.display(),
                        source.path().display()
                    ));
                }
                if file_name
                    .strip_suffix(".star")
                    .is_some_and(crate::skills::is_valid_skill_slug)
                {
                    let text = source.read_text(&file_rel)?;
                    let val = if !is_base && text.trim() == "delete" {
                        Value::Null
                    } else {
                        Value::String(text)
                    };
                    scripts.insert(file_name.to_owned(), val);
                    continue;
                }
                return Err(format!(
                    "{} ({}): unexpected mode file {file_name:?} (expected <slug>.star)",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            if is_base && !scripts.contains_key("mode.star") {
                return Err(format!("missing required {}/mode.star", mode_dir.display()));
            }
            if !scripts.is_empty() {
                let mut mode_obj = serde_json::Map::new();
                mode_obj.insert("scripts".into(), Value::Object(scripts));
                modes_map.insert(mode_name, Value::Object(mode_obj));
            }
        }
        if !modes_map.is_empty() {
            assembled.insert("modes".to_owned(), Value::Object(modes_map));
        }
    }

    Ok(Value::Object(assembled))
}

fn load_optional_templates_dir(
    source: &mut PackSource,
    category_dir: &Path,
    allow_null_tombstone: bool,
) -> Result<Option<serde_json::Map<String, Value>>, String> {
    if !source.has_dir(category_dir) {
        return Ok(None);
    }
    for sub in source.list_subdirs(category_dir)? {
        if sub != "templates" {
            return Err(format!(
                "{}: unexpected subdirectory {sub:?} under {} (only `templates` is supported)",
                source.path().display(),
                category_dir.display()
            ));
        }
    }
    let templates_dir = category_dir.join("templates");
    if !source.has_dir(&templates_dir) {
        return Ok(None);
    }
    if let Some(sub) = source.list_subdirs(&templates_dir)?.into_iter().next() {
        return Err(format!(
            "{}: unexpected subdirectory {sub:?} under {} (nested template directories are not supported)",
            source.path().display(),
            templates_dir.display()
        ));
    }
    load_entity_dir(source, &templates_dir, false, allow_null_tombstone)
}

const TEMPLATE_CATEGORIES: [&str; 2] = ["maps", "structures"];

/// Expands single-layer category templates (`maps`, `structures`) on a merged
/// raw rules JSON object and strips the transient `templates` section before
/// typed [`PackRules`] deserialization and entity ID allocation.
pub(crate) fn expand_rules_templates(root: &mut Value) -> Result<(), String> {
    let Some(root_obj) = root.as_object_mut() else {
        return Ok(());
    };
    let mut category_templates: BTreeMap<&'static str, serde_json::Map<String, Value>> =
        TEMPLATE_CATEGORIES
            .into_iter()
            .map(|cat| (cat, serde_json::Map::new()))
            .collect();

    if let Some(raw_templates) = root_obj.remove("templates") {
        let Some(templates_obj) = raw_templates.as_object() else {
            return Err("root `templates` must be a JSON object".to_owned());
        };
        for (cat_key, cat_val) in templates_obj {
            let Some(&cat) = TEMPLATE_CATEGORIES.iter().find(|&&c| c == cat_key) else {
                return Err(format!(
                    "unsupported template category {cat_key:?} (supported: {})",
                    TEMPLATE_CATEGORIES.join(", ")
                ));
            };
            let Some(cat_map) = cat_val.as_object() else {
                return Err(format!("templates.{cat} must be a JSON object"));
            };
            for (tpl_slug, tpl_val) in cat_map {
                if !crate::skills::is_valid_skill_slug(tpl_slug) {
                    return Err(format!("invalid {cat} template slug {tpl_slug:?}"));
                }
                let Some(tpl_obj) = tpl_val.as_object() else {
                    return Err(format!("{cat} template {tpl_slug:?} must be a JSON object"));
                };
                if let Some(nested) = tpl_obj.get("template") {
                    if nested.as_str() == Some(tpl_slug.as_str()) {
                        return Err(format!(
                            "cyclic template reference: {cat} template {tpl_slug:?} references itself"
                        ));
                    }
                    return Err(format!(
                        "nested template inheritance is not allowed: {cat} template {tpl_slug:?} must not reference template {nested}"
                    ));
                }
            }
            category_templates.insert(cat, cat_map.clone());
        }
    }

    for cat in TEMPLATE_CATEGORIES {
        let Some(entities_val) = root_obj.get_mut(cat) else {
            continue;
        };
        let Some(entities) = entities_val.as_object_mut() else {
            continue;
        };
        let own_templates = &category_templates[cat];
        for (entity_slug, entity_val) in entities.iter_mut() {
            let Some(entity_obj) = entity_val.as_object_mut() else {
                continue;
            };
            let Some(raw_tpl) = entity_obj.remove("template") else {
                continue;
            };
            let Some(tpl_name) = raw_tpl.as_str() else {
                return Err(format!(
                    "{cat}.{entity_slug}: `template` must be a string slug"
                ));
            };
            if tpl_name.contains('/') {
                return Err(format!(
                    "{cat}.{entity_slug}: cross-category or path template reference {tpl_name:?} is not allowed"
                ));
            }
            if !crate::skills::is_valid_skill_slug(tpl_name) {
                return Err(format!(
                    "{cat}.{entity_slug}: invalid template slug {tpl_name:?}"
                ));
            }
            let Some(base_tpl) = own_templates.get(tpl_name) else {
                for (&other_cat, other_map) in &category_templates {
                    if other_cat != cat && other_map.contains_key(tpl_name) {
                        return Err(format!(
                            "{cat}.{entity_slug}: cross-category template reference {tpl_name:?} belongs to `{other_cat}`, not `{cat}`"
                        ));
                    }
                }
                return Err(format!(
                    "{cat}.{entity_slug}: references unknown {cat} template {tpl_name:?}"
                ));
            };
            let mut expanded = base_tpl.clone();
            let overrides = Value::Object(std::mem::take(entity_obj));
            merge_json_patch(&mut expanded, overrides);
            *entity_val = expanded;
        }
    }

    Ok(())
}

pub(crate) fn load_optional_compat_value(
    source: &mut PackSource,
    manifest: &PackManifest,
    stem: &str,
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
    let legacy = compat_dir.join(format!("{stem}.json"));
    if source.has_file(&legacy) {
        return Err(format!(
            "obsolete {} in {}: migrate to {stem}.yaml",
            legacy.display(),
            source.path().display()
        ));
    }
    let rel = compat_dir.join(format!("{stem}.yaml"));
    if !source.has_file(&rel) {
        return Ok(None);
    }
    read_yaml_object_from_source(source, &rel).map(Some)
}

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;
