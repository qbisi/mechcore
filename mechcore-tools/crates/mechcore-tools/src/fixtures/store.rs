use super::{
    Command, Connection, Context, Deserialize, GcMode, OptionalExtension, Options, Path, PathBuf,
    Result, Serialize, Task, Value, ensure, fs, json, params,
};
use mechcore_mcfr::McfrReader;
use mechcore_protocol::{ProbeChannel, ProbeReader, sidecar_dir_for_recording};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;

const ROOT: &str = "work/fixtures";
pub(super) fn digest(bytes: impl AsRef<[u8]>) -> String {
    blake3::hash(bytes.as_ref()).to_string()
}
pub(super) fn file_hash(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    let mut input =
        BufReader::new(fs::File::open(path).with_context(|| path.display().to_string())?);
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut input, &mut hasher)?;
    Ok(hasher.finalize().to_string())
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
pub(super) struct Inputs {
    pub sim: String,
    pub game: Option<String>,
    installed: Option<String>,
    #[serde(default)]
    pack_build: String,
}
impl Inputs {
    pub fn load(binary: &Path, offline: bool) -> Result<Self> {
        let build = crate::pack::pack_game_build().map_err(|e| anyhow::anyhow!("{e}"))?;
        ensure!(
            fs::read_to_string("GAME_VERSION")?.trim() == build,
            "GAME_VERSION disagrees with active pack build {build}"
        );
        let sim = file_hash(binary)?;
        if offline {
            return Ok(Self {
                sim,
                game: None,
                installed: None,
                pack_build: build,
            });
        }
        let executable = crate::acquire::game_executable().map_err(|e| anyhow::anyhow!("{e}"))?;
        let contents = executable
            .parent()
            .and_then(Path::parent)
            .context("expected a macOS game bundle")?;
        let info = contents.join("Info.plist");
        let result = Command::new("plutil")
            .args(["-extract", "CFBundleShortVersionString", "raw"])
            .arg(&info)
            .output()?;
        ensure!(result.status.success(), "cannot read {}", info.display());
        let installed = String::from_utf8(result.stdout)?.trim().to_owned();
        let adapter = crate::acquire::adapter_dylib().map_err(|e| anyhow::anyhow!("{e}"))?;
        let game = digest(
            json!([
                build,
                installed,
                mechcore_mcfr::MCFR_FORMAT,
                mechcore_mcfr::HASH_PROFILE,
                file_hash(adapter)?,
                file_hash(contents.join("Frameworks/GameAssembly.dylib"))?,
                file_hash(
                    contents.join("Resources/Data/il2cpp_data/Metadata/global-metadata.dat")
                )?,
                file_hash(contents.join("Resources/Data/globalgamemanagers"))?,
                file_hash(contents.join("Resources/Data/level0"))?
            ])
            .to_string(),
        );
        Ok(Self {
            sim,
            game: Some(game),
            installed: Some(installed),
            pack_build: build,
        })
    }
    pub fn ready(&self) -> bool {
        self.installed
            .as_deref()
            .is_none_or(|v| v == self.pack_build)
    }
    #[cfg(test)]
    pub fn for_test(sim: &str, game: Option<&str>) -> Self {
        let build = crate::pack::pack_game_build().expect("load active pack build");
        Self {
            sim: sim.into(),
            game: game.map(Into::into),
            installed: game.map(|_| build.clone()),
            pack_build: build,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Artifact {
    pub key: String,
    pub hash: String,
}
impl Artifact {
    pub fn path_in(&self, root: &Path) -> PathBuf {
        root.join("recordings").join(format!("{}.mcfr", self.hash))
    }
    pub fn probes_path_in(&self, root: &Path) -> PathBuf {
        root.join("recordings").join(format!("{}.probes", self.key))
    }
    pub fn check_in(&self, root: &Path, expected_probes: &[ProbeChannel]) -> Result<()> {
        let path = self.path_in(root);
        ensure!(
            file_hash(&path)? == self.hash,
            "corrupt recording {}",
            path.display()
        );
        if !expected_probes.is_empty() {
            validate_probes_dir(&self.probes_path_in(root), &path, expected_probes)?;
        }
        Ok(())
    }
}

fn sorted_channel_names(channels: &[ProbeChannel]) -> Vec<String> {
    let mut names: Vec<String> = channels.iter().map(|c| c.as_str().to_owned()).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn validate_probes_dir(
    probes_dir: &Path,
    mcfr_path: &Path,
    expected_probes: &[ProbeChannel],
) -> Result<()> {
    let reader = ProbeReader::open(probes_dir)
        .map_err(|error| anyhow::anyhow!("corrupt probe dir {}: {error}", probes_dir.display()))?;
    let expected = sorted_channel_names(expected_probes);
    ensure!(
        reader.channels() == expected.as_slice(),
        "probe dir {} channels {:?} differ from requested {:?}",
        probes_dir.display(),
        reader.channels(),
        expected
    );
    let published = McfrReader::published(mcfr_path)
        .map_err(|error| anyhow::anyhow!("cannot read MCFR {}: {error}", mcfr_path.display()))?;
    ensure!(
        reader.manifest().recording_result_hash == published.hashes.result_hash,
        "probe dir {} result_hash {} disagrees with recording {} result_hash {}",
        probes_dir.display(),
        reader.manifest().recording_result_hash,
        mcfr_path.display(),
        published.hashes.result_hash
    );
    Ok(())
}

pub(super) struct Ledger {
    pub root: PathBuf,
    pub db: Connection,
    pub name: String,
}
impl Ledger {
    pub fn open(name: &str) -> Result<Self> {
        Self::open_in(Path::new(ROOT), name)
    }
    pub fn open_in(root: &Path, name: &str) -> Result<Self> {
        fs::create_dir_all(root.join("recordings"))?;
        let db = Connection::open(root.join("index.sqlite"))?;
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        db.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS jobs(run TEXT,path TEXT,status TEXT,detail TEXT,PRIMARY KEY(run,path));
            CREATE TABLE IF NOT EXISTS recordings(key TEXT PRIMARY KEY,hash TEXT);
            CREATE TABLE IF NOT EXISTS comparisons(key TEXT PRIMARY KEY,report TEXT);
            CREATE TABLE IF NOT EXISTS approvals(token TEXT PRIMARY KEY);")?;
        Ok(Self {
            root: root.to_path_buf(),
            db,
            name: name.to_owned(),
        })
    }
    pub fn lock() -> Result<fs::File> {
        Self::lock_in(Path::new(ROOT))
    }
    pub fn lock_in(root: &Path) -> Result<fs::File> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("writer.lock"))?;
        file.try_lock()
            .context("another fixture writer is active")?;
        Ok(file)
    }
    pub fn save(&self, path: &str, status: &str, detail: &Value) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO jobs VALUES(?,?,?,?)",
            params![self.name, path, status, detail.to_string()],
        )?;
        Ok(())
    }
    pub fn incomplete(&self) -> Result<HashSet<String>> {
        Ok(self.db.prepare("SELECT path FROM jobs WHERE run=? AND status IN ('INVALID','FAILED','SIM_DIFF','PENDING','SIMULATED')")?
          .query_map([&self.name],|row|row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn lookup(&self, key: &str, expected_probes: &[ProbeChannel]) -> Result<Option<Artifact>> {
        let hash: Option<String> = self
            .db
            .query_row("SELECT hash FROM recordings WHERE key=?", [key], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(hash
            .map(|hash| Artifact {
                key: key.into(),
                hash,
            })
            .filter(|a| {
                a.path_in(&self.root).is_file()
                    && (expected_probes.is_empty()
                        || fs::symlink_metadata(a.probes_path_in(&self.root))
                            .is_ok_and(|meta| meta.file_type().is_dir()))
            }))
    }
    pub fn staging(&self) -> Result<tempfile::TempDir> {
        Ok(tempfile::tempdir_in(fs::canonicalize(&self.root)?)?)
    }
    pub fn commit(
        &self,
        key: &str,
        output: &Path,
        expected_probes: &[ProbeChannel],
    ) -> Result<Artifact> {
        let a = Artifact {
            key: key.into(),
            hash: file_hash(output)?,
        };
        let dst = a.path_in(&self.root);
        let dst_probes = a.probes_path_in(&self.root);
        let mut moved_probes = false;
        if !expected_probes.is_empty() {
            let src_probes = sidecar_dir_for_recording(output);
            validate_probes_dir(&src_probes, output, expected_probes)?;
            if let Ok(meta) = fs::symlink_metadata(&dst_probes) {
                if meta.file_type().is_dir() {
                    fs::remove_dir_all(&dst_probes)?;
                } else {
                    fs::remove_file(&dst_probes)?;
                }
            }
            fs::rename(&src_probes, &dst_probes)?;
            moved_probes = true;
        }
        if let Err(error) = fs::rename(output, &dst) {
            if moved_probes {
                let _ = fs::remove_dir_all(&dst_probes);
            }
            return Err(error.into());
        }
        if let Err(error) = self.db.execute(
            "INSERT OR REPLACE INTO recordings VALUES(?,?)",
            params![key, a.hash],
        ) {
            if moved_probes {
                let _ = fs::remove_dir_all(&dst_probes);
            }
            return Err(error.into());
        }
        Ok(a)
    }
    pub fn plan(&self, opts: &Options, inputs: &Inputs, tasks: &[Task]) -> Result<bool> {
        let mut hits = [0; 2];
        let channels = serde_json::to_value(&opts.probe)?;
        for task in tasks {
            let keys = task.keys(inputs, &channels);
            hits[0] += usize::from(self.lookup(&keys[0], &opts.probe)?.is_some());
            hits[1] += usize::from(self.lookup(&keys[1], &[])?.is_some());
        }
        let event = json!({"installed":inputs.installed,"ready":inputs.ready(),"game_hits":hits[0],"sim_hits":hits[1]});
        opts.emit(
            &event,
            &format!(
                "Installed: {}. Ready: {}. Cached game: {}, simulation: {}.",
                inputs.installed.as_deref().unwrap_or("offline"),
                inputs.ready(),
                hits[0],
                hits[1]
            ),
        );
        Ok(inputs.ready())
    }
}

struct GcScan {
    kept_files: usize,
    kept_bytes: u64,
    removable_files: Vec<PathBuf>,
    removable_dirs: Vec<PathBuf>,
    reclaimable_bytes: u64,
}

fn scan_recordings_dir(
    recordings_dir: &Path,
    kept_hashes: &HashSet<String>,
    kept_probe_keys: &HashMap<String, String>,
) -> Result<GcScan> {
    let mut scan = GcScan {
        kept_files: 0,
        kept_bytes: 0,
        removable_files: Vec::new(),
        removable_dirs: Vec::new(),
        reclaimable_bytes: 0,
    };
    if !recordings_dir.is_dir() {
        return Ok(scan);
    }
    for entry in fs::read_dir(recordings_dir)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ext = path.extension().and_then(|ext| ext.to_str());
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if ext == Some("mcfr") && meta.file_type().is_file() {
            let size = meta.len();
            if kept_hashes.contains(stem) {
                scan.kept_files += 1;
                scan.kept_bytes += size;
            } else {
                scan.reclaimable_bytes += size;
                scan.removable_files.push(path);
            }
        } else if ext == Some("probes") {
            let is_dir = meta.file_type().is_dir();
            let size = if is_dir { dir_size(&path) } else { meta.len() };
            let kept = is_dir
                && kept_probe_keys.get(stem).is_some_and(|mcfr_hash| {
                    kept_hashes.contains(mcfr_hash)
                        && recordings_dir.join(format!("{mcfr_hash}.mcfr")).is_file()
                });
            if kept {
                scan.kept_bytes += size;
            } else {
                scan.reclaimable_bytes += size;
                if is_dir {
                    scan.removable_dirs.push(path);
                } else {
                    scan.removable_files.push(path);
                }
            }
        }
    }
    Ok(scan)
}

pub(super) fn gc(opts: &Options, ledger: &Ledger) -> Result<bool> {
    let mut kept_hashes = HashSet::new();
    let mut kept_probe_keys = HashMap::new();
    let mut query = ledger.db.prepare("SELECT detail FROM jobs")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        if let Ok(detail) = serde_json::from_str::<Value>(&raw) {
            for side in ["game", "sim"] {
                if let Some(hash) = detail[side]["hash"].as_str() {
                    kept_hashes.insert(hash.to_owned());
                }
            }
            let has_probes = detail["probe"]
                .as_array()
                .is_some_and(|channels| !channels.is_empty());
            if has_probes
                && let (Some(key), Some(hash)) = (
                    detail["game"]["key"].as_str(),
                    detail["game"]["hash"].as_str(),
                )
            {
                kept_probe_keys.insert(key.to_owned(), hash.to_owned());
            }
        }
    }
    drop(rows);
    drop(query);

    let recordings_dir = ledger.root.join("recordings");
    let scan = scan_recordings_dir(&recordings_dir, &kept_hashes, &kept_probe_keys)?;

    let mut stale_rows = Vec::new();
    let mut rec_query = ledger.db.prepare("SELECT key, hash FROM recordings")?;
    let mut rec_rows = rec_query.query([])?;
    while let Some(row) = rec_rows.next()? {
        let key: String = row.get(0)?;
        let hash: String = row.get(1)?;
        if !kept_hashes.contains(&hash) || !recordings_dir.join(format!("{hash}.mcfr")).is_file() {
            stale_rows.push(key);
        }
    }
    drop(rec_rows);
    drop(rec_query);

    let dry_run = opts.gc_mode == GcMode::DryRun;
    if !dry_run {
        for path in &scan.removable_files {
            let _ = fs::remove_file(path);
        }
        for path in &scan.removable_dirs {
            let _ = fs::remove_dir_all(path);
        }
        let tx = ledger.db.unchecked_transaction()?;
        for key in &stale_rows {
            tx.execute("DELETE FROM recordings WHERE key=?", [key])?;
        }
        tx.commit()?;
        let _ = ledger.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    let event = json!({
        "dry_run": dry_run,
        "removed_files": scan.removable_files.len(),
        "removed_probe_dirs": scan.removable_dirs.len(),
        "removed_rows": stale_rows.len(),
        "reclaimed_bytes": scan.reclaimable_bytes,
        "kept_files": scan.kept_files,
        "kept_bytes": scan.kept_bytes,
    });
    let verb = if dry_run {
        "Would reclaim"
    } else {
        "Reclaimed"
    };
    opts.emit(
        &event,
        &format!(
            "{verb} {} files, {} probe dirs ({} MiB) and {} index rows; kept {} files ({} MiB).",
            scan.removable_files.len(),
            scan.removable_dirs.len(),
            scan.reclaimable_bytes >> 20,
            stale_rows.len(),
            scan.kept_files,
            scan.kept_bytes >> 20,
        ),
    );
    Ok(true)
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total = total.saturating_add(dir_size(&entry.path()));
        } else {
            total = total.saturating_add(meta.len());
        }
    }
    total
}
