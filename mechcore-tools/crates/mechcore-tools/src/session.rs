//! Game session orchestration shared by every `mechcore` frontend.
//!
//! This layer owns the Adapter connection, the status stream, mutation
//! serialization, and the pre/post conditions of each native operation. It
//! speaks only `serde_json::Value` and `String`, so no frontend protocol
//! leaks into it. See `mechcore-tools/docs/session.md` for the acquisition contract.

use crate::acquire::{self, Mode, Ownership};
use crate::adapter;
use mechcore_protocol::{
    MAX_WATCH_ENTRY_TIMEOUT_SECONDS, MAX_WATCH_SCENE_WAIT_SECONDS, Operation, ProbeChannel,
    QueueSnapshot, RecordReplayRoundArguments, RecordWatchReplayArguments, TournamentArguments,
    sidecar_dir_for_recording,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, sleep, timeout_at},
};

pub(crate) const STATUS_INTERVAL: Duration = Duration::from_millis(100);
pub(crate) const ADAPTER_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const TRANSITION_TIMEOUT: Duration = Duration::from_secs(60);
/// A cold start must reach the main menu within this budget.
const READY_TIMEOUT: Duration = Duration::from_secs(180);
/// Encodes typed protocol arguments for one adapter request.
///
/// Requests travel as JSON, but their shape is the protocol's, not this
/// module's. Building them from the shared types is what keeps a field this
/// side invents from reaching an adapter that rejects unknown fields, which is
/// otherwise only discoverable with the game running.
fn arguments<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| format!("cannot encode request arguments: {error}"))
}

pub(crate) struct Session {
    socket_path: PathBuf,
    adapter: Mutex<Option<adapter::Client>>,
    operation: Mutex<()>,
    status: watch::Sender<Value>,
    /// Whether the game went to a higher claim.
    ///
    /// It is the one disconnection that must not be answered by shutting the
    /// game down: the adapter is holding that process at the main menu for
    /// whoever claimed it.
    evicted: AtomicBool,
}
impl Session {
    pub(crate) fn new() -> Arc<Self> {
        let socket_path = default_adapter_socket();
        let (status, _) = watch::channel(json!({"status": "game_off"}));
        Arc::new(Self {
            socket_path,
            adapter: Mutex::new(None),
            operation: Mutex::new(()),
            status,
            evicted: AtomicBool::new(false),
        })
    }

    /// Poll the Adapter's status until the connection drops.
    ///
    /// Every frontend needs the same stream, so it lives here rather than in
    /// whichever frontend happens to spawn it.
    pub(crate) async fn monitor_status(self: Arc<Self>) {
        loop {
            if self.is_connected().await {
                match self.adapter_request(Operation::Status, json!({})).await {
                    Ok(status) => self.publish(status),
                    Err(_) => self.disconnect_adapter().await,
                }
            }
            sleep(STATUS_INTERVAL).await;
        }
    }

    pub(crate) fn current_status(&self) -> Value {
        self.status.borrow().clone()
    }

    /// Whether an Adapter connection is currently held.
    pub(crate) fn was_evicted(&self) -> bool {
        self.evicted.load(Ordering::SeqCst)
    }

    pub(crate) async fn is_connected(&self) -> bool {
        self.adapter.lock().await.is_some()
    }

    pub(crate) fn publish(&self, status: Value) {
        if *self.status.borrow() != status {
            self.status.send_replace(status);
        }
    }

    pub(crate) async fn disconnect_adapter(&self) {
        *self.adapter.lock().await = None;
        self.publish(json!({"status": "game_off"}));
    }

    pub(crate) async fn adapter_request(
        &self,
        operation: Operation,
        arguments: Value,
    ) -> Result<Value, String> {
        let mut adapter = self.adapter.lock().await;
        let client = adapter.as_mut().ok_or_else(|| {
            "game adapter is not connected; acquire the game with launch or attach".to_owned()
        })?;
        let request_timeout = match operation {
            Operation::RecordReplayRound => Duration::from_secs(330),
            Operation::RecordWatchReplay => {
                let scene = arguments
                    .get("wait_for_scene_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(MAX_WATCH_SCENE_WAIT_SECONDS)
                    .min(MAX_WATCH_SCENE_WAIT_SECONDS);
                Duration::from_secs(scene.saturating_add(180))
            }
            Operation::Tournament => Duration::from_secs(75),
            _ => ADAPTER_REQUEST_TIMEOUT,
        };
        match client.request(operation, arguments, request_timeout).await {
            Ok(value) => Ok(value),
            Err(error) => {
                let fatal = error.is_fatal();
                if error.is_evicted() {
                    self.evicted.store(true, Ordering::SeqCst);
                }
                let message = error.to_string();
                if fatal {
                    *adapter = None;
                    self.publish(json!({"status": "unknown"}));
                }
                Err(message)
            }
        }
    }

    pub(crate) async fn refresh_status(&self) -> Result<Value, String> {
        let status = self.adapter_request(Operation::Status, json!({})).await?;
        self.publish(status.clone());
        Ok(status)
    }

    pub(crate) async fn wait_status(
        &self,
        description: &str,
        timeout: Duration,
        predicate: impl Fn(&Value) -> bool,
    ) -> Result<Value, String> {
        let deadline = Instant::now() + timeout;
        let mut receiver = self.status.subscribe();
        loop {
            let current = receiver.borrow_and_update().clone();
            if predicate(&current) {
                return Ok(current);
            }
            timeout_at(deadline, receiver.changed())
                .await
                .map_err(|_| {
                    format!("timed out waiting for {description}; last status: {current}")
                })?
                .map_err(|_| "status monitor stopped".to_owned())?;
        }
    }

    /// The endpoint this session resolves to.
    pub(crate) fn endpoint(&self) -> &Path {
        &self.socket_path
    }

    /// Acquire the game as declared and wait until it can accept work.
    ///
    /// A launched game's endpoint appears well before the title finishes
    /// booting, so connecting is not readiness. Every native operation begins
    /// at the main menu; returning earlier would let a caller's first step race
    /// the loading screen.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        mode: Mode,
        level: u8,
    ) -> Result<Ownership, String> {
        let (client, ownership) = acquire::acquire(mode, level, self.endpoint())
            .await
            .map_err(|failure| format!("{} refused, {failure}", mode.as_str()))?;
        self.install_client(client).await?;
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let status = self.refresh_status().await?;
            let queue: QueueSnapshot = serde_json::from_value(
                status
                    .get("queue")
                    .cloned()
                    .ok_or_else(|| format!("adapter status omitted queue: {status}"))?,
            )
            .map_err(|error| format!("cannot read the adapter's queue: {error}"))?;
            if queue.ready {
                break;
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "the game did not reach its main menu within {}s",
                    READY_TIMEOUT.as_secs()
                ));
            }
            sleep(STATUS_INTERVAL).await;
        }
        Ok(ownership)
    }

    /// Leave the game.
    ///
    /// Nothing is shut down on the way out. A game this tool launched quits
    /// itself once no client has claimed it for the linger, which is what lets
    /// the next launch reuse it, and any other game belongs to whoever started
    /// it. An evicted session has already lost the connection.
    pub(crate) async fn release(&self) {
        self.disconnect_adapter().await;
    }

    /// Adopt a client that acquisition already connected and greeted.
    ///
    /// Acquisition must keep the connection it probed with: dropping it and
    /// reconnecting would race another client into the single serving slot.
    pub(crate) async fn install_client(&self, client: adapter::Client) -> Result<Value, String> {
        let _operation = self.operation.lock().await;
        let mut adapter = self.adapter.lock().await;
        if adapter.is_some() {
            return Err("game adapter is already connected".into());
        }
        *adapter = Some(client);
        drop(adapter);
        let status = self.refresh_status().await?;
        Ok(json!({"connected": true, "status": status}))
    }

    pub(crate) async fn record_replay_round(
        &self,
        grbr: PathBuf,
        round: i32,
        output: PathBuf,
        force: bool,
        probe: Vec<ProbeChannel>,
    ) -> Result<Value, String> {
        let _operation = self.operation.lock().await;
        if !grbr.is_absolute() {
            return Err("record_replay_round grbr must be an absolute path".into());
        }
        if grbr.extension().and_then(|value| value.to_str()) != Some("grbr") {
            return Err("record_replay_round input must use the .grbr extension".into());
        }
        if !grbr.is_file() {
            return Err(format!("replay file does not exist: {}", grbr.display()));
        }
        if round < 1 {
            return Err("record_replay_round round must be at least 1".into());
        }
        if !output.is_absolute()
            || output.extension().and_then(|value| value.to_str()) != Some("mcfr")
        {
            return Err("record_replay_round output must be an absolute .mcfr path".into());
        }
        prepare_recording_output(&output, force, !probe.is_empty())?;
        let result = self
            .adapter_request(
                Operation::RecordReplayRound,
                arguments(&RecordReplayRoundArguments {
                    grbr: grbr.clone(),
                    round,
                    output: output.clone(),
                    probe,
                })?,
            )
            .await?;
        if result.get("recorded").and_then(Value::as_bool) != Some(true) {
            return Err(format!(
                "adapter did not confirm replay round recording: {result}"
            ));
        }
        Ok(json!({"operation": result, "status": self.current_status()}))
    }

    /// Fight a layout in the game without a scene and record it.
    ///
    /// The layout is written as a replay whose one deployment round is the
    /// layout, and that round is recorded as `record_replay_round` records
    /// one: the game fights it headlessly from the snapshot. `seed` overrides
    /// the layout's own.
    pub(crate) async fn record_layout(
        &self,
        layout: Value,
        seed: Option<i32>,
        output: PathBuf,
        force: bool,
        probe: Vec<ProbeChannel>,
    ) -> Result<Value, String> {
        let catalog = crate::pack::load_catalog()?;
        if let Some(build) = layout.get("game_build").and_then(Value::as_str)
            && build != catalog.build
        {
            return Err(format!(
                "the installed game runs build {}, and the layout specifies build {build}",
                catalog.build
            ));
        }
        let mut plan = mechcore_document::CompiledCatalog::scope(&catalog, || {
            mechcore_document::compile(&layout)
        })?;
        plan.seed = seed.or(plan.seed);
        let replay = mechcore_document::CompiledCatalog::scope(&catalog, || {
            mechcore_document::layout_replay::layout_replay(&plan, &catalog.build)
        })?;
        let file = tempfile::Builder::new()
            .prefix("mechcore-layout-")
            .suffix(".grbr")
            .tempfile()
            .map_err(|error| format!("cannot create the layout replay: {error}"))?;
        std::fs::write(file.path(), replay)
            .map_err(|error| format!("cannot write the layout replay: {error}"))?;
        let has_probes = !probe.is_empty();
        let mut result = self
            .record_replay_round(
                file.path().to_path_buf(),
                plan.round,
                output.clone(),
                force,
                probe,
            )
            .await?;
        // A decision the replay records can be refused by the game, which
        // plays on without it, so the recording is held to the layout the
        // game read back as the fight began.
        if let Err(error) = fought_as_given(&catalog, &layout, &plan, &output) {
            cleanup_discarded_layout_capture(&output, has_probes);
            return Err(error);
        }
        if let Some(operation) = result.get_mut("operation").and_then(Value::as_object_mut) {
            operation.remove("grbr");
        }
        result["layout_input"] = layout;
        Ok(result)
    }

    /// Enter one live match, publish its available native replay, and leave.
    ///
    /// Scene selection, saving and cleanup are one adapter transaction, and the
    /// file it names is the one the game itself wrote. The batch cannot start
    /// its next iteration until this operation is back at the main menu.
    pub(crate) async fn record_watch_replay(
        &self,
        output_dir: Option<PathBuf>,
        wait_for_scene_seconds: u64,
        entry_timeout_seconds: u64,
    ) -> Result<Value, String> {
        let output_dir = prepare_watch_output(
            output_dir.as_deref(),
            wait_for_scene_seconds,
            entry_timeout_seconds,
        )?;
        let _operation = self.operation.lock().await;

        let result = self
            .adapter_request(
                Operation::RecordWatchReplay,
                arguments(&RecordWatchReplayArguments {
                    output_dir: output_dir.clone(),
                    wait_for_scene_seconds,
                    entry_timeout_seconds,
                })?,
            )
            .await?;
        if result.get("recorded").and_then(Value::as_bool) != Some(true)
            && result.get("duplicate").and_then(Value::as_bool) != Some(true)
            && result.get("skipped").and_then(Value::as_bool) != Some(true)
        {
            return Err(format!(
                "adapter did not confirm watched replay recording: {result}"
            ));
        }
        Ok(json!({"operation": result, "status": self.current_status()}))
    }

    pub(crate) async fn tournament(&self, args: TournamentArguments) -> Result<Value, String> {
        let _operation = self.operation.lock().await;
        let args = match args {
            TournamentArguments::Download {
                replay_path,
                output,
            } => {
                let output = if output.is_absolute() {
                    output
                } else {
                    std::env::current_dir()
                        .map_err(|error| format!("cannot resolve working directory: {error}"))?
                        .join(output)
                };
                TournamentArguments::Download {
                    replay_path,
                    output,
                }
            }
            other => other,
        };
        self.adapter_request(Operation::Tournament, arguments(&args)?)
            .await
    }

    pub(crate) async fn quit_match(&self) -> Result<Value, String> {
        let _operation = self.operation.lock().await;
        let status = self.refresh_status().await?;
        if !matches!(
            status.get("status").and_then(Value::as_str),
            Some("replay" | "spectating")
        ) {
            return Err(format!("quit_match requires an active match: {status}"));
        }
        let result = self
            .adapter_request(Operation::QuitMatch, json!({}))
            .await?;
        let status = self
            .wait_status("main menu after quit_match", TRANSITION_TIMEOUT, |value| {
                is_status(value, "main_menu")
            })
            .await?;
        Ok(json!({"operation": result, "status": status}))
    }

    pub(crate) async fn quit_game(&self) -> Result<Value, String> {
        let _operation = self.operation.lock().await;
        let result = self.adapter_request(Operation::QuitGame, json!({})).await?;
        let status = self
            .wait_status(
                "Adapter disconnect after quit_game",
                TRANSITION_TIMEOUT,
                |value| is_status(value, "game_off"),
            )
            .await?;
        Ok(json!({
            "operation": result,
            "status": status,
        }))
    }
}

fn prepare_watch_output(
    output_dir: Option<&Path>,
    wait_for_scene_seconds: u64,
    entry_timeout_seconds: u64,
) -> Result<PathBuf, String> {
    if !(1..=MAX_WATCH_SCENE_WAIT_SECONDS).contains(&wait_for_scene_seconds) {
        return Err(format!(
            "record_watch_replay wait_for_scene_seconds must be 1..={MAX_WATCH_SCENE_WAIT_SECONDS}"
        ));
    }
    if !(1..=MAX_WATCH_ENTRY_TIMEOUT_SECONDS).contains(&entry_timeout_seconds) {
        return Err(format!(
            "record_watch_replay entry_timeout_seconds must be 1..={MAX_WATCH_ENTRY_TIMEOUT_SECONDS}"
        ));
    }
    let output_dir = output_dir.unwrap_or_else(|| Path::new("work/watch"));
    std::fs::create_dir_all(output_dir).map_err(|error| {
        format!(
            "cannot create GRBR corpus directory {}: {error}",
            output_dir.display()
        )
    })?;
    let output_dir = output_dir.canonicalize().map_err(|error| {
        format!(
            "cannot resolve GRBR corpus directory {}: {error}",
            output_dir.display()
        )
    })?;
    if !output_dir.is_dir() {
        return Err(format!(
            "record_watch_replay output_dir is not a directory: {}",
            output_dir.display()
        ));
    }
    Ok(output_dir)
}

fn cleanup_discarded_layout_capture(output: &Path, has_probes: bool) {
    let _ = std::fs::remove_file(output);
    if has_probes {
        let probes_dir = sidecar_dir_for_recording(output);
        if std::fs::symlink_metadata(&probes_dir).is_ok_and(|meta| meta.file_type().is_dir()) {
            let _ = std::fs::remove_dir_all(&probes_dir);
        }
    }
}

fn prepare_recording_output(path: &Path, force: bool, with_probes: bool) -> Result<(), String> {
    let probes_dir = sidecar_dir_for_recording(path);
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !force {
            return Err(format!(
                "record_replay_round output refuses to overwrite {}; pass force to replace it",
                path.display()
            ));
        }
        if meta.file_type().is_dir() {
            return Err(format!(
                "record_replay_round output {} exists and is a directory",
                path.display()
            ));
        }
        std::fs::remove_file(path)
            .map_err(|error| format!("cannot replace {}: {error}", path.display()))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&probes_dir) {
        if force {
            if meta.file_type().is_dir() {
                std::fs::remove_dir_all(&probes_dir).map_err(|error| {
                    format!(
                        "cannot remove stale probe directory {}: {error}",
                        probes_dir.display()
                    )
                })?;
            } else {
                std::fs::remove_file(&probes_dir).map_err(|error| {
                    format!(
                        "cannot remove stale probe path {}: {error}",
                        probes_dir.display()
                    )
                })?;
            }
        } else if with_probes {
            return Err(format!(
                "record_replay_round refuses to overwrite existing probe directory {}; pass force to replace it",
                probes_dir.display()
            ));
        }
    }
    Ok(())
}

/// Whether the recording at `output` fought `layout`: the layout the game
/// read back as the fight began, against the one given, with the seed and
/// map the replay was written with.
fn fought_as_given(
    catalog: &std::sync::Arc<mechcore_document::CompiledCatalog>,
    layout: &Value,
    plan: &mechcore_document::Plan,
    output: &std::path::Path,
) -> Result<(), String> {
    let reader = mechcore_mcfr::McfrReader::open_with(output, catalog)
        .map_err(|error| format!("cannot reopen {}: {error}", output.display()))?;
    let fought = reader.layout().clone();
    layout_as_fought(catalog, layout, plan, fought)
}

fn layout_as_fought(
    catalog: &std::sync::Arc<mechcore_document::CompiledCatalog>,
    layout: &Value,
    plan: &mechcore_document::Plan,
    fought: mechcore_document::Layout,
) -> Result<(), String> {
    let mut given: mechcore_document::Layout =
        mechcore_document::CompiledCatalog::scope(catalog, || {
            serde_json::from_value(layout.clone())
        })
        .map_err(|error| format!("invalid layout: {error}"))?;
    given.seed = plan.seed;
    given.map_id = Some(plan.map_id.unwrap_or_else(|| catalog.default_map_id()));
    catalog.build.clone_into(&mut given.game_build);
    let differences = mechcore_document::CompiledCatalog::scope(catalog, || {
        mechcore_document::diff::layout_differences(given, fought)
    })?;
    if differences.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = differences
        .iter()
        .take(5)
        .map(|difference| {
            format!(
                "{} given {} and fought {}",
                difference.path,
                difference
                    .left
                    .as_ref()
                    .map_or_else(|| "nothing".to_owned(), Value::to_string),
                difference
                    .right
                    .as_ref()
                    .map_or_else(|| "nothing".to_owned(), Value::to_string),
            )
        })
        .collect();
    Err(format!(
        "discarded the recording because the game fought another layout than the one \
         given ({} field(s) differ: {})",
        differences.len(),
        named.join("; ")
    ))
}

/// `MECHCORE_ADAPTER_SOCKET`, then the user-scoped default.
///
/// Both sides resolve the endpoint the same way, so an override moves the
/// Adapter and every client together. See `mechcore-tools/docs/session.md`.
pub(crate) fn default_adapter_socket() -> PathBuf {
    if let Some(configured) = std::env::var_os("MECHCORE_ADAPTER_SOCKET") {
        let path = PathBuf::from(configured);
        if path.is_absolute() && path.as_os_str().as_encoded_bytes().len() <= 100 {
            return path;
        }
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/mechcore-adapter-{uid}.sock"))
}

pub(crate) fn is_status(value: &Value, expected: &str) -> bool {
    value.get("status").and_then(Value::as_str) == Some(expected)
}

#[cfg(test)]
mod tests {
    /// A recording holds the layout the game read back, stated with the
    /// seed, map and build it was fought on; one the game fought as given
    /// passes, and one it fought with a unit the layout does not hold, as an
    /// officer's delivery would add, names that unit.
    #[test]
    fn a_layout_fought_otherwise_is_named() {
        let catalog = crate::pack::load_catalog().unwrap();
        let layout = json!({
            "kind": "layout",
            "round": 2,
            "blue": {"officers": ["marksman_specialist"], "units": [
                {"name": "marksman", "index": 0, "position": {"x": 0, "y": -50}},
            ]},
            "red": {"units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -50}}]},
        });
        let mut plan = mechcore_document::CompiledCatalog::scope(&catalog, || {
            mechcore_document::compile(&layout)
        })
        .unwrap();
        plan.seed = Some(4242);
        let read_back = |extra: bool| {
            let mut fought = layout.clone();
            fought["seed"] = json!(4242);
            fought["map_id"] = json!(1021);
            if extra {
                fought["blue"]["units"].as_array_mut().unwrap().push(json!(
                    {"name": "marksman", "index": 1, "level": 3, "position": {"x": 0, "y": -160}}
                ));
            }
            mechcore_document::CompiledCatalog::scope(&catalog, || {
                serde_json::from_value::<mechcore_document::Layout>(fought)
            })
            .unwrap()
        };
        assert_eq!(
            layout_as_fought(&catalog, &layout, &plan, read_back(false)),
            Ok(())
        );
        let error = layout_as_fought(&catalog, &layout, &plan, read_back(true)).unwrap_err();
        assert!(error.contains("/blue/units/index=1"), "{error}");
        assert!(error.contains("given nothing"), "{error}");
    }

    use super::*;

    #[test]
    fn default_socket_is_absolute_and_user_scoped() {
        let path = default_adapter_socket();
        assert!(path.is_absolute());
        assert!(path.starts_with("/tmp"));
    }

    #[test]
    fn an_existing_output_is_refused_unless_the_caller_forces_it() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("fight.mcfr");
        let probes = sidecar_dir_for_recording(&output);
        std::fs::write(&output, b"existing").unwrap();
        std::fs::create_dir_all(&probes).unwrap();
        std::fs::write(probes.join("manifest.json"), b"{}").unwrap();

        let refused = prepare_recording_output(&output, false, false).unwrap_err();
        assert!(refused.contains("refuses to overwrite"), "{refused}");
        assert!(output.exists(), "a refusal must leave the file alone");
        assert!(probes.is_dir(), "a refusal must leave stale probes alone");

        // On --force without probes, both the file and stale sibling probe dir are removed.
        prepare_recording_output(&output, true, false).unwrap();
        assert!(!output.exists(), "force removes the destination up front");
        assert!(
            !probes.exists(),
            "force without probes removes stale sibling probe directory"
        );

        // Existing probe dir without force is refused when capturing with probes.
        std::fs::create_dir_all(&probes).unwrap();
        let refused_probes = prepare_recording_output(&output, false, true).unwrap_err();
        assert!(
            refused_probes.contains("probe directory"),
            "{refused_probes}"
        );
    }

    #[test]
    fn discarded_layout_cleanup_preserves_preexisting_probes_when_unprobed() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("fight.mcfr");
        let probes = sidecar_dir_for_recording(&output);
        std::fs::write(&output, b"mcfr").unwrap();
        std::fs::create_dir_all(&probes).unwrap();
        std::fs::write(probes.join("manifest.json"), b"keep").unwrap();

        cleanup_discarded_layout_capture(&output, false);
        assert!(!output.exists());
        assert_eq!(
            std::fs::read(probes.join("manifest.json")).unwrap(),
            b"keep"
        );

        std::fs::write(&output, b"mcfr").unwrap();
        cleanup_discarded_layout_capture(&output, true);
        assert!(!output.exists());
        assert!(!probes.exists());
    }
}
