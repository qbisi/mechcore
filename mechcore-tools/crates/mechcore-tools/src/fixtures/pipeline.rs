//! Each worker owns one offline process and at most one outstanding game
//! request. The game lane alone acquires the adapter.
use super::{
    Command, Context, Inputs, Ledger, OptionalExtension, Options, Path, Result, Task, Value, bail,
    digest, ensure, file_hash, fs, json, params, store,
};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdout, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use store::Artifact;

pub(super) struct Worker {
    path: PathBuf,
    process: Child,
    output: BufReader<ChildStdout>,
    broken: bool,
}
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        let _ = self.process.wait();
    }
}
impl Worker {
    pub(super) fn start(path: &Path) -> Result<Self> {
        let mut cmd = Command::new(path);
        crate::pack::apply_pack_env(&mut cmd);
        let mut process = cmd
            .args(["verify", "--worker"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(process.stdout.take().context("no worker stdout")?);
        let mut worker = Self {
            path: path.to_path_buf(),
            process,
            output,
            broken: false,
        };
        let hello = worker.read()?;
        let expected_build = crate::pack::pack_game_build().map_err(|e| anyhow::anyhow!("{e}"))?;
        ensure!(
            hello["protocol"] == 1 && hello["build"] == expected_build,
            "incompatible worker: {hello}"
        );
        Ok(worker)
    }
    pub(super) fn ensure_alive(&mut self) -> Result<()> {
        if self.broken {
            *self = Self::start(&self.path)?;
        }
        Ok(())
    }
    fn read(&mut self) -> Result<Value> {
        let mut line = String::new();
        let n = match self.output.read_line(&mut line) {
            Ok(n) => n,
            Err(err) => {
                self.broken = true;
                return Err(err.into());
            }
        };
        if n == 0 {
            self.broken = true;
            bail!("offline worker disconnected");
        }
        let reply: Value = match serde_json::from_str(&line) {
            Ok(reply) => reply,
            Err(err) => {
                self.broken = true;
                return Err(err.into());
            }
        };
        if reply["divergence"].is_null()
            && let Some(message) = reply["error"].as_str()
        {
            bail!("{message}")
        }
        Ok(reply)
    }
    pub(super) fn ask(&mut self, request: &Value) -> Result<Value> {
        let Some(stdin) = self.process.stdin.as_mut() else {
            self.broken = true;
            bail!("no worker stdin");
        };
        if let Err(err) = writeln!(stdin, "{request}") {
            self.broken = true;
            return Err(err.into());
        }
        self.read()
    }
}

const CONSECUTIVE_CAPTURE_ERROR_LIMIT: usize = 3;

pub(super) struct CaptureCircuitBreaker {
    limit: usize,
    last_error: Option<String>,
    streak: usize,
}

impl CaptureCircuitBreaker {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            last_error: None,
            streak: 0,
        }
    }

    pub(super) fn record_ok(&mut self) {
        self.last_error = None;
        self.streak = 0;
    }

    pub(super) fn record_err(&mut self, message: &str) -> Option<usize> {
        let key = message.trim();
        if self.last_error.as_deref() == Some(key) {
            self.streak += 1;
        } else {
            self.last_error = Some(key.to_owned());
            self.streak = 1;
        }
        (self.streak >= self.limit).then_some(self.streak)
    }
}

struct Capture {
    layout: Value,
    key: String,
    reply: mpsc::Sender<Result<Artifact>>,
}

fn game_lane(opts: &Options, root: &Path, requests: mpsc::Receiver<Capture>) -> Result<()> {
    let ledger = Ledger::open_in(root, &opts.name)?;
    let mut breaker = CaptureCircuitBreaker::new(CONSECUTIVE_CAPTURE_ERROR_LIMIT);
    let mut iter = requests.into_iter();
    let mut pending = iter.next();
    while pending.is_some() {
        let (_, result) = crate::game::with_session(
            crate::acquire::Mode::Launch(crate::game::JOB_LAUNCH),
            opts.level,
            async |session| {
                while let Some(request) = pending.as_ref() {
                    let dir = ledger.staging()?;
                    let output = dir.path().join("game.mcfr");
                    let result = session
                        .record_layout(
                            request.layout.clone(),
                            None,
                            output.clone(),
                            false,
                            opts.probe.clone(),
                        )
                        .await;
                    if result.is_err() && session.was_evicted() {
                        eprintln!("Game turn evicted; rejoining at level {}", opts.level);
                        return Ok::<_, anyhow::Error>(());
                    }
                    ensure!(
                        session.is_connected().await,
                        "game disconnected; retry unfinished fixtures"
                    );
                    let recorded = result
                        .map_err(anyhow::Error::msg)
                        .and_then(|_| ledger.commit(&request.key, &output, &opts.probe));
                    let tripped = match &recorded {
                        Ok(_) => {
                            breaker.record_ok();
                            None
                        }
                        Err(err) => {
                            let msg = format!("{err:#}");
                            breaker.record_err(&msg).map(|streak| (streak, msg))
                        }
                    };
                    let _ = request.reply.send(recorded);
                    pending = iter.next();
                    if let Some((streak, msg)) = tripped {
                        bail!(
                            "aborting after {streak} consecutive identical capture failures: {msg}"
                        );
                    }
                }
                Ok(())
            },
        )
        .map_err(|e| anyhow::anyhow!("{}", e.reason()))?;
        result?;
        if pending.is_some() {
            thread::sleep(Duration::from_secs(1));
        }
    }
    Ok(())
}

struct Lane<'a> {
    opts: &'a Options,
    inputs: &'a Inputs,
    ledger: Ledger,
    worker: Worker,
    game: mpsc::Sender<Capture>,
}

impl Lane<'_> {
    fn cached(
        &self,
        key: &str,
        expected_probes: &[mechcore_protocol::ProbeChannel],
    ) -> Result<Option<Artifact>> {
        if self.opts.force {
            return Ok(None);
        }
        let artifact = self.ledger.lookup(key, expected_probes)?;
        if let Some(a) = &artifact {
            a.check_in(&self.ledger.root, expected_probes)
                .context("cache check failed; rerun with --force")?;
        }
        Ok(artifact)
    }

    fn process_queue(
        &mut self,
        tasks: &[Task],
        index: &AtomicUsize,
        updates: &mpsc::Sender<(String, &'static str, Value)>,
    ) -> Result<()> {
        while let Some(task) = tasks.get(index.fetch_add(1, Ordering::Relaxed)) {
            if let Err(err) = self.worker.ensure_alive() {
                let mut detail = json!({"path":task.path,"original":task.original,"inputs":self.inputs,"probe":self.opts.probe});
                detail["error"] = json!(format!("cannot restart offline worker: {err:#}"));
                self.ledger.save(&task.path, "FAILED", &detail)?;
                let _ = updates.send((task.path.clone(), "FAILED", detail));
                return Err(err.context("cannot restart offline worker"));
            }
            let mut detail = json!({"path":task.path,"original":task.original,"inputs":self.inputs,"probe":self.opts.probe});
            let status = match self.process(task, &mut detail) {
                Ok(status) => status,
                Err(err) => {
                    detail["error"] = json!(format!("{err:#}"));
                    "FAILED"
                }
            };
            self.ledger.save(&task.path, status, &detail)?;
            updates
                .send((task.path.clone(), status, detail))
                .context("progress receiver disconnected")?;
        }
        Ok(())
    }

    fn process(&mut self, task: &Task, detail: &mut Value) -> Result<&'static str> {
        task.check()?;
        let channels = serde_json::to_value(&self.opts.probe)?;
        let [g, s] = task.keys(self.inputs, &channels);
        let game = self.cached(&g, &self.opts.probe)?;
        let sim = self.cached(&s, &[])?;
        detail["game_hit"] = json!(game.is_some());
        detail["sim_hit"] = json!(sim.is_some());
        let (reply, result) = mpsc::channel();
        if game.is_none() && !self.opts.simulate_only {
            self.game
                .send(Capture {
                    layout: task.layout.clone(),
                    key: g,
                    reply,
                })
                .context("game session unavailable")?;
        }
        let dir = self.ledger.staging()?;
        let input = dir.path().join("input.yaml");
        fs::copy(&task.path, &input)?;
        ensure!(file_hash(&input)? == task.original, "input changed");
        let simulation = if let Some(a) = sim {
            Ok(a)
        } else {
            let output = dir.path().join("sim.mcfr");
            self.worker
                .ask(&json!({"op":"simulate","input":input,"output":output}))
                .and_then(|_| self.ledger.commit(&s, &output, &[]))
        };
        if let Ok(a) = &simulation {
            detail["sim"] = json!(a);
            detail["sim_path"] = json!(a.path_in(&self.ledger.root));
        }
        if self.opts.simulate_only {
            simulation?;
            return Ok("SIMULATED");
        }
        let game = if let Some(a) = game {
            a
        } else {
            result.recv().context("game lane stopped")??
        };
        detail["game"] = json!(game);
        detail["game_path"] = json!(game.path_in(&self.ledger.root));
        if !self.opts.probe.is_empty() {
            detail["game_probes_path"] = json!(game.probes_path_in(&self.ledger.root));
        }
        let sim = simulation?;
        let key = digest(json!([task.original, game.hash, sim.hash, self.inputs.sim]).to_string());
        let cached: Option<String> = self
            .ledger
            .db
            .query_row("SELECT report FROM comparisons WHERE key=?", [&key], |r| {
                r.get(0)
            })
            .optional()?;
        let report = if let Some(text) = cached.filter(|_| !self.opts.force) {
            detail["compare_hit"] = json!(true);
            serde_json::from_str(&text)?
        } else {
            let report = self.worker.ask(&json!({
                "op": "compare",
                "input": input,
                "game": game.path_in(&self.ledger.root),
                "simulator": sim.path_in(&self.ledger.root),
            }))?;
            if !report["divergence"].is_null() {
                detail["error"] = report["error"].clone();
                detail["divergence"] = report["divergence"].clone();
                return Ok("SIM_DIFF");
            }
            self.ledger.db.execute(
                "INSERT OR REPLACE INTO comparisons VALUES(?,?)",
                params![key, report.to_string()],
            )?;
            report
        };
        task.check()?;
        classify(task, detail, &report)
    }
}

pub(super) fn classify(task: &Task, detail: &mut Value, report: &Value) -> Result<&'static str> {
    let differences = report["differences"]
        .as_array()
        .context("missing differences")?;
    if task.probe {
        ensure!(report["kind"] == "layout", "bad probe response");
        return Ok("PROBE_OK");
    }
    let candidate = report["candidate"].as_str().context("missing candidate")?;
    if differences.is_empty() && digest(candidate) == task.original {
        return Ok("UNCHANGED");
    }
    let category = if differences.is_empty() {
        "format-or-profile"
    } else if differences
        .iter()
        .any(|d| d["path"].as_str().is_some_and(|p| p.contains("asserts")))
    {
        "sql"
    } else if differences
        .iter()
        .any(|d| d["path"].as_str().is_some_and(|p| p.contains("outcome")))
    {
        "outcome"
    } else {
        "trajectory"
    };
    let topic = fixture_topic(&task.path);
    detail["group"] = json!(format!("{topic}/{category}"));
    detail["candidate"] = json!(candidate);
    detail["differences"] = json!(differences);
    Ok("REVIEW")
}

pub(super) fn fixture_topic(path: &str) -> &str {
    let trimmed = path.strip_prefix("tests/").unwrap_or(path);
    trimmed
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.is_empty())
        .unwrap_or("unknown")
}

pub(super) fn run(
    opts: &Options,
    ledger: &Ledger,
    inputs: &Inputs,
    tasks: &[Task],
) -> Result<bool> {
    let start = Instant::now();
    let count = opts.jobs.min(tasks.len());
    let workers = (0..count)
        .map(|_| Worker::start(&opts.binary))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        file_hash(&opts.binary)? == inputs.sim,
        "simulator changed during startup"
    );
    let tx = ledger.db.unchecked_transaction()?;
    for job in tasks {
        ledger.save(&job.path, "PENDING", &json!({"original":job.original}))?;
    }
    tx.commit()?;
    let index = AtomicUsize::new(0);
    let (requests, rx) = mpsc::channel();
    let (updates, events) = mpsc::channel();
    let ok = thread::scope(|scope| -> Result<bool> {
        let next = &index;
        let root = &ledger.root;
        let game = scope.spawn(move || {
            let outcome = game_lane(opts, root, rx);
            if outcome.is_err() {
                next.store(tasks.len(), Ordering::Relaxed);
            }
            outcome
        });
        let mut handles = vec![];
        for worker in workers {
            let (game, updates, index) = (requests.clone(), updates.clone(), &index);
            handles.push(scope.spawn(move || {
                let mut lane = Lane {
                    opts,
                    inputs,
                    ledger: Ledger::open_in(root, &opts.name)?,
                    worker,
                    game,
                };
                lane.process_queue(tasks, index, &updates)
            }));
        }
        drop(requests);
        drop(updates);
        let mut ok = true;
        let (mut game_hits, mut sim_hits, mut bytes) = (0, 0, 0u64);
        let mut seen_recordings = HashSet::new();
        for (i, (path, status, detail)) in events.into_iter().enumerate() {
            let done = i + 1;
            game_hits += usize::from(detail["game_hit"] == true);
            sim_hits += usize::from(detail["sim_hit"] == true);
            for side in ["game", "sim"] {
                if let Ok(a) = serde_json::from_value::<Artifact>(detail[side].clone())
                    && seen_recordings.insert(a.hash.clone())
                {
                    bytes += fs::metadata(a.path_in(root)).map_or(0, |m| m.len());
                }
            }
            let eta = start.elapsed().as_secs() * (tasks.len() - done) as u64 / done as u64;
            let message = detail["error"].as_str().unwrap_or_default();
            let progress = json!({"done":done,"total":tasks.len(),"status":status,"path":path,"error":detail["error"],"game_hits":game_hits,"sim_hits":sim_hits,"recording_bytes":bytes,"eta_s":eta});
            opts.emit(&progress,&format!("[{done}/{}] {} {status} {message} | cache game {game_hits} sim {sim_hits} | {} MiB | ETA {eta}s",tasks.len(),path,bytes>>20));
            ok &= !matches!(status, "FAILED" | "SIM_DIFF");
        }
        game.join()
            .map_err(|_| anyhow::anyhow!("game lane panicked"))??;
        for handle in handles {
            handle
                .join()
                .map_err(|_| anyhow::anyhow!("worker panicked"))??;
        }
        Ok(ok)
    })?;
    ensure!(
        Inputs::load(&opts.binary, opts.simulate_only)? == *inputs,
        "producer changed during run; rerun before approval"
    );
    Ok(ok)
}
