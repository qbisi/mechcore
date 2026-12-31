//! `.mpack` single-file ZIP archive reader, deterministic bundler, and safe
//! extractor.
//!
//! Implements the `.mpack` container and safety limits specified in
//! `docs/spec/modpack/pack.md`.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "archive")]
use std::fs;
use std::fs::File;
#[cfg(feature = "archive")]
use std::io::Write;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

#[cfg(feature = "archive")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "archive")]
use sha2::{Digest, Sha256};
use zip::ZipArchive;
#[cfg(feature = "archive")]
use zip::write::SimpleFileOptions;
#[cfg(feature = "archive")]
use zip::{CompressionMethod, DateTime, ZipWriter};

#[cfg(feature = "archive")]
use crate::assets::validate_single_source_assets;
use crate::pack::path_to_forward_slashes;
#[cfg(feature = "archive")]
use crate::pack::{
    ModPack, PackKind, PackManifest, PackSource, ensure_overlay_non_empty,
    load_optional_compat_value, load_overlay_rules_value,
};
#[cfg(feature = "archive")]
use crate::pack_rules::{ResolvedIds, derive_semantic_bindings};

/// Maximum number of entries admitted inside a `.mpack` archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;

/// Maximum total uncompressed payload bytes admitted across a `.mpack` archive
/// (128 MiB).
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum uncompressed bytes admitted for a single JSON/text file read from a
/// `.mpack` archive (32 MiB).
pub const MAX_JSON_ENTRY_BYTES: u64 = 32 * 1024 * 1024;

/// Structured validation summary returned by [`inspect_pack`].
#[cfg(feature = "archive")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInspection {
    pub id: String,
    pub version: String,
    pub kind: PackKind,
    pub compat_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub has_data: bool,
    pub has_compat: bool,
    pub has_assets: bool,
    pub file_count: usize,
}

/// Structured output returned by [`bundle_pack_dir`].
#[cfg(feature = "archive")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleReport {
    pub output: PathBuf,
    pub id: String,
    pub version: String,
    pub kind: PackKind,
    pub compat_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub sha256: String,
    pub size_bytes: u64,
    pub file_count: usize,
}

enum ArchiveStream {
    File(File),
    Memory(Cursor<Vec<u8>>),
}

impl Read for ArchiveStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
        }
    }
}

impl Seek for ArchiveStream {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(pos),
            Self::Memory(cursor) => cursor.seek(pos),
        }
    }
}

/// Indexed, path-validated read handle over a `.mpack` ZIP archive (disk file
/// or in-memory byte buffer).
pub(crate) struct PackArchive {
    path: PathBuf,
    archive: ZipArchive<ArchiveStream>,
    files: BTreeMap<String, usize>,
    dirs: BTreeSet<String>,
}

impl PackArchive {
    /// Opens and validates the entry index of an on-disk `.mpack` archive.
    pub(crate) fn open(path: PathBuf) -> Result<Self, String> {
        let file = File::open(&path)
            .map_err(|error| format!("cannot open archive {}: {error}", path.display()))?;
        Self::from_stream(path, ArchiveStream::File(file))
    }

    /// Opens and validates the entry index of an in-memory `.mpack` archive.
    pub(crate) fn from_bytes(label: PathBuf, bytes: Vec<u8>) -> Result<Self, String> {
        Self::from_stream(label, ArchiveStream::Memory(Cursor::new(bytes)))
    }

    fn from_stream(path: PathBuf, stream: ArchiveStream) -> Result<Self, String> {
        let mut archive = ZipArchive::new(stream)
            .map_err(|error| format!("invalid .mpack archive {}: {error}", path.display()))?;

        let entry_count = archive.len();
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(format!(
                "{}: archive has {entry_count} entries, exceeding limit {MAX_ARCHIVE_ENTRIES}",
                path.display()
            ));
        }

        let mut files = BTreeMap::new();
        let mut dirs = BTreeSet::new();
        let mut declared_total: u64 = 0;

        for index in 0..entry_count {
            let entry = archive.by_index(index).map_err(|error| {
                format!(
                    "{}: cannot inspect archive entry #{index}: {error}",
                    path.display()
                )
            })?;
            let is_symlink = entry.is_symlink()
                || entry
                    .unix_mode()
                    .is_some_and(|mode| (mode & 0o170_000) == 0o120_000);
            let raw_name = entry
                .name()
                .map_err(|error| {
                    format!(
                        "{}: archive entry #{index} has invalid name: {error}",
                        path.display()
                    )
                })?
                .into_owned();
            if is_symlink {
                return Err(format!(
                    "{}: archive entry {raw_name:?} is a symlink (symlinks are forbidden)",
                    path.display()
                ));
            }
            let is_dir = entry.is_dir();
            let size = entry.size();
            drop(entry);

            let normalized = validate_archive_entry_path(&raw_name, is_dir)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if is_dir {
                if !normalized.is_empty() {
                    insert_dir_ancestors(&mut dirs, &normalized);
                }
                continue;
            }
            declared_total = declared_total.saturating_add(size);
            if declared_total > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
                return Err(format!(
                    "{}: declared uncompressed archive size exceeds limit ({MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes)",
                    path.display()
                ));
            }
            if files.insert(normalized.clone(), index).is_some() {
                return Err(format!(
                    "{}: duplicate normalized archive entry {normalized:?}",
                    path.display()
                ));
            }
            if let Some(parent) = Path::new(&normalized).parent()
                && !parent.as_os_str().is_empty()
            {
                let parent_str = path_to_forward_slashes(parent)?;
                insert_dir_ancestors(&mut dirs, &parent_str);
            }
        }

        if files.contains_key("pack.json") {
            return Err(format!(
                "{}: obsolete `pack.json` in .mpack archive is not supported; use top-level `pack.yaml`",
                path.display()
            ));
        }
        if !files.contains_key("pack.yaml") {
            return Err(format!(
                "{}: missing top-level `pack.yaml` in .mpack archive (nested wrapper directories are not allowed)",
                path.display()
            ));
        }

        Ok(Self {
            path,
            archive,
            files,
            dirs,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(feature = "archive")]
    pub(crate) fn file_count(&self) -> usize {
        self.files.len()
    }

    pub(crate) fn has_file(&self, rel_path: &Path) -> bool {
        normalize_lookup_path(rel_path).is_some_and(|key| self.files.contains_key(&key))
    }

    pub(crate) fn has_dir(&self, rel_path: &Path) -> bool {
        normalize_lookup_path(rel_path).is_some_and(|key| self.dirs.contains(&key))
    }

    pub(crate) fn list_subdirs(&self, rel_dir: &Path) -> Result<Vec<String>, String> {
        let key = normalize_lookup_path(rel_dir).ok_or_else(|| {
            format!(
                "{}: invalid relative directory {}",
                self.path.display(),
                rel_dir.display()
            )
        })?;
        let prefix = format!("{key}/");
        let dirs = self
            .dirs
            .iter()
            .filter_map(|entry| {
                let rest = entry.strip_prefix(&prefix)?;
                if !rest.is_empty() && !rest.contains('/') {
                    Some(rest.to_owned())
                } else {
                    None
                }
            })
            .collect();
        Ok(dirs)
    }

    pub(crate) fn list_files(
        &self,
        rel_dir: &Path,
        extension: Option<&str>,
    ) -> Result<Vec<PathBuf>, String> {
        let key = normalize_lookup_path(rel_dir).ok_or_else(|| {
            format!(
                "{}: invalid relative directory {}",
                self.path.display(),
                rel_dir.display()
            )
        })?;
        let prefix = format!("{key}/");
        let files = self
            .files
            .keys()
            .filter_map(|entry| {
                let rest = entry.strip_prefix(&prefix)?;
                if !rest.contains('/')
                    && extension.is_none_or(|ext| {
                        Path::new(rest)
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
                    })
                {
                    Some(PathBuf::from(entry))
                } else {
                    None
                }
            })
            .collect();
        Ok(files)
    }

    pub(crate) fn read_bytes(
        &mut self,
        rel_path: &Path,
        max_bytes: u64,
    ) -> Result<Vec<u8>, String> {
        let key = normalize_lookup_path(rel_path).ok_or_else(|| {
            format!(
                "{}: invalid relative path {}",
                self.path.display(),
                rel_path.display()
            )
        })?;
        let Some(&index) = self.files.get(&key) else {
            return Err(format!(
                "cannot read {} in {}: entry not found",
                key,
                self.path.display()
            ));
        };
        let entry = self
            .archive
            .by_index(index)
            .map_err(|error| format!("cannot read {key} in {}: {error}", self.path.display()))?;
        let mut bytes = Vec::new();
        entry
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {key} in {}: {error}", self.path.display()))?;
        if bytes.len() as u64 > max_bytes {
            return Err(format!(
                "{}: archive entry {key:?} exceeds maximum entry size ({max_bytes} bytes)",
                self.path.display()
            ));
        }
        Ok(bytes)
    }

    pub(crate) fn read_text(&mut self, rel_path: &Path) -> Result<String, String> {
        let bytes = self.read_bytes(rel_path, MAX_JSON_ENTRY_BYTES)?;
        String::from_utf8(bytes).map_err(|error| {
            format!(
                "{}: archive entry {:?} is not valid UTF-8: {error}",
                self.path.display(),
                rel_path.display()
            )
        })
    }
}

/// Validates a base pack or overlay (directory or `.mpack` archive) and returns
/// its structured metadata and compiled rule fingerprint (for base packs).
///
/// # Errors
///
/// Returns an error if the manifest, shards, compatibility files, rule
/// validation (base packs), or declared asset manifest fail validation.
#[cfg(feature = "archive")]
pub fn inspect_pack(path: impl AsRef<Path>) -> Result<PackInspection, String> {
    inspect_pack_with(path, |_| Ok(()))
}

/// Validates a base pack or overlay (directory or `.mpack` archive), running
/// `validate_base` on the loaded base [`ModPack`] before returning its
/// structured metadata and compiled rule fingerprint.
///
/// # Errors
///
/// Returns an error if the manifest, shards, compatibility files, rule
/// validation, `validate_base`, or declared asset manifest fail validation.
#[cfg(feature = "archive")]
pub fn inspect_pack_with(
    path: impl AsRef<Path>,
    validate_base: impl FnOnce(&ModPack) -> Result<(), String>,
) -> Result<PackInspection, String> {
    let mut source = PackSource::open(path.as_ref())?;
    let manifest = PackManifest::from_source(&mut source)?;
    let file_count = source.file_count()?;

    match manifest.kind {
        PackKind::Pack => {
            let loaded = ModPack::load(source.path())?;
            let ids = ResolvedIds::resolve(&loaded.rules, loaded.native_ids.as_deref())?;
            let _ = derive_semantic_bindings(&loaded.rules, &ids);
            validate_base(&loaded)?;
            let has_assets = loaded.load_assets()?.is_some();
            let has_compat = load_optional_compat_value(&mut source, &manifest, "aliases")?
                .is_some()
                || load_optional_compat_value(&mut source, &manifest, "native_ids")?.is_some();
            let compat_build = loaded.manifest.effective_compat_build().to_owned();
            Ok(PackInspection {
                id: loaded.manifest.id,
                version: loaded.manifest.version,
                kind: loaded.manifest.kind,
                compat_build,
                extends: loaded.manifest.extends,
                capabilities: loaded.manifest.capabilities,
                fingerprint: Some(loaded.fingerprint),
                has_data: true,
                has_compat,
                has_assets,
                file_count,
            })
        }
        PackKind::Overlay => {
            ensure_overlay_non_empty(&source, &manifest)?;
            let has_data = load_overlay_rules_value(&mut source, &manifest)?.is_some();
            let has_compat = load_optional_compat_value(&mut source, &manifest, "aliases")?
                .is_some()
                || load_optional_compat_value(&mut source, &manifest, "native_ids")?.is_some();
            let has_assets = validate_single_source_assets(&mut source, &manifest)?;
            let compat_build = manifest.effective_compat_build().to_owned();
            Ok(PackInspection {
                id: manifest.id,
                version: manifest.version,
                kind: manifest.kind,
                compat_build,
                extends: manifest.extends,
                capabilities: manifest.capabilities,
                fingerprint: None,
                has_data,
                has_compat,
                has_assets,
                file_count,
            })
        }
    }
}

/// Validates a `ModPack` directory and deterministically bundles it into a
/// `.mpack` ZIP archive at `out_path`.
///
/// # Errors
///
/// Returns an error if `dir` is not a valid pack directory, `out_path` already
/// exists without `force`, any pack/asset validation fails, a symlink is
/// encountered, archive limits are exceeded, or writing fails.
#[cfg(feature = "archive")]
pub fn bundle_pack_dir(
    dir: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    force: bool,
) -> Result<BundleReport, String> {
    bundle_pack_dir_with(dir, out_path, force, |_| Ok(()))
}

/// Validates a `ModPack` directory (running `validate_base` on base packs) and
/// deterministically bundles it into a `.mpack` ZIP archive at `out_path`.
///
/// # Errors
///
/// Returns an error if `dir` is not a valid pack directory, `out_path` already
/// exists without `force`, any pack/asset/`validate_base` check fails, a
/// symlink is encountered, archive limits are exceeded, or writing fails.
#[cfg(feature = "archive")]
pub fn bundle_pack_dir_with(
    dir: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    force: bool,
    validate_base: impl FnOnce(&ModPack) -> Result<(), String>,
) -> Result<BundleReport, String> {
    let dir = fs::canonicalize(dir.as_ref()).map_err(|error| {
        format!(
            "cannot resolve pack directory {}: {error}",
            dir.as_ref().display()
        )
    })?;
    if !dir.is_dir() {
        return Err(format!(
            "pack bundle source {} must be a directory",
            dir.display()
        ));
    }

    let out_path = out_path.as_ref();
    if out_path.exists() && !force {
        return Err(format!(
            "output archive {} already exists (pass --force to overwrite)",
            out_path.display()
        ));
    }

    let inspection = inspect_pack_with(&dir, validate_base)?;

    let mut files = Vec::new();
    collect_bundle_files(&dir, &dir, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));

    if files.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "{}: pack contains {} files, exceeding limit {MAX_ARCHIVE_ENTRIES}",
            dir.display(),
            files.len()
        ));
    }

    let parent = out_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;

    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| {
        format!(
            "cannot create temp archive in {}: {error}",
            parent.display()
        )
    })?;
    write_deterministic_zip(temp.as_file_mut(), &dir, out_path, &files)?;
    temp.as_file_mut()
        .flush()
        .map_err(|error| format!("cannot flush {}: {error}", out_path.display()))?;

    let sha256 = sha256_file(temp.path())?;
    let size_bytes = fs::metadata(temp.path())
        .map_err(|error| format!("cannot stat {}: {error}", temp.path().display()))?
        .len();

    temp.persist(out_path)
        .map_err(|error| format!("cannot write {}: {}", out_path.display(), error.error))?;

    Ok(BundleReport {
        output: out_path.to_path_buf(),
        id: inspection.id,
        version: inspection.version,
        kind: inspection.kind,
        compat_build: inspection.compat_build,
        extends: inspection.extends,
        capabilities: inspection.capabilities,
        fingerprint: inspection.fingerprint,
        sha256,
        size_bytes,
        file_count: files.len(),
    })
}

#[cfg(feature = "archive")]
fn write_deterministic_zip(
    dest: &mut File,
    dir: &Path,
    out_path: &Path,
    files: &[(String, PathBuf)],
) -> Result<(), String> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);

    let mut total_uncompressed: u64 = 0;
    let mut writer = ZipWriter::new(dest);
    for (rel_name, abs_path) in files {
        let metadata = fs::symlink_metadata(abs_path)
            .map_err(|error| format!("cannot stat {}: {error}", abs_path.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "symlinks are forbidden inside a .mpack bundle: {}",
                abs_path.display()
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(metadata.len());
        if total_uncompressed > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
            return Err(format!(
                "{}: total uncompressed size exceeds limit ({MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes)",
                dir.display()
            ));
        }

        writer.start_file(rel_name, options).map_err(|error| {
            format!(
                "cannot start archive entry {rel_name:?} in {}: {error}",
                out_path.display()
            )
        })?;
        let mut input = File::open(abs_path)
            .map_err(|error| format!("cannot read {}: {error}", abs_path.display()))?;
        io::copy(&mut input, &mut writer).map_err(|error| {
            format!(
                "cannot write archive entry {rel_name:?} to {}: {error}",
                out_path.display()
            )
        })?;
    }
    writer
        .finish()
        .map_err(|error| format!("cannot finalize {}: {error}", out_path.display()))?;
    Ok(())
}

/// Safely extracts a `.mpack` archive into `dest_dir`, enforcing path safety,
/// symlink rejection, entry-count limits, and actual decompressed byte limits.
///
/// # Errors
///
/// Returns an error if the archive fails validation, exceeds resource limits,
/// or cannot be written into `dest_dir`.
#[cfg(feature = "archive")]
pub fn extract_archive_to_dir(
    archive_path: impl AsRef<Path>,
    dest_dir: impl AsRef<Path>,
) -> Result<usize, String> {
    let canonical = fs::canonicalize(archive_path.as_ref()).map_err(|error| {
        format!(
            "cannot resolve archive {}: {error}",
            archive_path.as_ref().display()
        )
    })?;
    let mut pack_archive = PackArchive::open(canonical)?;
    let dest_dir = dest_dir.as_ref();
    fs::create_dir_all(dest_dir)
        .map_err(|error| format!("cannot create {}: {error}", dest_dir.display()))?;

    let mut remaining = MAX_ARCHIVE_UNCOMPRESSED_BYTES;
    let file_entries: Vec<(String, usize)> = pack_archive
        .files
        .iter()
        .map(|(name, &idx)| (name.clone(), idx))
        .collect();

    for (rel_name, index) in &file_entries {
        let target_path = dest_dir.join(rel_name);
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        let entry = pack_archive.archive.by_index(*index).map_err(|error| {
            format!(
                "cannot read {rel_name:?} in {}: {error}",
                pack_archive.path.display()
            )
        })?;
        let mut out_file = File::create(&target_path)
            .map_err(|error| format!("cannot create {}: {error}", target_path.display()))?;
        let mut limited = entry.take(remaining.saturating_add(1));
        let written = io::copy(&mut limited, &mut out_file)
            .map_err(|error| format!("cannot extract {rel_name:?}: {error}"))?;
        if written > remaining {
            return Err(format!(
                "{}: actual decompressed archive size exceeds limit ({MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes)",
                pack_archive.path.display()
            ));
        }
        remaining -= written;
    }

    Ok(file_entries.len())
}

/// Computes the lowercase 64-char hex SHA-256 digest of a file on disk.
///
/// # Errors
///
/// Returns an error if the file cannot be read.
#[cfg(feature = "archive")]
pub fn sha256_file(path: impl AsRef<Path>) -> Result<String, String> {
    let mut file = File::open(path.as_ref())
        .map_err(|error| format!("cannot read {}: {error}", path.as_ref().display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|error| format!("cannot read {}: {error}", path.as_ref().display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Computes the lowercase 64-char hex SHA-256 digest of an in-memory byte slice.
#[cfg(feature = "archive")]
#[must_use]
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_lower(&digest)
}

#[cfg(feature = "archive")]
fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn validate_archive_entry_path(raw: &str, is_dir: bool) -> Result<String, String> {
    if raw.contains('\0') {
        return Err(format!("archive entry contains NUL byte: {raw:?}"));
    }
    if raw.contains('\\') {
        return Err(format!("archive entry must use forward slashes: {raw:?}"));
    }
    let trimmed = if is_dir {
        raw.trim_end_matches('/')
    } else {
        if raw.ends_with('/') {
            return Err(format!("file archive entry ends with '/': {raw:?}"));
        }
        raw
    };
    if trimmed.is_empty() {
        return if is_dir {
            Ok(String::new())
        } else {
            Err("empty archive entry name".to_owned())
        };
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(format!("archive entry must be relative: {raw:?}"));
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let segment = part.to_str().ok_or_else(|| {
                    format!("archive entry has non-UTF-8 path component: {raw:?}")
                })?;
                if segment.is_empty() {
                    return Err(format!("archive entry contains empty segment: {raw:?}"));
                }
                parts.push(segment);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("archive entry escapes archive root: {raw:?}"));
            }
        }
    }
    if parts.is_empty() && !is_dir {
        return Err(format!("archive entry resolves to archive root: {raw:?}"));
    }
    Ok(parts.join("/"))
}

fn normalize_lookup_path(rel_path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in rel_path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn insert_dir_ancestors(dirs: &mut BTreeSet<String>, dir: &str) {
    let mut current = dir;
    while !current.is_empty() {
        dirs.insert(current.to_owned());
        match current.rsplit_once('/') {
            Some((parent, _)) => current = parent,
            None => break,
        }
    }
}

#[cfg(feature = "archive")]
pub(crate) fn count_pack_dir_files(root: &Path) -> Result<usize, String> {
    let mut files = Vec::new();
    collect_bundle_files(root, root, &mut files)?;
    Ok(files.len())
}

#[cfg(feature = "archive")]
fn collect_bundle_files(
    root: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|error| format!("cannot read directory {}: {error}", current.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("cannot read entry in {}: {error}", current.display()))?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        if let Some(text) = name.to_str()
            && matches!(text, ".DS_Store" | ".git" | ".mechcore-install.json")
        {
            continue;
        }
        let abs_path = entry.path();
        let meta = fs::symlink_metadata(&abs_path)
            .map_err(|error| format!("cannot stat {}: {error}", abs_path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "symlinks are forbidden inside a ModPack directory: {}",
                abs_path.display()
            ));
        }
        if meta.is_dir() {
            collect_bundle_files(root, &abs_path, out)?;
        } else if meta.is_file() {
            let rel = abs_path
                .strip_prefix(root)
                .map_err(|error| format!("cannot relativize {}: {error}", abs_path.display()))?;
            let rel_str = path_to_forward_slashes(rel)?;
            out.push((rel_str, abs_path));
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "archive"))]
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

    #[test]
    fn bundle_load_compile_and_assets_match_directory_fingerprint() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ref_dir = sandbox_dir();
        let mpack_path = tmp.path().join("reference-1.0.0.mpack");

        let report = bundle_pack_dir(ref_dir, &mpack_path, false).expect("bundle reference pack");
        assert_eq!(report.id, "reference");
        assert_eq!(report.version, "1.0.0");
        assert_eq!(report.kind, PackKind::Pack);
        assert_eq!(report.sha256.len(), 64);
        assert!(report.size_bytes > 0);
        assert!(report.file_count >= 9);

        // Overwrite without --force fails closed.
        let overwrite_err = bundle_pack_dir(ref_dir, &mpack_path, false).unwrap_err();
        assert!(overwrite_err.contains("already exists"), "{overwrite_err}");

        // Deterministic bundle produces identical sha256.
        let mpack_path_2 = tmp.path().join("reference-1.0.0-second.mpack");
        let report_2 = bundle_pack_dir(ref_dir, &mpack_path_2, false).expect("second bundle");
        assert_eq!(report.sha256, report_2.sha256);

        // Loading directly from .mpack (disk and in-memory bytes) matches directory ModPack fingerprint & assets.
        let dir_pack = ModPack::load(ref_dir).expect("load dir");
        let archive_pack = ModPack::load(&mpack_path).expect("load .mpack");
        assert_eq!(dir_pack.fingerprint, archive_pack.fingerprint);
        let mpack_bytes = fs::read(&mpack_path).expect("read .mpack bytes");
        let mem_pack = ModPack::load_mpack_bytes(&mpack_bytes, &[]).expect("load .mpack bytes");
        assert_eq!(dir_pack.fingerprint, mem_pack.fingerprint);
        assert_eq!(
            report.fingerprint.as_deref(),
            Some(dir_pack.fingerprint.as_str())
        );

        let ids = ResolvedIds::resolve(&archive_pack.rules, archive_pack.native_ids.as_deref())
            .expect("resolve .mpack ids");
        let _ = derive_semantic_bindings(&archive_pack.rules, &ids);
        assert!(archive_pack.rules.units.contains_key("trooper"));
        assert!(archive_pack.rules.units.contains_key("sniper"));

        let dir_assets = dir_pack.load_assets().expect("dir assets").expect("some");
        let archive_assets = archive_pack
            .load_assets()
            .expect("archive assets")
            .expect("some");
        assert_eq!(dir_assets.manifest, archive_assets.manifest);
        assert_eq!(dir_assets.i18n, archive_assets.i18n);

        // Inspect works on the .mpack archive directly.
        let inspected = inspect_pack(&mpack_path).expect("inspect .mpack");
        assert_eq!(
            inspected.fingerprint.as_deref(),
            Some(dir_pack.fingerprint.as_str())
        );
        assert!(inspected.has_assets);

        // Extract reproduces identical pack.
        let extracted_dir = tmp.path().join("extracted");
        let extracted_count = extract_archive_to_dir(&mpack_path, &extracted_dir).expect("extract");
        assert_eq!(extracted_count, report.file_count);
        let extracted_pack = ModPack::load(&extracted_dir).expect("load extracted");
        assert_eq!(extracted_pack.fingerprint, dir_pack.fingerprint);
    }

    #[test]
    fn mixed_mpack_base_and_mpack_rule_and_asset_overlays_work() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ref_dir = sandbox_dir();
        let base_mpack = tmp.path().join("reference.mpack");
        bundle_pack_dir(ref_dir, &base_mpack, false).expect("bundle base");

        // Build a rule overlay .mpack.
        let rule_overlay_dir = tmp.path().join("fast_sniper");
        fs::create_dir_all(rule_overlay_dir.join("rules/entities/units")).expect("mkdir");
        fs::write(
            rule_overlay_dir.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: fast-sniper\nversion: \"1.0.0\"\nextends: reference\nrules_dir: rules\n",
        )
        .expect("write");
        fs::write(
            rule_overlay_dir.join("rules/entities/units/sniper.yaml"),
            "max_life: 2600\n",
        )
        .expect("write");
        let rule_overlay_mpack = tmp.path().join("fast-sniper.mpack");
        let rule_bundle =
            bundle_pack_dir(&rule_overlay_dir, &rule_overlay_mpack, false).expect("bundle rule");
        assert_eq!(rule_bundle.kind, PackKind::Overlay);
        assert_eq!(rule_bundle.fingerprint, None);

        // Build a pure asset-only overlay .mpack.
        let asset_overlay_dir = tmp.path().join("skin_overlay");
        fs::create_dir_all(asset_overlay_dir.join("assets/i18n")).expect("mkdir");
        fs::write(
            asset_overlay_dir.join("pack.yaml"),
            "schema_version: 2\nkind: overlay\nid: alt-skin\nversion: \"1.0.0\"\nextends: reference\nassets_manifest: assets/manifest.yaml\n",
        )
        .expect("write");
        fs::write(
            asset_overlay_dir.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.yaml\n",
        )
        .expect("write");
        fs::write(
            asset_overlay_dir.join("assets/i18n/en.yaml"),
            "units:\n  sniper:\n    name: Longshot\n",
        )
        .expect("write");
        let asset_overlay_mpack = tmp.path().join("alt-skin.mpack");
        let asset_bundle =
            bundle_pack_dir(&asset_overlay_dir, &asset_overlay_mpack, false).expect("bundle asset");
        assert_eq!(asset_bundle.kind, PackKind::Overlay);

        let base_only = ModPack::load(&base_mpack).expect("base");
        let with_asset_overlay =
            ModPack::load_with_overlays(&base_mpack, &[&asset_overlay_mpack]).expect("asset stack");
        assert_eq!(base_only.fingerprint, with_asset_overlay.fingerprint);

        let assets = with_asset_overlay
            .load_assets()
            .expect("load assets")
            .expect("assets present");
        assert_eq!(assets.i18n["en"]["units"]["sniper"]["name"], "Longshot");
        let en_bytes = assets
            .read_file("alt-skin", "assets/i18n/en.yaml")
            .expect("read i18n file directly from .mpack archive");
        assert!(String::from_utf8(en_bytes).unwrap().contains("Longshot"));

        let with_both =
            ModPack::load_with_overlays(&base_mpack, &[&rule_overlay_mpack, &asset_overlay_mpack])
                .expect("both overlays");
        assert_ne!(base_only.fingerprint, with_both.fingerprint);
        assert_eq!(with_both.rules.units["sniper"].max_life, 2600);
    }

    #[test]
    fn rejects_zip_slip_missing_manifest_and_symlink_archives() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // 1. Zip Slip entry (`../evil.json`)
        let zip_slip = tmp.path().join("slip.mpack");
        {
            let file = File::create(&zip_slip).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .start_file("../evil.json", SimpleFileOptions::default())
                .expect("start");
            writer.write_all(b"{}").expect("write");
            writer.finish().expect("finish");
        }
        let err = ModPack::load(&zip_slip).unwrap_err();
        assert!(err.contains("escapes archive root"), "{err}");

        // 2. Nested wrapper dir (no top-level pack.yaml)
        let nested = tmp.path().join("nested.mpack");
        {
            let file = File::create(&nested).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .start_file("wrapper/pack.yaml", SimpleFileOptions::default())
                .expect("start");
            writer.write_all(b"{}").expect("write");
            writer.finish().expect("finish");
        }
        let err = ModPack::load(&nested).unwrap_err();
        assert!(err.contains("missing top-level `pack.yaml`"), "{err}");

        // 3. Symlink entry inside zip
        let symlink_zip = tmp.path().join("symlink.mpack");
        {
            let file = File::create(&symlink_zip).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .add_symlink("pack.yaml", "/etc/passwd", SimpleFileOptions::default())
                .expect("add_symlink");
            writer.finish().expect("finish");
        }
        let err = ModPack::load(&symlink_zip).unwrap_err();
        assert!(err.contains("symlink"), "{err}");

        // 4. Nested subdirectory under `rules/behaviors/` inside `.mpack` archive
        //    (written directly as ZIP file entries without explicit dir entries to verify
        //    ancestor-directory tracking fails closed identically to directory packs).
        let nested_move_mpack = tmp.path().join("nested_move.mpack");
        {
            let file = File::create(&nested_move_mpack).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .start_file("pack.yaml", SimpleFileOptions::default())
                .expect("start pack.yaml");
            writer
                .write_all(
                    b"schema_version: 2\nkind: overlay\nid: nested-move-mpack\nversion: \"1.0.0\"\nextends: reference\n",
                )
                .expect("write pack.yaml");
            writer
                .start_file(
                    "rules/behaviors/movement/leap.fsm",
                    SimpleFileOptions::default(),
                )
                .expect("start nested behavior template");
            writer
                .write_all(b"movement initial a state a {}\n")
                .expect("write nested behavior template");
            writer.finish().expect("finish");
        }
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&nested_move_mpack]).unwrap_err();
        assert!(
            err.contains("unexpected subdirectory \"movement\""),
            "{err}"
        );
    }
}
