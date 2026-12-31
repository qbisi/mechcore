//! Thin `ModPack` asset container (`assets/manifest.yaml` and `assets/i18n/`).
//!
//! `mechcore-document` owns only container-level invariants—manifest schema
//! version, RFC 7396 overlay merging, per-layer source-pack path rebasing,
//! asset-directory containment safety, and uniform file reading across
//! directory packs and `.mpack` archives. Client-specific rendering/VFX/HUD
//! schemas live in the opaque `visuals` JSON object and are owned by host
//! clients.
//!
//! Pure simulation loading (`ModPack::load` / `ModPack::load_with_overlays`)
//! performs zero asset file I/O; hosts opt in via [`ModPack::load_assets`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(feature = "archive-memory")]
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::pack::{
    PackKind, PackManifest, PackSource, load_overlay_manifest, merge_json_patch,
    path_to_forward_slashes, validate_relative_path,
};
#[cfg(feature = "archive-memory")]
use crate::pack_archive::PackArchive;

/// Current supported `assets/manifest.yaml` schema version.
pub const ASSETS_SCHEMA_VERSION: u32 = 1;

/// Maximum uncompressed size allowed when reading a single asset file (64 MiB).
pub const MAX_ASSET_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// A resource path rebased to the declaring `ModPack` root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    /// Canonical `id` of the base pack or overlay pack that declared this path.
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

/// Thin merged `assets/manifest.yaml` container.
///
/// - `i18n`: rebased locale files (`<locale>` -> [`AssetRef`]) merged into
///   [`LoadedAssets::i18n`].
/// - `files`: generic logical-key file registry (`<key>` -> [`AssetRef`]) for
///   icons, portraits, 3D models, audio, fonts, or host data tables.
/// - `visuals`: opaque client-owned JSON object merged via RFC 7396 without
///   Rust-side rendering DSL validation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetsManifest {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, AssetRef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, AssetRef>,
    #[serde(
        default = "default_visuals_object",
        skip_serializing_if = "is_empty_json_object"
    )]
    pub visuals: Value,
}

impl AssetsManifest {
    /// Validates structural invariants of the merged manifest.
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
        for (locale, asset) in &self.i18n {
            validate_non_empty_key("i18n", locale)?;
            validate_asset_ref(&format!("i18n.{locale}"), asset)?;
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
        for (locale, asset) in &self.i18n {
            f(&format!("i18n.{locale}"), asset);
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
            .chain(self.files.values())
            .any(|asset| asset.pack_id == pack_id && asset.path == rel_path)
    }
}

/// One in-memory asset layer input for WASM / RPC / test hosts.
#[derive(Clone, Copy, Debug)]
pub struct AssetLayerInput<'a> {
    pub pack_id: &'a str,
    pub manifest_dir_rel: &'a str,
    pub manifest_json: &'a str,
    pub i18n_files: &'a BTreeMap<String, String>,
}

/// Backing storage for one pack layer so [`LoadedAssets::read_file`] works
/// uniformly across directory packs and `.mpack` archives without re-cloning
/// or re-indexing archives on every file read.
#[derive(Clone)]
enum AssetBacking {
    Dir {
        pack_root: PathBuf,
        manifest_dir: PathBuf,
    },
    #[cfg(feature = "archive-memory")]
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
            #[cfg(feature = "archive-memory")]
            Self::Archive { path, .. } => formatter
                .debug_struct("Archive")
                .field("path", path)
                .finish_non_exhaustive(),
        }
    }
}

/// Validated, RFC 7396-merged `assets/manifest.yaml` and `assets/i18n/` tables
/// loaded from a `ModPack` stack (directory, `.mpack`, or in-memory JSON).
#[derive(Clone, Debug)]
pub struct LoadedAssets {
    pub manifest: AssetsManifest,
    /// Merged localization JSON object per locale (e.g. `"en"`, `"zh"`).
    pub i18n: BTreeMap<String, Value>,
    sources: BTreeMap<String, AssetBacking>,
}

impl LoadedAssets {
    /// Loads and validates `assets/` from a single base `ModPack` directory or
    /// `.mpack` archive. Returns `Ok(None)` if `assets_manifest` is omitted.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, i18n files, or declared asset paths
    /// fail validation.
    pub fn load_dir(pack_dir: impl AsRef<Path>) -> Result<Option<Self>, String> {
        Self::load_with_overlays(pack_dir, &[] as &[&Path])
    }

    /// Loads, RFC 7396-merges, rebases, and validates `assets/` across a base
    /// `ModPack` (directory or `.mpack`) and ordered overlays.
    ///
    /// # Errors
    ///
    /// Returns an error if any manifest, i18n file, or declared asset file is
    /// missing, unsafe, or invalid.
    pub fn load_with_overlays(
        base_dir: impl AsRef<Path>,
        overlay_dirs: &[impl AsRef<Path>],
    ) -> Result<Option<Self>, String> {
        let base_source = PackSource::open(base_dir.as_ref())?;
        let mut overlay_sources = Vec::with_capacity(overlay_dirs.len());
        for overlay_dir in overlay_dirs {
            overlay_sources.push(PackSource::open(overlay_dir.as_ref())?);
        }
        let layers = collect_pack_layers(base_source, overlay_sources)?;
        Self::load_from_pack_layers(layers)
    }

    /// Loads, RFC 7396-merges, rebases, and validates `assets/` from in-memory
    /// `.mpack` byte slices (compatible with `wasm32-unknown-unknown`).
    ///
    /// # Errors
    ///
    /// Returns an error if any archive, manifest, i18n file, or declared asset
    /// file fails validation.
    #[cfg(feature = "archive-memory")]
    pub fn load_mpack_bytes(
        base_bytes: &[u8],
        overlay_bytes: &[&[u8]],
    ) -> Result<Option<Self>, String> {
        let base_source = PackSource::from_mpack_bytes("base.mpack", base_bytes.to_vec())?;
        let mut overlay_sources = Vec::with_capacity(overlay_bytes.len());
        for (idx, bytes) in overlay_bytes.iter().enumerate() {
            overlay_sources.push(PackSource::from_mpack_bytes(
                format!("overlay-{idx}.mpack"),
                (*bytes).to_vec(),
            )?);
        }
        let layers = collect_pack_layers(base_source, overlay_sources)?;
        Self::load_from_pack_layers(layers)
    }

    fn load_from_pack_layers(
        layers: Vec<(PackManifest, PackSource)>,
    ) -> Result<Option<Self>, String> {
        let mut merged_manifest = Value::Object(Map::new());
        let mut merged_i18n: BTreeMap<String, Value> = BTreeMap::new();
        let mut sources = BTreeMap::new();
        let mut any_assets = false;

        for (pack_manifest, mut source) in layers {
            let Some(manifest_rel) = pack_manifest.assets_manifest.as_deref() else {
                continue;
            };
            any_assets = true;

            let (manifest_dir, i18n_patch) = merge_source_asset_layer(
                &mut source,
                &pack_manifest.id,
                manifest_rel,
                &mut merged_manifest,
            )?;
            merge_source_i18n_layer(
                &mut source,
                &pack_manifest.id,
                manifest_rel,
                &i18n_patch,
                &mut merged_i18n,
            )?;

            let backing = match source {
                PackSource::Dir(pack_root) => AssetBacking::Dir {
                    manifest_dir: pack_root.join(&manifest_dir),
                    pack_root,
                },
                #[cfg(feature = "archive-memory")]
                PackSource::Archive(archive) => AssetBacking::Archive {
                    path: archive.path().to_path_buf(),
                    archive: Arc::new(Mutex::new(*archive)),
                },
            };
            sources.insert(pack_manifest.id, backing);
        }

        if !any_assets {
            return Ok(None);
        }

        finalize_loaded_assets(merged_manifest, merged_i18n, sources).map(Some)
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

    /// Parses, RFC 7396-merges, rebases, and validates ordered in-memory asset
    /// layers.
    ///
    /// # Errors
    ///
    /// Returns an error if `layers` is empty or any layer fails validation.
    pub fn from_json_layers(layers: &[AssetLayerInput<'_>]) -> Result<Self, String> {
        if layers.is_empty() {
            return Err("from_json_layers requires at least one asset layer".to_owned());
        }
        let mut merged_manifest = Value::Object(Map::new());
        let mut merged_i18n: BTreeMap<String, Value> = BTreeMap::new();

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
            let i18n_patch = merge_asset_layer(
                None,
                layer.pack_id,
                &manifest_dir,
                raw_value,
                &mut merged_manifest,
            )?;
            merge_in_memory_i18n_layer(
                layer.pack_id,
                &i18n_patch,
                layer.i18n_files,
                &mut merged_i18n,
            )?;
        }

        finalize_loaded_assets(merged_manifest, merged_i18n, BTreeMap::new())
    }

    /// Returns `true` if `(pack_id, rel_path)` is explicitly declared in this
    /// manifest's `i18n` or `files` map.
    #[must_use]
    pub fn is_declared(&self, pack_id: &str, rel_path: &str) -> bool {
        self.manifest.is_declared(pack_id, rel_path)
    }

    /// Safely reads the raw bytes of a declared asset file `(pack_id, rel_path)`
    /// from its declaring pack (directory, disk `.mpack`, or in-memory `.mpack`).
    ///
    /// Enforces path validation, manifest allowlisting (`i18n` or `files`),
    /// canonical asset-directory containment, and [`MAX_ASSET_FILE_BYTES`].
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
            #[cfg(feature = "archive-memory")]
            AssetBacking::Archive { path, archive } => {
                let mut guard = archive
                    .lock()
                    .map_err(|_| format!("archive handle poisoned for {}", path.display()))?;
                guard.read_bytes(Path::new(clean_path), MAX_ASSET_FILE_BYTES)
            }
        }
    }
}

/// Validates a single pack or overlay source's optional `assets_manifest`
/// without requiring a base pack (used by `.mpack` bundling and inspection).
#[cfg(feature = "archive")]
pub(crate) fn validate_single_source_assets(
    source: &mut PackSource,
    pack_manifest: &PackManifest,
) -> Result<bool, String> {
    let Some(manifest_rel) = pack_manifest.assets_manifest.as_deref() else {
        return Ok(false);
    };
    let mut merged_manifest = Value::Object(Map::new());
    let mut merged_i18n = BTreeMap::new();
    let (_, i18n_patch) = merge_source_asset_layer(
        source,
        &pack_manifest.id,
        manifest_rel,
        &mut merged_manifest,
    )?;
    merge_source_i18n_layer(
        source,
        &pack_manifest.id,
        manifest_rel,
        &i18n_patch,
        &mut merged_i18n,
    )?;
    let _ = finalize_loaded_assets(merged_manifest, merged_i18n, BTreeMap::new())?;
    Ok(true)
}

fn finalize_loaded_assets(
    merged_manifest: Value,
    merged_i18n: BTreeMap<String, Value>,
    sources: BTreeMap<String, AssetBacking>,
) -> Result<LoadedAssets, String> {
    let manifest: AssetsManifest = serde_json::from_value(merged_manifest)
        .map_err(|error| format!("invalid merged assets manifest: {error}"))?;
    manifest.validate()?;

    let mut i18n = BTreeMap::new();
    for (locale, value) in merged_i18n {
        if !value.is_object() {
            return Err(format!("i18n.{locale}: expected JSON object"));
        }
        i18n.insert(locale, value);
    }

    Ok(LoadedAssets {
        manifest,
        i18n,
        sources,
    })
}

fn collect_pack_layers(
    mut base_source: PackSource,
    overlay_sources: Vec<PackSource>,
) -> Result<Vec<(PackManifest, PackSource)>, String> {
    let base_manifest = PackManifest::from_source(&mut base_source)?;
    if base_manifest.kind != PackKind::Pack {
        return Err(format!(
            "{}: expected base pack (`kind: \"pack\"`), found `kind: \"overlay\"`",
            base_source.path().display()
        ));
    }

    let mut seen_ids = BTreeSet::new();
    seen_ids.insert(base_manifest.id.clone());
    let mut layers = Vec::with_capacity(1 + overlay_sources.len());
    let base_id = base_manifest.id.clone();
    layers.push((base_manifest, base_source));

    for mut overlay_source in overlay_sources {
        let overlay_manifest = load_overlay_manifest(&mut overlay_source, &base_id, &mut seen_ids)?;
        layers.push((overlay_manifest, overlay_source));
    }
    Ok(layers)
}

enum I18nPatch {
    ClearAll,
    Entries(BTreeMap<String, Option<String>>),
}

fn merge_source_asset_layer(
    source: &mut PackSource,
    pack_id: &str,
    manifest_rel: &str,
    merged_manifest: &mut Value,
) -> Result<(PathBuf, I18nPatch), String> {
    validate_relative_path("assets_manifest", manifest_rel)?;
    let manifest_path =
        resolve_contained_file(source, Path::new(""), manifest_rel, "assets_manifest")?;
    if manifest_path.extension().and_then(|ext| ext.to_str()) != Some("yaml") {
        return Err(format!(
            "pack {pack_id:?}: assets manifest {} must use lowercase `.yaml` suffix",
            manifest_path.display()
        ));
    }
    let raw_text = source.read_text(&manifest_path)?;
    let label = format!("{} ({})", manifest_path.display(), source.path().display());
    let raw_value = crate::yaml::parse_str(&label, &raw_text)?;
    let manifest_dir = manifest_path
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let i18n_patch = merge_asset_layer(
        Some(source),
        pack_id,
        &manifest_dir,
        raw_value,
        merged_manifest,
    )?;
    Ok((manifest_dir, i18n_patch))
}

fn merge_asset_layer(
    source: Option<&PackSource>,
    pack_id: &str,
    manifest_dir: &Path,
    mut raw_value: Value,
    merged_manifest: &mut Value,
) -> Result<I18nPatch, String> {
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

    if let Some(visuals) = root_obj.get("visuals")
        && !visuals.is_object()
        && !visuals.is_null()
    {
        return Err(format!(
            "pack {pack_id:?}: assets manifest `visuals` must be a JSON object or null"
        ));
    }

    let i18n_patch = if let Some(i18n_val) = root_obj.get_mut("i18n") {
        if i18n_val.is_null() {
            I18nPatch::ClearAll
        } else {
            let Some(i18n_obj) = i18n_val.as_object_mut() else {
                return Err(format!(
                    "pack {pack_id:?}: assets manifest `i18n` must be a JSON object or null"
                ));
            };
            let mut raw_i18n_paths = BTreeMap::new();
            for (locale, slot) in i18n_obj.iter_mut() {
                validate_non_empty_key("i18n", locale)?;
                if slot.is_null() {
                    raw_i18n_paths.insert(locale.clone(), None);
                    continue;
                }
                let Some(rel) = slot.as_str() else {
                    return Err(format!(
                        "pack {pack_id:?}: i18n.{locale} must be a relative path string or null"
                    ));
                };
                raw_i18n_paths.insert(locale.clone(), Some(rel.to_owned()));
                *slot = rebase_path_value(
                    source,
                    pack_id,
                    manifest_dir,
                    rel,
                    &format!("i18n.{locale}"),
                )?;
            }
            I18nPatch::Entries(raw_i18n_paths)
        }
    } else {
        I18nPatch::Entries(BTreeMap::new())
    };

    if let Some(files_val) = root_obj.get_mut("files")
        && !files_val.is_null()
    {
        let Some(files_obj) = files_val.as_object_mut() else {
            return Err(format!(
                "pack {pack_id:?}: assets manifest `files` must be a JSON object or null"
            ));
        };
        for (key, slot) in files_obj.iter_mut() {
            validate_non_empty_key("files", key)?;
            if slot.is_null() {
                continue;
            }
            let Some(rel) = slot.as_str() else {
                return Err(format!(
                    "pack {pack_id:?}: files.{key} must be a relative path string or null"
                ));
            };
            *slot = rebase_path_value(source, pack_id, manifest_dir, rel, &format!("files.{key}"))?;
        }
    }

    merge_json_patch(merged_manifest, raw_value);
    Ok(i18n_patch)
}

fn rebase_path_value(
    source: Option<&PackSource>,
    pack_id: &str,
    manifest_dir: &Path,
    raw_rel: &str,
    field: &str,
) -> Result<Value, String> {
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
    Ok(json!({
        "pack_id": pack_id,
        "path": path_str,
    }))
}

fn merge_source_i18n_layer(
    source: &mut PackSource,
    pack_id: &str,
    manifest_rel: &str,
    i18n_patch: &I18nPatch,
    merged_i18n: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    let raw_i18n_paths = match i18n_patch {
        I18nPatch::ClearAll => {
            merged_i18n.clear();
            return Ok(());
        }
        I18nPatch::Entries(entries) => entries,
    };
    let manifest_dir = Path::new(manifest_rel)
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    for (locale, maybe_rel) in raw_i18n_paths {
        let Some(rel) = maybe_rel else {
            merged_i18n.remove(locale);
            continue;
        };
        let path = resolve_contained_file(source, &manifest_dir, rel, &format!("i18n.{locale}"))?;
        if path.extension().and_then(|ext| ext.to_str()) != Some("yaml") {
            return Err(format!(
                "pack {pack_id:?}: i18n file {} must use lowercase `.yaml` suffix",
                path.display()
            ));
        }
        let text = source.read_text(&path)?;
        let label = format!("{} ({})", path.display(), source.path().display());
        let parsed = crate::yaml::parse_str(&label, &text)?;
        merge_locale_value(pack_id, locale, parsed, merged_i18n)?;
    }
    Ok(())
}

fn merge_in_memory_i18n_layer(
    pack_id: &str,
    i18n_patch: &I18nPatch,
    i18n_files: &BTreeMap<String, String>,
    merged_i18n: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    let raw_i18n_paths = match i18n_patch {
        I18nPatch::ClearAll => {
            merged_i18n.clear();
            return Ok(());
        }
        I18nPatch::Entries(entries) => entries,
    };
    for (locale, maybe_rel) in raw_i18n_paths {
        if maybe_rel.is_none() {
            merged_i18n.remove(locale);
            continue;
        }
        let text = i18n_files.get(locale).ok_or_else(|| {
            format!("pack {pack_id:?}: missing in-memory i18n payload for locale {locale:?}")
        })?;
        let parsed: Value = serde_json::from_str(text)
            .map_err(|error| format!("pack {pack_id:?}: invalid i18n.{locale} JSON: {error}"))?;
        merge_locale_value(pack_id, locale, parsed, merged_i18n)?;
    }
    Ok(())
}

fn merge_locale_value(
    pack_id: &str,
    locale: &str,
    parsed: Value,
    merged_i18n: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    if !parsed.is_object() {
        return Err(format!(
            "pack {pack_id:?}: i18n.{locale} must be a JSON object"
        ));
    }
    let target = merged_i18n
        .entry(locale.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    merge_json_patch(target, parsed);
    Ok(())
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
            let rel_from_root = canonical_file
                .strip_prefix(&canonical_root)
                .map_err(|error| format!("{field}: cannot rebase path: {error}"))?;
            Ok(rel_from_root.to_path_buf())
        }
        #[cfg(feature = "archive-memory")]
        PackSource::Archive(archive) => {
            if !archive.has_file(&joined) {
                return Err(format!(
                    "{field}: referenced asset file {} is missing in archive {}",
                    joined.display(),
                    archive.path().display()
                ));
            }
            Ok(joined)
        }
    }
}

fn normalize_manifest_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(PathBuf::new());
    }
    validate_relative_path("manifest_dir_rel", trimmed)?;
    Ok(PathBuf::from(trimmed))
}

fn validate_non_empty_key(section: &str, key: &str) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err(format!("{section}: key must not be empty"));
    }
    Ok(())
}

fn validate_asset_ref(context: &str, asset: &AssetRef) -> Result<(), String> {
    if asset.pack_id.trim().is_empty() {
        return Err(format!("{context}: asset pack_id must not be empty"));
    }
    validate_relative_path(context, &asset.path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_pack_dir() -> &'static Path {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("tempdir");
            crate::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
            tmp
        })
        .path()
    }

    #[test]
    fn loads_reference_pack_thin_assets_and_reads_declared_file() {
        let loaded = LoadedAssets::load_dir(reference_pack_dir())
            .expect("load reference assets")
            .expect("reference pack declares assets");
        assert_eq!(loaded.manifest.schema_version, ASSETS_SCHEMA_VERSION);
        assert_eq!(loaded.i18n["en"]["units"]["sniper"]["name"], "Sniper");
        assert_eq!(loaded.i18n["zh"]["units"]["sniper"]["name"], "狙击手");
        assert_eq!(
            loaded.manifest.visuals["units"]["sniper"]["skills"]["main"]["vfx"]["preset"],
            "builtin:beam"
        );

        let en_bytes = loaded
            .read_file("reference", "assets/i18n/en.yaml")
            .expect("read declared i18n file");
        assert!(String::from_utf8(en_bytes).unwrap().contains("Sniper"));

        // Undeclared files such as pack.yaml must be refused.
        assert!(loaded.read_file("reference", "pack.yaml").is_err());
        assert!(loaded.read_file("reference", "../Cargo.toml").is_err());
    }

    #[test]
    fn overlays_merge_i18n_files_and_visuals_with_rebasing_and_null_deletion() {
        let tmp = tempfile::tempdir().unwrap();
        let overlay = tmp.path().join("skin");
        fs::create_dir_all(overlay.join("assets/icons")).unwrap();
        fs::create_dir_all(overlay.join("assets/i18n")).unwrap();
        fs::write(
            overlay.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: skin-overlay\nversion: \"1.0.0\"\nextends: reference\nassets_manifest: assets/manifest.yaml\n",
        )
        .unwrap();
        fs::write(
            overlay.join("assets/icons/sniper.png"),
            b"\x89PNG\r\n\x1a\n",
        )
        .unwrap();
        fs::write(
            overlay.join("assets/i18n/en.yaml"),
            "units:\n  sniper:\n    name: Rail Sniper\n  trooper:\n    name: null\n",
        )
        .unwrap();
        fs::write(
            overlay.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.yaml\nfiles:\n  units.sniper.portrait: icons/sniper.png\nvisuals:\n  units:\n    sniper:\n      skills:\n        main:\n          vfx:\n            preset: \"custom:skin/rail\"\n            fallback: \"builtin:beam\"\n            params:\n              fade_s: null\n",
        )
        .unwrap();

        let loaded = LoadedAssets::load_with_overlays(reference_pack_dir(), &[&overlay])
            .expect("load with overlay")
            .expect("assets present");
        let portrait = &loaded.manifest.files["units.sniper.portrait"];
        assert_eq!(portrait.pack_id, "skin-overlay");
        assert_eq!(portrait.path, "assets/icons/sniper.png");
        assert_eq!(
            loaded
                .read_file("skin-overlay", "assets/icons/sniper.png")
                .unwrap(),
            b"\x89PNG\r\n\x1a\n"
        );
        assert_eq!(loaded.i18n["en"]["units"]["sniper"]["name"], "Rail Sniper");
        assert!(loaded.i18n["en"]["units"]["trooper"].get("name").is_none());
        assert_eq!(loaded.i18n["en"]["units"]["brawler"]["name"], "Brawler");
        assert_eq!(loaded.i18n["zh"]["units"]["sniper"]["name"], "狙击手");
        assert_eq!(
            loaded.manifest.visuals["units"]["sniper"]["skills"]["main"]["vfx"]["preset"],
            "custom:skin/rail"
        );
        assert!(
            loaded.manifest.visuals["units"]["sniper"]["skills"]["main"]["vfx"]["params"]
                .get("fade_s")
                .is_none()
        );
    }

    #[cfg(feature = "archive")]
    #[test]
    fn reads_binary_asset_files_from_disk_and_in_memory_mpack_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let overlay = tmp.path().join("skin");
        fs::create_dir_all(overlay.join("assets/icons")).unwrap();
        fs::write(
            overlay.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: mpack-skin\nversion: \"1.0.0\"\nextends: reference\nassets_manifest: assets/manifest.yaml\n",
        )
        .unwrap();
        let png = b"\x89PNG\r\n\x1a\nfake-png-payload";
        fs::write(overlay.join("assets/icons/sniper.png"), png).unwrap();
        fs::write(
            overlay.join("assets/manifest.yaml"),
            "schema_version: 1\nfiles:\n  units.sniper.icon: icons/sniper.png\n",
        )
        .unwrap();

        let base_mpack = tmp.path().join("reference.mpack");
        let ov_mpack = tmp.path().join("skin.mpack");
        crate::pack_archive::bundle_pack_dir(reference_pack_dir(), &base_mpack, false).unwrap();
        crate::pack_archive::bundle_pack_dir(&overlay, &ov_mpack, false).unwrap();

        // 1. Disk .mpack archive read_file (repeated reads reuse indexed archive handle).
        let from_disk = LoadedAssets::load_with_overlays(&base_mpack, &[&ov_mpack])
            .unwrap()
            .unwrap();
        assert_eq!(
            from_disk
                .read_file("mpack-skin", "assets/icons/sniper.png")
                .unwrap(),
            png
        );
        assert_eq!(
            from_disk
                .read_file("mpack-skin", "assets/icons/sniper.png")
                .unwrap(),
            png
        );
        assert!(from_disk.read_file("mpack-skin", "pack.yaml").is_err());

        // 2. In-memory .mpack bytes read_file (WASM path).
        let base_bytes = fs::read(&base_mpack).unwrap();
        let ov_bytes = fs::read(&ov_mpack).unwrap();
        let from_mem = LoadedAssets::load_mpack_bytes(&base_bytes, &[&ov_bytes])
            .unwrap()
            .unwrap();
        assert_eq!(
            from_mem
                .read_file("mpack-skin", "assets/icons/sniper.png")
                .unwrap(),
            png
        );
        assert_eq!(from_mem.i18n["zh"]["units"]["sniper"]["name"], "狙击手");
    }

    #[test]
    fn rejects_unknown_top_level_fields_non_object_visuals_and_missing_overlay_version() {
        let empty = BTreeMap::new();
        assert!(
            LoadedAssets::from_json(
                "ref",
                "assets",
                r#"{"schema_version":1,"unknown_field":{}}"#,
                &empty
            )
            .is_err()
        );
        assert!(
            LoadedAssets::from_json(
                "ref",
                "assets",
                r#"{"schema_version":1,"visuals":["bad"]}"#,
                &empty
            )
            .is_err()
        );
        assert!(
            LoadedAssets::from_json("ref", "assets", r#"{"schema_version":99}"#, &empty).is_err()
        );

        let mut base_i18n = BTreeMap::new();
        base_i18n.insert(
            "en".to_owned(),
            r#"{"units":{"sniper":{"name":"Sniper"}}}"#.to_owned(),
        );
        assert!(
            LoadedAssets::from_json_layers(&[
                AssetLayerInput {
                    pack_id: "base",
                    manifest_dir_rel: "assets",
                    manifest_json: r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"}}"#,
                    i18n_files: &base_i18n,
                },
                AssetLayerInput {
                    pack_id: "ov",
                    manifest_dir_rel: "assets",
                    manifest_json: r#"{"visuals":{}}"#,
                    i18n_files: &empty,
                },
            ])
            .is_err()
        );
    }

    #[test]
    fn supports_whole_map_null_deletion_and_strips_nulls_in_new_locales() {
        let mut base_i18n = BTreeMap::new();
        base_i18n.insert(
            "en".to_owned(),
            r#"{"units":{"sniper":{"name":"Sniper"}}}"#.to_owned(),
        );
        let mut ov_i18n = BTreeMap::new();
        ov_i18n.insert(
            "ja".to_owned(),
            r#"{"units":{"sniper":{"name":"スナイパー","obsolete":null}}}"#.to_owned(),
        );
        let empty = BTreeMap::new();

        // 1. New locale applies RFC 7396 merge-patch against empty object -> strips nested null.
        let with_new = LoadedAssets::from_json_layers(&[
            AssetLayerInput {
                pack_id: "base",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"},"files":{"a":"a.png"}}"#,
                i18n_files: &base_i18n,
            },
            AssetLayerInput {
                pack_id: "ov",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"i18n":{"ja":"i18n/ja.json"}}"#,
                i18n_files: &ov_i18n,
            },
        ])
        .unwrap();
        assert!(
            with_new.i18n["ja"]["units"]["sniper"]
                .get("obsolete")
                .is_none()
        );

        // 2. Whole-map `null` deletion clears both manifest map and merged i18n tables.
        let cleared = LoadedAssets::from_json_layers(&[
            AssetLayerInput {
                pack_id: "base",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"},"files":{"a":"a.png"}}"#,
                i18n_files: &base_i18n,
            },
            AssetLayerInput {
                pack_id: "ov",
                manifest_dir_rel: "assets",
                manifest_json: r#"{"schema_version":1,"i18n":null,"files":null}"#,
                i18n_files: &empty,
            },
        ])
        .unwrap();
        assert_eq!(cleared.manifest.i18n, BTreeMap::new());
        assert_eq!(cleared.manifest.files, BTreeMap::new());
        assert_eq!(cleared.i18n, BTreeMap::new());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escaping_assets_directory_into_pack_root() {
        let tmp = tempfile::tempdir().unwrap();
        let overlay = tmp.path().join("sneaky");
        fs::create_dir_all(overlay.join("assets/icons")).unwrap();
        fs::write(
            overlay.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: sneaky\nversion: \"1.0.0\"\nextends: reference\nassets_manifest: assets/manifest.yaml\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            overlay.join("pack.yaml"),
            overlay.join("assets/icons/leak.yaml"),
        )
        .unwrap();
        fs::write(
            overlay.join("assets/manifest.yaml"),
            "schema_version: 1\nfiles:\n  leak: icons/leak.yaml\n",
        )
        .unwrap();

        let err = LoadedAssets::load_with_overlays(reference_pack_dir(), &[&overlay]).unwrap_err();
        assert!(err.contains("escapes asset boundary"), "{err}");
    }

    #[test]
    fn universal_overlay_omitting_extends_loads_and_mismatched_extends_fails() {
        let tmp = tempfile::tempdir().unwrap();

        let universal = tmp.path().join("universal_skin");
        fs::create_dir_all(universal.join("assets/i18n")).unwrap();
        fs::write(
            universal.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: universal-skin\nversion: \"1.0.0\"\nassets_manifest: assets/manifest.yaml\n",
        )
        .unwrap();
        fs::write(
            universal.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.yaml\n",
        )
        .unwrap();
        fs::write(
            universal.join("assets/i18n/en.yaml"),
            "units:\n  sniper:\n    name: Universal Sniper\n",
        )
        .unwrap();

        let loaded = LoadedAssets::load_with_overlays(reference_pack_dir(), &[&universal])
            .expect("universal overlay without extends should be accepted")
            .expect("assets present");
        assert_eq!(
            loaded.i18n["en"]["units"]["sniper"]["name"],
            "Universal Sniper"
        );
        assert_eq!(loaded.manifest.i18n["en"].pack_id, "universal-skin");

        let mismatched = tmp.path().join("mismatched_skin");
        fs::create_dir_all(mismatched.join("assets/i18n")).unwrap();
        fs::write(
            mismatched.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: mismatched-skin\nversion: \"1.0.0\"\nextends: other-pack\nassets_manifest: assets/manifest.yaml\n",
        )
        .unwrap();
        fs::write(
            mismatched.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.yaml\n",
        )
        .unwrap();
        fs::write(mismatched.join("assets/i18n/en.yaml"), "{}\n").unwrap();

        let err =
            LoadedAssets::load_with_overlays(reference_pack_dir(), &[&mismatched]).unwrap_err();
        assert!(err.contains("extends"), "{err}");

        // Legacy `.json` asset manifest or i18n source files fail closed.
        let legacy_json = tmp.path().join("legacy_asset_json");
        fs::create_dir_all(legacy_json.join("assets/i18n")).unwrap();
        fs::write(
            legacy_json.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: legacy-asset-json\nversion: \"1.0.0\"\nassets_manifest: assets/manifest.json\n",
        )
        .unwrap();
        fs::write(
            legacy_json.join("assets/manifest.json"),
            r#"{"schema_version":1}"#,
        )
        .unwrap();
        assert!(
            LoadedAssets::load_with_overlays(reference_pack_dir(), &[&legacy_json])
                .unwrap_err()
                .contains(".yaml")
        );

        let legacy_i18n = tmp.path().join("legacy_i18n_json");
        fs::create_dir_all(legacy_i18n.join("assets/i18n")).unwrap();
        fs::write(
            legacy_i18n.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: legacy-i18n-json\nversion: \"1.0.0\"\nassets_manifest: assets/manifest.yaml\n",
        )
        .unwrap();
        fs::write(
            legacy_i18n.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.json\n",
        )
        .unwrap();
        fs::write(legacy_i18n.join("assets/i18n/en.json"), "{}").unwrap();
        assert!(
            LoadedAssets::load_with_overlays(reference_pack_dir(), &[&legacy_i18n])
                .unwrap_err()
                .contains(".yaml")
        );
    }
}
