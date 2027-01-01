//! Local `ModPack` store, static source index management, and `.zip`
//! installation/resolution (`docs/spec/modpack/pack.md`).

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mechcore_engine::inspect_pack;
use mechcore_modpack::{
    PackInspection, PackKind, extract_archive_to_dir,
    pack_profile::{
        bucket_dir, cmp_versions, installed_versions_for_id, is_explicit_path, is_valid_identifier,
        parse_pack_ref, read_sorted_subdirs, validate_pack_id, validate_version_segment,
    },
    split_zip_path,
};
use serde::{Deserialize, Serialize};

use crate::cli::Failure;

/// Current supported `sources.json` schema version.
pub(crate) const SOURCES_SCHEMA_VERSION: u32 = 1;

/// Current supported static `index.json` schema version.
pub(crate) const INDEX_SCHEMA_VERSION: u32 = 1;

const INSTALL_META_FILE: &str = ".mechcore-install.json";
const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_DOWNLOAD_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;

/// One configured remote pack source (`sources.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceEntry {
    pub(crate) name: String,
    pub(crate) url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcesConfig {
    schema_version: u32,
    #[serde(default)]
    sources: Vec<SourceEntry>,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        Self {
            schema_version: SOURCES_SCHEMA_VERSION,
            sources: Vec::new(),
        }
    }
}

/// Static source index schema (`index.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackIndex {
    pub(crate) schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) generated_at: Option<String>,
    #[serde(default)]
    pub(crate) packs: Vec<IndexPackEntry>,
}

/// One pack or overlay release entry inside a static `index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IndexPackEntry {
    pub(crate) id: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) kind: PackKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) compat_build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) extends: Option<String>,
    #[serde(default)]
    pub(crate) capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fingerprint: Option<String>,
    pub(crate) url: String,
    pub(crate) sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) size_bytes: Option<u64>,
}

/// Sidecar metadata stored inside `<store>/{packs|overlays}/<id>/<version>/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InstallMetadata {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) kind: PackKind,
    pub(crate) compat_build: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) extends: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sha256: Option<String>,
    pub(crate) source: String,
    pub(crate) installed_at_unix: u64,
}

/// Summary of one installed pack or overlay in the local Pack Store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct InstalledPack {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) kind: PackKind,
    pub(crate) compat_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) extends: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sha256: Option<String>,
    pub(crate) source: String,
    pub(crate) path: PathBuf,
}

/// Summary of one remote pack entry from a configured source index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct AvailablePack {
    pub(crate) source: String,
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) kind: PackKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compat_build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) extends: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fingerprint: Option<String>,
    pub(crate) sha256: String,
    pub(crate) url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) size_bytes: Option<u64>,
    pub(crate) installed: bool,
}

/// Summary of one configured source and its local cache status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SourceStatus {
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) ephemeral: bool,
    pub(crate) cached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pack_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) generated_at: Option<String>,
}

/// Result of removing an installed pack or overlay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct RemovedPack {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) kind: PackKind,
    pub(crate) path: PathBuf,
}

/// Lists all locally installed base packs and overlays in `store` (purely offline).
pub(crate) fn list_installed(store: &Path) -> Result<Vec<InstalledPack>, Failure> {
    let mut items = Vec::new();
    for kind in [PackKind::Pack, PackKind::Overlay] {
        let bucket = bucket_dir(store, kind);
        if !bucket.is_dir() {
            continue;
        }
        for id in read_sorted_subdirs(&bucket)? {
            let id_path = bucket.join(&id);
            for version in installed_versions_for_id(&id_path)? {
                let pack_dir = id_path.join(&version);
                items.push(read_installed_entry(&pack_dir, kind)?);
            }
        }
    }
    Ok(items)
}

/// Lists available packs from configured sources (using cached indexes unless
/// `refresh` is `true`).
pub(crate) fn list_available(
    store: &Path,
    filter_source: Option<&str>,
    refresh: bool,
) -> Result<Vec<AvailablePack>, Failure> {
    let sources = effective_sources(store)?;
    if let Some(target_name) = filter_source
        && !sources.iter().any(|(entry, _)| entry.name == target_name)
    {
        return Err(Failure::usage(format!(
            "unknown pack source {target_name:?}; run `mechcore pack source list` to inspect configured sources"
        )));
    }

    let installed: BTreeSet<(PackKind, String, String)> = list_installed(store)?
        .into_iter()
        .map(|item| (item.kind, item.id, item.version))
        .collect();

    let mut available = Vec::new();
    for (source, _) in sources {
        if let Some(target_name) = filter_source
            && source.name != target_name
        {
            continue;
        }
        let index = if refresh {
            refresh_source_cache(store, &source)?
        } else {
            load_cached_index(store, &source.name)?
        };
        for entry in index.packs {
            let is_installed =
                installed.contains(&(entry.kind, entry.id.clone(), entry.version.clone()));
            available.push(AvailablePack {
                source: source.name.clone(),
                id: entry.id,
                version: entry.version,
                kind: entry.kind,
                compat_build: entry.compat_build,
                extends: entry.extends,
                fingerprint: entry.fingerprint,
                sha256: entry.sha256,
                url: entry.url,
                size_bytes: entry.size_bytes,
                installed: is_installed,
            });
        }
    }
    available.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| cmp_versions(&left.version, &right.version))
    });
    Ok(available)
}

/// Registers a named static source in `<store>/sources.json`.
pub(crate) fn source_add(
    store: &Path,
    name: &str,
    url: &str,
    fetch_now: bool,
) -> Result<SourceStatus, Failure> {
    validate_source_name(name)?;
    validate_remote_url(url)?;

    let mut config = read_sources_config(store)?;
    if config.sources.iter().any(|entry| entry.name == name) {
        return Err(Failure::refused(format!(
            "pack source {name:?} already exists; remove it first or use a different name"
        )));
    }
    let entry = SourceEntry {
        name: name.to_owned(),
        url: url.to_owned(),
    };

    let fetched = if fetch_now {
        Some(refresh_source_cache(store, &entry)?)
    } else {
        None
    };

    config.sources.push(entry.clone());
    config.sources.sort_by(|a, b| a.name.cmp(&b.name));
    write_sources_config(store, &config)?;

    Ok(SourceStatus {
        name: entry.name,
        url: entry.url,
        ephemeral: false,
        cached: fetched.is_some(),
        pack_count: fetched.as_ref().map(|idx| idx.packs.len()),
        generated_at: fetched.and_then(|idx| idx.generated_at),
    })
}

/// Lists all configured sources (persisted `sources.json` + `MECHCORE_PACK_SOURCES`).
pub(crate) fn source_list(store: &Path) -> Result<Vec<SourceStatus>, Failure> {
    let mut statuses = Vec::new();
    for (entry, ephemeral) in effective_sources(store)? {
        let cached_index = read_cached_index_if_present(store, &entry.name)?;
        statuses.push(SourceStatus {
            name: entry.name,
            url: entry.url,
            ephemeral,
            cached: cached_index.is_some(),
            pack_count: cached_index.as_ref().map(|idx| idx.packs.len()),
            generated_at: cached_index.and_then(|idx| idx.generated_at),
        });
    }
    Ok(statuses)
}

/// Refreshes cached `index.json` snapshots for one or all configured sources.
pub(crate) fn source_update(
    store: &Path,
    name: Option<&str>,
) -> Result<Vec<SourceStatus>, Failure> {
    let sources = effective_sources(store)?;
    if let Some(target) = name
        && !sources.iter().any(|(entry, _)| entry.name == target)
    {
        return Err(Failure::usage(format!(
            "unknown pack source {target:?}; run `mechcore pack source list` to inspect configured sources"
        )));
    }

    let mut updated = Vec::new();
    for (entry, ephemeral) in sources {
        if let Some(target) = name
            && entry.name != target
        {
            continue;
        }
        let index = refresh_source_cache(store, &entry)?;
        updated.push(SourceStatus {
            name: entry.name,
            url: entry.url,
            ephemeral,
            cached: true,
            pack_count: Some(index.packs.len()),
            generated_at: index.generated_at,
        });
    }
    Ok(updated)
}

/// Removes a named source from `<store>/sources.json` and deletes its cache.
pub(crate) fn source_remove(store: &Path, name: &str) -> Result<SourceEntry, Failure> {
    let mut config = read_sources_config(store)?;
    let Some(pos) = config.sources.iter().position(|entry| entry.name == name) else {
        return Err(Failure::refused(format!(
            "pack source {name:?} is not configured in {}",
            sources_config_path(store).display()
        )));
    };
    let removed = config.sources.remove(pos);
    write_sources_config(store, &config)?;
    let cache_file = source_cache_path(store, name);
    if cache_file.exists() {
        let _ = fs::remove_file(&cache_file);
    }
    Ok(removed)
}

/// Installs a pack or overlay into `store` from a local directory, local
/// `.zip` archive, direct URL (`https://` or `file://`), or configured source
/// logical reference (`<id>[@<version>]`).
pub(crate) fn install_pack(
    store: &Path,
    target: &str,
    source_name: Option<&str>,
    expected_sha256: Option<&str>,
    force: bool,
) -> Result<InstalledPack, Failure> {
    if let Some(hex) = expected_sha256 {
        validate_sha256_hex("--sha256", hex)?;
    }

    if target.starts_with("github:") {
        if source_name.is_some() {
            return Err(Failure::usage("--source cannot be used with github:"));
        }
        let (local, _) = crate::github::single(store, target, false, expected_sha256)?;
        let (file, dir) = split_zip_path(&local);
        return install_from_archive_file(store, file, dir, target, expected_sha256, None, force);
    }

    if is_remote_url(target) {
        if source_name.is_some() {
            return Err(Failure::usage(
                "--source only applies when installing by logical <id>[@<version>], not by URL",
            ));
        }
        return install_from_url(store, target, target, expected_sha256, None, force);
    }

    if is_explicit_path(target) {
        if source_name.is_some() {
            return Err(Failure::usage(
                "--source only applies when installing by logical <id>[@<version>], not by local path",
            ));
        }
        let (path, subdir) = split_zip_path(Path::new(target));
        if !path.exists() {
            return Err(Failure::failed(format!(
                "pack path {} does not exist",
                path.display()
            )));
        }
        if path.is_dir() {
            if subdir.is_some() {
                return Err(Failure::usage("ZIP selector requires a file"));
            }
            if expected_sha256.is_some() {
                return Err(Failure::usage(
                    "--sha256 applies to .zip archives or URLs, not directories",
                ));
            }
            return install_from_dir(store, path, force);
        }
        return install_from_archive_file(
            store,
            path,
            subdir,
            &format!("file:{target}"),
            expected_sha256,
            None,
            force,
        );
    }

    let (id, version) = parse_pack_ref(target)?;
    let (matched_source, entry) = resolve_source_entry(store, id, version, source_name)?;
    if let Some(cli_sha) = expected_sha256
        && !cli_sha.eq_ignore_ascii_case(&entry.sha256)
    {
        return Err(Failure::refused(format!(
            "--sha256 ({cli_sha}) disagrees with source {:?} index sha256 ({})",
            matched_source, entry.sha256
        )));
    }
    install_from_url(
        store,
        &entry.url,
        &format!("source:{matched_source}"),
        Some(&entry.sha256),
        entry.fingerprint.as_deref(),
        force,
    )
}

/// Removes one installed pack or overlay from `store`.
pub(crate) fn remove_pack(
    store: &Path,
    target: &str,
    overlay: bool,
) -> Result<RemovedPack, Failure> {
    let (id, version) = parse_pack_ref(target)?;
    let kind = if overlay {
        PackKind::Overlay
    } else {
        PackKind::Pack
    };
    let id_dir = bucket_dir(store, kind).join(id);
    let installed_versions = installed_versions_for_id(&id_dir)?;

    if installed_versions.is_empty() {
        let other_kind = if overlay {
            PackKind::Pack
        } else {
            PackKind::Overlay
        };
        let other_versions = installed_versions_for_id(&bucket_dir(store, other_kind).join(id))?;
        if !other_versions.is_empty() {
            let flag_hint = if overlay {
                "omit --overlay"
            } else {
                "pass --overlay"
            };
            return Err(Failure::refused(format!(
                "{} {id:?} is not installed, but a {} with that id exists ({flag_hint} to remove it)",
                kind.label(),
                other_kind.label()
            )));
        }
        return Err(Failure::refused(format!(
            "{} {id:?} is not installed in {}",
            kind.label(),
            store.display()
        )));
    }

    let chosen_version = if let Some(ver) = version {
        if !installed_versions.iter().any(|item| item == ver) {
            return Err(Failure::refused(format!(
                "{} {id}@{ver} is not installed (installed versions: {})",
                kind.label(),
                installed_versions.join(", ")
            )));
        }
        ver.to_owned()
    } else {
        if installed_versions.len() > 1 {
            return Err(Failure::usage(format!(
                "multiple versions of {} {id:?} are installed ({}); specify {id}@<version>",
                kind.label(),
                installed_versions.join(", ")
            )));
        }
        installed_versions[0].clone()
    };

    let target_dir = id_dir.join(&chosen_version);
    fs::remove_dir_all(&target_dir).map_err(|error| {
        format_io_failure(&format!("cannot remove {}", target_dir.display()), &error)
    })?;
    if read_sorted_subdirs(&id_dir).is_ok_and(|subs| subs.is_empty()) {
        let _ = fs::remove_dir(&id_dir);
    }

    Ok(RemovedPack {
        id: id.to_owned(),
        version: chosen_version,
        kind,
        path: target_dir,
    })
}

fn install_from_url(
    store: &Path,
    url: &str,
    source_label: &str,
    expected_sha256: Option<&str>,
    expected_fingerprint: Option<&str>,
    force: bool,
) -> Result<InstalledPack, Failure> {
    let (url, subdir) = url
        .split_once('#')
        .map_or((url, None), |(file, dir)| (file, Some(dir)));
    validate_remote_url(url)?;
    let bytes = fetch_url_bytes(url, MAX_DOWNLOAD_ARCHIVE_BYTES)?;
    fs::create_dir_all(store)
        .map_err(|error| format_io_failure("cannot create Pack Store", &error))?;
    let mut temp_archive = tempfile::NamedTempFile::new_in(store)
        .map_err(|error| format_io_failure("cannot create temp archive in Pack Store", &error))?;
    std::io::Write::write_all(temp_archive.as_file_mut(), &bytes)
        .map_err(|error| format_io_failure("cannot write downloaded archive", &error))?;
    std::io::Write::flush(temp_archive.as_file_mut())
        .map_err(|error| format_io_failure("cannot flush downloaded archive", &error))?;

    install_from_archive_file(
        store,
        temp_archive.path(),
        subdir,
        source_label,
        expected_sha256,
        expected_fingerprint,
        force,
    )
}

fn install_from_archive_file(
    store: &Path,
    archive_path: &Path,
    subdir: Option<&str>,
    source_label: &str,
    expected_sha256: Option<&str>,
    expected_fingerprint: Option<&str>,
    force: bool,
) -> Result<InstalledPack, Failure> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    fs::File::open(archive_path)
        .and_then(|mut file| std::io::copy(&mut file, &mut digest))
        .map_err(|error| format_io_failure("cannot hash ZIP", &error))?;
    let actual_sha256 = format!("{:x}", digest.finalize());
    if let Some(expected) = expected_sha256
        && !actual_sha256.eq_ignore_ascii_case(expected)
    {
        return Err(Failure::refused(format!(
            "sha256 mismatch for {}: expected {expected}, got {actual_sha256}",
            archive_path.display()
        )));
    }

    fs::create_dir_all(store)
        .map_err(|error| format_io_failure("cannot create Pack Store", &error))?;
    let staging = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(store)
        .map_err(|error| format_io_failure("cannot create staging dir in Pack Store", &error))?;
    extract_archive_to_dir(archive_path, subdir, staging.path()).map_err(Failure::refused)?;
    let inspection = inspect_pack(staging.path()).map_err(Failure::refused)?;

    if let Some(expected_fp) = expected_fingerprint {
        match &inspection.fingerprint {
            Some(actual_fp) if actual_fp.eq_ignore_ascii_case(expected_fp) => {}
            Some(actual_fp) => {
                return Err(Failure::refused(format!(
                    "fingerprint mismatch for {}@{}: index declares {expected_fp}, compiled pack has {actual_fp}",
                    inspection.id, inspection.version
                )));
            }
            None => {
                return Err(Failure::refused(format!(
                    "index declares fingerprint {expected_fp}, but {}@{} is an overlay without a rule fingerprint",
                    inspection.id, inspection.version
                )));
            }
        }
    }

    commit_staged_install(
        store,
        staging,
        &inspection,
        Some(actual_sha256),
        source_label,
        force,
    )
}

fn install_from_dir(store: &Path, dir: &Path, force: bool) -> Result<InstalledPack, Failure> {
    let canonical = fs::canonicalize(dir)
        .map_err(|error| format_io_failure(&format!("cannot resolve {}", dir.display()), &error))?;
    let inspection = inspect_pack(&canonical).map_err(Failure::refused)?;

    fs::create_dir_all(store)
        .map_err(|error| format_io_failure("cannot create Pack Store", &error))?;
    let staging = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(store)
        .map_err(|error| format_io_failure("cannot create staging dir in Pack Store", &error))?;
    copy_pack_dir(&canonical, staging.path())?;
    let rechecked = inspect_pack(staging.path()).map_err(Failure::refused)?;
    if rechecked.fingerprint != inspection.fingerprint {
        return Err(Failure::failed(
            "staged directory fingerprint diverged from source directory",
        ));
    }

    commit_staged_install(
        store,
        staging,
        &rechecked,
        None,
        &format!("dir:{}", canonical.display()),
        force,
    )
}

fn commit_staged_install(
    store: &Path,
    staging: tempfile::TempDir,
    inspection: &PackInspection,
    sha256: Option<String>,
    source_label: &str,
    force: bool,
) -> Result<InstalledPack, Failure> {
    validate_version_segment(&inspection.version)?;
    let id_dir = bucket_dir(store, inspection.kind).join(&inspection.id);
    fs::create_dir_all(&id_dir).map_err(|error| {
        format_io_failure(&format!("cannot create {}", id_dir.display()), &error)
    })?;
    let dest = id_dir.join(&inspection.version);
    if dest.exists() {
        if !force {
            return Err(Failure::refused(format!(
                "{} {}@{} is already installed at {} (pass --force to replace)",
                inspection.kind.label(),
                inspection.id,
                inspection.version,
                dest.display()
            )));
        }
        fs::remove_dir_all(&dest).map_err(|error| {
            format_io_failure(&format!("cannot replace {}", dest.display()), &error)
        })?;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let metadata = InstallMetadata {
        id: inspection.id.clone(),
        version: inspection.version.clone(),
        kind: inspection.kind,
        compat_build: inspection.compat_build.clone(),
        extends: inspection.extends.clone(),
        fingerprint: inspection.fingerprint.clone(),
        sha256,
        source: source_label.to_owned(),
        installed_at_unix: now,
    };
    let meta_json = serde_json::to_string_pretty(&metadata)
        .map_err(|error| Failure::failed(format!("cannot serialize install metadata: {error}")))?;
    fs::write(
        staging.path().join(INSTALL_META_FILE),
        format!("{meta_json}\n"),
    )
    .map_err(|error| format_io_failure("cannot write install metadata", &error))?;

    let staged_path = staging.keep();
    if let Err(error) = fs::rename(&staged_path, &dest) {
        let _ = fs::remove_dir_all(&staged_path);
        return Err(format_io_failure(
            &format!("cannot move staged pack into {}", dest.display()),
            &error,
        ));
    }

    Ok(InstalledPack {
        id: metadata.id,
        version: metadata.version,
        kind: metadata.kind,
        compat_build: metadata.compat_build,
        extends: metadata.extends,
        fingerprint: metadata.fingerprint,
        sha256: metadata.sha256,
        source: metadata.source,
        path: dest,
    })
}

fn copy_pack_dir(src: &Path, dst: &Path) -> Result<(), Failure> {
    let entries = fs::read_dir(src)
        .map_err(|error| format_io_failure(&format!("cannot read {}", src.display()), &error))?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            format_io_failure(&format!("cannot read entry in {}", src.display()), &error)
        })?;
        let name = entry.file_name();
        if let Some(text) = name.to_str()
            && matches!(text, ".DS_Store" | ".git" | INSTALL_META_FILE)
        {
            continue;
        }
        let src_path = entry.path();
        let meta = fs::symlink_metadata(&src_path).map_err(|error| {
            format_io_failure(&format!("cannot stat {}", src_path.display()), &error)
        })?;
        if meta.file_type().is_symlink() {
            return Err(Failure::refused(format!(
                "symlinks are forbidden inside a ModPack directory: {}",
                src_path.display()
            )));
        }
        let dst_path = dst.join(&name);
        if meta.is_dir() {
            fs::create_dir_all(&dst_path).map_err(|error| {
                format_io_failure(&format!("cannot create {}", dst_path.display()), &error)
            })?;
            copy_pack_dir(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|error| {
                format_io_failure(&format!("cannot copy {}", src_path.display()), &error)
            })?;
        }
    }
    Ok(())
}

fn resolve_source_entry(
    store: &Path,
    id: &str,
    version: Option<&str>,
    source_name: Option<&str>,
) -> Result<(String, IndexPackEntry), Failure> {
    let sources = effective_sources(store)?;
    if sources.is_empty() {
        return Err(Failure::usage(format!(
            "cannot resolve {id:?}: no pack sources are configured; pass a path/URL or add a source with `mechcore pack source add <name> <url>`"
        )));
    }
    if let Some(target_source) = source_name
        && !sources.iter().any(|(entry, _)| entry.name == target_source)
    {
        return Err(Failure::usage(format!(
            "unknown pack source {target_source:?}; run `mechcore pack source list` to inspect configured sources"
        )));
    }

    let mut per_source_best: Vec<(String, IndexPackEntry)> = Vec::new();
    for (source, _) in sources {
        if let Some(target_source) = source_name
            && source.name != target_source
        {
            continue;
        }
        let index = match read_cached_index_if_present(store, &source.name)? {
            Some(cached) => cached,
            None => refresh_source_cache(store, &source)?,
        };
        let mut matches: Vec<IndexPackEntry> = index
            .packs
            .into_iter()
            .filter(|entry| entry.id == id && version.is_none_or(|wanted| entry.version == wanted))
            .collect();
        if matches.is_empty() {
            continue;
        }
        matches.sort_by(|a, b| cmp_versions(&a.version, &b.version));
        if let Some(best) = matches.pop() {
            per_source_best.push((source.name, best));
        }
    }

    match per_source_best.len() {
        0 => {
            let label = match version {
                Some(ver) => format!("{id}@{ver}"),
                None => id.to_owned(),
            };
            Err(Failure::refused(format!(
                "pack {label:?} was not found in configured sources (run `mechcore pack source update` to refresh indexes)"
            )))
        }
        1 => Ok(per_source_best.remove(0)),
        _ => {
            let names: Vec<&str> = per_source_best
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            Err(Failure::refused(format!(
                "pack {id:?} is offered by multiple sources ({}); pass --source <name> to disambiguate",
                names.join(", ")
            )))
        }
    }
}

fn read_installed_entry(pack_dir: &Path, kind: PackKind) -> Result<InstalledPack, Failure> {
    let meta_path = pack_dir.join(INSTALL_META_FILE);
    if meta_path.is_file()
        && let Ok(text) = fs::read_to_string(&meta_path)
        && let Ok(meta) = serde_json::from_str::<InstallMetadata>(&text)
    {
        return Ok(InstalledPack {
            id: meta.id,
            version: meta.version,
            kind: meta.kind,
            compat_build: meta.compat_build,
            extends: meta.extends,
            fingerprint: meta.fingerprint,
            sha256: meta.sha256,
            source: meta.source,
            path: pack_dir.to_path_buf(),
        });
    }
    let inspected = inspect_pack(pack_dir).map_err(Failure::failed)?;
    Ok(InstalledPack {
        id: inspected.id,
        version: inspected.version,
        kind,
        compat_build: inspected.compat_build,
        extends: inspected.extends,
        fingerprint: inspected.fingerprint,
        sha256: None,
        source: "manual".to_owned(),
        path: pack_dir.to_path_buf(),
    })
}

fn sources_config_path(store: &Path) -> PathBuf {
    store.join("sources.json")
}

fn source_cache_path(store: &Path, name: &str) -> PathBuf {
    store
        .join("cache")
        .join("sources")
        .join(format!("{name}.json"))
}

fn read_sources_config(store: &Path) -> Result<SourcesConfig, Failure> {
    let path = sources_config_path(store);
    if !path.is_file() {
        return Ok(SourcesConfig::default());
    }
    let text = fs::read_to_string(&path)
        .map_err(|error| format_io_failure(&format!("cannot read {}", path.display()), &error))?;
    let config: SourcesConfig = serde_json::from_str(&text)
        .map_err(|error| Failure::failed(format!("invalid {}: {error}", path.display())))?;
    if config.schema_version != SOURCES_SCHEMA_VERSION {
        return Err(Failure::failed(format!(
            "unsupported sources.json schema_version {}, expected {SOURCES_SCHEMA_VERSION}",
            config.schema_version
        )));
    }
    Ok(config)
}

fn write_sources_config(store: &Path, config: &SourcesConfig) -> Result<(), Failure> {
    fs::create_dir_all(store)
        .map_err(|error| format_io_failure("cannot create Pack Store", &error))?;
    let json = serde_json::to_string_pretty(config)
        .map_err(|error| Failure::failed(format!("cannot serialize sources.json: {error}")))?;
    let path = sources_config_path(store);
    let mut temp = tempfile::NamedTempFile::new_in(store)
        .map_err(|error| format_io_failure("cannot create temp sources.json", &error))?;
    std::io::Write::write_all(temp.as_file_mut(), format!("{json}\n").as_bytes())
        .map_err(|error| format_io_failure("cannot write sources.json", &error))?;
    temp.persist(&path)
        .map_err(|error| format_io_failure("cannot save sources.json", &error.error))?;
    Ok(())
}

fn effective_sources(store: &Path) -> Result<Vec<(SourceEntry, bool)>, Failure> {
    let mut entries: Vec<(SourceEntry, bool)> = read_sources_config(store)?
        .sources
        .into_iter()
        .map(|entry| (entry, false))
        .collect();
    if let Ok(raw) = std::env::var("MECHCORE_PACK_SOURCES")
        && !raw.trim().is_empty()
    {
        for item in raw.split(',') {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((name, url)) = trimmed.split_once('=') else {
                return Err(Failure::usage(format!(
                    "invalid MECHCORE_PACK_SOURCES entry {trimmed:?}: expected name=url"
                )));
            };
            let name = name.trim();
            let url = url.trim();
            validate_source_name(name)?;
            validate_remote_url(url)?;
            entries.retain(|(existing, _)| existing.name != name);
            entries.push((
                SourceEntry {
                    name: name.to_owned(),
                    url: url.to_owned(),
                },
                true,
            ));
        }
    }
    entries.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    Ok(entries)
}

fn refresh_source_cache(store: &Path, source: &SourceEntry) -> Result<PackIndex, Failure> {
    let bytes = fetch_url_bytes(&source.url, MAX_INDEX_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|error| {
        Failure::failed(format!(
            "source {:?} index is not valid UTF-8: {error}",
            source.name
        ))
    })?;
    let index = parse_and_validate_index(&text, &source.name)?;

    let cache_dir = store.join("cache").join("sources");
    fs::create_dir_all(&cache_dir)
        .map_err(|error| format_io_failure("cannot create source cache directory", &error))?;
    let cache_path = source_cache_path(store, &source.name);
    let mut temp = tempfile::NamedTempFile::new_in(&cache_dir)
        .map_err(|error| format_io_failure("cannot create temp source cache file", &error))?;
    std::io::Write::write_all(temp.as_file_mut(), text.as_bytes())
        .map_err(|error| format_io_failure("cannot write source cache file", &error))?;
    temp.persist(&cache_path)
        .map_err(|error| format_io_failure("cannot save source cache file", &error.error))?;
    Ok(index)
}

fn load_cached_index(store: &Path, name: &str) -> Result<PackIndex, Failure> {
    read_cached_index_if_present(store, name)?.ok_or_else(|| {
        Failure::refused(format!(
            "source {name:?} has no cached index yet; run `mechcore pack source update {name}` or pass `--refresh`"
        ))
    })
}

fn read_cached_index_if_present(store: &Path, name: &str) -> Result<Option<PackIndex>, Failure> {
    let path = source_cache_path(store, name);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)
        .map_err(|error| format_io_failure(&format!("cannot read {}", path.display()), &error))?;
    parse_and_validate_index(&text, name).map(Some)
}

fn parse_and_validate_index(text: &str, source_name: &str) -> Result<PackIndex, Failure> {
    let index: PackIndex = serde_json::from_str(text).map_err(|error| {
        Failure::refused(format!(
            "invalid index.json from source {source_name:?}: {error}"
        ))
    })?;
    if index.schema_version != INDEX_SCHEMA_VERSION {
        return Err(Failure::refused(format!(
            "unsupported index.json schema_version {} from source {source_name:?}, expected {INDEX_SCHEMA_VERSION}",
            index.schema_version
        )));
    }
    for entry in &index.packs {
        validate_pack_id(&entry.id)?;
        validate_version_segment(&entry.version)?;
        validate_remote_url(&entry.url)?;
        validate_sha256_hex("index entry sha256", &entry.sha256)?;
        if let Some(fp) = &entry.fingerprint {
            validate_sha256_hex("index entry fingerprint", fp)?;
        }
    }
    Ok(index)
}

pub(crate) fn fetch_url_bytes(url: &str, max_bytes: u64) -> Result<Vec<u8>, Failure> {
    if let Some(file_path) = url.strip_prefix("file://") {
        let path = Path::new(file_path);
        let file = fs::File::open(path)
            .map_err(|error| format_io_failure(&format!("cannot open {url}"), &error))?;
        let mut bytes = Vec::new();
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format_io_failure(&format!("cannot read {url}"), &error))?;
        if bytes.len() as u64 > max_bytes {
            return Err(Failure::refused(format!(
                "{url} exceeds maximum download size ({max_bytes} bytes)"
            )));
        }
        return Ok(bytes);
    }

    if url.starts_with("https://") {
        #[allow(
            deprecated,
            reason = "ring avoids aws-lc-rs CMake/C++ build dependency for static musl and Nix builds"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let mut response = agent
            .get(url)
            .header("User-Agent", "mechcore")
            .call()
            .map_err(|error| Failure::failed(format!("cannot fetch {url}: {error}")))?;
        let mut reader = response
            .body_mut()
            .as_reader()
            .take(max_bytes.saturating_add(1));
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).map_err(|error| {
            Failure::failed(format!("cannot read response from {url}: {error}"))
        })?;
        if bytes.len() as u64 > max_bytes {
            return Err(Failure::refused(format!(
                "{url} exceeds maximum download size ({max_bytes} bytes)"
            )));
        }
        return Ok(bytes);
    }

    Err(Failure::usage(format!(
        "unsupported URL scheme {url:?}: only `https://` (or local `file://`) is permitted"
    )))
}

fn is_remote_url(raw: &str) -> bool {
    raw.starts_with("https://") || raw.starts_with("http://") || raw.starts_with("file://")
}

fn validate_remote_url(url: &str) -> Result<(), Failure> {
    if url.starts_with("https://") || url.starts_with("file://") {
        if url.trim().len() <= "file://".len() {
            return Err(Failure::usage(format!("URL {url:?} is incomplete")));
        }
        return Ok(());
    }
    Err(Failure::usage(format!(
        "unsupported source or pack URL {url:?}: only `https://` (or `file://` for local testing) is allowed"
    )))
}

fn validate_source_name(name: &str) -> Result<(), Failure> {
    if is_valid_identifier(name) {
        return Ok(());
    }
    Err(Failure::usage(format!(
        "invalid source name {name:?}: must be non-empty lowercase ASCII alphanumeric, '-' or '_'"
    )))
}

fn validate_sha256_hex(label: &str, hex: &str) -> Result<(), Failure> {
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err(Failure::usage(format!(
        "{label} must be a 64-character hexadecimal digest, got {hex:?}"
    )))
}

fn format_io_failure(context: &str, error: &std::io::Error) -> Failure {
    Failure::failed(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_installed_entry_rejects_uncompilable_manual_base_pack() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bad_pack = tmp.path().join("packs/sandbox/1.0.0");
        mechcore_modpack::testing::write_sandbox_dir(&bad_pack).expect("write sandbox pack");
        fs::create_dir_all(bad_pack.join("compat")).expect("mkdir compat");
        fs::write(
            bad_pack.join("compat/native_ids.yaml"),
            "units:\n  trooper: 2147483648\n",
        )
        .expect("write native_ids");

        let err = read_installed_entry(&bad_pack, PackKind::Pack)
            .unwrap_err()
            .reason()
            .to_owned();
        assert!(err.contains("overflows i32"), "{err}");
    }
}
