//! Approvals identify a concrete set of input, producer, recording and
//! candidate hashes. Neither a path nor a group name authorizes replacement.
use super::{
    Command, Connection, Context, Inputs, Ledger, OptionalExtension, Options, Path, PathBuf,
    Result, StatusView, Task, Value, bail, digest, ensure, file_hash, fs, json, params, store,
};
use std::{
    collections::{BTreeMap, HashSet},
    io::Write,
};
use store::Artifact;

struct Entry {
    path: String,
    status: String,
    detail: Value,
}

impl Entry {
    fn token(&self) -> String {
        let d = &self.detail;
        digest(
            json!([
                self.path,
                d["original"],
                d["inputs"],
                d["probe"],
                d["game"],
                d["sim"],
                d["candidate"],
                d["differences"]
            ])
            .to_string(),
        )
    }

    fn approved(&self, db: &Connection) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM approvals WHERE token=?)",
            [self.token()],
            |r| r.get(0),
        )?)
    }

    fn candidate(&self) -> Result<&str> {
        self.detail["candidate"]
            .as_str()
            .context("missing candidate")
    }

    fn recording_path(&self, root: &Path, side: &str) -> Option<PathBuf> {
        let path_key = if side == "game" {
            "game_path"
        } else {
            "sim_path"
        };
        if let Some(p) = self.detail[path_key].as_str().map(PathBuf::from)
            && p.is_file()
        {
            return Some(p);
        }
        serde_json::from_value::<Artifact>(self.detail[side].clone())
            .ok()
            .map(|a| a.path_in(root))
            .filter(|p| p.is_file())
    }

    fn check(
        &self,
        root: &Path,
        inputs: &Inputs,
        worker: &mut super::pipeline::Worker,
    ) -> Result<()> {
        ensure!(
            self.detail["inputs"] == json!(inputs),
            "producer changed; rerun {}",
            self.path
        );
        let job = Task::read(&self.path)?;
        ensure!(!job.probe, "cannot publish a layout");
        let keys = job.keys(inputs, &self.detail["probe"]);
        let expected_probes: Vec<mechcore_protocol::ProbeChannel> =
            serde_json::from_value(self.detail["probe"].clone()).unwrap_or_default();
        let mut request = json!({"op":"compare","input":self.path});
        for (side, key) in ["game", "sim"].into_iter().zip(keys) {
            let artifact: Artifact = serde_json::from_value(self.detail[side].clone())?;
            ensure!(artifact.key == key, "{side} key changed for {}", self.path);
            let side_probes = if side == "game" {
                expected_probes.as_slice()
            } else {
                &[]
            };
            artifact.check_in(root, side_probes)?;
            request[if side == "sim" { "simulator" } else { "game" }] =
                json!(artifact.path_in(root));
        }
        let report = worker.ask(&request)?;
        ensure!(
            report["candidate"] == self.detail["candidate"],
            "recordings no longer produce the approved candidate for {}",
            self.path
        );
        ensure!(
            job.original == self.detail["original"]
                || (self.status == "PUBLISHING" && job.original == digest(self.candidate()?)),
            "fixture changed since review: {}",
            self.path
        );
        Ok(())
    }

    fn publish(&self, ledger: &Ledger) -> Result<()> {
        let path = Path::new(&self.path);
        let parent = path.parent().context("missing parent")?;
        let candidate = self.candidate()?;
        if file_hash(path)? != digest(candidate) {
            let mut staged = tempfile::NamedTempFile::new_in(parent)?;
            staged.write_all(candidate.as_bytes())?;
            staged
                .as_file()
                .set_permissions(fs::metadata(path)?.permissions())?;
            staged.as_file().sync_all()?;
            ledger.save(&self.path, "PUBLISHING", &self.detail)?;
            ensure!(
                file_hash(path)? == self.detail["original"],
                "concurrent edit: {}",
                self.path
            );
            staged.persist(path)?;
            fs::File::open(parent)?.sync_all()?;
        }
        ledger.save(&self.path, "APPLIED", &self.detail)
    }
}

pub(super) fn diff(opts: &Options, ledger: &Ledger) -> Result<bool> {
    let path = &opts.paths[0];
    let row: Option<(String, String)> = ledger
        .db
        .query_row(
            "SELECT status, detail FROM jobs WHERE run=? AND path=?",
            params![&opts.name, path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((status, detail_raw)) = row else {
        bail!("no job recorded for {path} in run {}", opts.name);
    };
    let entry = Entry {
        path: path.clone(),
        status,
        detail: serde_json::from_str(&detail_raw)?,
    };
    let game = entry
        .recording_path(&ledger.root, "game")
        .with_context(|| format!("missing cached game recording for {path}"))?;
    let sim = entry
        .recording_path(&ledger.root, "sim")
        .with_context(|| format!("missing cached simulator recording for {path}"))?;

    let mut cmd = Command::new(&opts.binary);
    crate::pack::apply_pack_env(&mut cmd);
    cmd.arg("diff").arg(&game).arg(&sim);
    if let Some(fields) = &opts.fields {
        cmd.args(["--fields", fields]);
    }
    if let Some(tick) = &opts.tick {
        cmd.args(["--tick", tick]);
    }
    cmd.args(["--format", if opts.is_json() { "json" } else { "text" }]);
    let output = cmd
        .output()
        .with_context(|| format!("cannot run {}", opts.binary.display()))?;
    let code = output.status.code().unwrap_or(5);
    if code != 0 && code != 1 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("mechcore diff failed (exit {code}): {}", stderr.trim());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if opts.is_json() {
        let parsed: Value =
            serde_json::from_str(stdout.trim()).context("invalid JSON from mechcore diff")?;
        println!(
            "{}",
            json!({
                "path": path,
                "status": entry.status,
                "game_path": game,
                "sim_path": sim,
                "diff": parsed,
            })
        );
    } else {
        println!("path: {path} ({})", entry.status);
        println!("game: {}", game.display());
        println!("sim:  {}", sim.display());
        print!("{stdout}");
    }
    Ok(code == 0)
}

fn summarize_diff(binary: &Path, root: &Path, entry: &Entry) -> (String, Option<u64>) {
    let fallback_field = entry.detail["divergence"]["field"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();
    let fallback_tick = entry.detail["divergence"]["first_tick"].as_u64();
    let (Some(game), Some(sim)) = (
        entry.recording_path(root, "game"),
        entry.recording_path(root, "sim"),
    ) else {
        return (fallback_field, fallback_tick);
    };
    if !binary.is_file() {
        return (fallback_field, fallback_tick);
    }
    let mut cmd = Command::new(binary);
    crate::pack::apply_pack_env(&mut cmd);
    let Ok(output) = cmd
        .args(["diff", "--format", "json"])
        .arg(&game)
        .arg(&sim)
        .output()
    else {
        return (fallback_field, fallback_tick);
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&output.stdout) else {
        return (fallback_field, fallback_tick);
    };
    let tick = parsed["first_divergence"]["tick"]
        .as_u64()
        .or(fallback_tick);
    let mut keys: Vec<String> = parsed["fields"]
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    if keys.is_empty() {
        if parsed["identities"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            keys.push("identities".into());
        } else if parsed["settlement"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            keys.push("settlement".into());
        } else {
            keys.push(fallback_field);
        }
    }
    keys.sort();
    (keys.join(", "), tick)
}

fn emit_diff_clusters(opts: &Options, ledger: &Ledger, sim_diffs: &[Entry]) {
    let mut clusters: BTreeMap<String, (Option<u64>, Vec<String>)> = BTreeMap::new();
    for entry in sim_diffs {
        let (sig, tick) = summarize_diff(&opts.binary, &ledger.root, entry);
        let bucket = clusters.entry(sig).or_insert_with(|| (None, Vec::new()));
        bucket.0 = match (bucket.0, tick) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        bucket.1.push(entry.path.clone());
    }
    let mut ordered: Vec<_> = clusters.into_iter().collect();
    ordered.sort_by(|a, b| b.1.1.len().cmp(&a.1.1.len()).then_with(|| a.0.cmp(&b.0)));
    for (cluster, (earliest_tick, paths)) in ordered {
        let event = json!({
            "cluster": cluster,
            "count": paths.len(),
            "earliest_tick": earliest_tick,
            "paths": paths,
        });
        let tick_label = earliest_tick.map_or_else(|| "-".into(), |t| format!("t{t}"));
        let sample = paths.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let suffix = if paths.len() > 3 {
            format!(" (+{} more)", paths.len() - 3)
        } else {
            String::new()
        };
        opts.emit(
            &event,
            &format!(
                "{:4}  [{tick_label}]  {cluster}  ->  {sample}{suffix}",
                paths.len()
            ),
        );
    }
}

pub(super) fn handle(opts: &Options, ledger: &Ledger, tracked: &[String]) -> Result<bool> {
    let want_diffs = opts.status_view == StatusView::Diffs;
    let mut query = ledger
        .db
        .prepare("SELECT path,status,detail FROM jobs WHERE run=? ORDER BY path")?;
    let mut entries = vec![];
    let mut sim_diffs = vec![];
    let mut counts = BTreeMap::new();
    let mut groups: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    let mut rows = query.query([&opts.name])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if !opts.paths.is_empty() && !opts.paths.contains(&path) {
            continue;
        }
        let entry = Entry {
            path,
            status: row.get(1)?,
            detail: serde_json::from_str(&row.get::<_, String>(2)?)?,
        };
        let group = entry.detail["group"].as_str().unwrap_or("");
        if !opts.groups.is_empty() && !opts.groups.iter().any(|g| g == group) {
            continue;
        }
        let approved = matches!(entry.status.as_str(), "REVIEW" | "PUBLISHING")
            && entry.approved(&ledger.db)?;
        let label = if approved && entry.status == "REVIEW" {
            "APPROVED"
        } else {
            entry.status.as_str()
        };
        *counts.entry(label.to_owned()).or_insert(0usize) += 1;
        match opts.action.as_str() {
            "apply" if approved => entries.push(entry),
            "review" if entry.status == "REVIEW" && !approved => {
                groups.entry(group.into()).or_default().push(entry);
            }
            "status" if want_diffs && label == "SIM_DIFF" => {
                sim_diffs.push(entry);
            }
            "status" | "review"
                if !opts.paths.is_empty()
                    || (!want_diffs
                        && matches!(label, "FAILED" | "SIM_DIFF" | "INVALID" | "PUBLISHING")) =>
            {
                let event = json!({"path":entry.path,"status":label,"detail":entry.detail});
                opts.emit(&event, &event.to_string());
            }
            _ => {}
        }
    }
    drop(rows);
    let summary = json!({"run":opts.name,"counts":counts});
    opts.emit(&summary, &summary.to_string());
    if opts.action == "status" && want_diffs {
        emit_diff_clusters(opts, ledger, &sim_diffs);
        return Ok(true);
    }
    if opts.action == "apply" {
        if entries.is_empty() {
            opts.emit(&json!({"applied":0}), "No approved candidates");
            return Ok(true);
        }
        let inputs = Inputs::load(&opts.binary, false)?;
        ensure!(inputs.ready(), "wrong installed build");
        return apply_with_inputs(opts, ledger, tracked, &entries, &inputs);
    }
    review_groups(opts, ledger, groups)
}

fn review_groups(
    opts: &Options,
    ledger: &Ledger,
    groups: BTreeMap<String, Vec<Entry>>,
) -> Result<bool> {
    let mut matched_accepts = HashSet::new();
    let mut selected = vec![];
    let single_group = opts.groups.len() == 1;
    for (group, members) in groups {
        let group_token = digest(
            json!([group, members.iter().map(Entry::token).collect::<Vec<_>>()]).to_string(),
        );
        let summary = json!({"group":group,"count":members.len(),"digest":group_token});
        opts.emit(&summary, &summary.to_string());
        let group_pair = format!("{group}={group_token}");
        let mut group_accepted = false;
        for (idx, raw) in opts.accept.iter().enumerate() {
            if raw == &group_pair || (single_group && raw == &group_token) {
                matched_accepts.insert(idx);
                group_accepted = true;
            }
        }
        for entry in members {
            let token = entry.token();
            let mut item_accepted = group_accepted;
            for (idx, raw) in opts.accept.iter().enumerate() {
                if raw == &token {
                    matched_accepts.insert(idx);
                    item_accepted = true;
                }
            }
            if item_accepted {
                selected.push(entry);
            } else if opts.accept.is_empty()
                && (opts.is_json() || !opts.groups.is_empty() || !opts.paths.is_empty())
            {
                let report = json!({
                    "path": entry.path,
                    "digest": token,
                    "approved": entry.approved(&ledger.db)?,
                    "detail": entry.detail,
                });
                opts.emit(&report, &serde_json::to_string_pretty(&report)?);
            }
        }
    }
    if !opts.accept.is_empty() {
        for (idx, raw) in opts.accept.iter().enumerate() {
            ensure!(
                matched_accepts.contains(&idx),
                "stale or unknown digest {raw:?}; group approval requires --group GROUP --accept DIGEST or --accept GROUP=DIGEST"
            );
        }
        let tx = ledger.db.unchecked_transaction()?;
        for entry in &selected {
            ensure!(
                file_hash(&entry.path)? == entry.detail["original"],
                "changed input: {}",
                entry.path
            );
            tx.execute("INSERT OR IGNORE INTO approvals VALUES(?)", [entry.token()])?;
        }
        tx.commit()?;
        opts.emit(
            &json!({"approved":selected.len()}),
            &format!("Approved {}", selected.len()),
        );
    }
    Ok(true)
}

fn apply_with_inputs(
    opts: &Options,
    ledger: &Ledger,
    tracked: &[String],
    entries: &[Entry],
    inputs: &Inputs,
) -> Result<bool> {
    if entries.is_empty() {
        opts.emit(&json!({"applied":0}), "No approved candidates");
        return Ok(true);
    }
    let mut worker = super::pipeline::Worker::start(&opts.binary)?;
    for entry in entries {
        ensure!(
            tracked.contains(&entry.path),
            "untracked fixture {}",
            entry.path
        );
        entry.check(&ledger.root, inputs, &mut worker)?;
    }
    for entry in entries {
        entry.publish(ledger)?;
        opts.emit(
            &json!({"applied":entry.path}),
            &format!("Applied {}", entry.path),
        );
    }
    Ok(true)
}

#[cfg(test)]
pub(super) fn apply_approved_for_test(
    opts: &Options,
    ledger: &Ledger,
    tracked: &[String],
    inputs: &Inputs,
) -> Result<bool> {
    let mut query = ledger
        .db
        .prepare("SELECT path,status,detail FROM jobs WHERE run=? ORDER BY path")?;
    let mut entries = vec![];
    let mut rows = query.query([&opts.name])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if !opts.paths.is_empty() && !opts.paths.contains(&path) {
            continue;
        }
        let entry = Entry {
            path,
            status: row.get(1)?,
            detail: serde_json::from_str(&row.get::<_, String>(2)?)?,
        };
        if matches!(entry.status.as_str(), "REVIEW" | "PUBLISHING") && entry.approved(&ledger.db)? {
            entries.push(entry);
        }
    }
    drop(rows);
    apply_with_inputs(opts, ledger, tracked, &entries, inputs)
}
