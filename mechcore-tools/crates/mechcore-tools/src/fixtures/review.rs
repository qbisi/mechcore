//! Approvals identify a concrete set of input, producer, recording and
//! candidate hashes. Neither a path nor a group name authorizes replacement.
use super::{
    Connection, Context, Inputs, Ledger, Options, Path, Result, Task, Value, digest, ensure,
    file_hash, fs, json, store,
};
use std::{collections::BTreeMap, io::Write};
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
                d["instrument"],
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
        let keys = job.keys(inputs, &self.detail["instrument"]);
        let mut request = json!({"op":"compare","input":self.path});
        for (side, key) in ["game", "sim"].into_iter().zip(keys) {
            let artifact: Artifact = serde_json::from_value(self.detail[side].clone())?;
            ensure!(artifact.key == key, "{side} key changed for {}", self.path);
            artifact.check_in(root)?;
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

pub(super) fn handle(opts: &Options, ledger: &Ledger, tracked: &[String]) -> Result<bool> {
    let mut query = ledger
        .db
        .prepare("SELECT path,status,detail FROM jobs WHERE run=? ORDER BY path")?;
    let mut entries = vec![];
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
        if opts.group.as_deref().is_some_and(|g| g != group) {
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
            "status" | "review"
                if !opts.paths.is_empty()
                    || matches!(label, "FAILED" | "SIM_DIFF" | "INVALID" | "PUBLISHING") =>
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
    if opts.action == "apply" {
        if entries.is_empty() {
            opts.emit(&json!({"applied":0}), "No approved candidates");
            return Ok(true);
        }
        let inputs = Inputs::load(&opts.binary, false)?;
        ensure!(inputs.ready(), "wrong installed build");
        return apply_with_inputs(opts, ledger, tracked, &entries, &inputs);
    }
    let mut selected = vec![];
    for (group, members) in groups {
        let group_token = digest(
            json!([group, members.iter().map(Entry::token).collect::<Vec<_>>()]).to_string(),
        );
        let summary = json!({"group":group,"count":members.len(),"digest":group_token});
        opts.emit(&summary, &summary.to_string());
        for entry in members {
            let token = entry.token();
            if opts
                .accept
                .as_ref()
                .is_some_and(|a| a == &token || (opts.group.is_some() && a == &group_token))
            {
                selected.push(entry);
            } else if opts.accept.is_none()
                && (opts.json || opts.group.is_some() || !opts.paths.is_empty())
            {
                let report = json!({"path":entry.path,"digest":token,"approved":entry.approved(&ledger.db)?,"detail":entry.detail});
                opts.emit(&report, &serde_json::to_string_pretty(&report)?);
            }
        }
    }
    if opts.accept.is_some() {
        ensure!(
            !selected.is_empty(),
            "stale or unknown digest; group approval requires --group"
        );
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
