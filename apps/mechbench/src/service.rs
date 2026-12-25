//! RPC-backed workbench session store, bounded pre-serialized timeline cache,
//! background round prefetcher, and fail-closed `ModPack` visual asset reader.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    path::{Component, Path},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
};

use mechcore_document::assets::{AssetsManifest, LoadedAssets};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    error::{Result, WorkbenchError},
    library::{LibraryEntry, LibraryRoot, resolve_entry, scan_roots},
    rpc_client::{RpcBackend, RpcTimelineResponse, TimelineView},
};

/// Default soft RAM budget (256 MiB) for pre-serialized timeline JSON blobs.
pub const DEFAULT_TIMELINE_CACHE_BYTES: usize = 256 * 1024 * 1024;

/// Active host runtime mode advertised to the web frontend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMode {
    Http,
}

/// Capabilities advertised to the web frontend.
#[derive(Clone, Debug, Serialize)]
pub struct HostCapabilities {
    pub mode: HostMode,
    pub game_build: String,
    pub pack_id: String,
    pub pack_version: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behavior_machines: Vec<String>,
    pub has_pack_assets: bool,
    pub local_library: bool,
}

/// Lifecycle status of one round within an open session.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundStatusKind {
    Pending,
    Computing,
    Ready,
    Failed,
}

/// Per-round status exposed in [`SessionSummary`].
#[derive(Clone, Debug, Serialize)]
pub struct RoundSummary {
    pub index: usize,
    pub round: i32,
    pub key: String,
    pub status: RoundStatusKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticks: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Summary metadata for an open playback session.
#[derive(Clone, Debug, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub kind: &'static str,
    pub producer: &'static str,
    pub source_label: String,
    pub single_round: bool,
    pub warnings: Vec<String>,
    pub rounds: Vec<RoundSummary>,
}

/// Pre-serialized timeline artifact cached by `(generation, round_key, view)`.
pub struct CachedRoundJson {
    pub round: i32,
    pub producer: &'static str,
    pub ticks: u32,
    pub seed: Option<i32>,
    pub seed_source: Option<String>,
    pub warnings: Vec<String>,
    pub timeline_json: Arc<[u8]>,
}

#[derive(Serialize)]
struct RoundEnvelopeHeader<'a> {
    session_id: &'a str,
    index: usize,
    round: i32,
    producer: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_source: Option<&'a str>,
    #[serde(skip_serializing_if = "is_empty_slice")]
    warnings: &'a [String],
}

fn is_empty_slice(items: &[String]) -> bool {
    items.is_empty()
}

#[derive(Clone)]
enum RoundInput {
    Layout { layout: Value, seed: Option<i32> },
    MatchRound { state: Value, actions: Value },
}

#[derive(Clone)]
struct RoundSpec {
    round: i32,
    key: String,
    input: RoundInput,
}

enum RoundSlot {
    Pending,
    Computing,
    Ready { playback: Arc<CachedRoundJson> },
    Failed(String),
}

struct SessionRecord {
    id: String,
    kind: &'static str,
    title: String,
    producer: &'static str,
    single_round: bool,
    warnings: Vec<String>,
    source_label: String,
    specs: Vec<Arc<RoundSpec>>,
    slots: Vec<RoundSlot>,
}

impl SessionRecord {
    fn summary(&self) -> SessionSummary {
        let rounds = self
            .specs
            .iter()
            .enumerate()
            .map(|(index, spec)| match &self.slots[index] {
                RoundSlot::Pending => RoundSummary {
                    index,
                    round: spec.round,
                    key: spec.key.clone(),
                    status: RoundStatusKind::Pending,
                    ticks: None,
                    seed: None,
                    seed_source: None,
                    error: None,
                    warnings: Vec::new(),
                },
                RoundSlot::Computing => RoundSummary {
                    index,
                    round: spec.round,
                    key: spec.key.clone(),
                    status: RoundStatusKind::Computing,
                    ticks: None,
                    seed: None,
                    seed_source: None,
                    error: None,
                    warnings: Vec::new(),
                },
                RoundSlot::Ready { playback } => RoundSummary {
                    index,
                    round: spec.round,
                    key: spec.key.clone(),
                    status: RoundStatusKind::Ready,
                    ticks: Some(playback.ticks),
                    seed: playback.seed,
                    seed_source: playback.seed_source.clone(),
                    error: None,
                    warnings: playback.warnings.clone(),
                },
                RoundSlot::Failed(err) => RoundSummary {
                    index,
                    round: spec.round,
                    key: spec.key.clone(),
                    status: RoundStatusKind::Failed,
                    ticks: None,
                    seed: None,
                    seed_source: None,
                    error: Some(err.clone()),
                    warnings: Vec::new(),
                },
            })
            .collect();
        SessionSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            kind: self.kind,
            producer: self.producer,
            source_label: self.source_label.clone(),
            single_round: self.single_round,
            warnings: self.warnings.clone(),
            rounds,
        }
    }
}

struct SessionState {
    next_id: u64,
    max_sessions: usize,
    sessions: HashMap<String, SessionRecord>,
    session_order: VecDeque<String>,
    cache_generation: u64,
    timeline_cache: HashMap<(String, TimelineView), Arc<CachedRoundJson>>,
    cache_order: VecDeque<(String, TimelineView)>,
    cache_bytes: usize,
    max_cache_bytes: usize,
    priority_queue: VecDeque<(String, usize)>,
    prefetch_queue: VecDeque<(String, usize)>,
    shutdown: bool,
}

impl SessionState {
    fn new(max_sessions: usize, max_cache_bytes: usize) -> Self {
        Self {
            next_id: 1,
            max_sessions: max_sessions.max(1),
            sessions: HashMap::new(),
            session_order: VecDeque::new(),
            cache_generation: 0,
            timeline_cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            max_cache_bytes: max_cache_bytes.max(1024 * 1024),
            priority_queue: VecDeque::new(),
            prefetch_queue: VecDeque::new(),
            shutdown: false,
        }
    }

    /// Invalidates cached timelines and resets ready slots if `mechcore rpc`
    /// restarted onto a newly compiled binary.
    fn sync_generation(&mut self, generation: u64) {
        if self.cache_generation == generation {
            return;
        }
        self.cache_generation = generation;
        self.timeline_cache.clear();
        self.cache_order.clear();
        self.cache_bytes = 0;
        for session in self.sessions.values_mut() {
            for slot in &mut session.slots {
                if matches!(slot, RoundSlot::Ready { .. } | RoundSlot::Failed(_)) {
                    *slot = RoundSlot::Pending;
                }
            }
        }
    }

    fn insert_cached_timeline(&mut self, key: (String, TimelineView), entry: Arc<CachedRoundJson>) {
        let entry_bytes = entry.timeline_json.len();
        if let Some(prev) = self.timeline_cache.insert(key.clone(), entry) {
            self.cache_bytes = self.cache_bytes.saturating_sub(prev.timeline_json.len());
            self.cache_order.retain(|existing| existing != &key);
        }
        self.cache_bytes = self.cache_bytes.saturating_add(entry_bytes);
        self.cache_order.push_back(key);

        while self.cache_bytes > self.max_cache_bytes && self.cache_order.len() > 1 {
            if let Some(evicted_key) = self.cache_order.pop_front()
                && let Some(evicted) = self.timeline_cache.remove(&evicted_key)
            {
                self.cache_bytes = self.cache_bytes.saturating_sub(evicted.timeline_json.len());
            }
        }
    }
}

/// Configuration for constructing a [`WorkbenchService`].
pub struct WorkbenchConfig {
    pub rpc: Arc<dyn RpcBackend>,
    pub assets: Option<Arc<LoadedAssets>>,
    pub library_roots: Vec<LibraryRoot>,
    pub max_sessions: usize,
}

#[derive(Serialize)]
struct ExportedAssetsRef<'a> {
    manifest: &'a AssetsManifest,
    i18n: &'a BTreeMap<String, Value>,
}

/// Core RPC-backed workbench service shared by the HTTP server and MCP App host.
pub struct WorkbenchService {
    rpc: Arc<dyn RpcBackend>,
    assets: Option<Arc<LoadedAssets>>,
    assets_json_cache: OnceLock<Option<Value>>,
    catalog_cache: Mutex<Option<(u64, Value)>>,
    library_roots: Vec<LibraryRoot>,
    inner: Arc<(Mutex<SessionState>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}

impl WorkbenchService {
    /// Creates a new [`WorkbenchService`] and starts its background round prefetcher.
    #[must_use]
    pub fn new(config: WorkbenchConfig) -> Self {
        let inner = Arc::new((
            Mutex::new(SessionState::new(
                config.max_sessions,
                DEFAULT_TIMELINE_CACHE_BYTES,
            )),
            Condvar::new(),
        ));
        let worker_inner = Arc::clone(&inner);
        let worker_rpc = Arc::clone(&config.rpc);
        let worker = thread::Builder::new()
            .name("mechbench-prefetch".to_owned())
            .spawn(move || prefetch_loop(&worker_rpc, &worker_inner))
            .ok();
        Self {
            rpc: config.rpc,
            assets: config.assets,
            assets_json_cache: OnceLock::new(),
            catalog_cache: Mutex::new(None),
            library_roots: config.library_roots,
            inner,
            worker,
        }
    }

    /// Returns runtime capabilities queried from `mechcore rpc` (restarting the
    /// RPC worker automatically if `mechcore` was rebuilt on disk).
    ///
    /// # Errors
    ///
    /// Propagates RPC initialization failures.
    pub fn capabilities(&self) -> Result<HostCapabilities> {
        let (generation, info) = self.rpc.engine_info()?;
        let (lock, _) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sync_generation(generation);
        Ok(HostCapabilities {
            mode: HostMode::Http,
            game_build: info.game_build,
            pack_id: info.pack.id,
            pack_version: info.pack.version,
            fingerprint: info.pack.fingerprint,
            behavior_machines: info.pack.behavior_machines,
            has_pack_assets: self.assets.is_some(),
            local_library: !self.library_roots.is_empty(),
        })
    }

    /// Returns the loaded pack's lossless JSON catalog from `mechcore rpc`,
    /// cached per active RPC worker generation.
    ///
    /// # Errors
    ///
    /// Propagates RPC errors.
    pub fn catalog_json(&self) -> Result<Value> {
        let (generation, _) = self.rpc.engine_info()?;
        {
            let guard = self
                .catalog_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((cached_gen, value)) = guard.as_ref()
                && *cached_gen == generation
            {
                return Ok(value.clone());
            }
        }
        let (actual_gen, value) = self.rpc.catalog()?;
        {
            let mut guard = self
                .catalog_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Some((actual_gen, value.clone()));
        }
        Ok(value)
    }

    /// Returns the merged `ModPack` visual assets JSON (`{ "manifest", "i18n" }`).
    ///
    /// # Errors
    ///
    /// Propagates serialization errors.
    pub fn assets_json(&self) -> Result<Option<Value>> {
        if let Some(cached) = self.assets_json_cache.get() {
            return Ok(cached.clone());
        }
        let exported = match &self.assets {
            Some(loaded) => Some(
                serde_json::to_value(ExportedAssetsRef {
                    manifest: &loaded.manifest,
                    i18n: &loaded.i18n,
                })
                .map_err(|err| {
                    WorkbenchError::failed(format!("failed to serialize assets: {err}"))
                })?,
            ),
            None => None,
        };
        Ok(self.assets_json_cache.get_or_init(|| exported).clone())
    }

    /// Safely reads a declared `ModPack` visual asset file `(pack_id, rel_path)`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if no assets are loaded or
    /// the path is unsafe/undeclared.
    pub fn read_pack_asset(
        &self,
        pack_id: &str,
        rel_path: &str,
    ) -> Result<(Vec<u8>, &'static str)> {
        let clean = validate_asset_rel_path(rel_path)?;
        let loaded = self
            .assets
            .as_ref()
            .ok_or_else(|| WorkbenchError::refused("active pack declares no visual assets"))?;
        let bytes = loaded
            .read_file(pack_id, clean)
            .map_err(WorkbenchError::refused)?;
        Ok((bytes, content_type_for_path(clean)))
    }

    /// Scans configured local library directories for `.yaml`/`.yml` files.
    #[must_use]
    pub fn list_library(&self, query: Option<&str>, limit: usize) -> Vec<LibraryEntry> {
        scan_roots(&self.library_roots, query, limit)
    }

    /// Opens an in-memory YAML document (`layout`, `fight`, or `match`) via
    /// `mechcore rpc`'s `convert` method.
    ///
    /// # Errors
    ///
    /// Refuses binary/non-UTF-8 inputs (such as `.grbr` or `.mcfr`), unsupported
    /// document kinds, or invalid YAML.
    pub fn open_bytes(
        &self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        let text = std::str::from_utf8(bytes).map_err(|_| {
            WorkbenchError::refused(
                "mechbench accepts UTF-8 YAML documents (layout, fight, or match); binary replay formats must be converted to YAML externally",
            )
        })?;
        let (generation, info) = self.rpc.engine_info()?;
        let prepared = prepare_via_rpc(&*self.rpc, &info.pack.fingerprint, name, text, seed)?;
        Ok(self.insert_session(generation, name.to_owned(), prepared))
    }

    /// Opens a replay file directly from an arbitrary local path (used by `mechbench mcp`).
    ///
    /// # Errors
    ///
    /// Propagates I/O and document recognition/conversion errors.
    pub fn open_file_path(&self, path: &Path, seed: Option<i32>) -> Result<SessionSummary> {
        let bytes = fs::read(path).map_err(|err| {
            WorkbenchError::refused(format!("failed to read {}: {err}", path.display()))
        })?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("document.yaml");
        self.open_bytes(name, &bytes, seed)
    }

    /// Opens a file by library entry ID (`<root_label>/<relative_path>`).
    ///
    /// # Errors
    ///
    /// Propagates path validation, I/O, and conversion errors.
    pub fn open_library_entry(&self, entry_id: &str, seed: Option<i32>) -> Result<SessionSummary> {
        let path = resolve_entry(&self.library_roots, entry_id)?;
        let bytes = fs::read(&path).map_err(|err| {
            WorkbenchError::refused(format!("failed to read {entry_id:?}: {err}"))
        })?;
        self.open_bytes(entry_id, &bytes, seed)
    }

    /// Lists all active sessions (newest first).
    #[must_use]
    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        let (lock, _) = &*self.inner;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .session_order
            .iter()
            .rev()
            .filter_map(|id| guard.sessions.get(id).map(SessionRecord::summary))
            .collect()
    }

    /// Returns metadata for one session, or `None` if closed/evicted.
    #[must_use]
    pub fn session_summary(&self, id: &str) -> Option<SessionSummary> {
        let (lock, _) = &*self.inner;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sessions.get(id).map(SessionRecord::summary)
    }

    /// Closes a session and drops its queued prefetch work.
    #[must_use]
    pub fn close_session(&self, id: &str) -> bool {
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = guard.sessions.remove(id).is_some();
        if removed {
            guard.session_order.retain(|existing| existing != id);
            guard.priority_queue.retain(|(sid, _)| sid != id);
            guard.prefetch_queue.retain(|(sid, _)| sid != id);
            cv.notify_all();
        }
        removed
    }

    /// Computes (or fetches from cache) a single round's pre-serialized JSON
    /// envelope for `GET /api/sessions/{id}/rounds/{index}`.
    ///
    /// # Errors
    ///
    /// Propagates missing-session/round, RPC simulation, or serialization errors.
    pub fn get_round_timeline_json(
        &self,
        session_id: &str,
        index: usize,
        view: TimelineView,
    ) -> Result<Vec<u8>> {
        let (generation, _) = self.rpc.engine_info()?;
        let spec = {
            let (lock, cv) = &*self.inner;
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.sync_generation(generation);

            loop {
                let Some(session) = guard.sessions.get(session_id) else {
                    return Err(WorkbenchError::refused(format!(
                        "session {session_id:?} does not exist"
                    )));
                };
                if index >= session.specs.len() {
                    return Err(WorkbenchError::refused(format!(
                        "round index {index} out of range (session has {} rounds)",
                        session.specs.len()
                    )));
                }
                let spec = Arc::clone(&session.specs[index]);
                let cache_key = (spec.key.clone(), view);
                if let Some(cached) = guard.timeline_cache.get(&cache_key).cloned() {
                    return encode_round_payload_json(session_id, index, &cached);
                }
                if view == TimelineView::Playback
                    && matches!(session.slots[index], RoundSlot::Computing)
                {
                    guard = cv
                        .wait(guard)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    continue;
                }
                if view == TimelineView::Playback
                    && let Some(session_mut) = guard.sessions.get_mut(session_id)
                {
                    session_mut.slots[index] = RoundSlot::Computing;
                }
                break spec;
            }
        };

        let result = compute_round_via_rpc(&*self.rpc, &spec, view);

        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match result {
            Ok((actual_gen, cached)) => {
                guard.sync_generation(actual_gen);
                let cached = Arc::new(cached);
                let encoded = encode_round_payload_json(session_id, index, &cached)?;
                guard.insert_cached_timeline((spec.key.clone(), view), Arc::clone(&cached));
                if view == TimelineView::Playback
                    && let Some(session_mut) = guard.sessions.get_mut(session_id)
                    && index < session_mut.slots.len()
                {
                    session_mut.slots[index] = RoundSlot::Ready { playback: cached };
                }
                cv.notify_all();
                Ok(encoded)
            }
            Err(err) => {
                if view == TimelineView::Playback
                    && let Some(session_mut) = guard.sessions.get_mut(session_id)
                    && index < session_mut.slots.len()
                {
                    session_mut.slots[index] = RoundSlot::Failed(err.reason().to_owned());
                }
                cv.notify_all();
                Err(err)
            }
        }
    }

    fn insert_session(
        &self,
        generation: u64,
        source_label: String,
        prepared: PreparedRpcSession,
    ) -> SessionSummary {
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sync_generation(generation);

        let id = format!("s{}", guard.next_id);
        guard.next_id = guard.next_id.saturating_add(1);

        let specs: Vec<Arc<RoundSpec>> = prepared.specs.into_iter().map(Arc::new).collect();
        let mut slots = Vec::with_capacity(specs.len());
        let mut pending = Vec::new();
        for (index, spec) in specs.iter().enumerate() {
            if let Some(playback) = guard
                .timeline_cache
                .get(&(spec.key.clone(), TimelineView::Playback))
                .cloned()
            {
                slots.push(RoundSlot::Ready { playback });
            } else {
                slots.push(RoundSlot::Pending);
                pending.push(index);
            }
        }

        let record = SessionRecord {
            id: id.clone(),
            kind: prepared.kind,
            title: prepared.title,
            producer: "simulator",
            single_round: specs.len() == 1,
            warnings: Vec::new(),
            source_label,
            specs,
            slots,
        };
        let summary = record.summary();

        while guard.session_order.len() >= guard.max_sessions {
            if let Some(evicted) = guard.session_order.pop_front() {
                guard.sessions.remove(&evicted);
                guard.priority_queue.retain(|(sid, _)| sid != &evicted);
                guard.prefetch_queue.retain(|(sid, _)| sid != &evicted);
            }
        }
        guard.sessions.insert(id.clone(), record);
        guard.session_order.push_back(id.clone());

        for idx in pending {
            guard.prefetch_queue.push_back((id.clone(), idx));
        }
        cv.notify_all();
        summary
    }
}

impl Drop for WorkbenchService {
    fn drop(&mut self) {
        let (lock, cv) = &*self.inner;
        {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.shutdown = true;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

struct PreparedRpcSession {
    kind: &'static str,
    title: String,
    specs: Vec<RoundSpec>,
}

fn detect_yaml_kind(text: &str) -> Result<&'static str> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("kind:") {
            let val = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            return match val {
                "layout" => Ok("layout"),
                "fight" => Ok("fight"),
                "match" => Ok("match"),
                "state" | "action" => Err(WorkbenchError::refused(format!(
                    "cannot build a playback timeline from a {val} document"
                ))),
                other => Err(WorkbenchError::refused(format!(
                    "unsupported document kind {other:?} (expected layout, fight, or match)"
                ))),
            };
        }
    }
    Err(WorkbenchError::refused(
        "could not identify document kind (missing `kind: layout|fight|match`)",
    ))
}

fn prepare_via_rpc(
    rpc: &dyn RpcBackend,
    fingerprint: &str,
    name: &str,
    text: &str,
    seed: Option<i32>,
) -> Result<PreparedRpcSession> {
    let kind = detect_yaml_kind(text)?;
    if seed.is_some() && kind != "layout" {
        return Err(WorkbenchError::usage(format!(
            "--seed belongs to a layout; a {kind} states its own"
        )));
    }
    let title = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(kind)
        .to_owned();
    let file_hash = blake3::hash(text.as_bytes()).to_hex();

    match kind {
        "layout" | "fight" => {
            let converted = rpc.convert(text, "layout", false)?;
            let layout = converted.get("layout").cloned().ok_or_else(|| {
                WorkbenchError::failed("convert(to: layout) missing layout field")
            })?;
            let round = layout
                .get("round")
                .and_then(Value::as_i64)
                .and_then(|r| i32::try_from(r).ok())
                .unwrap_or(1);
            let seed_tag = seed.map_or_else(|| "none".to_owned(), |v| v.to_string());
            let key = blake3::hash(
                format!("{fingerprint}:{kind}:{file_hash}:0:{round}:{seed_tag}").as_bytes(),
            )
            .to_hex()
            .to_string();
            Ok(PreparedRpcSession {
                kind,
                title,
                specs: vec![RoundSpec {
                    round,
                    key,
                    input: RoundInput::Layout { layout, seed },
                }],
            })
        }
        "match" => {
            let converted = rpc.convert(text, "match", true)?;
            let match_obj = converted
                .get("match")
                .ok_or_else(|| WorkbenchError::failed("convert(to: match) missing match field"))?;
            let rounds = match_obj
                .get("rounds")
                .and_then(Value::as_array)
                .ok_or_else(|| WorkbenchError::failed("convert(to: match) missing rounds array"))?;
            let mut specs = Vec::new();
            for (idx, entry) in rounds.iter().enumerate() {
                let Some(actions_obj) = entry.get("actions").filter(|v| v.is_object()) else {
                    continue;
                };
                if actions_have_concede(actions_obj) {
                    continue;
                }
                let round = entry
                    .get("round")
                    .and_then(Value::as_i64)
                    .and_then(|r| i32::try_from(r).ok())
                    .unwrap_or(1);
                let state = entry.get("state").cloned().ok_or_else(|| {
                    WorkbenchError::failed(format!("match round {round} missing state"))
                })?;
                if is_terminal_state(&state) {
                    continue;
                }
                let actions = json!({
                    "blue": actions_obj.get("blue").cloned().unwrap_or_else(|| json!([])),
                    "red": actions_obj.get("red").cloned().unwrap_or_else(|| json!([])),
                });
                let key = blake3::hash(
                    format!("{fingerprint}:match:{file_hash}:{idx}:{round}").as_bytes(),
                )
                .to_hex()
                .to_string();
                specs.push(RoundSpec {
                    round,
                    key,
                    input: RoundInput::MatchRound { state, actions },
                });
            }
            if specs.is_empty() {
                return Err(WorkbenchError::refused(
                    "this match holds no completed deployment to play",
                ));
            }
            Ok(PreparedRpcSession { kind, title, specs })
        }
        _ => unreachable!("detect_yaml_kind filters kinds"),
    }
}

fn actions_have_concede(actions_obj: &Value) -> bool {
    for side in ["blue", "red"] {
        if let Some(items) = actions_obj.get(side).and_then(Value::as_array)
            && items
                .iter()
                .any(|a| a.get("type").and_then(Value::as_str) == Some("concede"))
        {
            return true;
        }
    }
    false
}

fn is_terminal_state(state: &Value) -> bool {
    for side in ["blue", "red"] {
        if let Some(core) = state
            .get(side)
            .and_then(|s| s.get("reactor_core"))
            .and_then(Value::as_i64)
            && core <= 0
        {
            return true;
        }
    }
    false
}

fn compute_round_via_rpc(
    rpc: &dyn RpcBackend,
    spec: &RoundSpec,
    view: TimelineView,
) -> Result<(u64, CachedRoundJson)> {
    let (generation, resp) = match &spec.input {
        RoundInput::Layout { layout, seed } => {
            rpc.timeline(&json!({ "layout": layout }), None, *seed, view)?
        }
        RoundInput::MatchRound { state, actions } => {
            rpc.timeline(&json!({ "state": state }), Some(actions), None, view)?
        }
    };
    let RpcTimelineResponse {
        round,
        ticks,
        seed,
        seed_source,
        warnings,
        timeline_json,
    } = resp;
    Ok((
        generation,
        CachedRoundJson {
            round,
            producer: "simulator",
            ticks,
            seed,
            seed_source,
            warnings,
            timeline_json: Arc::from(timeline_json),
        },
    ))
}

fn prefetch_loop(rpc: &Arc<dyn RpcBackend>, inner: &Arc<(Mutex<SessionState>, Condvar)>) {
    let (lock, cv) = &**inner;
    loop {
        let job = {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some((session_id, index)) = guard
                    .priority_queue
                    .pop_front()
                    .or_else(|| guard.prefetch_queue.pop_front())
                {
                    let Some(session) = guard.sessions.get_mut(&session_id) else {
                        continue;
                    };
                    if index >= session.slots.len()
                        || !matches!(session.slots[index], RoundSlot::Pending)
                    {
                        continue;
                    }
                    session.slots[index] = RoundSlot::Computing;
                    let spec = Arc::clone(&session.specs[index]);
                    break (session_id, index, spec);
                }
                guard = cv
                    .wait(guard)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };

        let (session_id, index, spec) = job;
        let result = compute_round_via_rpc(&**rpc, &spec, TimelineView::Playback);

        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match result {
            Ok((generation, cached)) => {
                guard.sync_generation(generation);
                let playback = Arc::new(cached);
                guard.insert_cached_timeline(
                    (spec.key.clone(), TimelineView::Playback),
                    Arc::clone(&playback),
                );
                if let Some(session_mut) = guard.sessions.get_mut(&session_id)
                    && index < session_mut.slots.len()
                {
                    session_mut.slots[index] = RoundSlot::Ready { playback };
                }
            }
            Err(err) => {
                if let Some(session_mut) = guard.sessions.get_mut(&session_id)
                    && index < session_mut.slots.len()
                {
                    session_mut.slots[index] = RoundSlot::Failed(err.reason().to_owned());
                }
            }
        }
        cv.notify_all();
    }
}

fn encode_round_payload_json(
    session_id: &str,
    index: usize,
    cached: &CachedRoundJson,
) -> Result<Vec<u8>> {
    let header = RoundEnvelopeHeader {
        session_id,
        index,
        round: cached.round,
        producer: cached.producer,
        seed: cached.seed,
        seed_source: cached.seed_source.as_deref(),
        warnings: &cached.warnings,
    };
    let mut bytes = serde_json::to_vec(&header).map_err(|err| {
        WorkbenchError::failed(format!("failed to serialize round header: {err}"))
    })?;
    if bytes.last() != Some(&b'}') {
        return Err(WorkbenchError::failed(
            "serialized round header did not end with '}'",
        ));
    }
    bytes.pop();
    bytes.reserve(cached.timeline_json.len() + 14);
    bytes.extend_from_slice(b",\"timeline\":");
    bytes.extend_from_slice(&cached.timeline_json);
    bytes.push(b'}');
    Ok(bytes)
}

fn validate_asset_rel_path(rel_path: &str) -> Result<&str> {
    let trimmed = rel_path.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
        return Err(WorkbenchError::refused(format!(
            "invalid asset path {rel_path:?}"
        )));
    }
    let path = Path::new(trimmed);
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(WorkbenchError::refused(format!(
                    "refusing unsafe asset path {rel_path:?}"
                )));
            }
        }
    }
    Ok(trimmed)
}

fn content_type_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "json" => "application/json; charset=utf-8",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}
