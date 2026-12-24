//! Alignment owns the run ledger. Only the offline worker can validate a
//! recording pair, and only an explicit apply can publish its candidate.
mod pipeline;
mod review;
mod store;

use crate::cli::{Args, Failure, Outcome};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use store::{Inputs, Ledger, digest, file_hash};

pub(super) fn run(args: Args) -> Outcome {
    let opts = Options::parse(args)?;
    execute(&opts)
        .map(Into::into)
        .map_err(|e| Failure::failed(format!("{e:#}")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputMode {
    Text,
    Json,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusView {
    Summary,
    Diffs,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GcMode {
    Execute,
    DryRun,
}

struct Options {
    action: String,
    name: String,
    output: OutputMode,

    paths: Vec<String>,
    jobs: usize,
    binary: PathBuf,
    level: u8,
    probe: Vec<mechcore_protocol::ProbeChannel>,
    simulate_only: bool,
    force: bool,
    status_view: StatusView,
    gc_mode: GcMode,
    fields: Option<String>,
    tick: Option<String>,
    groups: Vec<String>,
    accept: Vec<String>,
}

fn default_mechcore_binary() -> PathBuf {
    std::env::var_os("MECHCORE_BIN")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from("target/release/mechcore"), PathBuf::from)
}

fn parse_jobs(args: &mut Args) -> Result<usize, Failure> {
    args.value("--jobs")?.map_or_else(
        || Ok(std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 6))),
        |n| {
            n.parse()
                .ok()
                .filter(|j| (1..=64).contains(j))
                .ok_or_else(|| Failure::usage("--jobs must be 1..64"))
        },
    )
}

impl Options {
    fn is_json(&self) -> bool {
        self.output == OutputMode::Json
    }

    fn parse(mut args: Args) -> Result<Self, Failure> {
        let action = args.operand("fixture action")?;
        let name = match args.value("--run")? {
            Some(value) => value,
            None => crate::pack::pack_game_build().map_err(Failure::failed)?,
        };
        let mut options = Self {
            action,
            name,
            output: if args.flag("--json")? {
                OutputMode::Json
            } else {
                OutputMode::Text
            },

            paths: vec![],
            jobs: 0,
            binary: default_mechcore_binary(),
            level: 0,
            probe: vec![],
            simulate_only: false,
            force: false,
            status_view: StatusView::Summary,
            gc_mode: GcMode::Execute,
            fields: None,
            tick: None,
            groups: vec![],
            accept: vec![],
        };
        let mut all = false;
        match options.action.as_str() {
            "plan" | "run" | "retry" => {
                all = args.flag("--all")?;
                options.probe = crate::game::probe(&mut args)?;
                options.simulate_only = args.flag("--simulate-only")?;
                if options.action != "plan" {
                    options.force = args.flag("--force")?;
                    if let Some(level) = args.value("--level")? {
                        options.level =
                            crate::acquire::parse_level(&level).map_err(Failure::usage)?;
                    }
                    options.jobs = parse_jobs(&mut args)?;
                }
            }
            "status" => {
                if args.flag("--diffs")? {
                    options.status_view = StatusView::Diffs;
                }
            }
            "diff" => {
                options.fields = args.value("--fields")?;
                options.tick = args.value("--tick")?;
            }
            "review" => {
                options.groups = args.values("--group")?;
                options.accept = args.values("--accept")?;
            }
            "apply" => {
                if !args.flag("--approved")? {
                    return Err(Failure::usage("apply requires --approved"));
                }
            }
            "gc" => {
                if args.flag("--dry-run")? {
                    options.gc_mode = GcMode::DryRun;
                }
            }
            _ => {
                return Err(Failure::usage(
                    "expected plan, run, status, diff, retry, review, apply or gc",
                ));
            }
        }
        if matches!(
            options.action.as_str(),
            "plan" | "run" | "retry" | "apply" | "diff" | "status"
        ) && let Some(bin) = args.value("--mechcore")?
        {
            options.binary = bin.into();
        }
        if options.action != "gc"
            && let Some(path) = args.value("--fixture")?
        {
            options.paths.push(path);
        }
        options.paths.extend(args.operands()?);
        if all && !options.paths.is_empty() {
            return Err(Failure::usage("choose --all or paths"));
        }
        if matches!(options.action.as_str(), "run" | "plan") && !all && options.paths.is_empty() {
            return Err(Failure::usage("select --all or specify fixture paths"));
        }
        if options.action == "diff" && options.paths.len() != 1 {
            return Err(Failure::usage("diff requires exactly one fixture path"));
        }
        if options.action == "gc" && !options.paths.is_empty() {
            return Err(Failure::usage("gc does not accept fixture paths"));
        }
        Ok(options)
    }
    fn emit(&self, event: &Value, text: &str) {
        if self.is_json() {
            println!("{event}");
        } else {
            println!("{text}");
        }
    }
}

fn discover() -> Result<Vec<String>> {
    let list = Command::new("git")
        .args(["ls-files", "-z", "--", "tests/*.yaml"])
        .output()?;
    ensure!(list.status.success(), "git ls-files failed");
    let paths: Vec<_> = String::from_utf8(list.stdout)?
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();
    ensure!(
        !paths.is_empty(),
        "no tracked fixtures; run at the repository root"
    );
    Ok(paths)
}

fn execute(opts: &Options) -> Result<bool> {
    if opts.action == "gc" {
        let ledger = Ledger::open(&opts.name)?;
        let _lock = if opts.gc_mode == GcMode::DryRun {
            None
        } else {
            Some(Ledger::lock()?)
        };
        return store::gc(opts, &ledger);
    }
    let tracked = discover()?;
    for path in &opts.paths {
        ensure!(tracked.contains(path), "not a tracked fixture: {path}");
    }
    let ledger = Ledger::open(&opts.name)?;
    let _lock = if matches!(opts.action.as_str(), "status" | "plan" | "diff")
        || (opts.action == "review" && opts.accept.is_empty())
    {
        None
    } else {
        Some(Ledger::lock()?)
    };
    if opts.action == "diff" {
        return review::diff(opts, &ledger);
    }
    if matches!(opts.action.as_str(), "status" | "review" | "apply") {
        return review::handle(opts, &ledger, &tracked);
    }
    let mut paths = if opts.paths.is_empty() {
        tracked
    } else {
        opts.paths.clone()
    };
    paths.sort();
    paths.dedup();
    if opts.action == "retry" {
        let failed = ledger.incomplete()?;
        paths.retain(|p| failed.contains(p));
        if paths.is_empty() {
            opts.emit(&json!({"pending":0}), "No unfinished fixtures");
            return Ok(true);
        }
    }
    let mut jobs = Vec::new();
    let mut invalid = 0;
    for path in &paths {
        match Task::read(path) {
            Ok(job) => jobs.push(job),
            Err(e) => {
                invalid += 1;
                let report = json!({"path":path,"error":format!("{e:#}")});
                opts.emit(&report, &format!("{path}: {e:#}"));
                if opts.action != "plan" {
                    ledger.save(path, "INVALID", &report)?;
                }
            }
        }
    }
    let probes = jobs.iter().filter(|j| j.probe).count();
    let pack_build = crate::pack::pack_game_build().map_err(|e| anyhow::anyhow!("{e}"))?;
    let summary = json!({"run":opts.name,"fights":jobs.len()-probes,"layouts":probes,"invalid":invalid,"build":pack_build});
    opts.emit(
        &summary,
        &format!(
            "{} fights, {probes} layout probes, {invalid} invalid",
            jobs.len() - probes
        ),
    );
    if jobs.is_empty() {
        return Ok(false);
    }
    let inputs = Inputs::load(&opts.binary, opts.simulate_only)?;
    if opts.action == "plan" {
        return ledger
            .plan(opts, &inputs, &jobs)
            .map(|ready| ready && invalid == 0);
    }
    ensure!(
        inputs.ready(),
        "installed game and compiled build disagree; use --simulate-only for offline work"
    );
    let ok = pipeline::run(opts, &ledger, &inputs, &jobs)?;
    Ok(ok && invalid == 0)
}

struct Task {
    path: String,
    original: String,
    layout: Value,
    probe: bool,
}
impl Task {
    fn read(path: &str) -> Result<Self> {
        ensure!(
            fs::symlink_metadata(path)?.is_file(),
            "expected a regular file"
        );
        let catalog = crate::pack::load_catalog().map_err(anyhow::Error::msg)?;
        let (kind, bytes) =
            mechcore_document::read_file(Path::new(path)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let layout = match kind {
            mechcore_document::DocumentKind::Fight => {
                let fight = catalog
                    .parse_fight_yaml(&bytes)
                    .map_err(anyhow::Error::msg)?
                    .normalized();
                ensure!(
                    fight.source == mechcore_document::fight::Source::Game,
                    "expected source: game"
                );
                mechcore_document::fight::project(&fight)
            }
            mechcore_document::DocumentKind::Layout => catalog
                .parse_layout_yaml(&bytes)
                .map_err(anyhow::Error::msg)?,
            _ => bail!("expected fight or layout"),
        };
        ensure!(
            layout.seed.is_some() && layout.game_build == catalog.build,
            "missing seed or wrong build"
        );
        let layout_json =
            mechcore_document::CompiledCatalog::scope(&catalog, || serde_json::to_value(layout))?;
        Ok(Self {
            path: path.into(),
            original: digest(&bytes),
            layout: layout_json,
            probe: kind == mechcore_document::DocumentKind::Layout,
        })
    }
    fn check(&self) -> Result<()> {
        ensure!(
            file_hash(&self.path)? == self.original,
            "fixture changed: {}",
            self.path
        );
        Ok(())
    }
    fn keys(&self, inputs: &Inputs, channels: &Value) -> [String; 2] {
        [
            digest(json!([self.layout, inputs.game, channels]).to_string()),
            digest(json!([self.layout, inputs.sim]).to_string()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SAMPLE_FIGHT: &str = "# Sample fixture\n\nkind: fight\nsource: game\nseed: -7\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]\nred:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]\noutcome:\n  blue: {core_damage: 0}\n  red: {core_damage: 0}\n";

    fn parse(argv: &[&str]) -> Result<Options, Failure> {
        Options::parse(Args::new(argv.iter().map(|s| (*s).to_owned())))
    }

    fn write_mock_worker(dir: &Path, body: &str) -> PathBuf {
        let script = dir.join("mock-mechcore.sh");
        let build = crate::pack::pack_game_build().expect("load active pack build");
        fs::write(
            &script,
            format!("#!/bin/sh\necho '{{\"build\":\"{build}\",\"protocol\":1}}'\n{body}\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[test]
    fn options_parse_enforces_subcommand_contracts() {
        assert!(parse(&["plan", "--all"]).is_ok());
        assert!(parse(&["run", "--all", "--level", "0", "--jobs", "2"]).is_ok());
        assert!(parse(&["retry", "--force"]).is_ok());
        assert!(parse(&["status", "--json"]).is_ok());
        assert!(parse(&["status", "--diffs"]).is_ok());
        assert!(
            parse(&[
                "diff",
                "tests/a/b.yaml",
                "--fields",
                "events",
                "--tick",
                "10"
            ])
            .is_ok()
        );
        assert!(parse(&["review", "--group", "marksman/outcome", "--accept", "abc"]).is_ok());
        assert!(parse(&["review", "--accept", "g1=abc", "--accept", "g2=def",]).is_ok());
        assert!(parse(&["apply", "--approved"]).is_ok());
        assert!(parse(&["gc", "--dry-run"]).is_ok());

        // Missing required flags or conflicting selectors are rejected as usage errors.
        assert!(parse(&["plan"]).is_err());
        assert!(parse(&["run", "--all", "tests/a/b.yaml"]).is_err());
        assert!(parse(&["apply"]).is_err());
        assert!(parse(&["diff"]).is_err());
        assert!(parse(&["diff", "tests/a/b.yaml", "tests/a/c.yaml"]).is_err());
        assert!(parse(&["gc", "tests/a/b.yaml"]).is_err());
        assert!(parse(&["run", "--all", "--jobs", "0"]).is_err());
        assert!(parse(&["unknown"]).is_err());
    }

    #[test]
    fn capture_circuit_breaker_trips_only_on_consecutive_identical_errors() {
        let mut breaker = pipeline::CaptureCircuitBreaker::new(3);
        assert_eq!(breaker.record_err("missing field _entries"), None);
        assert_eq!(breaker.record_err("missing field _entries"), None);
        // A different error resets the streak.
        assert_eq!(breaker.record_err("different error"), None);
        assert_eq!(breaker.record_err("missing field _entries"), None);
        // Success resets the streak.
        breaker.record_ok();
        assert_eq!(breaker.record_err("missing field _entries"), None);
        assert_eq!(breaker.record_err("missing field _entries"), None);
        assert_eq!(breaker.record_err("missing field _entries"), Some(3));
    }

    #[test]
    fn batch_group_accept_and_gc_reclaim_unreferenced_recordings() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open_in(&tmp.path().join("ledger"), "gc-test").unwrap();
        let candidate_yaml = SAMPLE_FIGHT.replace("core_damage: 0", "core_damage: 100");
        let inputs = Inputs::for_test("sim-bin-hash", Some("game-env-hash"));
        let (_fixture_path, path_str, _detail, _item_token, group_token) =
            seed_review_entry(tmp.path(), &ledger, &inputs, &candidate_yaml);
        let tracked = vec![path_str];

        // Add an unreferenced stale recording (and orphaned .probes dir) to verify gc cleans only unreferenced artifacts.
        let staged = ledger.staging().unwrap();
        let stale = staged.path().join("stale.mcfr");
        fs::write(&stale, b"stale-sim-recording").unwrap();
        let stale_art = ledger.commit("stale-sim-key", &stale, &[]).unwrap();
        let orphaned_probes = stale_art.probes_path_in(&ledger.root);
        fs::create_dir_all(&orphaned_probes).unwrap();
        fs::write(orphaned_probes.join("manifest.json"), b"{\"stale\":true}").unwrap();
        assert!(stale_art.path_in(&ledger.root).is_file());
        assert!(orphaned_probes.is_dir());

        // Dry run leaves the stale file and probe dir on disk.
        let dry_opts = parse(&["gc", "--dry-run", "--run", "gc-test"]).unwrap();
        assert!(store::gc(&dry_opts, &ledger).unwrap());
        assert!(stale_art.path_in(&ledger.root).is_file());
        assert!(orphaned_probes.is_dir());

        // Real gc removes the stale file, orphaned probe dir & index row while keeping live job recordings.
        let gc_opts = parse(&["gc", "--run", "gc-test"]).unwrap();
        assert!(store::gc(&gc_opts, &ledger).unwrap());
        assert!(!stale_art.path_in(&ledger.root).is_file());
        assert!(!orphaned_probes.exists());
        assert!(ledger.lookup("stale-sim-key", &[]).unwrap().is_none());
        let kept_rows: i64 = ledger
            .db
            .query_row("SELECT COUNT(*) FROM recordings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept_rows, 2);

        // Batch `GROUP=DIGEST` syntax approves without requiring `--group`,
        // while a bad token alongside a valid token aborts the whole batch.
        let pair = format!("marksman/outcome={group_token}");
        let bad_batch = parse(&[
            "review",
            "--run",
            "gc-test",
            "--accept",
            &pair,
            "--accept",
            "bogus=deadbeef",
        ])
        .unwrap();
        assert!(review::handle(&bad_batch, &ledger, &tracked).is_err());

        let good_batch = parse(&["review", "--run", "gc-test", "--accept", &pair]).unwrap();
        assert!(review::handle(&good_batch, &ledger, &tracked).unwrap());
    }

    #[test]
    fn classify_buckets_probes_unchanged_and_review_categories() {
        let fight_task = Task {
            path: "tests/marksman/m1.yaml".into(),
            original: digest(SAMPLE_FIGHT),
            layout: json!({}),
            probe: false,
        };
        let probe_task = Task {
            probe: true,
            ..Task {
                path: "tests/control/probe.yaml".into(),
                original: digest("probe"),
                layout: json!({}),
                probe: true,
            }
        };

        let mut d = json!({});
        assert_eq!(
            pipeline::classify(
                &probe_task,
                &mut d,
                &json!({"kind": "layout", "differences": []})
            )
            .unwrap(),
            "PROBE_OK"
        );

        let mut d = json!({});
        assert_eq!(
            pipeline::classify(
                &fight_task,
                &mut d,
                &json!({"candidate": SAMPLE_FIGHT, "differences": []})
            )
            .unwrap(),
            "UNCHANGED"
        );

        let changed_yaml = format!("{SAMPLE_FIGHT}# changed\n");
        let mut d = json!({});
        assert_eq!(
            pipeline::classify(
                &fight_task,
                &mut d,
                &json!({"candidate": changed_yaml, "differences": []})
            )
            .unwrap(),
            "REVIEW"
        );
        assert_eq!(d["group"], "marksman/format-or-profile");

        let mut d = json!({});
        assert_eq!(
            pipeline::classify(
                &fight_task,
                &mut d,
                &json!({"candidate": changed_yaml, "differences": [{"path": "/asserts/0/rows"}]})
            )
            .unwrap(),
            "REVIEW"
        );
        assert_eq!(d["group"], "marksman/sql");

        let mut d = json!({});
        assert_eq!(
            pipeline::classify(
                &fight_task,
                &mut d,
                &json!({"candidate": changed_yaml, "differences": [{"path": "/outcome/blue/core_damage"}]})
            )
            .unwrap(),
            "REVIEW"
        );
        assert_eq!(d["group"], "marksman/outcome");

        let mut d = json!({});
        assert_eq!(
            pipeline::classify(
                &fight_task,
                &mut d,
                &json!({"candidate": changed_yaml, "differences": [{"path": "/trajectory/hash"}]})
            )
            .unwrap(),
            "REVIEW"
        );
        assert_eq!(d["group"], "marksman/trajectory");
    }

    #[test]
    fn ledger_caches_recordings_detects_corruption_and_locks_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open_in(tmp.path(), "test-run").unwrap();

        let _lock = Ledger::lock_in(tmp.path()).unwrap();
        assert!(Ledger::lock_in(tmp.path()).is_err());

        let staged = ledger.staging().unwrap();
        let rec = staged.path().join("sim.mcfr");
        fs::write(&rec, b"synthetic-mcfr-bytes").unwrap();
        let art = ledger.commit("sim-key-1", &rec, &[]).unwrap();
        assert!(art.check_in(&ledger.root, &[]).is_ok());

        let hit = ledger.lookup("sim-key-1", &[]).unwrap().unwrap();
        assert_eq!(hit.hash, art.hash);

        // Corrupting the cached recording fails integrity verification.
        fs::write(hit.path_in(&ledger.root), b"tampered").unwrap();
        assert!(hit.check_in(&ledger.root, &[]).is_err());

        ledger
            .save("tests/a/fail.yaml", "FAILED", &json!({}))
            .unwrap();
        ledger
            .save("tests/a/diff.yaml", "SIM_DIFF", &json!({}))
            .unwrap();
        ledger
            .save("tests/a/sim.yaml", "SIMULATED", &json!({}))
            .unwrap();
        ledger
            .save("tests/a/ok.yaml", "UNCHANGED", &json!({}))
            .unwrap();
        ledger
            .save("tests/a/rev.yaml", "REVIEW", &json!({}))
            .unwrap();
        let unfinished = ledger.incomplete().unwrap();
        assert!(unfinished.contains("tests/a/fail.yaml"));
        assert!(unfinished.contains("tests/a/diff.yaml"));
        assert!(unfinished.contains("tests/a/sim.yaml"));
        assert!(!unfinished.contains("tests/a/ok.yaml"));
        assert!(!unfinished.contains("tests/a/rev.yaml"));
    }

    #[test]
    fn worker_respawns_after_unexpected_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("crashed-once");
        // First invocation crashes (exits on first request); second invocation answers normally.
        let body = format!(
            "if [ ! -f \"{m}\" ]; then\n  touch \"{m}\"\n  read -r _line\n  exit 1\nfi\nwhile read -r _line; do\n  echo '{{\"valid\":true}}'\ndone",
            m = marker.display()
        );
        let script = write_mock_worker(tmp.path(), &body);
        let mut worker = pipeline::Worker::start(&script).unwrap();

        let err = worker.ask(&json!({"op": "simulate"})).unwrap_err();
        assert!(err.to_string().contains("disconnected"), "{err}");

        worker.ensure_alive().unwrap();
        let reply = worker.ask(&json!({"op": "simulate"})).unwrap();
        assert_eq!(reply["valid"], true);
    }

    fn seed_review_entry(
        tmp: &Path,
        ledger: &Ledger,
        inputs: &Inputs,
        candidate_yaml: &str,
    ) -> (PathBuf, String, Value, String, String) {
        let fixture_dir = tmp.join("tests/marksman");
        fs::create_dir_all(&fixture_dir).unwrap();
        let fixture_path = fixture_dir.join("m1.yaml");
        fs::write(&fixture_path, SAMPLE_FIGHT).unwrap();
        fs::set_permissions(&fixture_path, fs::Permissions::from_mode(0o644)).unwrap();

        let path_str = fixture_path.to_str().unwrap().to_owned();
        let task = Task::read(&path_str).unwrap();
        let channels = json!([]);
        let [game_key, sim_key] = task.keys(inputs, &channels);

        let staged = ledger.staging().unwrap();
        let g_file = staged.path().join("g.mcfr");
        let s_file = staged.path().join("s.mcfr");
        fs::write(&g_file, b"game-rec").unwrap();
        fs::write(&s_file, b"sim-rec").unwrap();
        let game_art = ledger.commit(&game_key, &g_file, &[]).unwrap();
        let sim_art = ledger.commit(&sim_key, &s_file, &[]).unwrap();

        let diffs = json!([{"path": "/outcome/blue/core_damage"}]);
        let detail = json!({
            "path": path_str,
            "original": task.original,
            "inputs": inputs,
            "probe": channels,
            "game": game_art,
            "sim": sim_art,
            "candidate": candidate_yaml,
            "differences": diffs,
            "group": "marksman/outcome",
        });
        ledger.save(&path_str, "REVIEW", &detail).unwrap();

        let item_token = digest(
            json!([
                path_str,
                detail["original"],
                detail["inputs"],
                detail["probe"],
                detail["game"],
                detail["sim"],
                detail["candidate"],
                detail["differences"]
            ])
            .to_string(),
        );
        let group_token = digest(json!(["marksman/outcome", [item_token]]).to_string());
        (fixture_path, path_str, detail, item_token, group_token)
    }

    #[test]
    fn review_approval_apply_and_publishing_recovery_work_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open_in(&tmp.path().join("ledger"), "upgrade-test").unwrap();
        let candidate_yaml = SAMPLE_FIGHT.replace("core_damage: 0", "core_damage: 100");
        let inputs = Inputs::for_test("sim-bin-hash", Some("game-env-hash"));
        let (fixture_path, path_str, detail, _item_token, group_token) =
            seed_review_entry(tmp.path(), &ledger, &inputs, &candidate_yaml);
        let tracked = vec![path_str.clone()];

        // Group digest without --group is refused.
        let bad_accept =
            parse(&["review", "--run", "upgrade-test", "--accept", &group_token]).unwrap();
        assert!(review::handle(&bad_accept, &ledger, &tracked).is_err());

        // Group digest with --group records approval, and repeating it finds no unapproved items.
        let ok_accept = parse(&[
            "review",
            "--run",
            "upgrade-test",
            "--group",
            "marksman/outcome",
            "--accept",
            &group_token,
        ])
        .unwrap();
        assert!(review::handle(&ok_accept, &ledger, &tracked).unwrap());
        assert!(review::handle(&ok_accept, &ledger, &tracked).is_err());

        let candidate_json = serde_json::to_string(&json!({
            "valid": true,
            "candidate": candidate_yaml,
            "differences": detail["differences"]
        }))
        .unwrap();
        let worker_script = write_mock_worker(
            tmp.path(),
            &format!(
                "while read -r _line; do\n  printf '%s\\n' '{}'\ndone",
                candidate_json.replace('\'', "'\\''")
            ),
        );
        let apply_opts = parse(&[
            "apply",
            "--approved",
            "--run",
            "upgrade-test",
            "--mechcore",
            worker_script.to_str().unwrap(),
        ])
        .unwrap();

        // Concurrent modification before apply is refused without overwriting the file.
        fs::write(&fixture_path, format!("{SAMPLE_FIGHT}# concurrent edit\n")).unwrap();
        assert!(review::apply_approved_for_test(&apply_opts, &ledger, &tracked, &inputs).is_err());

        // Restore original file, apply succeeds and transitions status to APPLIED.
        fs::write(&fixture_path, SAMPLE_FIGHT).unwrap();
        assert!(review::apply_approved_for_test(&apply_opts, &ledger, &tracked, &inputs).unwrap());
        assert_eq!(fs::read_to_string(&fixture_path).unwrap(), candidate_yaml);
        assert_eq!(
            fs::metadata(&fixture_path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let status = |run: &str| -> String {
            ledger
                .db
                .query_row(
                    "SELECT status FROM jobs WHERE run=? AND path=?",
                    params![run, &path_str],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(status("upgrade-test"), "APPLIED");

        // Crash after rename while ledger still says PUBLISHING; re-running apply finishes cleanly.
        ledger.save(&path_str, "PUBLISHING", &detail).unwrap();
        assert!(review::apply_approved_for_test(&apply_opts, &ledger, &tracked, &inputs).unwrap());
        assert_eq!(status("upgrade-test"), "APPLIED");
    }

    #[test]
    fn fixture_topic_preserves_nested_bucket_path() {
        assert_eq!(
            pipeline::fixture_topic("tests/units/marksman/m1-mirror-4242.yaml"),
            "units/marksman"
        );
        assert_eq!(
            pipeline::fixture_topic("tests/mechanics/damage/chain.yaml"),
            "mechanics/damage"
        );
        assert_eq!(
            pipeline::fixture_topic("tests/corpus/1234-r5.yaml"),
            "corpus"
        );
        assert_eq!(pipeline::fixture_topic("tests/standalone.yaml"), "unknown");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn cached_probe_sidecars_are_isolated_by_key_validated_and_swept_by_gc() {
        use mechcore_mcfr::{
            DamageStatistics, Domain, DurableContext, FormationIdentity, FormationState, GaugeI32,
            Identities, LiveUnitState, McfrWriter, MotionState, ObjectKind, ObjectRef,
            PersonalShieldState, Producer, QPlanar, QVec3, Rational, RecorderKind, Settlement,
            TeamSettlement, TransitionEvents, UnitIdentity, UnitOrigin, Visibility, WorldSnapshot,
        };
        use mechcore_protocol::{
            ProbeChannel, ProbeReader, ProbeWriter, RvoSolve, TargetRefs, sidecar_dir_for_recording,
        };

        let catalog = crate::pack::load_catalog().unwrap();
        let unit_type_id = u32::try_from(catalog.unit_id_from_type("marksman").unwrap()).unwrap();
        let layout = catalog
            .parse_layout_yaml(
                br"kind: layout
seed: 7
round: 1
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}}
red:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}}
",
            )
            .unwrap();
        let context = DurableContext {
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            time_units_per_second: 2_000,
            combat_round: 1,
            match_seed: 7,
        };
        let make_unit = |unit_id: u64, team_id: u32, x_m: i64| LiveUnitState {
            unit_id,
            team_id,
            original_team_id: team_id,
            formation_id: Some(unit_id),
            unit_type_id,
            domain: Domain::Ground,
            position: QVec3 {
                x: x_m << 32,
                y: 0,
                z: 0,
            },
            body_rotation: 0,
            turret_rotation: None,
            velocity: QPlanar { x: 0, z: 0 },
            motion_state: MotionState::Idle,
            mech_lock_target: None,
            collision_radius: 1 << 32,
            life: GaugeI32 {
                current: 100,
                maximum: 100,
            },
            active: true,
            targetable: true,
            visibility: Visibility::Normal,
            buffs: Vec::new(),
            personal_shield: PersonalShieldState {
                active: false,
                enabled: false,
                energy: GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
            },
            move_speed: 6 << 32,
            skills: Vec::new(),
            control: None,
            rebirth_count: 0,
            siege_elapsed: None,
            production_lines: Vec::new(),
        };
        let mut snapshot = WorldSnapshot {
            live_units: vec![make_unit(1, 0, -10), make_unit(2, 1, 10)],
            rebirths: Vec::new(),
            projectiles: Vec::new(),
            buildings: Vec::new(),
            shields: Vec::new(),
            terrains: Vec::new(),
            statistics: vec![
                DamageStatistics {
                    team_id: 0,
                    recorder: RecorderKind::Formation,
                    recorder_id: 1,
                    damage: 0,
                    damage_real: 0,
                    kills: 0,
                    damage_taken: 0,
                },
                DamageStatistics {
                    team_id: 1,
                    recorder: RecorderKind::Formation,
                    recorder_id: 2,
                    damage: 0,
                    damage_real: 0,
                    kills: 0,
                    damage_taken: 0,
                },
            ],
            formations: vec![
                FormationState {
                    team_id: 0,
                    formation_id: 1,
                    experience: 0,
                    max_experience: 100 << 32,
                },
                FormationState {
                    team_id: 1,
                    formation_id: 2,
                    experience: 0,
                    max_experience: 100 << 32,
                },
            ],
        };
        snapshot.canonicalize();
        let identities = Identities {
            buildings: Vec::new(),
            formations: vec![
                FormationIdentity {
                    formation_id: 1,
                    level: 1,
                    members: vec![1],
                    name: "marksman".into(),
                    placement_index: 0,
                    team_id: 0,
                    unit_type_id,
                },
                FormationIdentity {
                    formation_id: 2,
                    level: 1,
                    members: vec![2],
                    name: "marksman".into(),
                    placement_index: 0,
                    team_id: 1,
                    unit_type_id,
                },
            ],
            missiles: Vec::new(),
            shields: Vec::new(),
            skills: Vec::new(),
            terrains: Vec::new(),
            units: vec![
                UnitIdentity {
                    initial_max_life: None,
                    level: 1,
                    origin: UnitOrigin::Deployed { formation_id: 1 },
                    original_team_id: 0,
                    unit_id: 1,
                    unit_type_id,
                },
                UnitIdentity {
                    initial_max_life: None,
                    level: 1,
                    origin: UnitOrigin::Deployed { formation_id: 2 },
                    original_team_id: 1,
                    unit_id: 2,
                    unit_type_id,
                },
            ],
        };
        let settlement = Settlement {
            formations: snapshot.formations.clone(),
            teams: vec![
                TeamSettlement {
                    team_id: 0,
                    score: 0,
                    retained_contraptions: Vec::new(),
                },
                TeamSettlement {
                    team_id: 1,
                    score: 0,
                    retained_contraptions: Vec::new(),
                },
            ],
        };

        let tmp = tempfile::tempdir().unwrap();
        let base_mcfr = tmp.path().join("base.mcfr");
        let mut writer =
            McfrWriter::create_with(&base_mcfr, Producer::Game, &catalog, &context, &layout)
                .unwrap();
        let empty = TransitionEvents { events: Vec::new() };
        writer.append_tick(snapshot.clone(), &empty).unwrap();
        writer.append_tick(snapshot, &empty).unwrap();
        let hashes = writer.finish(&settlement, &identities).unwrap();

        let ledger = Ledger::open_in(&tmp.path().join("ledger"), "probe-cache-test").unwrap();

        // Commit key_refs with TargetRefs probes.
        let stage1 = ledger.staging().unwrap();
        let mcfr1 = stage1.path().join("game.mcfr");
        fs::copy(&base_mcfr, &mcfr1).unwrap();
        let mut pw1 = ProbeWriter::create(sidecar_dir_for_recording(&mcfr1), false).unwrap();
        pw1.append(
            1,
            &[TargetRefs {
                unit: ObjectRef::new(ObjectKind::Unit, 1),
                mech_lock_target: None,
                normal_skill_fields_available: true,
                skill_lock_target: None,
                skill_attack_target: None,
                skill_state: None,
                skill_attack_phase: None,
                skill_is_idle: Some(true),
            }],
        )
        .unwrap();
        pw1.finish(&hashes.result_hash, &catalog.build, "game", 1)
            .unwrap();
        let art1 = ledger
            .commit("key_refs", &mcfr1, &[ProbeChannel::TargetRefs])
            .unwrap();

        // Commit key_rvo with RvoSolve probes for the EXACT same pure MCFR hash.
        let stage2 = ledger.staging().unwrap();
        let mcfr2 = stage2.path().join("game.mcfr");
        fs::copy(&base_mcfr, &mcfr2).unwrap();
        let mut pw2 = ProbeWriter::create(sidecar_dir_for_recording(&mcfr2), false).unwrap();
        pw2.append::<RvoSolve>(1, &[]).unwrap();
        pw2.finish(&hashes.result_hash, &catalog.build, "game", 1)
            .unwrap();
        let art2 = ledger
            .commit("key_rvo", &mcfr2, &[ProbeChannel::RvoSolve])
            .unwrap();

        assert_eq!(art1.hash, art2.hash);
        assert_ne!(
            art1.probes_path_in(&ledger.root),
            art2.probes_path_in(&ledger.root)
        );

        // Both keys hit independently without clobbering each other's sidecars.
        let hit1 = ledger
            .lookup("key_refs", &[ProbeChannel::TargetRefs])
            .unwrap()
            .unwrap();
        let hit2 = ledger
            .lookup("key_rvo", &[ProbeChannel::RvoSolve])
            .unwrap()
            .unwrap();
        hit1.check_in(&ledger.root, &[ProbeChannel::TargetRefs])
            .unwrap();
        hit2.check_in(&ledger.root, &[ProbeChannel::RvoSolve])
            .unwrap();
        assert_eq!(
            ProbeReader::open(hit1.probes_path_in(&ledger.root))
                .unwrap()
                .channels(),
            ["target_refs"]
        );
        assert_eq!(
            ProbeReader::open(hit2.probes_path_in(&ledger.root))
                .unwrap()
                .channels(),
            ["rvo_solve"]
        );

        // Wrong channel set fails check_in.
        assert!(
            hit1.check_in(&ledger.root, &[ProbeChannel::RvoSolve])
                .is_err()
        );

        // Only reference key_rvo in jobs; gc must keep the shared .mcfr and
        // key_rvo.probes while sweeping unreferenced key_refs.probes.
        ledger
            .save(
                "tests/marksman/m1.yaml",
                "UNCHANGED",
                &json!({
                    "probe": ["rvo_solve"],
                    "game": art2,
                }),
            )
            .unwrap();
        let gc_opts = parse(&["gc", "--run", "probe-cache-test"]).unwrap();
        assert!(store::gc(&gc_opts, &ledger).unwrap());
        assert!(art2.path_in(&ledger.root).is_file());
        assert!(art2.probes_path_in(&ledger.root).is_dir());
        assert!(!art1.probes_path_in(&ledger.root).exists());
        assert!(
            ledger
                .lookup("key_refs", &[ProbeChannel::TargetRefs])
                .unwrap()
                .is_none()
        );
    }
}
