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
use crate::pack::{
    ModPack, PackManifest, PackSource, load_optional_compat_value, path_to_forward_slashes,
    read_pack_contribution,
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
    pub schema_version: u32,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_build: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub has_rules: bool,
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

/// Statically validates a single pack (directory or `.zip[#subdir]`) and returns
/// its manifest metadata, declared mode entries, and optional compiled
/// fingerprint (populated for standalone self-contained packs).
///
/// Extension packs (declaring `dependencies` or omitting `rules/world.yaml`)
/// are inspected standalone without requiring a complete world.
///
/// # Errors
///
/// Returns an error if the manifest, files, compatibility tables, asset
/// manifest, or standalone rule/mode compilation fail validation.
pub fn inspect_pack(path: impl AsRef<Path>) -> Result<PackInspection, String> {
    inspect_pack_with(path, |_| Ok(()))
}

/// Statically validates a single pack (directory or `.zip[#subdir]`), running
/// `validate_standalone` when the pack is self-contained (zero dependencies
/// and defines `rules/world.yaml`).
///
/// # Errors
///
/// Returns an error if any manifest, syntax, asset, or standalone validation
/// check fails.
pub fn inspect_pack_with(
    path: impl AsRef<Path>,
    validate_standalone: impl FnOnce(&ModPack) -> Result<(), String>,
) -> Result<PackInspection, String> {
    let mut source = PackSource::open(path.as_ref())?;
    let manifest = PackManifest::from_source(&mut source)?;
    let file_count = source.file_count()?;
    let contribution = read_pack_contribution(&mut source, &manifest.id)?;
    let modes: Vec<String> = contribution.modes.keys().cloned().collect();
    let has_rules = contribution.has_any_rules();
    let has_compat = load_optional_compat_value(&mut source, "aliases")?.is_some()
        || load_optional_compat_value(&mut source, "native_ids")?.is_some();
    let has_assets = validate_single_source_assets(&mut source, &manifest.id)?;

    let fingerprint = if manifest.dependencies.is_empty() && contribution.world.is_some() {
        let loaded = ModPack::load(source.path())?;
        validate_standalone(&loaded)?;
        Some(loaded.fingerprint)
    } else {
        None
    };

    Ok(PackInspection {
        schema_version: manifest.schema_version,
        id: manifest.id,
        compat_build: manifest.compat_build,
        dependencies: manifest.dependencies,
        modes,
        fingerprint,
        has_rules,
        has_compat,
        has_assets,
        file_count,
    })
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
            && matches!(text, ".DS_Store" | ".git")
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
        let zip_path = tmp.path().join("reference.zip");

        write_test_zip(&zip_path, &[("", ref_dir)]);
        let report = inspect_pack(&zip_path).unwrap();
        let dir_pack = ModPack::load(ref_dir).expect("load dir");
        let archive_pack = ModPack::load(&zip_path).expect("load .zip");
        assert_eq!(dir_pack.fingerprint, archive_pack.fingerprint);
        let zip_bytes = fs::read(&zip_path).expect("read .zip bytes");
        let mem_pack = ModPack::load_zip_bytes(&zip_bytes.into()).expect("load .zip bytes");
        assert_eq!(dir_pack.fingerprint, mem_pack.fingerprint);
        assert_eq!(
            report.fingerprint.as_deref(),
            Some(dir_pack.fingerprint.as_str())
        );
        assert_eq!(report.modes, vec!["standard".to_owned()]);

        let dir_assets = dir_pack.load_assets().expect("dir assets").expect("some");
        let archive_assets = archive_pack
            .load_assets()
            .expect("archive assets")
            .expect("some");
        assert_eq!(dir_assets.manifest, archive_assets.manifest);
        assert_eq!(dir_assets.i18n, archive_assets.i18n);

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
        let pack = ModPack::load_zip_bytes(&mem).unwrap();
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
    fn inspects_extension_pack_without_world_and_assembles_zip_closure() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ref_dir = sandbox_dir();
        let base_zip = tmp.path().join("reference.zip");
        write_test_zip(&base_zip, &[("", ref_dir)]);

        // Build an extension pack adding a new unit + i18n + icon, depending on reference.
        let ext_dir = tmp.path().join("community-units");
        fs::create_dir_all(ext_dir.join("rules/entities/units")).unwrap();
        fs::create_dir_all(ext_dir.join("assets/i18n")).unwrap();
        fs::create_dir_all(ext_dir.join("assets/icons")).unwrap();
        fs::write(
            ext_dir.join("pack.yaml"),
            "schema_version: 3\nid: community-units\ndependencies:\n  reference: github:example/ref\n",
        )
        .unwrap();
        let sniper_yaml =
            fs::read_to_string(ref_dir.join("rules/entities/units/sniper.yaml")).unwrap();
        fs::write(
            ext_dir.join("rules/entities/units/railgunner.yaml"),
            sniper_yaml,
        )
        .unwrap();
        fs::write(
            ext_dir.join("assets/manifest.yaml"),
            "schema_version: 1\ni18n:\n  en: i18n/en.yaml\nfiles:\n  railgunner_icon: icons/railgunner.png\n",
        )
        .unwrap();
        fs::write(
            ext_dir.join("assets/i18n/en.yaml"),
            "units:\n  railgunner:\n    name: Railgunner\n",
        )
        .unwrap();
        fs::write(ext_dir.join("assets/icons/railgunner.png"), b"PNGDATA").unwrap();

        let ext_zip = tmp.path().join("community-units.zip");
        write_test_zip(&ext_zip, &[("repo-main/packs/community", &ext_dir)]);

        let ext_sel = format!("{}#packs/community", ext_zip.display());
        let report = inspect_pack(&ext_sel).expect("inspect extension pack standalone");
        assert_eq!(report.id, "community-units");
        assert_eq!(report.compat_build, None);
        assert_eq!(report.fingerprint, None);
        assert!(report.has_rules);
        assert!(report.has_assets);
        assert_eq!(report.dependencies["reference"], "github:example/ref");

        let closure =
            ModPack::load_closure(&[base_zip.display().to_string(), ext_sel]).expect("closure");
        assert_eq!(closure.compat_build.as_deref(), Some("1.0.0"));
        assert!(closure.rules.units.contains_key("sniper"));
        assert!(closure.rules.units.contains_key("railgunner"));
        let assets = closure.load_assets().unwrap().unwrap();
        assert_eq!(
            assets.i18n["en"]["units"]["railgunner"]["name"],
            "Railgunner"
        );
        assert_eq!(
            assets
                .read_file("community-units", "assets/icons/railgunner.png")
                .unwrap(),
            b"PNGDATA"
        );
    }

    #[test]
    fn rejects_zip_slip_missing_manifest_and_symlink_archives() {
        let tmp = tempfile::tempdir().expect("tempdir");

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
        assert!(
            ModPack::load(&zip_slip)
                .unwrap_err()
                .contains("escapes archive root")
        );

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
        assert!(
            ModPack::load(&nested)
                .unwrap_err()
                .contains("missing top-level `pack.yaml`")
        );

        let symlink_zip = tmp.path().join("symlink.zip");
        {
            let file = File::create(&symlink_zip).expect("create");
            let mut writer = ZipWriter::new(file);
            writer
                .add_symlink("pack.yaml", "/etc/passwd", SimpleFileOptions::default())
                .expect("add_symlink");
            writer.finish().expect("finish");
        }
        assert!(ModPack::load(&symlink_zip).unwrap_err().contains("symlink"));
    }
}
