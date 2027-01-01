//! Multi-directory transactional publishing, crash recovery, and safe
//! directory copying for `<pack_home>`.
//!
//! Layout inside `<pack_home>`:
//! ```text
//! <pack_home>/
//! ├── .environment.guard        # independent mutex (shared for reads, exclusive for writes)
//! ├── packs.lock                # Lock v2 JSON
//! ├── packs/<id>/               # flat installed package directories
//! └── .transaction/             # exists only while a transaction or recovery is in progress
//!     ├── journal               # TransactionJournal JSON (Preparing | Publishing | Committed)
//!     ├── packs.lock            # candidate lock file
//!     ├── staging/<id>/         # staged new/replaced directories
//!     ├── backup/
//!     │   ├── packs.lock        # backup of previous lock (if it existed)
//!     │   └── packs/<id>/       # backup of replaced/removed directories
//!     └── downloads/            # ephemeral ZIPs for this transaction
//! ```

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cli::Failure;

pub(crate) const GUARD_FILE: &str = ".environment.guard";
pub(crate) const LOCK_FILE: &str = "packs.lock";
pub(crate) const PACKS_DIR: &str = "packs";
pub(crate) const TX_DIR: &str = ".transaction";
const JOURNAL_FILE: &str = "journal";
const JOURNAL_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum JournalPhase {
    Preparing,
    Publishing,
    Committed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransactionJournal {
    pub(crate) version: u32,
    pub(crate) phase: JournalPhase,
    pub(crate) had_previous_lock: bool,
    pub(crate) added: Vec<String>,
    pub(crate) replaced: Vec<String>,
    pub(crate) removed: Vec<String>,
}

/// Fault-injection hook used exclusively by unit tests to simulate crashes at
/// every step of publishing and recovery.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FaultPoint {
    JournalPublishing,
    BackupMoves,
    DirPublish,
    LockReplaceBeforeCommit,
    CommitBeforeCleanup,
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct FaultInjector {
    pub(crate) fail_at: Option<FaultPoint>,
}

#[cfg(not(test))]
pub(crate) struct FaultInjector;

impl FaultInjector {
    pub(crate) const fn none() -> Self {
        #[cfg(test)]
        {
            Self { fail_at: None }
        }
        #[cfg(not(test))]
        {
            Self
        }
    }

    #[cfg(test)]
    fn maybe_fail(&self, point: FaultPoint) -> Result<(), Failure> {
        if self.fail_at == Some(point) {
            return Err(Failure::failed(format!("injected crash at {point:?}")));
        }
        Ok(())
    }

    #[cfg(not(test))]
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    fn maybe_fail(&self, _point: ()) -> Result<(), Failure> {
        Ok(())
    }
}

/// Exclusive lock handle on `<pack_home>/.environment.guard`.
pub(crate) struct ExclusiveEnvLock {
    _file: File,
}

/// Shared read lock handle on `<pack_home>/.environment.guard`.
#[derive(Debug)]
pub(crate) struct SharedEnvLock {
    _file: File,
}

fn open_guard_file(home: &Path) -> Result<File, Failure> {
    fs::create_dir_all(home).map_err(|e| {
        Failure::failed(format!(
            "cannot create pack home directory {}: {e}",
            home.display()
        ))
    })?;
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join(GUARD_FILE))
        .map_err(|e| {
            Failure::failed(format!(
                "cannot open environment lock {}: {e}",
                home.join(GUARD_FILE).display()
            ))
        })
}

/// Acquires an exclusive lock on `<pack_home>/.environment.guard` and recovers
/// any interrupted transaction before returning.
pub(crate) fn lock_exclusive_and_recover(home: &Path) -> Result<ExclusiveEnvLock, Failure> {
    let file = open_guard_file(home)?;
    file.lock().map_err(|e| {
        Failure::failed(format!(
            "cannot acquire exclusive environment lock on {}: {e}",
            home.display()
        ))
    })?;
    recover_if_needed(home)?;
    Ok(ExclusiveEnvLock { _file: file })
}

/// Acquires a shared read lock on `<pack_home>/.environment.guard`. If an
/// interrupted `.transaction/` directory is detected, escalates to an exclusive
/// lock to recover cleanly, then re-acquires the shared lock.
///
/// If `<pack_home>` does not exist yet and `create_if_missing` is `false`,
/// returns `Ok(None)` without creating any files in `<pack_home>`.
pub(crate) fn lock_shared_and_recover(
    home: &Path,
    create_if_missing: bool,
) -> Result<Option<SharedEnvLock>, Failure> {
    if !create_if_missing && !home.exists() {
        return Ok(None);
    }
    loop {
        let file = open_guard_file(home)?;
        file.lock_shared().map_err(|e| {
            Failure::failed(format!(
                "cannot acquire shared environment lock on {}: {e}",
                home.display()
            ))
        })?;
        if !home.join(TX_DIR).exists() {
            return Ok(Some(SharedEnvLock { _file: file }));
        }
        // Residual transaction present: release shared lock, recover exclusively,
        // then re-acquire shared lock so readers always see a clean generation.
        drop(file);
        let exclusive = lock_exclusive_and_recover(home)?;
        drop(exclusive);
    }
}

/// Recovers any leftover `<pack_home>/.transaction/` directory while the caller
/// holds the exclusive environment lock.
///
/// Idempotent: may be interrupted and re-run safely. Halts without modifying
/// user data if the journal file is unreadable or untrusted.
pub(crate) fn recover_if_needed(home: &Path) -> Result<(), Failure> {
    let tx_dir = home.join(TX_DIR);
    if !tx_dir.exists() {
        return Ok(());
    }
    let journal_path = tx_dir.join(JOURNAL_FILE);
    if !journal_path.exists() {
        // Crashed before any journal was written (staging only); live state untouched.
        remove_dir_all_checked(&tx_dir)?;
        return Ok(());
    }

    let raw = fs::read_to_string(&journal_path).map_err(|e| {
        Failure::failed(format!(
            "cannot read transaction journal {}; preserving environment state: {e}",
            journal_path.display()
        ))
    })?;
    let journal: TransactionJournal = serde_json::from_str(&raw).map_err(|e| {
        Failure::failed(format!(
            "corrupted transaction journal {}; preserving environment state: {e}",
            journal_path.display()
        ))
    })?;
    if journal.version != JOURNAL_VERSION {
        return Err(Failure::failed(format!(
            "unsupported transaction journal version {} in {}; preserving environment state",
            journal.version,
            journal_path.display()
        )));
    }
    validate_journal_ids(&journal)?;

    let packs_dir = home.join(PACKS_DIR);
    let backup_packs = tx_dir.join("backup").join(PACKS_DIR);
    let backup_lock = tx_dir.join("backup").join(LOCK_FILE);
    let live_lock = home.join(LOCK_FILE);

    match journal.phase {
        JournalPhase::Preparing => {
            remove_dir_all_checked(&tx_dir)?;
        }
        JournalPhase::Publishing => {
            // Uncommitted: roll back to the previous environment atomically.
            if journal.had_previous_lock {
                if !backup_lock.is_file() {
                    return Err(Failure::failed(format!(
                        "transaction recovery failed: missing backup lock {}; preserving state",
                        backup_lock.display()
                    )));
                }
                let bytes = fs::read(&backup_lock).map_err(|e| {
                    Failure::failed(format!(
                        "cannot read backup lock {}: {e}",
                        backup_lock.display()
                    ))
                })?;
                atomic_write_file(&live_lock, &bytes)?;
            } else if live_lock.exists() {
                fs::remove_file(&live_lock).map_err(|e| {
                    Failure::failed(format!(
                        "cannot remove uncommitted lock {}: {e}",
                        live_lock.display()
                    ))
                })?;
            }

            for id in &journal.added {
                let target = packs_dir.join(id);
                if target.exists() {
                    remove_dir_all_checked(&target)?;
                }
            }

            for id in journal.replaced.iter().chain(&journal.removed) {
                let backup = backup_packs.join(id);
                let live = packs_dir.join(id);
                if backup.exists() {
                    if live.exists() {
                        remove_dir_all_checked(&live)?;
                    }
                    fs::create_dir_all(&packs_dir).map_err(|e| {
                        Failure::failed(format!("cannot create {}: {e}", packs_dir.display()))
                    })?;
                    fs::rename(&backup, &live).map_err(|e| {
                        Failure::failed(format!(
                            "cannot restore backup {} -> {}: {e}",
                            backup.display(),
                            live.display()
                        ))
                    })?;
                }
            }

            sync_dir(&packs_dir);
            sync_dir(home);
            remove_dir_all_checked(&tx_dir)?;
            sync_dir(home);
        }
        JournalPhase::Committed => {
            // Committed: new state is already live; only cleanup remains.
            remove_dir_all_checked(&tx_dir)?;
            sync_dir(home);
        }
    }
    Ok(())
}

fn validate_journal_ids(journal: &TransactionJournal) -> Result<(), Failure> {
    for id in journal
        .added
        .iter()
        .chain(&journal.replaced)
        .chain(&journal.removed)
    {
        if !mechcore_modpack::is_valid_package_id(id) {
            return Err(Failure::failed(format!(
                "untrusted package id {id:?} in transaction journal; preserving environment state"
            )));
        }
    }
    Ok(())
}

/// Active staging workspace for an in-progress transaction under `<pack_home>/.transaction/`.
pub(crate) struct TransactionWorkspace {
    home: PathBuf,
    tx_dir: PathBuf,
    committed: bool,
}

impl TransactionWorkspace {
    /// Creates a clean `.transaction/` workspace (caller MUST hold exclusive lock
    /// and have already run [`recover_if_needed`]).
    pub(crate) fn start(home: &Path) -> Result<Self, Failure> {
        let tx_dir = home.join(TX_DIR);
        if tx_dir.exists() {
            return Err(Failure::failed(format!(
                "unexpected leftover transaction directory {}",
                tx_dir.display()
            )));
        }
        fs::create_dir_all(tx_dir.join("staging")).map_err(|e| {
            Failure::failed(format!(
                "cannot create transaction staging directory {}: {e}",
                tx_dir.display()
            ))
        })?;
        fs::create_dir_all(tx_dir.join("downloads")).map_err(|e| {
            Failure::failed(format!(
                "cannot create transaction downloads directory {}: {e}",
                tx_dir.display()
            ))
        })?;
        Ok(Self {
            home: home.to_path_buf(),
            tx_dir,
            committed: false,
        })
    }

    pub(crate) fn staging_dir(&self, id: &str) -> PathBuf {
        self.tx_dir.join("staging").join(id)
    }

    pub(crate) fn downloads_dir(&self) -> PathBuf {
        self.tx_dir.join("downloads")
    }

    pub(crate) fn tx_dir(&self) -> &Path {
        &self.tx_dir
    }

    /// Publishes staged directories, removes unreachable managed directories,
    /// atomically replaces `packs.lock`, marks the journal `Committed`, and
    /// cleans up `.transaction/`.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn commit(
        mut self,
        staged_ids: &BTreeSet<String>,
        removed_ids: &BTreeSet<String>,
        candidate_lock_bytes: &[u8],
        injector: &FaultInjector,
    ) -> Result<(), Failure> {
        let packs_dir = self.home.join(PACKS_DIR);
        fs::create_dir_all(&packs_dir)
            .map_err(|e| Failure::failed(format!("cannot create {}: {e}", packs_dir.display())))?;

        let mut added = Vec::new();
        let mut replaced = Vec::new();
        for id in staged_ids {
            if packs_dir.join(id).exists() {
                replaced.push(id.clone());
            } else {
                added.push(id.clone());
            }
        }
        let mut removed = Vec::new();
        for id in removed_ids {
            if !staged_ids.contains(id) && packs_dir.join(id).exists() {
                removed.push(id.clone());
            }
        }

        let live_lock = self.home.join(LOCK_FILE);
        let had_previous_lock = live_lock.is_file();

        // Persist candidate lock and old lock backup inside .transaction/.
        let candidate_lock_path = self.tx_dir.join(LOCK_FILE);
        atomic_write_file(&candidate_lock_path, candidate_lock_bytes)?;

        let backup_dir = self.tx_dir.join("backup");
        let backup_packs = backup_dir.join(PACKS_DIR);
        fs::create_dir_all(&backup_packs).map_err(|e| {
            Failure::failed(format!("cannot create {}: {e}", backup_packs.display()))
        })?;
        if had_previous_lock {
            let old_bytes = fs::read(&live_lock).map_err(|e| {
                Failure::failed(format!("cannot read {}: {e}", live_lock.display()))
            })?;
            atomic_write_file(&backup_dir.join(LOCK_FILE), &old_bytes)?;
        }

        let journal_path = self.tx_dir.join(JOURNAL_FILE);
        let mut journal = TransactionJournal {
            version: JOURNAL_VERSION,
            phase: JournalPhase::Publishing,
            had_previous_lock,
            added: added.clone(),
            replaced: replaced.clone(),
            removed: removed.clone(),
        };
        write_journal(&journal_path, &journal)?;
        sync_dir(&self.tx_dir);

        // From this point on, do NOT auto-delete .transaction/ on Drop if an
        // error occurs — let recover_if_needed roll back or forward cleanly!
        self.committed = true;

        #[cfg(test)]
        injector.maybe_fail(FaultPoint::JournalPublishing)?;
        #[cfg(not(test))]
        injector.maybe_fail(())?;

        // 1. Move replaced and removed old directories into backup/.
        for id in replaced.iter().chain(&removed) {
            let src = packs_dir.join(id);
            let dst = backup_packs.join(id);
            fs::rename(&src, &dst).map_err(|e| {
                Failure::failed(format!(
                    "cannot back up {} -> {}: {e}",
                    src.display(),
                    dst.display()
                ))
            })?;
        }
        sync_dir(&backup_packs);
        sync_dir(&packs_dir);

        #[cfg(test)]
        injector.maybe_fail(FaultPoint::BackupMoves)?;
        #[cfg(not(test))]
        injector.maybe_fail(())?;

        // 2. Rename staged directories into packs/<id>/.
        for id in added.iter().chain(&replaced) {
            let src = self.staging_dir(id);
            let dst = packs_dir.join(id);
            fs::rename(&src, &dst).map_err(|e| {
                Failure::failed(format!(
                    "cannot publish {} -> {}: {e}",
                    src.display(),
                    dst.display()
                ))
            })?;
        }
        sync_dir(&packs_dir);

        #[cfg(test)]
        injector.maybe_fail(FaultPoint::DirPublish)?;
        #[cfg(not(test))]
        injector.maybe_fail(())?;

        // 3. Atomically replace packs.lock.
        atomic_write_file(&live_lock, candidate_lock_bytes)?;
        sync_dir(&self.home);

        #[cfg(test)]
        injector.maybe_fail(FaultPoint::LockReplaceBeforeCommit)?;
        #[cfg(not(test))]
        injector.maybe_fail(())?;

        // 4. Mark explicitly committed (works even when lock bytes did not change!).
        journal.phase = JournalPhase::Committed;
        write_journal(&journal_path, &journal)?;
        sync_dir(&self.tx_dir);

        #[cfg(test)]
        injector.maybe_fail(FaultPoint::CommitBeforeCleanup)?;
        #[cfg(not(test))]
        injector.maybe_fail(())?;

        // 5. Remove .transaction/ cleanup.
        remove_dir_all_checked(&self.tx_dir)?;
        sync_dir(&self.home);
        Ok(())
    }
}

impl Drop for TransactionWorkspace {
    fn drop(&mut self) {
        if !self.committed && self.tx_dir.exists() {
            let _ = fs::remove_dir_all(&self.tx_dir);
        }
    }
}

fn write_journal(path: &Path, journal: &TransactionJournal) -> Result<(), Failure> {
    let bytes = serde_json::to_vec_pretty(journal)
        .map_err(|e| Failure::failed(format!("cannot serialize transaction journal: {e}")))?;
    atomic_write_file(path, &bytes)
}

pub(crate) fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let dir = path
        .parent()
        .ok_or_else(|| Failure::failed(format!("path {} has no parent", path.display())))?;
    fs::create_dir_all(dir)
        .map_err(|e| Failure::failed(format!("cannot create {}: {e}", dir.display())))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| {
        Failure::failed(format!("cannot create temp file in {}: {e}", dir.display()))
    })?;
    tmp.write_all(bytes)
        .map_err(|e| Failure::failed(format!("cannot write {}: {e}", path.display())))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| Failure::failed(format!("cannot sync {}: {e}", path.display())))?;
    tmp.persist(path)
        .map_err(|e| Failure::failed(format!("cannot replace {}: {}", path.display(), e.error)))?;
    Ok(())
}

fn sync_dir(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

fn remove_dir_all_checked(dir: &Path) -> Result<(), Failure> {
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(dir)
        .map_err(|e| Failure::failed(format!("cannot remove {}: {e}", dir.display())))
}

/// Copies a local pack directory into `dest_dir`, rejecting symlinks,
/// `.git`/`.DS_Store` noise, and recursive containment where `src_dir` contains
/// or overlaps `dest_dir` or `forbidden_roots` (such as `<pack_home>`).
pub(crate) fn copy_pack_dir_safely(
    src_dir: &Path,
    dest_dir: &Path,
    forbidden_roots: &[&Path],
) -> Result<(), Failure> {
    let canonical_src = fs::canonicalize(src_dir).map_err(|e| {
        Failure::failed(format!(
            "cannot resolve source directory {}: {e}",
            src_dir.display()
        ))
    })?;
    if !canonical_src.is_dir() {
        return Err(Failure::usage(format!(
            "{} is not a directory",
            src_dir.display()
        )));
    }
    for root in forbidden_roots {
        if let Ok(canonical_root) = fs::canonicalize(root)
            && (canonical_root.starts_with(&canonical_src)
                || canonical_src.starts_with(&canonical_root))
        {
            return Err(Failure::refused(format!(
                "local pack directory {} overlaps pack environment directory {}; refusing recursive copy",
                canonical_src.display(),
                canonical_root.display()
            )));
        }
    }
    if let Some(parent) = dest_dir.parent()
        && let Ok(canonical_parent) = fs::canonicalize(parent)
        && canonical_parent.starts_with(&canonical_src)
    {
        return Err(Failure::refused(format!(
            "local pack directory {} contains staging destination {}; refusing recursive copy",
            canonical_src.display(),
            canonical_parent.display()
        )));
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| Failure::failed(format!("cannot create {}: {e}", dest_dir.display())))?;
    let mut entry_count = 0usize;
    let mut total_bytes = 0u64;
    copy_dir_inner(&canonical_src, dest_dir, &mut entry_count, &mut total_bytes)
}

fn copy_dir_inner(
    src: &Path,
    dst: &Path,
    entry_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), Failure> {
    let mut entries: Vec<_> = fs::read_dir(src)
        .map_err(|e| Failure::failed(format!("cannot read directory {}: {e}", src.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| Failure::failed(format!("cannot list directory {}: {e}", src.display())))?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        if let Some(text) = name.to_str()
            && matches!(text, ".DS_Store" | ".git")
        {
            continue;
        }
        *entry_count += 1;
        if *entry_count > mechcore_modpack::MAX_ARCHIVE_ENTRIES {
            return Err(Failure::refused(format!(
                "pack directory exceeds maximum file limit ({})",
                mechcore_modpack::MAX_ARCHIVE_ENTRIES
            )));
        }
        let src_path = entry.path();
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| Failure::failed(format!("cannot stat {}: {e}", src_path.display())))?;
        if meta.file_type().is_symlink() {
            return Err(Failure::refused(format!(
                "symlinks are forbidden inside a ModPack directory: {}",
                src_path.display()
            )));
        }
        let dst_path = dst.join(&name);
        if meta.is_dir() {
            fs::create_dir_all(&dst_path).map_err(|e| {
                Failure::failed(format!("cannot create {}: {e}", dst_path.display()))
            })?;
            copy_dir_inner(&src_path, &dst_path, entry_count, total_bytes)?;
        } else if meta.is_file() {
            *total_bytes = total_bytes.saturating_add(meta.len());
            if *total_bytes > mechcore_modpack::MAX_ARCHIVE_UNCOMPRESSED_BYTES {
                return Err(Failure::refused(format!(
                    "pack directory exceeds maximum size limit ({} bytes)",
                    mechcore_modpack::MAX_ARCHIVE_UNCOMPRESSED_BYTES
                )));
            }
            fs::copy(&src_path, &dst_path).map_err(|e| {
                Failure::failed(format!(
                    "cannot copy {} -> {}: {e}",
                    src_path.display(),
                    dst_path.display()
                ))
            })?;
        }
    }
    Ok(())
}
