//! ZIP pack loading, inspection and extraction.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::assets::validate_single_source_assets;
use crate::pack::path_to_forward_slashes;
use crate::pack::{
    ModPack, PackKind, PackManifest, PackSource, ensure_overlay_non_empty,
    load_optional_compat_value, load_overlay_rules_value,
};

/// Maximum number of entries admitted inside a `.zip` archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;

/// Maximum total uncompressed payload bytes admitted across a `.zip` archive
/// (128 MiB).
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum uncompressed bytes admitted for a single JSON/text file read from a
/// `.zip` archive (32 MiB).
pub const MAX_JSON_ENTRY_BYTES: u64 = 32 * 1024 * 1024;

/// Structured validation summary returned by [`inspect_pack`].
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

/// A shared in-memory ZIP and an optional pack directory within it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipSource {
    pub bytes: Arc<[u8]>,
    pub subdir: Option<String>,
}

impl From<Vec<u8>> for ZipSource {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes: bytes.into(),
            subdir: None,
        }
    }
}

/// Split a local `repo.zip#packs/name` reference into its file and selector.
#[must_use]
pub fn split_zip_path(path: &Path) -> (&Path, Option<&str>) {
    if let Some((file, sel)) = path.to_str().and_then(|s| s.split_once('#'))
        && Path::new(file)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return (Path::new(file), Some(sel));
    }
    (path, None)
}

fn select_root(
    files: &BTreeMap<String, usize>,
    dirs: &BTreeSet<String>,
    subdir: Option<&str>,
) -> Result<String, String> {
    let mut rel = if let Some(raw) = subdir {
        if raw.contains('#') || validate_archive_entry_path(raw, false)? != raw {
            return Err(format!("invalid ZIP subdirectory {raw:?}"));
        }
        format!("{raw}/")
    } else {
        String::new()
    };
    let has_manifest = |prefix: &str| {
        files.contains_key(&format!("{prefix}pack.yaml"))
            || files.contains_key(&format!("{prefix}pack.json"))
    };
    if !has_manifest(&rel)
        && let Some(wrapper) = dirs.first()
        && !wrapper.contains('/')
    {
        let prefix = format!("{wrapper}/");
        if files.keys().all(|p| p.starts_with(&prefix))
            && dirs.iter().all(|p| p == wrapper || p.starts_with(&prefix))
        {
            rel = format!("{prefix}{rel}");
        }
    }
    if files.contains_key(&format!("{rel}pack.json")) {
        return Err(format!("obsolete `pack.json` at {rel:?}, use `pack.yaml`"));
    }
    if !files.contains_key(&format!("{rel}pack.yaml")) {
        return Err(format!(
            "missing top-level `pack.yaml` in ZIP archive at {rel:?}"
        ));
    }
    Ok(rel)
}

enum ArchiveStream {
    File(File),
    Memory(Cursor<Arc<[u8]>>),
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

/// Indexed, path-validated read handle over a ZIP archive (disk file
/// or in-memory byte buffer).
pub(crate) struct PackArchive {
    path: PathBuf,
    archive: ZipArchive<ArchiveStream>,
    files: BTreeMap<String, usize>,
    dirs: BTreeSet<String>,
}

impl PackArchive {
    /// Opens and validates the entry index of an on-disk `.zip` archive.
    pub(crate) fn open(mut path: PathBuf, subdir: Option<&str>) -> Result<Self, String> {
        let file = File::open(&path)
            .map_err(|error| format!("cannot open archive {}: {error}", path.display()))?;
        if let Some(dir) = subdir {
            path.as_mut_os_string().push("#");
            path.as_mut_os_string().push(dir);
        }
        Self::from_stream(path, ArchiveStream::File(file), subdir)
    }

    /// Opens and validates the entry index of an in-memory `.zip` archive.
    pub(crate) fn from_bytes(label: PathBuf, source: &ZipSource) -> Result<Self, String> {
        Self::from_stream(
            label,
            ArchiveStream::Memory(Cursor::new(source.bytes.clone())),
            source.subdir.as_deref(),
        )
    }

    fn from_stream(
        path: PathBuf,
        stream: ArchiveStream,
        subdir: Option<&str>,
    ) -> Result<Self, String> {
        let mut archive = ZipArchive::new(stream)
            .map_err(|error| format!("invalid .zip archive {}: {error}", path.display()))?;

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

        let prefix = select_root(&files, &dirs, subdir)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if !prefix.is_empty() {
            files = files
                .into_iter()
                .filter_map(|(name, index)| {
                    name.strip_prefix(&prefix)
                        .map(|rel| (rel.to_owned(), index))
                })
                .collect();
            dirs = dirs
                .into_iter()
                .filter_map(|name| name.strip_prefix(&prefix).map(str::to_owned))
                .collect();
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

/// Validates a base pack or overlay (directory or `.zip` archive) and returns
/// its structured metadata and compiled rule fingerprint (for base packs).
///
/// # Errors
///
/// Returns an error if the manifest, shards, compatibility files, rule
/// validation (base packs), or declared asset manifest fail validation.
pub fn inspect_pack(path: impl AsRef<Path>) -> Result<PackInspection, String> {
    inspect_pack_with(path, |_| Ok(()))
}

/// Validates a base pack or overlay (directory or `.zip` archive), running
/// `validate_base` on the loaded base [`ModPack`] before returning its
/// structured metadata and compiled rule fingerprint.
///
/// # Errors
///
/// Returns an error if the manifest, shards, compatibility files, rule
/// validation, `validate_base`, or declared asset manifest fail validation.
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

/// Safely extracts a `.zip` archive into `dest_dir`, enforcing path safety,
/// symlink rejection, entry-count limits, and actual decompressed byte limits.
///
/// # Errors
///
/// Returns an error if the archive fails validation, exceeds resource limits,
/// or cannot be written into `dest_dir`.
pub fn extract_archive_to_dir(
    archive_path: impl AsRef<Path>,
    subdir: Option<&str>,
    dest_dir: impl AsRef<Path>,
) -> Result<usize, String> {
    let canonical = fs::canonicalize(archive_path.as_ref()).map_err(|error| {
        format!(
            "cannot resolve archive {}: {error}",
            archive_path.as_ref().display()
        )
    })?;
    let mut pack_archive = PackArchive::open(canonical, subdir)?;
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

fn validate_archive_entry_path(raw: &str, is_dir: bool) -> Result<String, String> {
    if raw.starts_with('/') || raw.contains(':') {
        return Err(format!("archive entry must be relative: {raw:?}"));
    }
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

pub(crate) fn count_pack_dir_files(root: &Path) -> Result<usize, String> {
    let mut files = Vec::new();
    collect_pack_files(root, root, &mut files)?;
    Ok(files.len())
}

pub(crate) fn collect_pack_files(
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
            collect_pack_files(root, &abs_path, out)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::write_test_zip;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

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
    fn zip_load_compile_and_assets_match_directory_fingerprint() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ref_dir = sandbox_dir();
        let zip_path = tmp.path().join("reference-1.0.0.zip");

        write_test_zip(&zip_path, &[("", ref_dir)]);
        let report = inspect_pack(&zip_path).unwrap();
        // Loading directly from .zip (disk and in-memory bytes) matches directory ModPack fingerprint & assets.
        let dir_pack = ModPack::load(ref_dir).expect("load dir");
        let archive_pack = ModPack::load(&zip_path).expect("load .zip");
        assert_eq!(dir_pack.fingerprint, archive_pack.fingerprint);
        let zip_bytes = fs::read(&zip_path).expect("read .zip bytes");
        let mem_pack = ModPack::load_zip_bytes(&zip_bytes.into(), &[]).expect("load .zip bytes");
        assert_eq!(dir_pack.fingerprint, mem_pack.fingerprint);
        assert_eq!(
            report.fingerprint.as_deref(),
            Some(dir_pack.fingerprint.as_str())
        );

        let ids =
            crate::ResolvedIds::resolve(&archive_pack.rules, archive_pack.native_ids.as_deref())
                .expect("resolve .zip ids");
        let _ = crate::pack_rules::derive_semantic_bindings(&archive_pack.rules, &ids);
        assert!(archive_pack.rules.units.contains_key("trooper"));
        assert!(archive_pack.rules.units.contains_key("sniper"));

        let dir_assets = dir_pack.load_assets().expect("dir assets").expect("some");
        let archive_assets = archive_pack
            .load_assets()
            .expect("archive assets")
            .expect("some");
        assert_eq!(dir_assets.manifest, archive_assets.manifest);
        assert_eq!(dir_assets.i18n, archive_assets.i18n);

        // Inspect works on the .zip archive directly.
        let inspected = inspect_pack(&zip_path).expect("inspect .zip");
        assert_eq!(
            inspected.fingerprint.as_deref(),
            Some(dir_pack.fingerprint.as_str())
        );
        assert!(inspected.has_assets);

        // Extract reproduces identical pack.
        let extracted_dir = tmp.path().join("extracted");
        let extracted_count =
            extract_archive_to_dir(&zip_path, None, &extracted_dir).expect("extract");
        assert_eq!(extracted_count, report.file_count);
        let extracted_pack = ModPack::load(&extracted_dir).expect("load extracted");
        assert_eq!(extracted_pack.fingerprint, dir_pack.fingerprint);
    }

    #[test]
    fn repo_zip_scopes_disk_memory_and_extraction_to_selected_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("repo.zip");
        let root = sandbox_dir();
        write_test_zip(
            &path,
            &[
                ("repo-main/packs/base", root),
                ("repo-main/packs/base-extra", root),
            ],
        );
        let selected = format!("{}#packs/base", path.display());
        let expected = inspect_pack(root).unwrap();
        assert_eq!(inspect_pack(&selected).unwrap(), expected);
        let mem = ZipSource {
            bytes: fs::read(&path).unwrap().into(),
            subdir: Some("packs/base".into()),
        };
        let pack = ModPack::load_zip_bytes(&mem, &[]).unwrap();
        assert_eq!(Some(&pack.fingerprint), expected.fingerprint.as_ref());
        assert!(pack.load_assets().unwrap().is_some());
        let out = tmp.path().join("out");
        assert_eq!(
            extract_archive_to_dir(&path, Some("packs/base"), &out).unwrap(),
            expected.file_count
        );
        assert_eq!(inspect_pack(out).unwrap(), expected);
        assert!(ModPack::load(&path).is_err());
        for sel in [
            "",
            "packs",
            "packs/unknown",
            "packs/base/",
            "packs//base",
            "packs/./base",
            "packs/../packs/base",
            "/packs/base",
            "C:/packs/base",
            "packs\\base",
            "packs/base#other",
        ] {
            assert!(
                ModPack::load(format!("{}#{sel}", path.display())).is_err(),
                "{sel}"
            );
        }
    }

    #[test]
    fn supports_unwrapped_subdirectories_and_single_github_root() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("repo.zip");
        let root = sandbox_dir();
        let expected = inspect_pack(root).unwrap();
        write_test_zip(&path, &[("repo-main", root)]);
        assert_eq!(inspect_pack(&path).unwrap(), expected);
        write_test_zip(&path, &[("packs/base", root), ("other", root)]);
        assert_eq!(
            inspect_pack(format!("{}#packs/base", path.display())).unwrap(),
            expected
        );
        assert!(ModPack::load(format!("{}#base", path.display())).is_err());
    }

    #[test]
    fn mixed_zip_base_and_zip_rule_and_asset_overlays_work() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ref_dir = sandbox_dir();
        let base_zip = tmp.path().join("reference.zip");
        write_test_zip(&base_zip, &[("", ref_dir)]);

        // Build a rule overlay .zip.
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
        let rule_overlay_zip = tmp.path().join("fast-sniper.zip");
        write_test_zip(&rule_overlay_zip, &[("", &rule_overlay_dir)]);
        let rule_inspection = inspect_pack(&rule_overlay_zip).unwrap();
        assert_eq!(rule_inspection.kind, PackKind::Overlay);
        assert_eq!(rule_inspection.fingerprint, None);

        // Build a pure asset-only overlay .zip.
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
        let asset_overlay_zip = tmp.path().join("alt-skin.zip");
        write_test_zip(&asset_overlay_zip, &[("", &asset_overlay_dir)]);
        let asset_inspection = inspect_pack(&asset_overlay_zip).unwrap();
        assert_eq!(asset_inspection.kind, PackKind::Overlay);

        let base_only = ModPack::load(&base_zip).expect("base");
        let with_asset_overlay =
            ModPack::load_with_overlays(&base_zip, &[&asset_overlay_zip]).expect("asset stack");
        assert_eq!(base_only.fingerprint, with_asset_overlay.fingerprint);

        let assets = with_asset_overlay
            .load_assets()
            .expect("load assets")
            .expect("assets present");
        assert_eq!(assets.i18n["en"]["units"]["sniper"]["name"], "Longshot");
        let en_bytes = assets
            .read_file("alt-skin", "assets/i18n/en.yaml")
            .expect("read i18n file directly from .zip archive");
        assert!(String::from_utf8(en_bytes).unwrap().contains("Longshot"));

        let with_both =
            ModPack::load_with_overlays(&base_zip, &[&rule_overlay_zip, &asset_overlay_zip])
                .expect("both overlays");
        assert_ne!(base_only.fingerprint, with_both.fingerprint);
        assert_eq!(with_both.rules.units["sniper"].max_life, 2600);
    }

    #[test]
    fn rejects_zip_slip_missing_manifest_and_symlink_archives() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // 1. Zip Slip entry (`../evil.json`)
        let zip_slip = tmp.path().join("slip.zip");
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
        let nested = tmp.path().join("nested.zip");
        {
            let file = File::create(&nested).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .start_file("wrapper/deeper/pack.yaml", SimpleFileOptions::default())
                .expect("start");
            writer.write_all(b"{}").expect("write");
            writer.finish().expect("finish");
        }
        let err = ModPack::load(&nested).unwrap_err();
        assert!(err.contains("missing top-level `pack.yaml`"), "{err}");

        // 3. Symlink entry inside zip
        let symlink_zip = tmp.path().join("symlink.zip");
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

        // 4. Nested subdirectory under `rules/behaviors/` inside `.zip` archive
        //    (written directly as ZIP file entries without explicit dir entries to verify
        //    ancestor-directory tracking fails closed identically to directory packs).
        let nested_move_zip = tmp.path().join("nested_move.zip");
        {
            let file = File::create(&nested_move_zip).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .start_file("pack.yaml", SimpleFileOptions::default())
                .expect("start pack.yaml");
            writer
                .write_all(
                    b"schema_version: 2\nkind: overlay\nid: nested-move-zip\nversion: \"1.0.0\"\nextends: reference\n",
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
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&nested_move_zip]).unwrap_err();
        assert!(
            err.contains("unexpected subdirectory \"movement\""),
            "{err}"
        );
    }
}
