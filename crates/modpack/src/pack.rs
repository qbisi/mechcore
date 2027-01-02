//! Runtime `ModPack` v3 manifest, dependency-closure content assembly, and
//! `blake3` content fingerprinting.
//!
//! Implements the container, 4-field `pack.yaml` v3 manifest, fixed-path
//! discovery (`rules/`, `modes/`, `compat/`, `assets/manifest.yaml`),
//! ownership-checked additive composition, and fingerprinting contract
//! specified in `docs/spec/modpack/pack.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::assets::LoadedAssets;
use crate::behaviors::BehaviorSet;
use crate::compiled::CompiledRules;
use crate::graph::{GitHubPackageRef, LoadedManifestInfo, is_valid_package_id};
use crate::pack_archive::{PackArchive, count_pack_dir_files};
use crate::pack_rules::{NativeIds, PACK_RULES_SCHEMA_VERSION, PackRules};

/// Current supported `pack.yaml` manifest schema version.
///
/// Decoupled from [`PACK_RULES_SCHEMA_VERSION`] so manifest-only evolutions do
/// not perturb the compiled rule tree fingerprint.
pub const PACK_SCHEMA_VERSION: u32 = 3;

/// Strict 4-field schema for `ModPack` v3 `pack.yaml` (and in-memory manifest JSON).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackManifest {
    pub schema_version: u32,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_build: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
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
    /// `.zip` archive, optionally with `#subdir`).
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

    /// Validates all schema, package-ID, `compat_build`, and dependency-ref
    /// invariants.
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
        if !is_valid_package_id(&self.id) {
            return Err(format!(
                "invalid pack id {:?}: must start with lowercase ASCII alphanumeric and contain only [a-z0-9_-] (1..=64 chars)",
                self.id
            ));
        }
        if let Some(compat) = &self.compat_build
            && (compat.trim().is_empty() || compat.chars().any(char::is_control))
        {
            return Err(
                "pack compat_build must be non-empty without control characters when specified"
                    .to_owned(),
            );
        }
        for (dep_id, raw_ref) in &self.dependencies {
            if !is_valid_package_id(dep_id) {
                return Err(format!(
                    "invalid dependency pack id {dep_id:?} in pack {:?}",
                    self.id
                ));
            }
            GitHubPackageRef::parse(raw_ref).map_err(|err| {
                format!(
                    "pack {:?} dependency {dep_id:?}: {err} (only github:owner/repo[/branch][#subdir] is allowed in pack.yaml)",
                    self.id
                )
            })?;
        }
        Ok(())
    }
}

/// Reads `pack.yaml` and discovers directly declared `modes/<slug>/mode.star`
/// entries from a directory or `.zip[#subdir]` without compiling rules.
///
/// # Errors
///
/// Returns an error if the manifest or `modes/` layout is invalid.
pub fn read_manifest_info(path: impl AsRef<Path>) -> Result<LoadedManifestInfo, String> {
    let mut source = PackSource::open(path.as_ref())?;
    read_manifest_info_from_source(&mut source)
}

/// Reads `pack.yaml` and discovers directly declared `modes/<slug>/mode.star`
/// entries from an in-memory [`crate::ZipSource`].
///
/// # Errors
///
/// Returns an error if the archive, manifest, or `modes/` layout is invalid.
pub fn read_manifest_info_zip(zip: &crate::ZipSource) -> Result<LoadedManifestInfo, String> {
    let mut source = PackSource::from_zip_source("pack.zip".into(), zip)?;
    read_manifest_info_from_source(&mut source)
}

pub(crate) fn read_manifest_info_from_source(
    source: &mut PackSource,
) -> Result<LoadedManifestInfo, String> {
    let manifest = PackManifest::from_source(source)?;
    let declared_modes = discover_declared_modes(source)?;
    Ok(LoadedManifestInfo {
        manifest,
        declared_modes,
    })
}

pub(crate) fn discover_declared_modes(source: &PackSource) -> Result<Vec<String>, String> {
    let modes_root = Path::new("modes");
    if !source.has_dir(modes_root) {
        return Ok(Vec::new());
    }
    if let Some(file_rel) = source.list_files(modes_root, None)?.into_iter().next() {
        return Err(format!(
            "{} ({}): unexpected file under modes/ (modes must be subdirectories containing mode.star)",
            file_rel.display(),
            source.path().display()
        ));
    }
    let mut slugs = Vec::new();
    for mode_name in source.list_subdirs(modes_root)? {
        if !crate::skills::is_valid_skill_slug(&mode_name) {
            return Err(format!(
                "{}: invalid mode directory slug {mode_name:?} under modes/",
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
        if !source.has_file(&mode_dir.join("mode.star")) {
            return Err(format!(
                "{}: missing required {}/mode.star",
                source.path().display(),
                mode_dir.display()
            ));
        }
        slugs.push(mode_name);
    }
    slugs.sort();
    Ok(slugs)
}

/// Unified read-only handle over a pack directory or `.zip` archive.
pub(crate) enum PackSource {
    Dir(PathBuf),
    Archive(Box<PackArchive>),
}

impl PackSource {
    pub(crate) fn from_zip_source(
        label: PathBuf,
        source: &crate::ZipSource,
    ) -> Result<Self, String> {
        PackArchive::from_bytes(label, source).map(|archive| Self::Archive(Box::new(archive)))
    }

    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let (path, subdir) = crate::split_zip_path(path);
        // Keep the .zip alias when a symlink points to an extensionless store
        // object. Lazy asset loading reopens the source with its selector.
        let canonical = if subdir.is_some() {
            std::path::absolute(path)
        } else {
            fs::canonicalize(path)
        }
        .map_err(|error| format!("cannot resolve pack path {}: {error}", path.display()))?;
        if canonical.is_dir() {
            if subdir.is_some() {
                return Err(format!("ZIP selector requires a file: {}", path.display()));
            }
            return Ok(Self::Dir(canonical));
        }
        if canonical.is_file() {
            return Ok(Self::Archive(Box::new(PackArchive::open(
                canonical, subdir,
            )?)));
        }
        Err(format!(
            "pack path {} is neither a directory nor a regular file",
            canonical.display()
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Dir(path) => path,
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
            Self::Archive(archive) => archive.read_text(rel_path),
        }
    }

    pub(crate) fn has_file(&self, rel_path: &Path) -> bool {
        match self {
            Self::Dir(root) => root.join(rel_path).is_file(),
            Self::Archive(archive) => archive.has_file(rel_path),
        }
    }

    pub(crate) fn has_dir(&self, rel_path: &Path) -> bool {
        match self {
            Self::Dir(root) => root.join(rel_path).is_dir(),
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
            Self::Archive(archive) => archive.list_subdirs(rel_dir),
        }
    }

    pub(crate) fn file_count(&self) -> Result<usize, String> {
        match self {
            Self::Dir(root) => count_pack_dir_files(root),
            Self::Archive(archive) => Ok(archive.file_count()),
        }
    }
}

/// A loaded, ownership-validated, and compiled runtime `ModPack` assembled from
/// one standalone pack or a resolved dependency closure.
#[derive(Clone, Debug)]
pub struct ModPack {
    /// Manifest of the entry (root) package for this loaded closure.
    pub manifest: PackManifest,
    /// Manifests of every package in the closure (dependencies first, entry last).
    pub packages: Vec<PackManifest>,
    /// Inherited effective `compat_build` across the closure (if declared).
    pub compat_build: Option<String>,
    pub rules: Arc<PackRules>,
    pub native_ids: Option<Arc<NativeIds>>,
    pub behaviors: Arc<BehaviorSet>,
    pub fingerprint: String,
    has_assets: bool,
    compiled: Arc<CompiledRules>,
    source_paths: Option<Vec<PathBuf>>,
    source_zips: Option<Vec<crate::ZipSource>>,
}

impl PartialEq for ModPack {
    fn eq(&self, other: &Self) -> bool {
        self.manifest == other.manifest
            && self.packages == other.packages
            && self.compat_build == other.compat_build
            && self.rules == other.rules
            && self.native_ids == other.native_ids
            && self.behaviors == other.behaviors
            && self.fingerprint == other.fingerprint
            && self.has_assets == other.has_assets
            && self.source_paths == other.source_paths
            && self.source_zips == other.source_zips
    }
}

impl ModPack {
    /// Loads a standalone `ModPack` from a single directory or `.zip[#subdir]`.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, rules tree, or compatibility files are
    /// missing, malformed, or fail validation.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_closure(&[path.as_ref()])
    }

    /// Loads and assembles a resolved dependency closure (directories and/or
    /// `.zip[#subdir]` archives, dependencies first, entry package last).
    ///
    /// Every package in `paths` must have a distinct `id`, and all rules,
    /// modes, compatibility entries, and `compat_build` declarations must be
    /// conflict-free.
    ///
    /// # Errors
    ///
    /// Returns an error if `paths` is empty, any package is invalid, any
    /// ownership conflict occurs, or final rule validation fails.
    pub fn load_closure(paths: &[impl AsRef<Path>]) -> Result<Self, String> {
        if paths.is_empty() {
            return Err("cannot load an empty package closure".to_owned());
        }
        let mut sources = Vec::with_capacity(paths.len());
        let mut canonical_paths = Vec::with_capacity(paths.len());
        for path in paths {
            let source = PackSource::open(path.as_ref())?;
            canonical_paths.push(source.path().to_path_buf());
            sources.push(source);
        }
        let mut pack = Self::assemble_sources(sources)?;
        pack.source_paths = Some(canonical_paths);
        Ok(pack)
    }

    /// Loads a standalone `.zip` archive purely from in-memory bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if the archive, manifest, or rules fail validation.
    pub fn load_zip_bytes(source: &crate::ZipSource) -> Result<Self, String> {
        Self::load_zip_closure(std::slice::from_ref(source))
    }

    /// Loads a resolved dependency closure purely from in-memory `.zip` byte
    /// slices with zero filesystem access (dependencies first, entry last).
    ///
    /// # Errors
    ///
    /// Returns an error if `sources` is empty or any package/conflict check fails.
    pub fn load_zip_closure(sources: &[crate::ZipSource]) -> Result<Self, String> {
        if sources.is_empty() {
            return Err("cannot load an empty in-memory ZIP closure".to_owned());
        }
        let opened = sources
            .iter()
            .enumerate()
            .map(|(idx, src)| PackSource::from_zip_source(format!("pack-{idx}.zip").into(), src))
            .collect::<Result<Vec<_>, _>>()?;
        let mut pack = Self::assemble_sources(opened)?;
        pack.source_zips = Some(sources.to_vec());
        Ok(pack)
    }

    fn scoped(root: &Value) -> bool {
        root.pointer("/templates/perks").is_some()
            || ["units", "structures", "perks", "equipments"]
                .iter()
                .any(|category| {
                    root[*category].as_object().is_some_and(|entities| {
                        entities.values().any(|entity| {
                            entity.get("perks").is_some()
                                || entity.get("scope").is_some()
                                || entity.get("mode_data").is_some()
                        })
                    })
                })
    }

    fn from_catalog(
        catalog: crate::perks::PerkCatalog,
        packages: Vec<PackManifest>,
        build: Option<String>,
        native_ids: Option<Arc<NativeIds>>,
        assets: bool,
    ) -> Result<Self, String> {
        let manifest = packages.last().ok_or("empty closure")?.clone();
        let (combat, rules) = crate::perks::CombatPack::compile(catalog, native_ids.as_deref())?;
        let mut pack = Self::finalize(manifest, packages, build, rules, native_ids, assets)?;
        let mut hash = blake3::Hasher::new();
        hash.update(combat.catalog.fingerprint().as_bytes());
        hash.update(pack.fingerprint.as_bytes());
        pack.fingerprint = hash.finalize().to_hex().to_string();
        let compiled =
            Arc::get_mut(&mut pack.compiled).ok_or("shared rules during initialization")?;
        compiled.fingerprint.clone_from(&pack.fingerprint);
        compiled.combat = Some(Arc::new(combat));
        Ok(pack)
    }

    fn assemble_sources(sources: Vec<PackSource>) -> Result<Self, String> {
        let SourceRules {
            mut root,
            manifests,
            compat_build,
            native_ids,
            has_assets,
        } = SourceRules::read(sources)?;
        if Self::scoped(&root) {
            return Self::from_catalog(
                crate::perks::PerkCatalog::compile(root)?,
                manifests,
                compat_build,
                native_ids,
                has_assets,
            );
        }
        expand_rules_templates(&mut root)?;
        let rules: PackRules = serde_json::from_value(root)
            .map_err(|error| format!("invalid assembled pack rules: {error}"))?;
        rules.validate()?;
        let entry_manifest = manifests
            .last()
            .expect("non-empty closure has an entry pack")
            .clone();

        Self::finalize(
            entry_manifest,
            manifests,
            compat_build,
            rules,
            native_ids,
            has_assets,
        )
    }

    /// Builds a `ModPack` from in-memory JSON strings.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest or rules fail validation.
    pub fn from_json(manifest_json: Option<&str>, rules_json: &str) -> Result<Self, String> {
        Self::from_json_with_compat(manifest_json, rules_json, None)
    }

    /// Builds a `ModPack` from in-memory JSON strings, including optional
    /// `native_ids` compat JSON tables.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, rules or native IDs fail validation.
    pub fn from_json_with_compat(
        manifest_json: Option<&str>,
        rules_json: &str,
        native_ids_json: Option<&str>,
    ) -> Result<Self, String> {
        let native_ids: Option<Arc<NativeIds>> = match native_ids_json {
            Some(text) => {
                Some(Arc::new(serde_json::from_str(text).map_err(|error| {
                    format!("invalid native_ids JSON: {error}")
                })?))
            }
            None => None,
        };
        let mut root: Value = serde_json::from_str(rules_json)
            .map_err(|e| format!("invalid ModPack rules JSON: {e}"))?;
        if Self::scoped(&root) {
            let build = root
                .as_object_mut()
                .ok_or("expected rules")?
                .remove("build")
                .map(serde_json::from_value::<String>)
                .transpose()
                .map_err(|e| e.to_string())?;
            let manifest = if let Some(text) = manifest_json {
                let manifest = PackManifest::from_json(text)?;
                if build.is_some() && build != manifest.compat_build {
                    return Err("rules build does not match manifest compat_build".into());
                }
                manifest
            } else {
                PackManifest {
                    schema_version: PACK_SCHEMA_VERSION,
                    id: "inline".to_owned(),
                    compat_build: build,
                    dependencies: BTreeMap::new(),
                }
            };
            let compat = manifest.compat_build.clone();
            return Self::from_catalog(
                crate::perks::PerkCatalog::reload(root)?,
                vec![manifest],
                compat,
                native_ids,
                false,
            );
        }
        let (manifest, compat_build, rules) = if let Some(text) = manifest_json {
            let manifest = PackManifest::from_json(text)?;
            let mut rules_val: Value = serde_json::from_str(rules_json)
                .map_err(|error| format!("invalid ModPack rules JSON: {error}"))?;
            reconcile_rules_schema_version(&mut rules_val, &format!("pack {:?}", manifest.id))?;
            expand_rules_templates(&mut rules_val)?;
            let mut rules: PackRules = serde_json::from_value(rules_val)
                .map_err(|error| format!("invalid ModPack rules JSON: {error}"))?;
            rules.validate()?;
            let rules_build = rules.build.take();
            if let Some(ref b) = rules_build
                && manifest.compat_build.as_deref() != Some(b.as_str())
            {
                return Err(format!(
                    "pack {:?} rules build {b:?} does not match manifest compat_build {:?}",
                    manifest.id, manifest.compat_build
                ));
            }
            let compat_build = manifest.compat_build.clone();
            (manifest, compat_build, rules)
        } else {
            let mut rules = PackRules::from_json(rules_json)?;
            let rules_build = rules.build.take();
            let manifest = PackManifest {
                schema_version: PACK_SCHEMA_VERSION,
                id: "inline".to_owned(),
                compat_build: rules_build.clone(),
                dependencies: BTreeMap::new(),
            };
            (manifest, rules_build, rules)
        };
        let packages = vec![manifest.clone()];
        Self::finalize(manifest, packages, compat_build, rules, native_ids, false)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn from_manifest_and_rules(
        manifest: PackManifest,
        rules: PackRules,
    ) -> Result<Self, String> {
        manifest.validate()?;
        rules.validate()?;
        let compat_build = manifest.compat_build.clone();
        let packages = vec![manifest.clone()];
        Self::finalize(manifest, packages, compat_build, rules, None, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finalize(
        manifest: PackManifest,
        packages: Vec<PackManifest>,
        compat_build: Option<String>,
        rules: PackRules,
        native_ids: Option<Arc<NativeIds>>,
        has_assets: bool,
    ) -> Result<Self, String> {
        let behaviors = BehaviorSet::from_rules(&rules)?;
        let compiled_behaviors = Arc::new(behaviors.compile_for_rules(&rules)?);
        let fingerprint = compute_fingerprint(&rules, native_ids.as_deref(), &behaviors)?;
        let rules = Arc::new(rules);
        let compiled = Arc::new(CompiledRules::from_validated_parts(
            Arc::clone(&rules),
            native_ids.clone(),
            manifest.id.clone(),
            compat_build.clone(),
            fingerprint.clone(),
            compiled_behaviors,
        )?);
        Ok(Self {
            manifest,
            packages,
            compat_build,
            rules,
            native_ids,
            behaviors: Arc::new(behaviors),
            fingerprint,
            has_assets,
            compiled,
            source_paths: None,
            source_zips: None,
        })
    }

    fn effective_compat_build(&self) -> Option<String> {
        if self.packages.len() <= 1 {
            self.manifest.compat_build.clone()
        } else {
            self.compat_build.clone()
        }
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
            && self.compiled.compat_build == self.effective_compat_build()
    }

    /// Returns the shared immutable [`CompiledRules`] built once for this pack.
    ///
    /// # Errors
    ///
    /// Returns an error if mutated pack fields fail validation or compilation.
    pub fn try_compiled_rules(&self) -> Result<Arc<CompiledRules>, String> {
        if self.compiled_cache_matches() {
            return Ok(Arc::clone(&self.compiled));
        }
        if self.compiled.combat.is_some() {
            return Err(
                "rebuild scoped rules from their catalog before changing static tables".into(),
            );
        }
        let behaviors = BehaviorSet::from_rules(&self.rules)?;
        let compiled_behaviors = Arc::new(behaviors.compile_for_rules(&self.rules)?);
        let fingerprint = compute_fingerprint(&self.rules, self.native_ids.as_deref(), &behaviors)?;
        let compat_build = self.effective_compat_build();
        CompiledRules::from_validated_parts(
            Arc::clone(&self.rules),
            self.native_ids.clone(),
            self.manifest.id.clone(),
            compat_build,
            fingerprint,
            compiled_behaviors,
        )
        .map(Arc::new)
    }

    /// Returns the shared immutable [`CompiledRules`] built once for this pack.
    ///
    /// # Panics
    ///
    /// Panics if public fields were mutated into an invalid state after loading.
    #[must_use]
    pub fn compiled_rules(&self) -> Arc<CompiledRules> {
        self.try_compiled_rules()
            .expect("mutated ModPack failed CompiledRules compilation")
    }

    /// Returns `true` if any package in this loaded closure contains
    /// `assets/manifest.yaml`.
    #[must_use]
    pub const fn has_assets(&self) -> bool {
        self.has_assets
    }

    /// Explicitly loads, assembles, rebases, and fail-closed validates the
    /// `assets/manifest.yaml` and localization tables across this closure.
    ///
    /// # Errors
    ///
    /// Returns an error if this `ModPack` was constructed in-memory while
    /// declaring assets, or if any asset manifest, i18n file, ownership check,
    /// or referenced asset file fails validation.
    pub fn load_assets(&self) -> Result<Option<LoadedAssets>, String> {
        if !self.has_assets {
            return Ok(None);
        }
        if let Some(paths) = &self.source_paths {
            return LoadedAssets::load_packs(paths);
        }
        if let Some(zips) = &self.source_zips {
            return LoadedAssets::load_zip_sources(zips);
        }
        Err(
            "cannot load disk assets for an in-memory ModPack; use LoadedAssets::from_json"
                .to_owned(),
        )
    }
}

/// Raw rules/modes payload discovered from a single package before closure
/// assembly.
pub(crate) struct PackContribution {
    pub(crate) world: Option<(String, Value)>,
    pub(crate) behaviors: BTreeMap<String, (String, Value)>,
    pub(crate) units: BTreeMap<String, (String, Value)>,
    pub(crate) structures: BTreeMap<String, (String, Value)>,
    pub(crate) structure_templates: BTreeMap<String, (String, Value)>,
    pub(crate) contraptions: BTreeMap<String, (String, Value)>,
    pub(crate) equipments: BTreeMap<String, (String, Value)>,
    pub(crate) perks: BTreeMap<String, (String, Value)>,
    pub(crate) tactics: BTreeMap<String, (String, Value)>,
    pub(crate) maps: BTreeMap<String, (String, Value)>,
    pub(crate) map_templates: BTreeMap<String, (String, Value)>,
    pub(crate) modes: BTreeMap<String, (String, Value)>,
}

impl PackContribution {
    pub(crate) fn has_any_rules(&self) -> bool {
        self.world.is_some()
            || !self.behaviors.is_empty()
            || !self.units.is_empty()
            || !self.structures.is_empty()
            || !self.structure_templates.is_empty()
            || !self.contraptions.is_empty()
            || !self.equipments.is_empty()
            || !self.perks.is_empty()
            || !self.tactics.is_empty()
            || !self.maps.is_empty()
            || !self.map_templates.is_empty()
    }
}

#[derive(Default)]
struct ClosureRulesAssembler {
    world: Option<(String, String, Value)>,
    behaviors: BTreeMap<String, (String, String, Value)>,
    units: BTreeMap<String, (String, String, Value)>,
    structures: BTreeMap<String, (String, String, Value)>,
    structure_templates: BTreeMap<String, (String, String, Value)>,
    contraptions: BTreeMap<String, (String, String, Value)>,
    equipments: BTreeMap<String, (String, String, Value)>,
    perks: BTreeMap<String, (String, String, Value)>,
    tactics: BTreeMap<String, (String, String, Value)>,
    maps: BTreeMap<String, (String, String, Value)>,
    map_templates: BTreeMap<String, (String, String, Value)>,
    modes: BTreeMap<String, (String, String, Value)>,
}

impl ClosureRulesAssembler {
    fn absorb(&mut self, pack_id: &str, contrib: PackContribution) -> Result<(), String> {
        if let Some((path, val)) = contrib.world {
            if let Some((owner, owner_path, _)) = &self.world {
                return Err(format!(
                    "duplicate world rules: defined in pack {owner:?} ({owner_path}) and pack {pack_id:?} ({path})"
                ));
            }
            self.world = Some((pack_id.to_owned(), path, val));
        }
        insert_owned_map(
            "behavior template",
            &mut self.behaviors,
            pack_id,
            contrib.behaviors,
        )?;
        insert_owned_map("unit", &mut self.units, pack_id, contrib.units)?;
        insert_owned_map(
            "structure",
            &mut self.structures,
            pack_id,
            contrib.structures,
        )?;
        insert_owned_map(
            "structure template",
            &mut self.structure_templates,
            pack_id,
            contrib.structure_templates,
        )?;
        insert_owned_map(
            "contraption",
            &mut self.contraptions,
            pack_id,
            contrib.contraptions,
        )?;
        insert_owned_map(
            "equipment",
            &mut self.equipments,
            pack_id,
            contrib.equipments,
        )?;
        insert_owned_map("perk", &mut self.perks, pack_id, contrib.perks)?;
        insert_owned_map("tactic", &mut self.tactics, pack_id, contrib.tactics)?;
        insert_owned_map("map", &mut self.maps, pack_id, contrib.maps)?;
        insert_owned_map(
            "map template",
            &mut self.map_templates,
            pack_id,
            contrib.map_templates,
        )?;
        insert_owned_map("mode", &mut self.modes, pack_id, contrib.modes)?;
        Ok(())
    }

    fn finish(self) -> Result<Value, String> {
        let Some((_, _, world)) = self.world else {
            return Err("missing required rules/world.yaml in package closure".to_owned());
        };
        if self.units.is_empty() {
            return Err("package closure defines no units under rules/entities/units/".to_owned());
        }
        if self.structures.is_empty() {
            return Err(
                "package closure defines no structures under rules/entities/structures/".to_owned(),
            );
        }
        if self.maps.is_empty() {
            return Err("package closure defines no maps under rules/maps/".to_owned());
        }

        let mut assembled = Map::new();
        assembled.insert(
            "schema_version".to_owned(),
            Value::from(PACK_RULES_SCHEMA_VERSION),
        );
        assembled.insert("world".to_owned(), world);
        assembled.insert("units".to_owned(), owned_to_object(self.units));
        assembled.insert("structures".to_owned(), owned_to_object(self.structures));
        if !self.contraptions.is_empty() {
            assembled.insert(
                "contraptions".to_owned(),
                owned_to_object(self.contraptions),
            );
        }
        if !self.equipments.is_empty() {
            assembled.insert("equipments".to_owned(), owned_to_object(self.equipments));
        }
        if !self.perks.is_empty() {
            assembled.insert("perks".to_owned(), owned_to_object(self.perks));
        }
        if !self.tactics.is_empty() {
            assembled.insert("tactics".to_owned(), owned_to_object(self.tactics));
        }
        if !self.behaviors.is_empty() {
            assembled.insert("behaviors".to_owned(), owned_to_object(self.behaviors));
        }
        assembled.insert("maps".to_owned(), owned_to_object(self.maps));

        let mut templates = Map::new();
        if !self.structure_templates.is_empty() {
            templates.insert(
                "structures".to_owned(),
                owned_to_object(self.structure_templates),
            );
        }
        if !self.map_templates.is_empty() {
            templates.insert("maps".to_owned(), owned_to_object(self.map_templates));
        }
        if !templates.is_empty() {
            assembled.insert("templates".to_owned(), Value::Object(templates));
        }
        if !self.modes.is_empty() {
            assembled.insert("modes".to_owned(), owned_to_object(self.modes));
        }
        Ok(Value::Object(assembled))
    }
}

fn insert_owned_map(
    kind: &str,
    dest: &mut BTreeMap<String, (String, String, Value)>,
    pack_id: &str,
    incoming: BTreeMap<String, (String, Value)>,
) -> Result<(), String> {
    for (slug, (path, val)) in incoming {
        if let Some((owner, owner_path, _)) = dest.get(&slug) {
            return Err(format!(
                "duplicate {kind} {slug:?}: defined in pack {owner:?} ({owner_path}) and pack {pack_id:?} ({path})"
            ));
        }
        dest.insert(slug, (pack_id.to_owned(), path, val));
    }
    Ok(())
}

fn owned_to_object(map: BTreeMap<String, (String, String, Value)>) -> Value {
    let mut out = Map::with_capacity(map.len());
    for (slug, (_, _, val)) in map {
        out.insert(slug, val);
    }
    Value::Object(out)
}

/// Recursively merges two JSON objects while forbidding leaf-key collisions or
/// container-vs-leaf type conflicts across packages.
pub(crate) fn merge_disjoint_json_objects(
    target: &mut Value,
    incoming: Value,
    pack_id: &str,
    file_label: &str,
    owners: &mut BTreeMap<String, (String, String)>,
) -> Result<(), String> {
    merge_disjoint_inner(target, incoming, pack_id, file_label, "", owners)
}

fn merge_disjoint_inner(
    target: &mut Value,
    incoming: Value,
    pack_id: &str,
    file_label: &str,
    prefix: &str,
    owners: &mut BTreeMap<String, (String, String)>,
) -> Result<(), String> {
    let (Value::Object(target_map), Value::Object(incoming_map)) = (target, incoming) else {
        let key_path = if prefix.is_empty() { "<root>" } else { prefix };
        let prev = owners
            .get(prefix)
            .map_or("another pack", |(p, _)| p.as_str());
        return Err(format!(
            "conflicting key {key_path:?} in {file_label}: already defined by pack {prev:?}, redefined by pack {pack_id:?}"
        ));
    };

    for (key, value) in incoming_map {
        let full_key = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        if let Some(existing) = target_map.get_mut(&key) {
            if existing.is_object() && value.is_object() {
                merge_disjoint_inner(existing, value, pack_id, file_label, &full_key, owners)?;
            } else {
                let prev = owners.get(&full_key).map_or_else(
                    || {
                        owners
                            .iter()
                            .find(|(k, _)| {
                                k.starts_with(&format!("{full_key}."))
                                    || full_key.starts_with(&format!("{k}."))
                            })
                            .map_or("another pack", |(_, (p, _))| p.as_str())
                    },
                    |(p, _)| p.as_str(),
                );
                return Err(format!(
                    "duplicate key {full_key:?} in {file_label}: defined in pack {prev:?} and pack {pack_id:?}"
                ));
            }
        } else {
            record_leaf_owners(&value, &full_key, pack_id, file_label, owners);
            target_map.insert(key, value);
        }
    }
    Ok(())
}

fn record_leaf_owners(
    value: &Value,
    prefix: &str,
    pack_id: &str,
    file_label: &str,
    owners: &mut BTreeMap<String, (String, String)>,
) {
    if let Value::Object(map) = value
        && !map.is_empty()
    {
        for (k, v) in map {
            let next = format!("{prefix}.{k}");
            record_leaf_owners(v, &next, pack_id, file_label, owners);
        }
    } else {
        owners.insert(
            prefix.to_owned(),
            (pack_id.to_owned(), file_label.to_owned()),
        );
    }
}

/// Computes the deterministic 64-char lowercase hex `blake3` fingerprint of an
/// assembled `ModPack` rule set (plus optional `compat/native_ids.yaml`).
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

fn reconcile_rules_schema_version(value: &mut Value, context: &str) -> Result<(), String> {
    let Some(obj) = value.as_object_mut() else {
        return Err(format!("{context}: expected a JSON object"));
    };
    let expected = u64::from(PACK_RULES_SCHEMA_VERSION);
    if let Some(raw) = obj.get("schema_version") {
        if raw.as_u64() != Some(expected) {
            return Err(format!(
                "{context}: unsupported rules `schema_version` ({raw}), expected {PACK_RULES_SCHEMA_VERSION}"
            ));
        }
    } else {
        obj.insert(
            "schema_version".to_owned(),
            Value::from(PACK_RULES_SCHEMA_VERSION),
        );
    }
    Ok(())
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
) -> Result<BTreeMap<String, (String, Value)>, String> {
    let mut map = BTreeMap::new();
    if !source.has_dir(rel_dir) {
        return Ok(map);
    }
    for file_rel in source.list_files(rel_dir, None)? {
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
        let val = read_yaml_object_from_source(source, &file_rel)?;
        if contains_inline_machine(&val) {
            return Err(format!(
                "{}: inline behavior source is not supported, reference a .fsm template",
                file_rel.display()
            ));
        }
        let rel_str = path_to_forward_slashes(&file_rel)?;
        map.insert(stem, (rel_str, val));
    }
    Ok(map)
}

fn load_behavior_sources(
    source: &mut PackSource,
    dir: &Path,
) -> Result<BTreeMap<String, (String, Value)>, String> {
    let mut templates = BTreeMap::new();
    if !source.has_dir(dir) {
        return Ok(templates);
    }
    if let Some(sub) = source.list_subdirs(dir)?.into_iter().next() {
        return Err(format!(
            "{}: unexpected subdirectory {sub:?} under {} (nested directories are not supported)",
            source.path().display(),
            dir.display()
        ));
    }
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
        let value = crate::behaviors::dsl::parse(&text)
            .map_err(|e| format!("{} ({}): {e}", path.display(), source.path().display()))?;
        let rel_str = path_to_forward_slashes(&path)?;
        if templates.insert(slug, (rel_str, value)).is_some() {
            return Err(format!("{}: duplicate template", path.display()));
        }
    }
    Ok(templates)
}

pub(crate) struct SourceRules {
    pub(crate) root: Value,
    pub(crate) manifests: Vec<PackManifest>,
    pub(crate) compat_build: Option<String>,
    pub(crate) native_ids: Option<Arc<NativeIds>>,
    has_assets: bool,
}

impl SourceRules {
    pub(crate) fn read(mut sources: Vec<PackSource>) -> Result<Self, String> {
        let mut manifests = Vec::with_capacity(sources.len());
        let mut seen_ids = BTreeSet::new();
        let mut resolved_compat_build: Option<(String, String)> = None;
        let mut has_assets = false;

        for source in &mut sources {
            let manifest = PackManifest::from_source(source)?;
            if !seen_ids.insert(manifest.id.clone()) {
                return Err(format!(
                    "duplicate pack id {:?} in closure (each dependency must be assembled once)",
                    manifest.id
                ));
            }
            if let Some(build) = &manifest.compat_build {
                match &resolved_compat_build {
                    None => resolved_compat_build = Some((build.clone(), manifest.id.clone())),
                    Some((existing, existing_pack)) if existing != build => {
                        return Err(format!(
                            "conflicting compat_build in closure: pack {existing_pack:?} declares {existing:?}, but pack {:?} declares {build:?}",
                            manifest.id
                        ));
                    }
                    Some(_) => {}
                }
            }
            if source.has_file(Path::new("assets/manifest.json")) {
                return Err(format!(
                    "{}: obsolete `assets/manifest.json` is not supported; migrate to `assets/manifest.yaml`",
                    source.path().display()
                ));
            }
            if source.has_file(Path::new("assets/manifest.yaml")) {
                has_assets = true;
            }
            manifests.push(manifest);
        }

        let mut assembler = ClosureRulesAssembler::default();
        let mut templates = BTreeMap::new();
        let mut native_ids_map: Option<Value> = None;
        let mut native_ids_owners = BTreeMap::new();

        for (mut source, manifest) in sources.into_iter().zip(&manifests) {
            let contribution = read_pack_contribution(&mut source, &manifest.id)?;
            assembler.absorb(&manifest.id, contribution)?;
            insert_owned_map(
                "perk template",
                &mut templates,
                &manifest.id,
                load_optional_templates_dir(&mut source, Path::new("rules/entities/perks"))?,
            )?;

            if let Some(val) = load_native_ids(&mut source)? {
                let target = native_ids_map.get_or_insert_with(|| Value::Object(Map::new()));
                merge_disjoint_json_objects(
                    target,
                    val,
                    &manifest.id,
                    "compat/native_ids.yaml",
                    &mut native_ids_owners,
                )?;
            }
        }

        let mut root = assembler.finish()?;
        if !templates.is_empty() {
            root["templates"]["perks"] = owned_to_object(templates);
        }
        let native_ids: Option<Arc<NativeIds>> = match native_ids_map {
            Some(value) => {
                let parsed: NativeIds = serde_json::from_value(value)
                    .map_err(|error| format!("invalid compat/native_ids.yaml: {error}"))?;
                Some(Arc::new(parsed))
            }
            None => None,
        };

        Ok(Self {
            root,
            manifests,
            compat_build: resolved_compat_build.map(|(b, _)| b),
            native_ids,
            has_assets,
        })
    }
}

fn load_optional_templates_dir(
    source: &mut PackSource,
    category_dir: &Path,
) -> Result<BTreeMap<String, (String, Value)>, String> {
    if !source.has_dir(category_dir) {
        return Ok(BTreeMap::new());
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
        return Ok(BTreeMap::new());
    }
    if let Some(sub) = source.list_subdirs(&templates_dir)?.into_iter().next() {
        return Err(format!(
            "{}: unexpected subdirectory {sub:?} under {} (nested template directories are not supported)",
            source.path().display(),
            templates_dir.display()
        ));
    }
    load_entity_dir(source, &templates_dir)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn read_pack_contribution(
    source: &mut PackSource,
    pack_id: &str,
) -> Result<PackContribution, String> {
    let rules_dir = Path::new("rules");
    if source.has_dir(&rules_dir.join("modes")) {
        return Err(format!("pack {pack_id:?}: modes/ belongs at the pack root"));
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
                return Err(format!("pack {pack_id:?}: obsolete tactics/{file}: {hint}"));
            }
        }
    }
    if source.has_dir(&rules_dir.join("entities/specialists")) {
        return Err(format!(
            "pack {pack_id:?}: obsolete entities/specialists/: move opening/general perks to entities/perks/ and unit variants to entities/units/<unit>.yaml"
        ));
    }
    if source.has_file(&rules_dir.join("world.json")) {
        return Err(format!(
            "obsolete {} in {}: migrate to world.yaml",
            rules_dir.join("world.json").display(),
            source.path().display()
        ));
    }

    let world = if source.has_file(&rules_dir.join("world.yaml")) {
        let rel = rules_dir.join("world.yaml");
        let val = read_yaml_object_from_source(source, &rel)?;
        Some(("rules/world.yaml".to_owned(), val))
    } else {
        None
    };

    let behaviors = load_behavior_sources(source, &rules_dir.join("behaviors"))?;
    let units = load_entity_dir(source, &rules_dir.join("entities/units"))?;
    let structures_dir = rules_dir.join("entities/structures");
    let structure_templates = load_optional_templates_dir(source, &structures_dir)?;
    let structures = load_entity_dir(source, &structures_dir)?;
    let contraptions = load_entity_dir(source, &rules_dir.join("entities/contraptions"))?;
    let equipments = load_entity_dir(source, &rules_dir.join("entities/equipments"))?;
    let perks = load_entity_dir(source, &rules_dir.join("entities/perks"))?;
    let tactics = load_entity_dir(source, &rules_dir.join("entities/tactics"))?;
    let maps_dir = rules_dir.join("maps");
    let map_templates = load_optional_templates_dir(source, &maps_dir)?;
    let maps = load_entity_dir(source, &maps_dir)?;

    // modes/<slug>/*.star
    let mut modes = BTreeMap::new();
    let modes_root = Path::new("modes");
    if source.has_dir(modes_root) {
        let mode_names = discover_declared_modes(source)?;
        for mode_name in mode_names {
            let mode_dir = modes_root.join(&mode_name);
            let mut scripts = Map::new();
            for file_rel in source.list_files(&mode_dir, None)? {
                if file_rel == mode_dir.join("mode.md") {
                    continue;
                }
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
                    scripts.insert(file_name.to_owned(), Value::String(text));
                    continue;
                }
                return Err(format!(
                    "{} ({}): unexpected mode file {file_name:?} (expected <slug>.star or mode.md)",
                    file_rel.display(),
                    source.path().display()
                ));
            }
            let mut mode_obj = Map::new();
            mode_obj.insert("scripts".into(), Value::Object(scripts));
            modes.insert(
                mode_name.clone(),
                (
                    format!("modes/{mode_name}/mode.star"),
                    Value::Object(mode_obj),
                ),
            );
        }
    }

    Ok(PackContribution {
        world,
        behaviors,
        units,
        structures,
        structure_templates,
        contraptions,
        equipments,
        perks,
        tactics,
        maps,
        map_templates,
        modes,
    })
}

const TEMPLATE_CATEGORIES: [&str; 2] = ["maps", "structures"];

pub(crate) fn apply_template_overrides(target: &mut Value, overrides: Value) {
    match (target, overrides) {
        (Value::Object(target_map), Value::Object(override_map)) => {
            for (key, value) in override_map {
                if value.is_null() {
                    target_map.remove(&key);
                } else if let Some(existing) = target_map.get_mut(&key) {
                    apply_template_overrides(existing, value);
                } else {
                    let mut inserted = Value::Null;
                    apply_template_overrides(&mut inserted, value);
                    target_map.insert(key, inserted);
                }
            }
        }
        (slot, Value::Object(override_map)) => {
            let mut clean = Map::new();
            for (key, value) in override_map {
                if !value.is_null() {
                    let mut inserted = Value::Null;
                    apply_template_overrides(&mut inserted, value);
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

/// Expands single-layer category templates (`maps`, `structures`) on an
/// assembled raw rules JSON object and strips the transient `templates`
/// section before typed [`PackRules`] deserialization and entity ID allocation.
pub(crate) fn expand_rules_templates(root: &mut Value) -> Result<(), String> {
    let Some(root_obj) = root.as_object_mut() else {
        return Ok(());
    };
    let mut category_templates: BTreeMap<&'static str, Map<String, Value>> = TEMPLATE_CATEGORIES
        .into_iter()
        .map(|cat| (cat, Map::new()))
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
            apply_template_overrides(&mut expanded, overrides);
            *entity_val = expanded;
        }
    }

    Ok(())
}

pub(crate) fn load_native_ids(source: &mut PackSource) -> Result<Option<Value>, String> {
    let stem = "native_ids";
    if source.has_file(Path::new("compat/aliases.yaml"))
        || source.has_file(Path::new("compat/aliases.json"))
    {
        return Err("obsolete compat/aliases.yaml or aliases.json".into());
    }
    let compat_dir = Path::new("compat");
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
