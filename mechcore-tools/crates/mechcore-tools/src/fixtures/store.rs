use super::{
    Command, Connection, Context, Deserialize, GcMode, OptionalExtension, Options, Path, PathBuf,
    Result, Serialize, Task, Value, ensure, fs, json, params,
};
use std::collections::HashSet;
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
    pub fn check_in(&self, root: &Path) -> Result<()> {
        let path = self.path_in(root);
        ensure!(
            file_hash(&path)? == self.hash,
            "corrupt recording {}",
            path.display()
        );
        Ok(())
    }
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
    pub fn lookup(&self, key: &str) -> Result<Option<Artifact>> {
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
            .filter(|a| a.path_in(&self.root).is_file()))
    }
    pub fn staging(&self) -> Result<tempfile::TempDir> {
        Ok(tempfile::tempdir_in(fs::canonicalize(&self.root)?)?)
    }
    pub fn commit(&self, key: &str, output: &Path) -> Result<Artifact> {
        let a = Artifact {
            key: key.into(),
            hash: file_hash(output)?,
        };
        fs::rename(output, a.path_in(&self.root))?;
        self.db.execute(
            "INSERT OR REPLACE INTO recordings VALUES(?,?)",
            params![key, a.hash],
        )?;
        Ok(a)
    }
    pub fn plan(&self, opts: &Options, inputs: &Inputs, tasks: &[Task]) -> Result<bool> {
        let mut hits = [0; 2];
        let channels = serde_json::to_value(&opts.instrument)?;
        for task in tasks {
            for (i, key) in task.keys(inputs, &channels).iter().enumerate() {
                hits[i] += usize::from(self.lookup(key)?.is_some());
            }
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

pub(super) fn gc(opts: &Options, ledger: &Ledger) -> Result<bool> {
    let mut kept_hashes = HashSet::new();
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
        }
    }
    drop(rows);
    drop(query);

    let recordings_dir = ledger.root.join("recordings");
    let mut kept_files = 0usize;
    let mut kept_bytes = 0u64;
    let mut removable = Vec::new();
    let mut reclaimable_bytes = 0u64;
    if recordings_dir.is_dir() {
        for entry in fs::read_dir(&recordings_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("mcfr") {
                continue;
            }
            let size = entry.metadata().map_or(0, |m| m.len());
            let hash = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if kept_hashes.contains(hash) {
                kept_files += 1;
                kept_bytes += size;
            } else {
                reclaimable_bytes += size;
                removable.push(path);
            }
        }
    }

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
        for path in &removable {
            let _ = fs::remove_file(path);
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
        "removed_files": removable.len(),
        "removed_rows": stale_rows.len(),
        "reclaimed_bytes": reclaimable_bytes,
        "kept_files": kept_files,
        "kept_bytes": kept_bytes,
    });
    let verb = if dry_run {
        "Would reclaim"
    } else {
        "Reclaimed"
    };
    opts.emit(
        &event,
        &format!(
            "{verb} {} files ({} MiB) and {} index rows; kept {} files ({} MiB).",
            removable.len(),
            reclaimable_bytes >> 20,
            stale_rows.len(),
            kept_files,
            kept_bytes >> 20,
        ),
    );
    Ok(true)
}
