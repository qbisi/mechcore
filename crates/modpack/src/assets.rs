//! Thin `ModPack` asset container (`assets/manifest.yaml` and `assets/i18n/`).
//!
//! `mechcore-modpack` owns only container-level invariants — manifest schema
//! version, ownership-checked additive composition across a dependency closure,
//! per-package source-pack path rebasing, asset-directory containment safety,
//! and uniform file reading across directory packs and `.zip` archives.
//!
//! Pure simulation loading (`ModPack::load` / `ModPack::load_closure`) performs
//! zero asset file I/O; hosts opt in via [`ModPack::load_assets`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::pack::{
    PackManifest, PackSource, merge_disjoint_json_objects, path_to_forward_slashes,
    validate_relative_path,
};
use crate::pack_archive::PackArchive;

/// Current supported `assets/manifest.yaml` schema version.
pub const ASSETS_SCHEMA_VERSION: u32 = 1;

/// Fixed pack-relative location of the optional visual/i18n asset manifest.
pub const ASSETS_MANIFEST_REL_PATH: &str = "assets/manifest.yaml";

/// Maximum uncompressed size allowed when reading a single asset file (64 MiB).
pub const MAX_ASSET_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// A resource path rebased to the declaring `ModPack` root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    /// Canonical `id` of the package that declared this path.
    pub pack_id: String,
    /// Normalized forward-slash path relative to the declaring pack's root
    /// (for example `"assets/icons/sniper.png"`).
    pub path: String,
}

fn default_visuals_object() -> Value {
    Value::Object(Map::new())
}

fn is_empty_json_object(value: &Value) -> bool {
    value.as_object().is_some_and(Map::is_empty)
}

/// Thin assembled `assets/manifest.yaml` container.
///
/// - `i18n`: rebased locale files per language tag (`<locale>` -> declaring
///   [`AssetRef`]s) whose disjoint key trees are assembled into
///   [`LoadedAssets::i18n`].
/// - `files`: generic logical-key file registry (`<key>` -> [`AssetRef`]) for
///   icons, portraits, 3D models, audio, fonts, or host data tables.
/// - `visuals`: opaque client-owned JSON object composed additively with
///   leaf-key collision checks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetsManifest {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, Vec<AssetRef>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, AssetRef>,
    #[serde(
        default = "default_visuals_object",
        skip_serializing_if = "is_empty_json_object"
    )]
    pub visuals: Value,
}

impl AssetsManifest {
    /// Validates structural invariants of the assembled manifest.
    ///
    /// # Errors
    ///
    /// Returns an error on unsupported `schema_version`, empty keys, invalid
    /// asset references, or a non-object `visuals` field.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != ASSETS_SCHEMA_VERSION {
            return Err(format!(
                "unsupported assets manifest schema_version {}, expected {ASSETS_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if !self.visuals.is_object() {
            return Err("assets manifest `visuals` must be a JSON object".to_owned());
        }
        for (locale, refs) in &self.i18n {
            validate_non_empty_key("i18n", locale)?;
            if refs.is_empty() {
                return Err(format!("i18n.{locale} must reference at least one file"));
            }
            for asset in refs {
                validate_asset_ref(&format!("i18n.{locale}"), asset)?;
            }
        }
        for (key, asset) in &self.files {
            validate_non_empty_key("files", key)?;
            validate_asset_ref(&format!("files.{key}"), asset)?;
        }
        Ok(())
    }

    /// Visits every declared [`AssetRef`] (`i18n` and `files`) in deterministic
    /// order.
    pub fn visit_asset_refs(&self, mut f: impl FnMut(&str, &AssetRef)) {
        for (locale, refs) in &self.i18n {
            let label = format!("i18n.{locale}");
            for asset in refs {
                f(&label, asset);
            }
        }
        for (key, asset) in &self.files {
            f(&format!("files.{key}"), asset);
        }
    }

    /// Returns `true` if `(pack_id, rel_path)` is explicitly declared in
    /// `i18n` or `files`.
    #[must_use]
    pub fn is_declared(&self, pack_id: &str, rel_path: &str) -> bool {
        self.i18n
            .values()
            .flatten()
            .chain(self.files.values())
            .any(|asset| asset.pack_id == pack_id && asset.path == rel_path)
    }
}

/// One in-memory asset package input for RPC / embedded / test hosts.
#[derive(Clone, Copy, Debug)]
pub struct AssetLayerInput<'a> {
    pub pack_id: &'a str,
    pub manifest_dir_rel: &'a str,
    pub manifest_json: &'a str,
    pub i18n_files: &'a BTreeMap<String, String>,
}

/// Backing storage for one package so [`LoadedAssets::read_file`] works
/// uniformly across directory packs and `.zip` archives without re-cloning or
/// re-indexing archives on every read.
#[derive(Clone)]
enum AssetBacking {
    Dir {
        pack_root: PathBuf,
        manifest_dir: PathBuf,
    },
    Archive {
        path: PathBuf,
        archive: Arc<Mutex<PackArchive>>,
    },
}

impl fmt::Debug for AssetBacking {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dir {
                pack_root,
                manifest_dir,
            } => formatter
                .debug_struct("Dir")
                .field("pack_root", pack_root)
                .field("manifest_dir", manifest_dir)
                .finish(),
            Self::Archive { path, .. } => formatter
                .debug_struct("Archive")
                .field("path", path)
                .finish_non_exhaustive(),
        }
    }
}

/// Validated, ownership-checked `assets/manifest.yaml` and `assets/i18n/`
/// tables assembled across a `ModPack` closure.
#[derive(Clone, Debug)]
pub struct LoadedAssets {
    pub manifest: AssetsManifest,
    /// Assembled localization JSON object per locale (e.g. `"en"`, `"zh"`).
    pub i18n: BTreeMap<String, Value>,
    sources: BTreeMap<String, AssetBacking>,
}

#[derive(Default)]
struct AssetsAssembler {
    i18n_refs: BTreeMap<String, Vec<AssetRef>>,
    files: BTreeMap<String, AssetRef>,
    visuals: Value,
    visuals_owners: BTreeMap<String, (String, String)>,
    i18n_values: BTreeMap<String, Value>,
    i18n_owners: BTreeMap<String, BTreeMap<String, (String, String)>>,
    sources: BTreeMap<String, AssetBacking>,
    any_assets: bool,
}

impl AssetsAssembler {
    fn new() -> Self {
        Self {
            visuals: Value::Object(Map::new()),
            ..Self::default()
        }
    }

    #[allow(clippy::too_many_lines)]
    fn absorb_raw(
        &mut self,
        source: Option<&PackSource>,
        pack_id: &str,
        manifest_dir: &Path,
        mut raw_value: Value,
    ) -> Result<BTreeMap<String, String>, String> {
        let Some(root_obj) = raw_value.as_object_mut() else {
            return Err(format!(
                "pack {pack_id:?}: assets manifest root must be a JSON object"
            ));
        };

        let Some(version_val) = root_obj.get("schema_version") else {
            return Err(format!(
                "pack {pack_id:?}: assets manifest must declare `schema_version: {ASSETS_SCHEMA_VERSION}`"
            ));
        };
        let Some(version) = version_val.as_u64() else {
            return Err(format!(
                "pack {pack_id:?}: `schema_version` must be a positive integer"
            ));
        };
        if version != u64::from(ASSETS_SCHEMA_VERSION) {
            return Err(format!(
                "pack {pack_id:?}: unsupported assets manifest schema_version {version}, expected {ASSETS_SCHEMA_VERSION}"
            ));
        }

        for key in root_obj.keys() {
            if !matches!(
                key.as_str(),
                "schema_version" | "i18n" | "files" | "visuals"
            ) {
                return Err(format!(
                    "pack {pack_id:?}: unknown assets manifest field {key:?} (allowed: schema_version, i18n, files, visuals)"
                ));
            }
        }

        if let Some(visuals) = root_obj.remove("visuals") {
            if !visuals.is_object() {
                return Err(format!(
                    "pack {pack_id:?}: assets manifest `visuals` must be a JSON object"
                ));
            }
            merge_disjoint_json_objects(
                &mut self.visuals,
                visuals,
                pack_id,
                ASSETS_MANIFEST_REL_PATH,
                &mut self.visuals_owners,
            )?;
        }

        let mut raw_i18n_paths = BTreeMap::new();
        if let Some(i18n_val) = root_obj.remove("i18n") {
            let Some(i18n_obj) = i18n_val.as_object() else {
                return Err(format!(
                    "pack {pack_id:?}: assets manifest `i18n` must be a JSON object"
                ));
            };
            for (locale, slot) in i18n_obj {
                validate_non_empty_key("i18n", locale)?;
                let Some(rel) = slot.as_str() else {
                    return Err(format!(
                        "pack {pack_id:?}: i18n.{locale} must be a relative path string"
                    ));
                };
                let asset_ref = rebase_asset_ref(
                    source,
                    pack_id,
                    manifest_dir,
                    rel,
                    &format!("i18n.{locale}"),
                )?;
                raw_i18n_paths.insert(locale.clone(), rel.to_owned());
                self.i18n_refs
                    .entry(locale.clone())
                    .or_default()
                    .push(asset_ref);
            }
        }

        if let Some(files_val) = root_obj.remove("files") {
            let Some(files_obj) = files_val.as_object() else {
                return Err(format!(
                    "pack {pack_id:?}: assets manifest `files` must be a JSON object"
                ));
            };
            for (key, slot) in files_obj {
                validate_non_empty_key("files", key)?;
                let Some(rel) = slot.as_str() else {
                    return Err(format!(
                        "pack {pack_id:?}: files.{key} must be a relative path string"
                    ));
                };
                let asset_ref =
                    rebase_asset_ref(source, pack_id, manifest_dir, rel, &format!("files.{key}"))?;
                if let Some(existing) = self.files.get(key) {
                    return Err(format!(
                        "duplicate asset file key {key:?}: defined in pack {:?} ({}) and pack {:?} ({})",
                        existing.pack_id, existing.path, asset_ref.pack_id, asset_ref.path
                    ));
                }
                self.files.insert(key.clone(), asset_ref);
            }
        }

        self.any_assets = true;
        Ok(raw_i18n_paths)
    }

    fn absorb_locale_value(
        &mut self,
        pack_id: &str,
        locale: &str,
        file_label: &str,
        parsed: Value,
    ) -> Result<(), String> {
        if !parsed.is_object() {
            return Err(format!(
                "pack {pack_id:?}: i18n.{locale} must be a JSON object"
            ));
        }
        let target = self
            .i18n_values
            .entry(locale.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let owners = self.i18n_owners.entry(locale.to_owned()).or_default();
        merge_disjoint_json_objects(target, parsed, pack_id, file_label, owners)
    }

    fn finish(self) -> Result<Option<LoadedAssets>, String> {
        if !self.any_assets {
            return Ok(None);
        }
        let manifest = AssetsManifest {
            schema_version: ASSETS_SCHEMA_VERSION,
            i18n: self.i18n_refs,
            files: self.files,
            visuals: self.visuals,
        };
        manifest.validate()?;
        for (locale, value) in &self.i18n_values {
            if !value.is_object() {
                return Err(format!("i18n.{locale}: expected JSON object"));
            }
        }
        Ok(Some(LoadedAssets {
            manifest,
            i18n: self.i18n_values,
            sources: self.sources,
        }))
    }
}

impl LoadedAssets {
    /// Loads and validates `assets/manifest.yaml` from a single `ModPack`
    /// directory or `.zip[#subdir]` archive. Returns `Ok(None)` if absent.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, i18n files, or declared asset paths
    /// fail validation.
    pub fn load_dir(pack_dir: impl AsRef<Path>) -> Result<Option<Self>, String> {
        Self::load_packs(&[pack_dir.as_ref()])
    }

    /// Loads, checks ownership, rebases, and validates `assets/manifest.yaml`
    /// across a resolved package closure (directories or `.zip[#subdir]`).
    ///
    /// # Errors
    ///
    /// Returns an error if any manifest, i18n file, declared asset file, or
    /// cross-package key ownership fails validation.
    pub fn load_packs(pack_paths: &[impl AsRef<Path>]) -> Result<Option<Self>, String> {
        if pack_paths.is_empty() {
            return Ok(None);
        }
        let mut sources = Vec::with_capacity(pack_paths.len());
        for path in pack_paths {
            sources.push(PackSource::open(path.as_ref())?);
        }
        Self::load_from_sources(sources)
    }

    /// Loads, checks ownership, rebases, and validates `assets/manifest.yaml`
    /// across in-memory `.zip` byte slices without filesystem access.
    ///
    /// # Errors
    ///
    /// Returns an error if any archive, manifest, i18n file, or declared asset
    /// file fails validation.
    pub fn load_zip_sources(zips: &[crate::ZipSource]) -> Result<Option<Self>, String> {
        if zips.is_empty() {
            return Ok(None);
        }
        let sources = zips
            .iter()
            .enumerate()
            .map(|(idx, src)| PackSource::from_zip_source(format!("pack-{idx}.zip").into(), src))
            .collect::<Result<Vec<_>, _>>()?;
        Self::load_from_sources(sources)
    }

    fn load_from_sources(sources: Vec<PackSource>) -> Result<Option<Self>, String> {
        let mut seen_ids = BTreeSet::new();
        let mut assembler = AssetsAssembler::new();

        for mut source in sources {
            let manifest = PackManifest::from_source(&mut source)?;
            if !seen_ids.insert(manifest.id.clone()) {
                return Err(format!(
                    "duplicate pack id {:?} in asset closure",
                    manifest.id
                ));
            }
            if source.has_file(Path::new("assets/manifest.json")) {
                return Err(format!(
                    "{}: obsolete `assets/manifest.json` is not supported; migrate to `assets/manifest.yaml`",
                    source.path().display()
                ));
            }
            if !source.has_file(Path::new(ASSETS_MANIFEST_REL_PATH)) {
                continue;
            }
            let manifest_dir = load_source_assets_into(&mut source, &manifest.id, &mut assembler)?;
            let backing = match source {
                PackSource::Dir(pack_root) => AssetBacking::Dir {
                    manifest_dir: pack_root.join(&manifest_dir),
                    pack_root,
                },
                PackSource::Archive(archive) => AssetBacking::Archive {
                    path: archive.path().to_path_buf(),
                    archive: Arc::new(Mutex::new(*archive)),
                },
            };
            assembler.sources.insert(manifest.id, backing);
        }

        assembler.finish()
    }

    /// Parses, rebases, and validates an in-memory `assets/manifest.json` and
    /// its locale JSON strings (`locale -> json text`).
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest or any i18n JSON fails validation.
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

    /// Parses, ownership-checks, rebases, and validates ordered in-memory
    /// asset packages.
    ///
    /// # Errors
    ///
    /// Returns an error if `layers` is empty or any package fails validation.
    pub fn from_json_layers(layers: &[AssetLayerInput<'_>]) -> Result<Self, String> {
        if layers.is_empty() {
            return Err("from_json_layers requires at least one asset layer".to_owned());
        }
        let mut assembler = AssetsAssembler::new();

        for layer in layers {
            if layer.pack_id.trim().is_empty() {
                return Err("asset layer pack_id must not be empty".to_owned());
            }
            let manifest_dir = normalize_manifest_dir(layer.manifest_dir_rel)?;
            let raw_value: Value = serde_json::from_str(layer.manifest_json).map_err(|error| {
                format!(
                    "pack {:?}: invalid assets manifest JSON: {error}",
                    layer.pack_id
                )
            })?;
            let raw_i18n_paths =
                assembler.absorb_raw(None, layer.pack_id, &manifest_dir, raw_value)?;
            for locale in raw_i18n_paths.keys() {
                let text = layer.i18n_files.get(locale).ok_or_else(|| {
                    format!(
                        "pack {:?}: missing in-memory i18n payload for locale {locale:?}",
                        layer.pack_id
                    )
                })?;
                let parsed: Value = serde_json::from_str(text).map_err(|error| {
                    format!(
                        "pack {:?}: invalid i18n.{locale} JSON: {error}",
                        layer.pack_id
                    )
                })?;
                assembler.absorb_locale_value(
                    layer.pack_id,
                    locale,
                    &format!("i18n.{locale}"),
                    parsed,
                )?;
            }
        }

        assembler
            .finish()?
            .ok_or_else(|| "from_json_layers produced no assets".to_owned())
    }

    /// Returns `true` if `(pack_id, rel_path)` is explicitly declared in this
    /// manifest's `i18n` or `files` map.
    #[must_use]
    pub fn is_declared(&self, pack_id: &str, rel_path: &str) -> bool {
        self.manifest.is_declared(pack_id, rel_path)
    }

    /// Safely reads the raw bytes of a declared asset file `(pack_id, rel_path)`
    /// from its declaring pack (directory, disk `.zip`, or in-memory `.zip`).
    ///
    /// # Errors
    ///
    /// Returns an error if the path is unsafe or undeclared, escapes the
    /// declaring asset directory or pack root, exceeds [`MAX_ASSET_FILE_BYTES`],
    /// or cannot be read.
    pub fn read_file(&self, pack_id: &str, rel_path: &str) -> Result<Vec<u8>, String> {
        let clean_path = rel_path.trim_start_matches("./");
        validate_relative_path("asset path", clean_path)?;
        if !self.manifest.is_declared(pack_id, clean_path) {
            return Err(format!(
                "asset {clean_path:?} is not declared for pack {pack_id:?}"
            ));
        }

        let backing = self.sources.get(pack_id).ok_or_else(|| {
            format!("pack {pack_id:?} has no readable backing store for asset files")
        })?;

        match backing {
            AssetBacking::Dir {
                pack_root,
                manifest_dir,
            } => {
                let canonical_root = fs::canonicalize(pack_root).map_err(|error| {
                    format!("cannot resolve pack root {}: {error}", pack_root.display())
                })?;
                let canonical_manifest_dir = fs::canonicalize(manifest_dir).map_err(|error| {
                    format!(
                        "cannot resolve asset directory {}: {error}",
                        manifest_dir.display()
                    )
                })?;
                if !canonical_manifest_dir.starts_with(&canonical_root) {
                    return Err(format!(
                        "asset directory {} escapes pack {pack_id:?} root",
                        manifest_dir.display()
                    ));
                }
                let target = pack_root.join(clean_path);
                let canonical_target = fs::canonicalize(&target).map_err(|error| {
                    format!("asset file {clean_path:?} in pack {pack_id:?} is unavailable: {error}")
                })?;
                if !canonical_target.starts_with(&canonical_manifest_dir)
                    || !canonical_target.is_file()
                {
                    return Err(format!(
                        "asset {clean_path:?} escapes pack {pack_id:?} asset directory"
                    ));
                }
                let meta = fs::metadata(&canonical_target).map_err(|error| {
                    format!("cannot inspect asset {clean_path:?} in pack {pack_id:?}: {error}")
                })?;
                if meta.len() > MAX_ASSET_FILE_BYTES {
                    return Err(format!(
                        "asset {clean_path:?} in pack {pack_id:?} exceeds maximum size ({MAX_ASSET_FILE_BYTES} bytes)"
                    ));
                }
                fs::read(&canonical_target).map_err(|error| {
                    format!("cannot read asset {clean_path:?} in pack {pack_id:?}: {error}")
                })
            }
            AssetBacking::Archive { path, archive } => {
                let mut guard = archive
                    .lock()
                    .map_err(|_| format!("archive handle poisoned for {}", path.display()))?;
                guard.read_bytes(Path::new(clean_path), MAX_ASSET_FILE_BYTES)
            }
        }
    }
}

/// Validates a single pack's optional `assets/manifest.yaml` without requiring
/// its dependencies (used by `inspect_pack`).
pub(crate) fn validate_single_source_assets(
    source: &mut PackSource,
    pack_id: &str,
) -> Result<bool, String> {
    if source.has_file(Path::new("assets/manifest.json")) {
        return Err(format!(
            "{}: obsolete `assets/manifest.json` is not supported; migrate to `assets/manifest.yaml`",
            source.path().display()
        ));
    }
    if !source.has_file(Path::new(ASSETS_MANIFEST_REL_PATH)) {
        return Ok(false);
    }
    let mut assembler = AssetsAssembler::new();
    let _ = load_source_assets_into(source, pack_id, &mut assembler)?;
    let _ = assembler.finish()?;
    Ok(true)
}

fn load_source_assets_into(
    source: &mut PackSource,
    pack_id: &str,
    assembler: &mut AssetsAssembler,
) -> Result<PathBuf, String> {
    let manifest_path = resolve_contained_file(
        source,
        Path::new(""),
        ASSETS_MANIFEST_REL_PATH,
        "assets/manifest.yaml",
    )?;
    let raw_text = source.read_text(&manifest_path)?;
    let label = format!("{} ({})", manifest_path.display(), source.path().display());
    let raw_value = crate::yaml::parse_str(&label, &raw_text)?;
    let manifest_dir = manifest_path
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let raw_i18n_paths = assembler.absorb_raw(Some(source), pack_id, &manifest_dir, raw_value)?;
    for (locale, rel) in raw_i18n_paths {
        let path = resolve_contained_file(source, &manifest_dir, &rel, &format!("i18n.{locale}"))?;
        if path.extension().and_then(|ext| ext.to_str()) != Some("yaml") {
            return Err(format!(
                "pack {pack_id:?}: i18n file {} must use lowercase `.yaml` suffix",
                path.display()
            ));
        }
        let text = source.read_text(&path)?;
        let label = format!("{} ({})", path.display(), source.path().display());
        let parsed = crate::yaml::parse_str(&label, &text)?;
        assembler.absorb_locale_value(pack_id, &locale, &format!("i18n.{locale}"), parsed)?;
    }
    Ok(manifest_dir)
}

fn rebase_asset_ref(
    source: Option<&PackSource>,
    pack_id: &str,
    manifest_dir: &Path,
    raw_rel: &str,
    field: &str,
) -> Result<AssetRef, String> {
    validate_relative_path(field, raw_rel)?;
    let normalized = if let Some(src) = source {
        resolve_contained_file(src, manifest_dir, raw_rel, field)?
    } else {
        manifest_dir.join(raw_rel)
    };
    let path_str =
        path_to_forward_slashes(&normalized).map_err(|error| format!("{field}: {error}"))?;
    if path_str.is_empty() {
        return Err(format!("{field}: asset path must not be empty"));
    }
    Ok(AssetRef {
        pack_id: pack_id.to_owned(),
        path: path_str,
    })
}

fn resolve_contained_file(
    source: &PackSource,
    base_dir: &Path,
    raw_rel: &str,
    field: &str,
) -> Result<PathBuf, String> {
    validate_relative_path(field, raw_rel)?;
    let joined = if base_dir.as_os_str().is_empty() {
        PathBuf::from(raw_rel)
    } else {
        base_dir.join(raw_rel)
    };
    match source {
        PackSource::Dir(pack_root) => {
            let full = pack_root.join(&joined);
            let canonical_root = fs::canonicalize(pack_root).map_err(|error| {
                format!("cannot resolve pack root {}: {error}", pack_root.display())
            })?;
            let boundary_dir = if base_dir.as_os_str().is_empty() {
                canonical_root.clone()
            } else {
                let canonical_base =
                    fs::canonicalize(pack_root.join(base_dir)).map_err(|error| {
                        format!(
                            "{field}: cannot resolve asset directory {}: {error}",
                            pack_root.join(base_dir).display()
                        )
                    })?;
                if !canonical_base.starts_with(&canonical_root) {
                    return Err(format!(
                        "{field}: asset directory {} escapes pack root {}",
                        pack_root.join(base_dir).display(),
                        pack_root.display()
                    ));
                }
                canonical_base
            };
            let canonical_file = fs::canonicalize(&full).map_err(|error| {
                format!(
                    "{field}: referenced asset file {} is missing or unreadable: {error}",
                    full.display()
                )
            })?;
            if !canonical_file.starts_with(&boundary_dir) {
                return Err(format!(
                    "{field}: referenced asset file {} escapes asset boundary {}",
                    full.display(),
                    boundary_dir.display()
                ));
            }
            if !canonical_file.is_file() {
                return Err(format!(
                    "{field}: referenced asset path {} is not a regular file",
                    full.display()
                ));
            }
            let rel = canonical_file
                .strip_prefix(&canonical_root)
                .map_err(|error| format!("{field}: cannot relativize asset path: {error}"))?;
            Ok(rel.to_path_buf())
        }
        PackSource::Archive(archive) => {
            if !archive.has_file(&joined) {
                return Err(format!(
                    "{field}: referenced asset file {} is missing from archive {}",
                    joined.display(),
                    archive.path().display()
                ));
            }
            Ok(joined)
        }
    }
}

fn normalize_manifest_dir(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() || raw == "." {
        return Ok(PathBuf::new());
    }
    validate_relative_path("manifest_dir_rel", raw)
}

fn validate_non_empty_key(section: &str, key: &str) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err(format!("assets manifest `{section}` key must not be empty"));
    }
    Ok(())
}

fn validate_asset_ref(field: &str, asset: &AssetRef) -> Result<(), String> {
    if asset.pack_id.trim().is_empty() {
        return Err(format!("{field}: `pack_id` must not be empty"));
    }
    validate_relative_path(&format!("{field}.path"), &asset.path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::write_test_zip;
    use std::sync::OnceLock;

    fn reference_pack_dir() -> &'static Path {
        static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
        DIR.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("tempdir");
            crate::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
            tmp
        })
        .path()
    }

    #[test]
    fn loads_reference_pack_assets_and_reads_declared_files() {
        let loaded = LoadedAssets::load_dir(reference_pack_dir())
            .expect("load reference assets")
            .expect("reference pack has assets");
        assert_eq!(loaded.manifest.schema_version, ASSETS_SCHEMA_VERSION);
        assert_eq!(loaded.manifest.i18n["en"][0].pack_id, "reference");
        assert_eq!(loaded.manifest.i18n["en"][0].path, "assets/i18n/en.yaml");
        assert_eq!(
            loaded.i18n["en"]["units"]["trooper"]["name"],
            Value::String("Trooper".to_owned())
        );
        assert_eq!(
            loaded.i18n["zh"]["units"]["sniper"]["name"],
            Value::String("狙击手".to_owned())
        );
        let en_bytes = loaded
            .read_file("reference", "assets/i18n/en.yaml")
            .expect("read declared i18n file");
        assert!(String::from_utf8(en_bytes).unwrap().contains("Trooper"));
        assert!(loaded.read_file("reference", "pack.yaml").is_err());
        assert!(loaded.read_file("reference", "../Cargo.toml").is_err());
    }

    #[test]
    fn composes_disjoint_assets_across_packs_and_rejects_conflicts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ext = tmp.path().join("community-units");
        fs::create_dir_all(ext.join("assets/i18n")).unwrap();
        fs::create_dir_all(ext.join("assets/icons")).unwrap();
        fs::write(
            ext.join("pack.yaml"),
            "schema_version: 3\nid: community-units\n",
        )
        .unwrap();
        fs::write(
            ext.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.yaml\nfiles:\n  hover_icon: icons/hover.png\nvisuals:\n  units:\n    hover_tank:\n      skills:\n        main:\n          vfx:\n            preset: builtin:beam\n",
        )
        .unwrap();
        fs::write(
            ext.join("assets/i18n/en.yaml"),
            "units:\n  hover_tank:\n    name: Hover Tank\n",
        )
        .unwrap();
        fs::write(ext.join("assets/icons/hover.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let loaded = LoadedAssets::load_packs(&[reference_pack_dir(), ext.as_path()])
            .expect("compose disjoint assets")
            .expect("assets present");
        assert_eq!(loaded.manifest.i18n["en"].len(), 2);
        assert_eq!(
            loaded.manifest.files["hover_icon"].pack_id,
            "community-units"
        );
        assert_eq!(
            loaded.i18n["en"]["units"]["hover_tank"]["name"],
            Value::String("Hover Tank".to_owned())
        );
        assert_eq!(
            loaded.i18n["en"]["units"]["trooper"]["name"],
            Value::String("Trooper".to_owned())
        );
        assert_eq!(
            loaded
                .read_file("community-units", "assets/icons/hover.png")
                .unwrap(),
            b"\x89PNG\r\n\x1a\n"
        );

        // Also works identically when both packs are ZIPs (disk and in-memory).
        let base_zip = tmp.path().join("base.zip");
        let ext_zip = tmp.path().join("ext.zip");
        write_test_zip(&base_zip, &[("repo-main/packs/ref", reference_pack_dir())]);
        write_test_zip(&ext_zip, &[("ext-main", &ext)]);
        let from_disk = LoadedAssets::load_packs(&[
            format!("{}#packs/ref", base_zip.display()),
            ext_zip.display().to_string(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(from_disk.manifest, loaded.manifest);
        assert_eq!(from_disk.i18n, loaded.i18n);
        assert_eq!(
            from_disk
                .read_file("community-units", "assets/icons/hover.png")
                .unwrap(),
            b"\x89PNG\r\n\x1a\n"
        );

        // Conflicting i18n leaf key fails closed naming both packs.
        fs::write(
            ext.join("assets/i18n/en.yaml"),
            "units:\n  sniper:\n    name: Hijacked Sniper\n",
        )
        .unwrap();
        let err = LoadedAssets::load_packs(&[reference_pack_dir(), ext.as_path()]).unwrap_err();
        assert!(
            err.contains("duplicate key")
                && err.contains("units.sniper.name")
                && err.contains("reference")
                && err.contains("community-units"),
            "{err}"
        );
    }

    #[test]
    fn rejects_invalid_manifest_null_patches_and_legacy_json() {
        let empty = BTreeMap::new();
        assert!(
            LoadedAssets::from_json("ref", "assets", r#"{"schema_version":99}"#, &empty).is_err()
        );
        assert!(
            LoadedAssets::from_json(
                "ref",
                "assets",
                r#"{"schema_version":1,"i18n":null}"#,
                &empty
            )
            .is_err()
        );
        assert!(
            LoadedAssets::from_json(
                "ref",
                "assets",
                r#"{"schema_version":1,"files":{"a":null}}"#,
                &empty
            )
            .is_err()
        );
        assert!(
            LoadedAssets::from_json(
                "ref",
                "assets",
                r#"{"schema_version":1,"unknown":1}"#,
                &empty
            )
            .is_err()
        );

        // Legacy assets/manifest.json rejected.
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("legacy");
        fs::create_dir_all(legacy.join("assets")).unwrap();
        fs::write(legacy.join("pack.yaml"), "schema_version: 3\nid: legacy\n").unwrap();
        fs::write(
            legacy.join("assets/manifest.json"),
            r#"{"schema_version":1}"#,
        )
        .unwrap();
        let err = LoadedAssets::load_dir(&legacy).unwrap_err();
        assert!(err.contains("manifest.json"), "{err}");
    }
}
