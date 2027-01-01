//! Single-environment `ModPack` v3 package manager, Lock v2 (`packs.lock`),
//! transactional `add`/`remove`/`update`, offline `list`/`inspect`, and
//! ephemeral `--pack`/`--mode`/`--override-input` runtime resolution.

pub(crate) mod fetch;
pub(crate) mod tx;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mechcore_engine::{DEFAULT_MODE_SLUG, MechEngine, inspect_pack};
use mechcore_modpack::{
    GitHubPackageRef, GitHubSource, LoadedAssets, LoadedManifestInfo, PackageGraph, PackageRef,
    extract_archive_to_dir, read_manifest_info, split_zip_path, validate_package_id,
    validate_subdir,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cli::Failure;
use fetch::{Fetch, SourceDownloadCache, check_hex, fetch_url_bytes};
use tx::{
    FaultInjector, LOCK_FILE, PACKS_DIR, SharedEnvLock, TransactionWorkspace, copy_pack_dir_safely,
    lock_exclusive_and_recover, lock_shared_and_recover,
};

/// Current `packs.lock` format version.
pub(crate) const LOCK_VERSION: u32 = 2;

/// Default root GitHub package reference loaded from `default-profile`.
pub(crate) const DEFAULT_ROOT_REF: &str = include_str!("../../default-profile");

/// Internal environment variable carrying a parent process's pre-resolved
/// closure snapshot (`{ "closure": [...], "mode": Option<String> }`) to Bot
/// child processes so they never re-resolve HEAD or drift across CWDs.
pub(crate) const EXEC_CLOSURE_ENV: &str = "MECHCORE_EXEC_CLOSURE";

/// Resolves `<pack_home>` (`$MECHCORE_PACK_HOME` > `$XDG_DATA_HOME/mechcore` >
/// `%LOCALAPPDATA%\mechcore` [Windows] > `$HOME/.local/share/mechcore`).
pub(crate) fn pack_home() -> Result<PathBuf, Failure> {
    if let Some(home) = std::env::var_os("MECHCORE_PACK_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("mechcore"));
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(local).join("mechcore"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("mechcore"));
    }
    Err(Failure::failed(
        "cannot determine pack home directory: set MECHCORE_PACK_HOME, XDG_DATA_HOME, or HOME",
    ))
}

/// Pinned GitHub source commit and ZIP SHA-256 digest in `packs.lock` v2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourcePin {
    pub(crate) rev: String,
    pub(crate) sha256: String,
}

/// Persistent `<pack_home>/packs.lock` v2 manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockFile {
    pub(crate) version: u32,
    pub(crate) roots: BTreeMap<String, String>,
    pub(crate) sources: BTreeMap<String, SourcePin>,
}

impl LockFile {
    pub(crate) fn validate(&self) -> Result<(), Failure> {
        if self.version != LOCK_VERSION {
            return Err(Failure::refused(format!(
                "unsupported packs.lock version {}, expected {LOCK_VERSION}",
                self.version
            )));
        }
        for (id, raw_ref) in &self.roots {
            validate_package_id(id).map_err(Failure::refused)?;
            let parsed = PackageRef::parse_lock_entry(raw_ref).map_err(|e| {
                Failure::refused(format!("invalid lock root {id:?} = {raw_ref:?}: {e}"))
            })?;
            if let PackageRef::LocalSnapshot(local_id) = &parsed
                && local_id != id
            {
                return Err(Failure::refused(format!(
                    "lock root {id:?} has mismatched local marker {raw_ref:?}"
                )));
            }
        }
        for (source_key, pin) in &self.sources {
            let parsed = GitHubSource::parse(source_key).map_err(|e| {
                Failure::refused(format!("invalid lock source key {source_key:?}: {e}"))
            })?;
            if parsed.canonical() != *source_key {
                return Err(Failure::refused(format!(
                    "non-canonical lock source key {source_key:?}"
                )));
            }
            check_hex(&pin.rev, 40, "lock source rev")?;
            check_hex(&pin.sha256, 64, "lock source sha256")?;
        }
        Ok(())
    }

    pub(crate) fn to_pretty_bytes(&self) -> Result<Vec<u8>, Failure> {
        let mut s = serde_json::to_string_pretty(self)
            .map_err(|e| Failure::failed(format!("cannot serialize packs.lock: {e}")))?;
        s.push('\n');
        Ok(s.into_bytes())
    }
}

/// Distinguishes a brand-new environment from a populated/empty lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LockState {
    Missing,
    Present(LockFile),
}

/// Checks for legacy v1 Pack Store artifacts and refuses without mutating them.
fn check_legacy_layout(home: &Path) -> Result<(), Failure> {
    if !home.exists() {
        return Ok(());
    }
    let legacy_markers = [
        home.join("packs/packs.lock"),
        home.join("profiles"),
        home.join("overlays"),
        home.join("active-profile"),
        home.join("sources.json"),
        home.join("cache/github"),
        home.join("cache/sources"),
    ];
    for marker in legacy_markers {
        if marker.exists() {
            return Err(Failure::refused(format!(
                "legacy v1 Pack Store detected at {} (found {}); old profiles, overlays, and v1 locks are no longer supported—move the legacy directory aside or point MECHCORE_PACK_HOME to a fresh directory (existing data was not modified)",
                home.display(),
                marker.display()
            )));
        }
    }
    let packs_dir = home.join(PACKS_DIR);
    if packs_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&packs_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !path.join("pack.yaml").is_file() {
                // Check for legacy multi-version `<id>/<version>/pack.yaml` layout.
                if let Ok(subs) = fs::read_dir(&path) {
                    for sub in subs.flatten() {
                        if sub.path().join("pack.yaml").is_file() {
                            return Err(Failure::refused(format!(
                                "legacy multi-version pack directory detected at {}; move legacy Pack Store data aside or use a fresh MECHCORE_PACK_HOME (existing data was not modified)",
                                sub.path().display()
                            )));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Reads and validates `<pack_home>/packs.lock`, distinguishing missing, empty,
/// corrupted, orphaned, and legacy v1 environments.
pub(crate) fn read_lock_state(home: &Path) -> Result<LockState, Failure> {
    check_legacy_layout(home)?;
    let lock_path = home.join(LOCK_FILE);
    if !lock_path.exists() {
        let packs_dir = home.join(PACKS_DIR);
        if packs_dir.is_dir() {
            let has_entries = fs::read_dir(&packs_dir)
                .map_err(|e| Failure::failed(format!("cannot read {}: {e}", packs_dir.display())))?
                .filter_map(Result::ok)
                .any(|entry| {
                    !entry
                        .file_name()
                        .to_str()
                        .is_some_and(|s| s.starts_with('.'))
                });
            if has_entries {
                return Err(Failure::refused(format!(
                    "missing {} while installed data exists in {}; refusing to overwrite or auto-recover",
                    lock_path.display(),
                    packs_dir.display()
                )));
            }
        }
        return Ok(LockState::Missing);
    }

    let data = fs::read(&lock_path)
        .map_err(|e| Failure::failed(format!("cannot read {}: {e}", lock_path.display())))?;
    let raw_val: Value = serde_json::from_slice(&data)
        .map_err(|e| Failure::refused(format!("invalid {}: {e}", lock_path.display())))?;
    if raw_val.get("version").and_then(Value::as_u64) == Some(1) || raw_val.get("inputs").is_some()
    {
        return Err(Failure::refused(format!(
            "legacy v1 {} detected; old v1 inputs cannot be mapped to v2 roots—move legacy data aside or use a fresh MECHCORE_PACK_HOME",
            lock_path.display()
        )));
    }
    let lock: LockFile = serde_json::from_value(raw_val)
        .map_err(|e| Failure::refused(format!("invalid {}: {e}", lock_path.display())))?;
    lock.validate()?;
    Ok(LockState::Present(lock))
}

/// Loads and validates the installed [`PackageGraph`] from `lock` and
/// `<pack_home>/packs/<id>/` without touching the network or scanning orphan
/// directories.
fn load_installed_graph(home: &Path, lock: &LockFile) -> Result<PackageGraph, Failure> {
    let roots = parse_lock_roots(lock)?;
    let packs_dir = home.join(PACKS_DIR);
    let mut loader = |expected_id: Option<&str>,
                      reference: &PackageRef|
     -> Result<LoadedManifestInfo, String> {
        let id = expected_id.ok_or_else(|| format!("missing package id for {reference}"))?;
        let dir = packs_dir.join(id);
        if !dir.is_dir() {
            return Err(format!(
                "installed package {id:?} is missing at {} (environment is incomplete; refusing silent re-download)",
                dir.display()
            ));
        }
        let info = read_manifest_info(&dir)?;
        if info.manifest.id != id {
            return Err(format!(
                "installed directory {} declares mismatched pack id {:?}",
                dir.display(),
                info.manifest.id
            ));
        }
        if let PackageRef::GitHub(gh) = reference
            && !lock.sources.contains_key(&gh.source.canonical())
        {
            return Err(format!(
                "packs.lock is missing source pin for {} (required by {id:?})",
                gh.source.canonical()
            ));
        }
        Ok(info)
    };
    PackageGraph::resolve(&roots, &BTreeMap::new(), &mut loader).map_err(Failure::refused)
}

fn parse_lock_roots(lock: &LockFile) -> Result<Vec<(Option<String>, PackageRef)>, Failure> {
    let mut roots = Vec::with_capacity(lock.roots.len());
    for (id, raw_ref) in &lock.roots {
        let parsed = PackageRef::parse_lock_entry(raw_ref).map_err(Failure::refused)?;
        roots.push((Some(id.clone()), parsed));
    }
    Ok(roots)
}

/// Policy controlling which `GitHubSource`s refresh HEAD during a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RefreshPolicy {
    /// Keep all existing pinned sources at their locked rev; only query HEAD for
    /// brand-new sources.
    KeepPinned,
    /// Query HEAD once for every reachable remote `GitHubSource`.
    AllRemote,
    /// Query HEAD only for one specific `GitHubSource`; keep all other pins.
    Only(GitHubSource),
}

impl RefreshPolicy {
    fn should_refresh(&self, source: &GitHubSource) -> bool {
        match self {
            Self::KeepPinned => false,
            Self::AllRemote => true,
            Self::Only(target) => target == source,
        }
    }
}

/// Result of a committed transaction.
struct CommittedTx {
    lock: LockFile,
    graph: PackageGraph,
    staged_ids: BTreeSet<String>,
    removed_ids: BTreeSet<String>,
}

/// Stages, resolves, validates all affected modes/rules/assets, and atomically
/// publishes a candidate environment state.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_transaction(
    home: &Path,
    tx: TransactionWorkspace,
    current_lock: Option<&LockFile>,
    old_graph: Option<&PackageGraph>,
    candidate_roots: &[(Option<String>, PackageRef)],
    pre_staged: BTreeMap<String, PathBuf>,
    refresh: &RefreshPolicy,
    fetch: &mut Fetch<'_>,
    injector: &FaultInjector,
) -> Result<CommittedTx, Failure> {
    let packs_dir = home.join(PACKS_DIR);
    let mut download_cache = SourceDownloadCache::new(tx.downloads_dir());
    let mut staged_dirs: BTreeMap<String, PathBuf> = pre_staged;
    let mut new_sources: BTreeMap<String, SourcePin> = BTreeMap::new();
    let mut unkeyed_counter = 0usize;

    let mut loader = |expected_id: Option<&str>,
                      reference: &PackageRef|
     -> Result<LoadedManifestInfo, String> {
        match reference {
            PackageRef::LocalSnapshot(id) => {
                if let Some(staged) = staged_dirs.get(id) {
                    return read_manifest_info(staged);
                }
                let live = packs_dir.join(id);
                if !live.is_dir() {
                    return Err(format!(
                        "local snapshot {id:?} is missing at {}",
                        live.display()
                    ));
                }
                read_manifest_info(&live)
            }
            PackageRef::LocalPath { .. } => Err(format!(
                "ephemeral local path {reference} cannot be persisted into packs.lock"
            )),
            PackageRef::GitHub(gh_ref) => {
                let source_key = gh_ref.source.canonical();
                let should_refresh = refresh.should_refresh(&gh_ref.source);

                // Reuse unchanged installed directory when source is not refreshed
                // and the old graph already installed the exact same GitHubPackageRef.
                if !should_refresh
                    && let Some(id) = expected_id
                    && !staged_dirs.contains_key(id)
                    && let Some(old) = old_graph
                    && let Some(old_node) = old.node(id)
                    && old_node.reference == PackageRef::GitHub(gh_ref.clone())
                    && let Some(pin) = current_lock.and_then(|l| l.sources.get(&source_key))
                    && packs_dir.join(id).is_dir()
                {
                    let info = read_manifest_info(packs_dir.join(id))?;
                    new_sources.insert(source_key, pin.clone());
                    return Ok(info);
                }

                let existing_pin = current_lock.and_then(|l| l.sources.get(&source_key));
                let (rev, expected_sha) = if !should_refresh && let Some(pin) = existing_pin {
                    (pin.rev.clone(), Some(pin.sha256.as_str()))
                } else {
                    let head = download_cache
                        .resolve_head(&gh_ref.source, fetch)
                        .map_err(|f| f.reason().to_owned())?;
                    // Even during update, if rev did not change, verify bytes still match pinned sha256!
                    let sha = existing_pin
                        .filter(|p| p.rev == head)
                        .map(|p| p.sha256.as_str());
                    (head, sha)
                };

                // If refreshing yielded the exact same rev & sha256 and the exact same
                // ref is already installed on disk, reuse it without restaging.
                if let Some(id) = expected_id
                    && !staged_dirs.contains_key(id)
                    && let Some(old) = old_graph
                    && let Some(old_node) = old.node(id)
                    && old_node.reference == PackageRef::GitHub(gh_ref.clone())
                    && let Some(pin) = existing_pin
                    && pin.rev == rev
                    && packs_dir.join(id).is_dir()
                {
                    let info = read_manifest_info(packs_dir.join(id))?;
                    new_sources.insert(source_key, pin.clone());
                    return Ok(info);
                }

                let dl = download_cache
                    .ensure_archive(&gh_ref.source, &rev, expected_sha, fetch)
                    .map_err(|f| f.reason().to_owned())?;

                let temp_dest = tx
                    .tx_dir()
                    .join("staging")
                    .join(format!(".incoming-{unkeyed_counter}"));
                unkeyed_counter += 1;
                if temp_dest.exists() {
                    let _ = fs::remove_dir_all(&temp_dest);
                }
                extract_archive_to_dir(&dl.zip_path, gh_ref.subdir.as_deref(), &temp_dest)?;
                let info = read_manifest_info(&temp_dest)?;
                if let Some(exp) = expected_id
                    && info.manifest.id != exp
                {
                    let _ = fs::remove_dir_all(&temp_dest);
                    return Err(format!(
                        "package manifest id {:?} does not match expected id {exp:?} (from {gh_ref})",
                        info.manifest.id
                    ));
                }
                let final_stage = tx.staging_dir(&info.manifest.id);
                if final_stage.exists() {
                    let _ = fs::remove_dir_all(&final_stage);
                }
                fs::rename(&temp_dest, &final_stage).map_err(|e| {
                    format!(
                        "cannot stage {} -> {}: {e}",
                        temp_dest.display(),
                        final_stage.display()
                    )
                })?;
                staged_dirs.insert(info.manifest.id.clone(), final_stage);
                new_sources.insert(
                    source_key,
                    SourcePin {
                        rev: dl.rev,
                        sha256: dl.sha256,
                    },
                );
                Ok(info)
            }
        }
    };

    let candidate_graph = PackageGraph::resolve(candidate_roots, &BTreeMap::new(), &mut loader)
        .map_err(Failure::refused)?;

    // Ensure every reachable package has a concrete candidate directory.
    let candidate_dir = |id: &str| -> PathBuf {
        staged_dirs
            .get(id)
            .cloned()
            .unwrap_or_else(|| packs_dir.join(id))
    };

    // Validate every declared mode in its own transitive closure (rules, mode Starlark, compat, assets).
    validate_candidate_graph(&candidate_graph, &candidate_dir)?;

    // Assemble candidate LockFile (keeping only reachable GitHub sources).
    let mut lock_roots = BTreeMap::new();
    for root_id in candidate_graph.roots() {
        let node = candidate_graph
            .node(root_id)
            .expect("root exists in resolved graph");
        let entry = node
            .reference
            .lock_entry()
            .ok_or_else(|| Failure::refused(format!("cannot persist root {root_id:?}")))?;
        lock_roots.insert(root_id.clone(), entry);
    }

    let reachable_sources = candidate_graph.reachable_github_sources();
    let mut lock_sources = BTreeMap::new();
    for src in reachable_sources {
        let key = src.canonical();
        let pin = new_sources
            .get(&key)
            .or_else(|| current_lock.and_then(|l| l.sources.get(&key)))
            .cloned()
            .ok_or_else(|| {
                Failure::failed(format!(
                    "internal error: missing source pin for reachable source {key}"
                ))
            })?;
        lock_sources.insert(key, pin);
    }

    let candidate_lock = LockFile {
        version: LOCK_VERSION,
        roots: lock_roots,
        sources: lock_sources,
    };
    candidate_lock.validate()?;
    let lock_bytes = candidate_lock.to_pretty_bytes()?;

    // Only publish directories for packages that are actually reachable.
    let staged_ids: BTreeSet<String> = staged_dirs
        .keys()
        .filter(|id| candidate_graph.node(id).is_some())
        .cloned()
        .collect();
    let mut removed_ids = BTreeSet::new();
    if let Some(old) = old_graph {
        for old_id in old.nodes().keys() {
            if candidate_graph.node(old_id).is_none() {
                removed_ids.insert(old_id.clone());
            }
        }
    }

    tx.commit(&staged_ids, &removed_ids, &lock_bytes, injector)?;

    Ok(CommittedTx {
        lock: candidate_lock,
        graph: candidate_graph,
        staged_ids,
        removed_ids,
    })
}

fn validate_candidate_graph(
    graph: &PackageGraph,
    dir_for: &dyn Fn(&str) -> PathBuf,
) -> Result<(), Failure> {
    // 1. Validate every declared mode in its declaring package's closure.
    for (mode_slug, owner_id) in graph.modes() {
        let closure = graph.closure_for(owner_id).map_err(Failure::refused)?;
        let paths: Vec<PathBuf> = closure.iter().map(|n| dir_for(&n.id)).collect();
        let engine = MechEngine::load_closure_with_mode(&paths, Some(mode_slug))?;
        engine.load_assets()?;
    }

    // 2. Validate every root closure that declares no mode of its own.
    for root_id in graph.roots() {
        let node = graph.node(root_id).expect("root exists");
        if !node.declared_modes.is_empty() {
            continue;
        }
        let closure = graph.closure_for(root_id).map_err(Failure::refused)?;
        let paths: Vec<PathBuf> = closure.iter().map(|n| dir_for(&n.id)).collect();
        let has_world = paths.iter().any(|p| p.join("rules/world.yaml").is_file());
        if has_world {
            let engine = MechEngine::load_closure(&paths)?;
            engine.load_assets()?;
        } else {
            // Extension/asset-only root without world: inspect each package & validate assets closure.
            for p in &paths {
                inspect_pack(p).map_err(Failure::refused)?;
            }
            LoadedAssets::load_packs(&paths).map_err(Failure::refused)?;
        }
    }
    Ok(())
}

/// Ensures a brand-new environment (`LockState::Missing`) is initialized with
/// the default root package from `default-profile`. Never restores default pack if an
/// explicit empty `packs.lock` already exists!
pub(crate) fn ensure_default_initialized(
    home: &Path,
    fetch: &mut Fetch<'_>,
) -> Result<LockFile, Failure> {
    ensure_default_initialized_with_faults(home, fetch, &FaultInjector::none())
}

pub(crate) fn ensure_default_initialized_with_faults(
    home: &Path,
    fetch: &mut Fetch<'_>,
    injector: &FaultInjector,
) -> Result<LockFile, Failure> {
    let _guard = lock_exclusive_and_recover(home)?;
    match read_lock_state(home)? {
        LockState::Present(lock) => Ok(lock),
        LockState::Missing => {
            let gh_ref =
                GitHubPackageRef::parse(DEFAULT_ROOT_REF.trim()).map_err(Failure::failed)?;
            let tx = TransactionWorkspace::start(home)?;
            let roots = vec![(None, PackageRef::GitHub(gh_ref))];
            let committed = run_transaction(
                home,
                tx,
                None,
                None,
                &roots,
                BTreeMap::new(),
                &RefreshPolicy::KeepPinned,
                fetch,
                injector,
            )?;
            Ok(committed.lock)
        }
    }
}

/// Summary returned by [`add_pack`].
#[derive(Clone, Debug, Serialize)]
pub(crate) struct AddReport {
    pub(crate) id: String,
    pub(crate) source: String,
    pub(crate) action: &'static str,
    pub(crate) installed: Vec<String>,
    pub(crate) removed: Vec<String>,
}

/// `mechcore pack add <github-ref | local-dir | local-zip[#subdir]>`.
pub(crate) fn add_pack(home: &Path, target: &str) -> Result<AddReport, Failure> {
    add_pack_with(home, target, &mut fetch_url_bytes, &FaultInjector::none())
}

#[allow(clippy::too_many_lines)]
pub(crate) fn add_pack_with(
    home: &Path,
    target: &str,
    fetch: &mut Fetch<'_>,
    injector: &FaultInjector,
) -> Result<AddReport, Failure> {
    let _guard = lock_exclusive_and_recover(home)?;
    let (current_lock, old_graph) = match read_lock_state(home)? {
        LockState::Missing => (None, None),
        LockState::Present(lock) => {
            let graph = load_installed_graph(home, &lock)?;
            (Some(lock), Some(graph))
        }
    };

    let tx = TransactionWorkspace::start(home)?;
    let mut candidate_roots: Vec<(Option<String>, PackageRef)> = current_lock
        .as_ref()
        .map(parse_lock_roots)
        .transpose()?
        .unwrap_or_default();
    let mut pre_staged = BTreeMap::new();

    let (target_id, target_source_label, action): (Option<String>, String, &'static str) = if target
        .starts_with("github:")
    {
        let gh_ref = GitHubPackageRef::parse(target).map_err(Failure::usage)?;
        let pkg_ref = PackageRef::GitHub(gh_ref.clone());

        // Check if already a root or transitive dependency with identical/conflicting ref.
        let already_root = candidate_roots.iter().any(|(_, r)| r == &pkg_ref);
        if !already_root {
            candidate_roots.push((None, pkg_ref));
        }
        let label = gh_ref.canonical();
        let act = if already_root { "unchanged" } else { "added" };
        (None, label, act)
    } else {
        // Local directory or `.zip[#subdir]` snapshot.
        let raw_path = target.strip_prefix("path:").unwrap_or(target);
        let (file_part, subdir) = split_zip_path(Path::new(raw_path));
        if let Some(sub) = subdir {
            validate_subdir(sub).map_err(Failure::usage)?;
        }
        if !file_part.exists() {
            return Err(Failure::usage(format!(
                "local pack path does not exist: {}",
                file_part.display()
            )));
        }

        let temp_dest = tx.tx_dir().join("staging").join(".local-incoming");
        if file_part.is_dir() {
            if subdir.is_some() {
                return Err(Failure::usage(format!(
                    "ZIP selector requires a .zip file: {target:?}"
                )));
            }
            copy_pack_dir_safely(file_part, &temp_dest, &[home])?;
        } else if file_part.is_file() {
            extract_archive_to_dir(file_part, subdir, &temp_dest).map_err(Failure::refused)?;
        } else {
            return Err(Failure::usage(format!(
                "local pack path is neither a directory nor a regular file: {}",
                file_part.display()
            )));
        }

        let info = read_manifest_info(&temp_dest).map_err(Failure::refused)?;
        let id = info.manifest.id.clone();
        let local_ref = PackageRef::LocalSnapshot(id.clone());

        // Conflict check: cannot implicitly replace a remote GitHub package of the same ID!
        if let Some(old) = &old_graph
            && let Some(existing) = old.node(&id)
            && existing.reference != local_ref
        {
            return Err(Failure::refused(format!(
                "source conflict for package {id:?}: already installed from {}, cannot install local snapshot (remove the existing package first)",
                existing.reference
            )));
        }

        let final_stage = tx.staging_dir(&id);
        fs::rename(&temp_dest, &final_stage).map_err(|e| {
            Failure::failed(format!(
                "cannot stage local snapshot {} -> {}: {e}",
                temp_dest.display(),
                final_stage.display()
            ))
        })?;
        pre_staged.insert(id.clone(), final_stage);

        let existed = candidate_roots
            .iter()
            .any(|(eid, _)| eid.as_deref() == Some(id.as_str()));
        if !existed {
            candidate_roots.push((Some(id.clone()), local_ref));
        }
        let act = if existed { "replaced" } else { "added" };
        (Some(id), "local".to_owned(), act)
    };

    let committed = run_transaction(
        home,
        tx,
        current_lock.as_ref(),
        old_graph.as_ref(),
        &candidate_roots,
        pre_staged,
        &RefreshPolicy::KeepPinned,
        fetch,
        injector,
    )?;

    let resolved_id = if let Some(id) = target_id {
        id
    } else {
        // Find which root matches `target_source_label`.
        let gh_ref = GitHubPackageRef::parse(&target_source_label).map_err(Failure::failed)?;
        let wanted = PackageRef::GitHub(gh_ref);
        committed
            .graph
            .nodes()
            .values()
            .find(|n| n.reference == wanted)
            .map(|n| n.id.clone())
            .ok_or_else(|| Failure::failed("internal error: added root not found in graph"))?
    };

    let action = if action == "added"
        && old_graph
            .as_ref()
            .and_then(|g| g.node(&resolved_id))
            .is_some_and(|n| !n.is_root)
    {
        "promoted"
    } else {
        action
    };

    Ok(AddReport {
        id: resolved_id,
        source: target_source_label,
        action,
        installed: committed.staged_ids.into_iter().collect(),
        removed: committed.removed_ids.into_iter().collect(),
    })
}

/// Summary returned by [`remove_pack`].
#[derive(Clone, Debug, Serialize)]
pub(crate) struct RemoveReport {
    pub(crate) id: String,
    pub(crate) status: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) dependents: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) removed: Vec<String>,
}

/// `mechcore pack remove <id>`.
pub(crate) fn remove_pack(home: &Path, id: &str) -> Result<RemoveReport, Failure> {
    remove_pack_with(home, id, &FaultInjector::none())
}

pub(crate) fn remove_pack_with(
    home: &Path,
    id: &str,
    injector: &FaultInjector,
) -> Result<RemoveReport, Failure> {
    validate_package_id(id).map_err(Failure::usage)?;
    let _guard = lock_exclusive_and_recover(home)?;
    let LockState::Present(current_lock) = read_lock_state(home)? else {
        return Err(Failure::refused(format!(
            "package {id:?} is not installed (environment has no installed packages)"
        )));
    };
    let old_graph = load_installed_graph(home, &current_lock)?;
    let Some(node) = old_graph.node(id) else {
        return Err(Failure::refused(format!("package {id:?} is not installed")));
    };
    if !node.is_root {
        let chains = old_graph.dependency_chains_to(id);
        let formatted: Vec<String> = chains.iter().map(|c| c.join(" -> ")).collect();
        return Err(Failure::refused(format!(
            "cannot remove transitive dependency {id:?}: still required by {}",
            formatted.join(", ")
        )));
    }

    let mut remaining_roots = parse_lock_roots(&current_lock)?;
    remaining_roots.retain(|(root_id, _)| root_id.as_deref() != Some(id));

    let tx = TransactionWorkspace::start(home)?;
    let mut no_fetch = |url: &str, _: u64| -> Result<Vec<u8>, Failure> {
        Err(Failure::failed(format!(
            "unexpected network request during pack remove: {url}"
        )))
    };
    let committed = run_transaction(
        home,
        tx,
        Some(&current_lock),
        Some(&old_graph),
        &remaining_roots,
        BTreeMap::new(),
        &RefreshPolicy::KeepPinned,
        &mut no_fetch,
        injector,
    )?;

    if committed.graph.node(id).is_some() {
        let chains = committed.graph.dependency_chains_to(id);
        let dependents: Vec<String> = chains.iter().map(|c| c.join(" -> ")).collect();
        Ok(RemoveReport {
            id: id.to_owned(),
            status: "demoted",
            dependents,
            removed: committed.removed_ids.into_iter().collect(),
        })
    } else {
        Ok(RemoveReport {
            id: id.to_owned(),
            status: "removed",
            dependents: Vec::new(),
            removed: committed.removed_ids.into_iter().collect(),
        })
    }
}

/// Summary returned by [`update_packs`].
#[derive(Clone, Debug, Serialize)]
pub(crate) struct UpdateReport {
    pub(crate) updated_sources: BTreeMap<String, SourcePin>,
    pub(crate) affected_packages: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) added: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) removed: Vec<String>,
}

/// `mechcore pack update [<id>]`.
pub(crate) fn update_packs(home: &Path, target_id: Option<&str>) -> Result<UpdateReport, Failure> {
    update_packs_with(
        home,
        target_id,
        &mut fetch_url_bytes,
        &FaultInjector::none(),
    )
}

pub(crate) fn update_packs_with(
    home: &Path,
    target_id: Option<&str>,
    fetch: &mut Fetch<'_>,
    injector: &FaultInjector,
) -> Result<UpdateReport, Failure> {
    if let Some(id) = target_id {
        validate_package_id(id).map_err(Failure::usage)?;
    }
    let _guard = lock_exclusive_and_recover(home)?;
    let LockState::Present(current_lock) = read_lock_state(home)? else {
        return Err(Failure::refused(
            "no packages installed to update; run `mechcore pack add` first",
        ));
    };
    let old_graph = load_installed_graph(home, &current_lock)?;
    if old_graph.nodes().is_empty() {
        return Err(Failure::refused("no packages installed to update"));
    }

    let refresh = if let Some(id) = target_id {
        let Some(node) = old_graph.node(id) else {
            return Err(Failure::refused(format!("package {id:?} is not installed")));
        };
        match &node.reference {
            PackageRef::LocalSnapshot(_) => {
                return Err(Failure::refused(format!(
                    "package {id:?} is a local snapshot; re-run `mechcore pack add <path>` to update it"
                )));
            }
            PackageRef::GitHub(gh) => RefreshPolicy::Only(gh.source.clone()),
            PackageRef::LocalPath { .. } => {
                return Err(Failure::refused(format!(
                    "package {id:?} is not a remote GitHub package"
                )));
            }
        }
    } else {
        if old_graph.reachable_github_sources().is_empty() {
            return Err(Failure::refused(
                "no remote GitHub sources to update (only local snapshots are installed; re-run `mechcore pack add <path>` to update local snapshots)",
            ));
        }
        RefreshPolicy::AllRemote
    };

    let candidate_roots = parse_lock_roots(&current_lock)?;
    let tx = TransactionWorkspace::start(home)?;
    let committed = run_transaction(
        home,
        tx,
        Some(&current_lock),
        Some(&old_graph),
        &candidate_roots,
        BTreeMap::new(),
        &refresh,
        fetch,
        injector,
    )?;

    let mut updated_sources = BTreeMap::new();
    for (src_key, pin) in &committed.lock.sources {
        let matches_target = match &refresh {
            RefreshPolicy::AllRemote => true,
            RefreshPolicy::Only(target) => target.canonical() == *src_key,
            RefreshPolicy::KeepPinned => false,
        };
        if matches_target || current_lock.sources.get(src_key) != Some(pin) {
            updated_sources.insert(src_key.clone(), pin.clone());
        }
    }

    let mut affected_packages: Vec<String> = committed
        .graph
        .nodes()
        .values()
        .filter(|node| {
            node.reference
                .as_github()
                .is_some_and(|gh| updated_sources.contains_key(&gh.source.canonical()))
        })
        .map(|node| node.id.clone())
        .collect();
    affected_packages.sort();

    let added: Vec<String> = committed
        .graph
        .nodes()
        .keys()
        .filter(|id| old_graph.node(id).is_none())
        .cloned()
        .collect();

    Ok(UpdateReport {
        updated_sources,
        affected_packages,
        added,
        removed: committed.removed_ids.into_iter().collect(),
    })
}

/// One row returned by `mechcore pack list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ListedPack {
    pub(crate) id: String,
    pub(crate) role: &'static str,
    pub(crate) source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compat_build: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) modes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) dependencies: Vec<String>,
}

/// One node in `mechcore pack list --tree`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PackTreeNode {
    pub(crate) id: String,
    pub(crate) role: &'static str,
    pub(crate) source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rev: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) shared: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) dependencies: Vec<PackTreeNode>,
}

/// Output payload for `mechcore pack list [--tree]`.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ListReport {
    pub(crate) pack_home: String,
    pub(crate) packs: Vec<ListedPack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tree: Option<Vec<PackTreeNode>>,
}

/// Offline, read-only listing of installed packages (`mechcore pack list [--tree]`).
/// Never triggers network initialization on a missing lock.
pub(crate) fn list_packs(home: &Path, include_tree: bool) -> Result<ListReport, Failure> {
    let _read_guard = lock_shared_and_recover(home, false)?;
    let LockState::Present(lock) = read_lock_state(home)? else {
        return Ok(ListReport {
            pack_home: home.display().to_string(),
            packs: Vec::new(),
            tree: include_tree.then(Vec::new),
        });
    };
    let graph = load_installed_graph(home, &lock)?;
    let mut packs = Vec::with_capacity(graph.nodes().len());
    for node in graph.nodes().values() {
        let (source, rev) = describe_node_source(&node.reference, &lock);
        packs.push(ListedPack {
            id: node.id.clone(),
            role: if node.is_root {
                "explicit"
            } else {
                "dependency"
            },
            source,
            rev,
            compat_build: node.manifest.compat_build.clone(),
            modes: node.declared_modes.clone(),
            dependencies: node.dependencies.clone(),
        });
    }
    let tree = if include_tree {
        let mut expanded = BTreeSet::new();
        let mut roots = Vec::new();
        for root_id in graph.roots() {
            roots.push(build_tree_node(&graph, &lock, root_id, &mut expanded));
        }
        Some(roots)
    } else {
        None
    };
    Ok(ListReport {
        pack_home: home.display().to_string(),
        packs,
        tree,
    })
}

fn describe_node_source(reference: &PackageRef, lock: &LockFile) -> (String, Option<String>) {
    match reference {
        PackageRef::LocalSnapshot(_) => ("local".to_owned(), None),
        PackageRef::GitHub(gh) => {
            let rev = lock
                .sources
                .get(&gh.source.canonical())
                .map(|p| p.rev.clone());
            (gh.canonical(), rev)
        }
        PackageRef::LocalPath { .. } => (reference.to_string(), None),
    }
}

fn build_tree_node(
    graph: &PackageGraph,
    lock: &LockFile,
    id: &str,
    expanded: &mut BTreeSet<String>,
) -> PackTreeNode {
    let node = graph.node(id).expect("node exists in graph");
    let (source, rev) = describe_node_source(&node.reference, lock);
    let role = if node.is_root {
        "explicit"
    } else {
        "dependency"
    };
    if !expanded.insert(id.to_owned()) {
        return PackTreeNode {
            id: id.to_owned(),
            role,
            source,
            rev,
            shared: true,
            dependencies: Vec::new(),
        };
    }
    let dependencies = node
        .dependencies
        .iter()
        .map(|dep_id| build_tree_node(graph, lock, dep_id, expanded))
        .collect();
    PackTreeNode {
        id: id.to_owned(),
        role,
        source,
        rev,
        shared: false,
        dependencies,
    }
}

/// Output payload for `mechcore pack inspect <id-or-path>`.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct InspectReport {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    pub(crate) source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compat_build: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) dependencies: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) modes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fingerprint: Option<String>,
    pub(crate) has_rules: bool,
    pub(crate) has_compat: bool,
    pub(crate) has_assets: bool,
    pub(crate) file_count: usize,
}

/// `mechcore pack inspect <id | dir | zip[#subdir] | github:...>`.
/// Inspecting a local directory or ZIP never initializes `<pack_home>`.
pub(crate) fn inspect_target(home: &Path, target: &str) -> Result<InspectReport, Failure> {
    inspect_target_with(home, target, &mut fetch_url_bytes)
}

pub(crate) fn inspect_target_with(
    home: &Path,
    target: &str,
    fetch: &mut Fetch<'_>,
) -> Result<InspectReport, Failure> {
    if target.starts_with("github:") {
        let gh_ref = GitHubPackageRef::parse(target).map_err(Failure::usage)?;
        let _read_guard = lock_shared_and_recover(home, false)?;
        let existing_lock = match read_lock_state(home)? {
            LockState::Present(lock) => Some(lock),
            LockState::Missing => None,
        };
        let source_key = gh_ref.source.canonical();
        let existing_pin = existing_lock
            .as_ref()
            .and_then(|l| l.sources.get(&source_key));
        let tmp = tempfile::tempdir()
            .map_err(|e| Failure::failed(format!("cannot create temp inspect dir: {e}")))?;
        let mut cache = SourceDownloadCache::new(tmp.path().join("downloads"));
        let (rev, expected_sha) = if let Some(pin) = existing_pin {
            (pin.rev.clone(), Some(pin.sha256.as_str()))
        } else {
            (cache.resolve_head(&gh_ref.source, fetch)?, None)
        };
        let dl = cache.ensure_archive(&gh_ref.source, &rev, expected_sha, fetch)?;
        let mut zip_target = dl.zip_path;
        if let Some(sub) = &gh_ref.subdir {
            zip_target.as_mut_os_string().push("#");
            zip_target.as_mut_os_string().push(sub);
        }
        let report = inspect_pack(&zip_target).map_err(Failure::refused)?;
        return Ok(InspectReport {
            schema_version: report.schema_version,
            id: report.id,
            source: gh_ref.canonical(),
            rev: Some(dl.rev),
            compat_build: report.compat_build,
            dependencies: report.dependencies,
            modes: report.modes,
            fingerprint: report.fingerprint,
            has_rules: report.has_rules,
            has_compat: report.has_compat,
            has_assets: report.has_assets,
            file_count: report.file_count,
        });
    }

    if is_explicit_local_ref(target) {
        let resolved = resolve_local_ref_path(target)?;
        let report = inspect_pack(&resolved).map_err(Failure::refused)?;
        return Ok(InspectReport {
            schema_version: report.schema_version,
            id: report.id,
            source: resolved.display().to_string(),
            rev: None,
            compat_build: report.compat_build,
            dependencies: report.dependencies,
            modes: report.modes,
            fingerprint: report.fingerprint,
            has_rules: report.has_rules,
            has_compat: report.has_compat,
            has_assets: report.has_assets,
            file_count: report.file_count,
        });
    }

    // Bare ID: inspect from installed environment only (never probe CWD!).
    validate_package_id(target).map_err(Failure::usage)?;
    let _read_guard = lock_shared_and_recover(home, false)?;
    let LockState::Present(lock) = read_lock_state(home)? else {
        return Err(Failure::refused(format!(
            "package {target:?} is not installed (pass ./{target} to inspect a local directory)"
        )));
    };
    let graph = load_installed_graph(home, &lock)?;
    let Some(node) = graph.node(target) else {
        return Err(Failure::refused(format!(
            "package {target:?} is not installed (pass ./{target} to inspect a local directory)"
        )));
    };
    let dir = home.join(PACKS_DIR).join(target);
    let report = inspect_pack(&dir).map_err(Failure::refused)?;
    let (source, rev) = describe_node_source(&node.reference, &lock);
    Ok(InspectReport {
        schema_version: report.schema_version,
        id: report.id,
        source,
        rev,
        compat_build: report.compat_build,
        dependencies: report.dependencies,
        modes: report.modes,
        fingerprint: report.fingerprint,
        has_rules: report.has_rules,
        has_compat: report.has_compat,
        has_assets: report.has_assets,
        file_count: report.file_count,
    })
}

/// Returns whether `raw` explicitly points to the local filesystem (as opposed
/// to a bare installed package ID or a `github:` reference).
pub(crate) fn is_explicit_local_ref(raw: &str) -> bool {
    if raw.starts_with("path:") {
        return true;
    }
    let (path_part, _) = split_zip_path(Path::new(raw));
    raw == "."
        || raw == ".."
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with(".\\")
        || raw.starts_with("..\\")
        || raw.contains('/')
        || raw.contains('\\')
        || Path::new(raw).is_absolute()
        || path_part
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

/// Resolves an explicit local directory or `.zip[#subdir]` relative to CWD into
/// a canonical `PathBuf` (preserving any `#subdir` selector).
fn resolve_local_ref_path(raw: &str) -> Result<PathBuf, Failure> {
    let trimmed = raw.strip_prefix("path:").unwrap_or(raw);
    if trimmed.trim().is_empty() {
        return Err(Failure::usage("local pack path must not be empty"));
    }
    let (file_part, subdir) = split_zip_path(Path::new(trimmed));
    if let Some(sub) = subdir {
        validate_subdir(sub).map_err(Failure::usage)?;
    }
    if !file_part.exists() {
        return Err(Failure::usage(format!(
            "local pack path does not exist: {}",
            file_part.display()
        )));
    }
    let abs = fs::canonicalize(file_part).map_err(|e| {
        Failure::failed(format!(
            "cannot resolve local pack path {}: {e}",
            file_part.display()
        ))
    })?;
    if abs.is_dir() && subdir.is_some() {
        return Err(Failure::usage(format!(
            "ZIP selector requires a .zip file: {raw:?}"
        )));
    }
    let mut full = abs;
    if let Some(sub) = subdir {
        full.as_mut_os_string().push("#");
        full.as_mut_os_string().push(sub);
    }
    Ok(full)
}

fn parse_override_local_ref(raw: &str) -> Result<PackageRef, Failure> {
    if raw.starts_with("github:")
        || raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("file://")
    {
        return Err(Failure::usage(format!(
            "--override-input only accepts a local directory or .zip[#subdir], got {raw:?}"
        )));
    }
    let resolved = resolve_local_ref_path(raw)?;
    let (path, subdir) = split_zip_path(&resolved);
    Ok(PackageRef::LocalPath {
        path: path.to_path_buf(),
        subdir: subdir.map(str::to_owned),
    })
}

/// Global runtime pack selection flags (`--pack`, `--mode`, `--override-input`).
#[derive(Clone, Debug, Default)]
pub(crate) struct PackSelection {
    pub(crate) pack: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) overrides: Vec<(String, String)>,
}

impl PackSelection {
    pub(crate) fn is_empty(&self) -> bool {
        self.pack.is_none() && self.mode.is_none() && self.overrides.is_empty()
    }

    pub(crate) fn reject_on_pack_command(&self) -> Result<(), Failure> {
        if !self.is_empty() {
            return Err(Failure::usage(
                "`mechcore pack` commands do not accept --pack, --mode, or --override-input",
            ));
        }
        Ok(())
    }
}

/// Serialized closure snapshot propagated to Bot child processes via
/// [`EXEC_CLOSURE_ENV`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ExecClosureSnapshot {
    pub(crate) closure: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mode: Option<String>,
}

/// Loaded runtime [`MechEngine`] plus RAII guards keeping the shared
/// environment read lock and any ephemeral extracted temp directory alive for
/// the full lifetime of the command / RPC server / arena session.
pub(crate) struct LoadedRuntime {
    pub(crate) engine: Arc<MechEngine>,
    pub(crate) child_snapshot: ExecClosureSnapshot,
    _read_guard: Option<Arc<SharedEnvLock>>,
    _ephemeral_dir: Option<Arc<tempfile::TempDir>>,
}

impl LoadedRuntime {
    /// Serializes [`Self::child_snapshot`] for `MECHCORE_EXEC_CLOSURE`.
    pub(crate) fn child_env_value(&self) -> Result<String, Failure> {
        serde_json::to_string(&self.child_snapshot)
            .map_err(|e| Failure::failed(format!("cannot serialize child pack closure: {e}")))
    }
}

/// Resolves and loads the runtime [`MechEngine`] according to `--pack`,
/// `--mode`, `--override-input`, environment variables, and `<pack_home>`.
pub(crate) fn resolve_runtime(
    selection: &PackSelection,
    require_pack: bool,
) -> Result<Option<LoadedRuntime>, Failure> {
    let home = pack_home()?;
    resolve_runtime_in(&home, selection, require_pack, &mut fetch_url_bytes)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn resolve_runtime_in(
    home: &Path,
    selection: &PackSelection,
    require_pack: bool,
    fetch: &mut Fetch<'_>,
) -> Result<Option<LoadedRuntime>, Failure> {
    // 0. If no CLI flags were passed and parent injected `MECHCORE_EXEC_CLOSURE`,
    //    load the exact pre-resolved closure paths directly!
    if selection.is_empty()
        && let Some(raw_env) = std::env::var_os(EXEC_CLOSURE_ENV).filter(|v| !v.is_empty())
    {
        let text = raw_env
            .to_str()
            .ok_or_else(|| Failure::failed(format!("{EXEC_CLOSURE_ENV} is not valid UTF-8")))?;
        let snap: ExecClosureSnapshot = serde_json::from_str(text)
            .map_err(|e| Failure::failed(format!("invalid {EXEC_CLOSURE_ENV}: {e}")))?;
        let engine = MechEngine::load_closure_with_mode(&snap.closure, snap.mode.as_deref())?;
        return Ok(Some(LoadedRuntime {
            engine: Arc::new(engine),
            child_snapshot: snap,
            _read_guard: None,
            _ephemeral_dir: None,
        }));
    }

    let env_pack = std::env::var("MECHCORE_PACK")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let env_mode = std::env::var("MECHCORE_MODE")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let effective_pack = selection.pack.as_deref().or(env_pack.as_deref());
    let effective_mode = selection.mode.as_deref().or(env_mode.as_deref());

    // Parse and validate all `--override-input` entries up front.
    let mut overrides = BTreeMap::new();
    for (id, raw_local) in &selection.overrides {
        validate_package_id(id).map_err(Failure::usage)?;
        let parsed = parse_override_local_ref(raw_local)?;
        if overrides.insert(id.clone(), parsed).is_some() {
            return Err(Failure::usage(format!(
                "duplicate --override-input for package id {id:?}"
            )));
        }
    }

    if let Some(pack_raw) = effective_pack {
        return resolve_explicit_pack(home, pack_raw, effective_mode, &overrides, fetch).map(Some);
    }

    // No explicit `--pack`: use the installed environment.
    if !require_pack && effective_mode.is_none() && overrides.is_empty() {
        let read_guard = lock_shared_and_recover(home, false)?;
        let LockState::Present(lock) = read_lock_state(home)? else {
            return Ok(None);
        };
        if lock.roots.is_empty() {
            return Ok(None);
        }
        return resolve_installed_env(home, lock, read_guard, None, &overrides, fetch).map(Some);
    }

    // Required pack from installed environment: auto-init default root if brand new.
    let mut read_guard = lock_shared_and_recover(home, false)?;
    let lock = match read_lock_state(home)? {
        LockState::Present(lock) => lock,
        LockState::Missing => {
            drop(read_guard);
            let _ = ensure_default_initialized(home, fetch)?;
            read_guard = lock_shared_and_recover(home, false)?;
            match read_lock_state(home)? {
                LockState::Present(lock) => lock,
                LockState::Missing => {
                    return Err(Failure::failed(
                        "default pack initialization did not produce packs.lock",
                    ));
                }
            }
        }
    };
    if lock.roots.is_empty() {
        return Err(Failure::refused(format!(
            "no packages are installed in {}; install one with `mechcore pack add` or pass `--pack <path>`",
            home.display()
        )));
    }
    resolve_installed_env(home, lock, read_guard, effective_mode, &overrides, fetch).map(Some)
}

#[allow(clippy::too_many_lines)]
fn resolve_explicit_pack(
    home: &Path,
    pack_raw: &str,
    effective_mode: Option<&str>,
    overrides: &BTreeMap<String, PackageRef>,
    fetch: &mut Fetch<'_>,
) -> Result<LoadedRuntime, Failure> {
    let mut env_guard: Option<SharedEnvLock> = None;
    let mut installed_env: Option<(LockFile, PackageGraph)> = None;

    let root_entry: (Option<String>, PackageRef) = if pack_raw.starts_with("github:") {
        let gh = GitHubPackageRef::parse(pack_raw).map_err(Failure::usage)?;
        (None, PackageRef::GitHub(gh))
    } else if is_explicit_local_ref(pack_raw) {
        let resolved = resolve_local_ref_path(pack_raw)?;
        let (path, subdir) = split_zip_path(&resolved);
        (
            None,
            PackageRef::LocalPath {
                path: path.to_path_buf(),
                subdir: subdir.map(str::to_owned),
            },
        )
    } else {
        // Bare ID: resolve strictly against installed environment (never CWD!).
        validate_package_id(pack_raw).map_err(Failure::usage)?;
        let guard = lock_shared_and_recover(home, false)?;
        let LockState::Present(lock) = read_lock_state(home)? else {
            return Err(Failure::refused(format!(
                "package {pack_raw:?} is not installed (pass ./{pack_raw} to load a local directory)"
            )));
        };
        let graph = load_installed_graph(home, &lock)?;
        let Some(node) = graph.node(pack_raw) else {
            return Err(Failure::refused(format!(
                "package {pack_raw:?} is not installed (pass ./{pack_raw} to load a local directory)"
            )));
        };
        let root_ref = node.reference.clone();
        env_guard = guard;
        installed_env = Some((lock, graph));
        (Some(pack_raw.to_owned()), root_ref)
    };

    let EphemeralResolution {
        graph,
        paths: resolved_paths,
        read_guard,
        ephemeral_dir,
    } = resolve_ephemeral_graph(
        home,
        &[root_entry],
        overrides,
        env_guard,
        installed_env,
        fetch,
    )?;

    let root_id = graph
        .roots()
        .iter()
        .next()
        .ok_or_else(|| Failure::failed("resolved graph has no root"))?
        .clone();

    let bind_mode = if let Some(mode_slug) = effective_mode {
        if graph.mode_owner(mode_slug).is_none() {
            let available: Vec<&str> = graph.modes().keys().map(String::as_str).collect();
            return Err(Failure::refused(if available.is_empty() {
                format!(
                    "mode {mode_slug:?} is not declared in closure of {root_id:?} (no modes declared)"
                )
            } else {
                format!(
                    "mode {mode_slug:?} is not declared in closure of {root_id:?}; available modes: {}",
                    available.join(", ")
                )
            }));
        }
        Some(mode_slug.to_owned())
    } else {
        None
    };

    let closure = graph.closure_for(&root_id).map_err(Failure::refused)?;
    let closure_paths: Vec<PathBuf> = closure
        .iter()
        .map(|n| {
            resolved_paths
                .get(&n.id)
                .cloned()
                .expect("resolved path present for every node")
        })
        .collect();
    let engine = MechEngine::load_closure_with_mode(&closure_paths, bind_mode.as_deref())?;
    let snapshot = ExecClosureSnapshot {
        closure: closure_paths,
        mode: bind_mode,
    };

    Ok(LoadedRuntime {
        engine: Arc::new(engine),
        child_snapshot: snapshot,
        _read_guard: read_guard.map(Arc::new),
        _ephemeral_dir: ephemeral_dir.map(Arc::new),
    })
}

fn resolve_installed_env(
    home: &Path,
    lock: LockFile,
    read_guard: Option<SharedEnvLock>,
    effective_mode: Option<&str>,
    overrides: &BTreeMap<String, PackageRef>,
    fetch: &mut Fetch<'_>,
) -> Result<LoadedRuntime, Failure> {
    let installed_graph = load_installed_graph(home, &lock)?;

    let target_mode = effective_mode.unwrap_or(DEFAULT_MODE_SLUG);
    let (entry_id, bind_mode) = if let Some(owner) = installed_graph.mode_owner(target_mode) {
        (owner.to_owned(), Some(target_mode.to_owned()))
    } else if let Some(explicit) = effective_mode {
        let available: Vec<&str> = installed_graph.modes().keys().map(String::as_str).collect();
        return Err(Failure::refused(if available.is_empty() {
            format!("mode {explicit:?} is not installed (no modes declared)")
        } else {
            format!(
                "mode {explicit:?} is not installed; available modes: {}",
                available.join(", ")
            )
        }));
    } else if installed_graph.roots().len() == 1 {
        let sole_root = installed_graph
            .roots()
            .iter()
            .next()
            .expect("single root")
            .clone();
        (sole_root, None)
    } else {
        let available: Vec<&str> = installed_graph.modes().keys().map(String::as_str).collect();
        let root_list: Vec<&str> = installed_graph.roots().iter().map(String::as_str).collect();
        return Err(Failure::refused(format!(
            "default mode {DEFAULT_MODE_SLUG:?} is not installed (roots: {}; available modes: {}); pass --mode <slug> or --pack <id>",
            root_list.join(", "),
            if available.is_empty() {
                "none".to_owned()
            } else {
                available.join(", ")
            }
        )));
    };

    // Scope `--override-input` strictly to the selected entry's reachable graph so
    // unrelated persistent roots in `<pack_home>` never introduce false conflicts.
    let (graph, resolved_paths, read_guard, ephemeral_dir) = if overrides.is_empty() {
        let mut paths = BTreeMap::new();
        for id in installed_graph.nodes().keys() {
            paths.insert(id.clone(), home.join(PACKS_DIR).join(id));
        }
        (installed_graph, paths, read_guard, None)
    } else {
        let entry_ref = installed_graph
            .node(&entry_id)
            .expect("entry node exists")
            .reference
            .clone();
        let res = resolve_ephemeral_graph(
            home,
            &[(Some(entry_id.clone()), entry_ref)],
            overrides,
            read_guard,
            Some((lock, installed_graph)),
            fetch,
        )?;
        (res.graph, res.paths, res.read_guard, res.ephemeral_dir)
    };

    let closure = graph.closure_for(&entry_id).map_err(Failure::refused)?;
    let closure_paths: Vec<PathBuf> = closure
        .iter()
        .map(|n| {
            resolved_paths
                .get(&n.id)
                .cloned()
                .expect("resolved path present")
        })
        .collect();
    let engine = MechEngine::load_closure_with_mode(&closure_paths, bind_mode.as_deref())?;
    let snapshot = ExecClosureSnapshot {
        closure: closure_paths,
        mode: bind_mode,
    };

    Ok(LoadedRuntime {
        engine: Arc::new(engine),
        child_snapshot: snapshot,
        _read_guard: read_guard.map(Arc::new),
        _ephemeral_dir: ephemeral_dir.map(Arc::new),
    })
}

struct EphemeralResolution {
    graph: PackageGraph,
    paths: BTreeMap<String, PathBuf>,
    read_guard: Option<SharedEnvLock>,
    ephemeral_dir: Option<tempfile::TempDir>,
}

/// Resolves a graph ephemerally without ever mutating `<pack_home>/packs/` or
/// `<pack_home>/packs.lock`. Lazily acquires `<pack_home>` read lock ONLY if a
/// non-overridden remote `github:` edge is encountered.
#[allow(clippy::too_many_lines)]
fn resolve_ephemeral_graph(
    home: &Path,
    roots: &[(Option<String>, PackageRef)],
    overrides: &BTreeMap<String, PackageRef>,
    mut env_guard: Option<SharedEnvLock>,
    mut installed_env: Option<(LockFile, PackageGraph)>,
    fetch: &mut Fetch<'_>,
) -> Result<EphemeralResolution, Failure> {
    let mut env_checked = installed_env.is_some();
    let mut ephemeral_dir: Option<tempfile::TempDir> = None;
    let mut download_cache: Option<SourceDownloadCache> = None;
    let mut resolved_paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut extract_counter = 0usize;

    let mut loader =
        |expected_id: Option<&str>, reference: &PackageRef| -> Result<LoadedManifestInfo, String> {
            match reference {
                PackageRef::LocalPath { path, subdir } => {
                    let mut target = path.clone();
                    if let Some(sub) = subdir {
                        target.as_mut_os_string().push("#");
                        target.as_mut_os_string().push(sub);
                    }
                    let info = read_manifest_info(&target)?;
                    resolved_paths.insert(info.manifest.id.clone(), target);
                    Ok(info)
                }
                PackageRef::LocalSnapshot(id) => {
                    let dir = home.join(PACKS_DIR).join(id);
                    if !dir.is_dir() {
                        return Err(format!(
                            "installed local snapshot {id:?} is missing at {}",
                            dir.display()
                        ));
                    }
                    let info = read_manifest_info(&dir)?;
                    resolved_paths.insert(info.manifest.id.clone(), dir);
                    Ok(info)
                }
                PackageRef::GitHub(gh_ref) => {
                    // Lazily inspect installed environment (read-only) once.
                    if !env_checked {
                        env_checked = true;
                        env_guard = lock_shared_and_recover(home, false)
                            .map_err(|f| f.reason().to_owned())?;
                        match read_lock_state(home).map_err(|f| f.reason().to_owned())? {
                            LockState::Present(lock) => {
                                let graph = load_installed_graph(home, &lock)
                                    .map_err(|f| f.reason().to_owned())?;
                                installed_env = Some((lock, graph));
                            }
                            LockState::Missing => {}
                        }
                    }

                    // 1. Reuse matching already-installed package directory if available.
                    if let Some((_, inst_graph)) = &installed_env
                        && let Some(matched) = expected_id
                            .and_then(|id| inst_graph.node(id))
                            .filter(|n| n.reference == PackageRef::GitHub(gh_ref.clone()))
                            .or_else(|| {
                                inst_graph
                                    .nodes()
                                    .values()
                                    .find(|n| n.reference == PackageRef::GitHub(gh_ref.clone()))
                            })
                    {
                        let dir = home.join(PACKS_DIR).join(&matched.id);
                        if !dir.is_dir() {
                            return Err(format!(
                                "installed package {:?} is missing at {}",
                                matched.id,
                                dir.display()
                            ));
                        }
                        let info = read_manifest_info(&dir)?;
                        resolved_paths.insert(info.manifest.id.clone(), dir);
                        return Ok(info);
                    }

                    // 2. Otherwise fetch ephemerally into TempDir (reusing locked rev if source is pinned!).
                    if ephemeral_dir.is_none() {
                        let tmp = tempfile::tempdir()
                            .map_err(|e| format!("cannot create ephemeral pack temp dir: {e}"))?;
                        let downloads = tmp.path().join("downloads");
                        ephemeral_dir = Some(tmp);
                        download_cache = Some(SourceDownloadCache::new(downloads));
                    }
                    let tmp_root = ephemeral_dir.as_ref().expect("tempdir initialized").path();
                    let cache = download_cache.as_mut().expect("cache initialized");

                    let source_key = gh_ref.source.canonical();
                    let existing_pin = installed_env
                        .as_ref()
                        .and_then(|(lock, _)| lock.sources.get(&source_key));
                    let (rev, expected_sha) = if let Some(pin) = existing_pin {
                        (pin.rev.clone(), Some(pin.sha256.as_str()))
                    } else {
                        (
                            cache
                                .resolve_head(&gh_ref.source, fetch)
                                .map_err(|f| f.reason().to_owned())?,
                            None,
                        )
                    };
                    let dl = cache
                        .ensure_archive(&gh_ref.source, &rev, expected_sha, fetch)
                        .map_err(|f| f.reason().to_owned())?;

                    let dest = tmp_root.join(format!("extracted-{extract_counter}"));
                    extract_counter += 1;
                    extract_archive_to_dir(&dl.zip_path, gh_ref.subdir.as_deref(), &dest)?;
                    let info = read_manifest_info(&dest)?;
                    resolved_paths.insert(info.manifest.id.clone(), dest);
                    Ok(info)
                }
            }
        };

    let graph = PackageGraph::resolve(roots, overrides, &mut loader).map_err(Failure::refused)?;
    Ok(EphemeralResolution {
        graph,
        paths: resolved_paths,
        read_guard: env_guard,
        ephemeral_dir,
    })
}
