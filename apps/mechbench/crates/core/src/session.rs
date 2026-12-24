//! Multi-session playback store, bounded pre-serialized JSON caching, and
//! (on native hosts) background round prefetching with on-demand priority
//! scheduling.

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
};

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
use std::{
    sync::{Condvar, Mutex},
    thread,
};

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
use mechcore_engine::read_file;
use mechcore_engine::{
    ComputedRound, DocumentKind, Error, MechEngine, PreparedSession, Result, RoundSpec,
    TimelineEventPayload, compute_round, identify,
};
use serde::{Deserialize, Serialize};

/// Default soft RAM budget (256 MiB) for pre-serialized timeline JSON blobs on
/// native hosts.
pub const DEFAULT_TIMELINE_CACHE_BYTES: usize = 256 * 1024 * 1024;

/// Controls how much of the MCFR event stream is serialized into a round's
/// timeline payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineView {
    /// Default view for interactive playback: preserves all entity tracks
    /// (including full `Unit.buffs` `BuffSpan` intervals and per-tick stacks
    /// for buff VFX such as slow, ignite, and photon coating) while omitting
    /// high-frequency per-pulse `buff_applied` / `buff_removed` events from
    /// `events[]`.
    #[default]
    Playback,
    /// Lossless `Timeline` payload retaining all 15 MCFR event variants.
    Full,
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
    pub seed_source: Option<&'static str>,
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

/// Pre-serialized timeline artifact cached by `(RoundSpec.key, TimelineView)`.
///
/// Storing already-encoded JSON bytes directly avoids building multi-million-node
/// `serde_json::Value` DOM trees in memory and eliminates re-serialization on
/// every HTTP, Tauri IPC, or WASM Worker read.
pub struct CachedRoundJson {
    pub round: i32,
    pub producer: &'static str,
    pub ticks: u32,
    pub seed: Option<i32>,
    pub seed_source: Option<&'static str>,
    pub warnings: Vec<String>,
    pub timeline_json: Arc<[u8]>,
}

/// JSON envelope header prepended before `"timeline":<bytes>` by
/// [`encode_round_payload_json`].
#[derive(Serialize)]
pub struct RoundEnvelopeHeader<'a> {
    pub session_id: &'a str,
    pub index: usize,
    pub round: i32,
    pub producer: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_source: Option<&'static str>,
    #[serde(skip_serializing_if = "is_empty_slice")]
    pub warnings: &'a [String],
}

fn is_empty_slice(items: &[String]) -> bool {
    items.is_empty()
}

enum RoundSlot {
    Pending,
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    Computing,
    Ready {
        playback: Arc<CachedRoundJson>,
    },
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
                #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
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
                    seed_source: playback.seed_source,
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

/// Single-threaded session registry and bounded FIFO pre-serialized timeline
/// cache.
///
/// Used directly by `mechbench-wasm` on `wasm32-unknown-unknown` and wrapped by
/// [`SessionManager`] on native hosts with a background prefetch worker.
pub struct SessionStore {
    engine: Arc<MechEngine>,
    id_prefix: &'static str,
    next_id: u64,
    sessions: HashMap<String, SessionRecord>,
    session_order: VecDeque<String>,
    /// Memoized pre-serialized timelines by `(RoundSpec.key, TimelineView)`.
    timeline_cache: HashMap<(String, TimelineView), Arc<CachedRoundJson>>,
    /// Insertion order for FIFO eviction once `cache_bytes > max_cache_bytes`.
    cache_order: VecDeque<(String, TimelineView)>,
    cache_bytes: usize,
    max_sessions: usize,
    max_cache_bytes: usize,
}

impl SessionStore {
    /// Creates a new session store bound to `engine` with bounded session and
    /// timeline cache capacity.
    #[must_use]
    pub fn new(
        engine: Arc<MechEngine>,
        id_prefix: &'static str,
        max_sessions: usize,
        max_cache_bytes: usize,
    ) -> Self {
        Self {
            engine,
            id_prefix,
            next_id: 1,
            sessions: HashMap::new(),
            session_order: VecDeque::new(),
            timeline_cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            max_sessions: max_sessions.max(1),
            max_cache_bytes,
        }
    }

    /// Opens a playable document (`layout`, `fight`, `match`, or `grbr`) from
    /// in-memory bytes. Offline `.mcfr` archives are refused by
    /// [`MechEngine::prepare_session`].
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] if the document cannot be recognized,
    /// is not a simulatable format, or has no playable rounds.
    pub fn open_bytes(
        &mut self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        let kind = identify(bytes)?;
        let prepared = self
            .engine
            .prepare_session(kind, Path::new(name), bytes, seed, None)?;
        let (summary, _) = self.insert_prepared(kind, name.to_owned(), prepared);
        Ok(summary)
    }

    fn insert_prepared(
        &mut self,
        kind: DocumentKind,
        source_label: String,
        prepared: PreparedSession,
    ) -> (SessionSummary, Vec<usize>) {
        let id = format!("{}{}", self.id_prefix, self.next_id);
        self.next_id = self.next_id.saturating_add(1);

        let specs: Vec<Arc<RoundSpec>> = prepared.specs.into_iter().map(Arc::new).collect();
        let mut slots = Vec::with_capacity(specs.len());
        let mut pending = Vec::new();
        for (index, spec) in specs.iter().enumerate() {
            if let Some(playback) = self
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
            kind: kind.name(),
            title: prepared.title,
            producer: prepared.producer,
            single_round: prepared.single_round,
            warnings: prepared.warnings,
            source_label,
            specs,
            slots,
        };
        let summary = record.summary();

        // Evict oldest sessions when above capacity.
        while self.session_order.len() >= self.max_sessions {
            if let Some(evicted) = self.session_order.pop_front() {
                self.sessions.remove(&evicted);
            }
        }
        self.sessions.insert(id.clone(), record);
        self.session_order.push_back(id);
        (summary, pending)
    }

    /// Lists all open sessions in most-recently-opened-first order.
    #[must_use]
    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        self.session_order
            .iter()
            .rev()
            .filter_map(|id| self.sessions.get(id).map(SessionRecord::summary))
            .collect()
    }

    /// Returns metadata and per-round readiness for one open session.
    #[must_use]
    pub fn session_summary(&self, session_id: &str) -> Option<SessionSummary> {
        self.sessions.get(session_id).map(SessionRecord::summary)
    }

    /// Closes an open session, removing it from active state.
    pub fn close_session(&mut self, session_id: &str) -> bool {
        let removed = self.sessions.remove(session_id).is_some();
        if removed {
            self.session_order.retain(|id| id != session_id);
        }
        removed
    }

    fn insert_cached_timeline(&mut self, key: (String, TimelineView), entry: Arc<CachedRoundJson>) {
        let added = entry.timeline_json.len();
        if let Some(prev) = self.timeline_cache.insert(key.clone(), entry) {
            self.cache_bytes = self.cache_bytes.saturating_sub(prev.timeline_json.len());
            self.cache_order.retain(|existing| existing != &key);
        }
        self.cache_order.push_back(key);
        self.cache_bytes = self.cache_bytes.saturating_add(added);

        while self.cache_bytes > self.max_cache_bytes && self.cache_order.len() > 1 {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.timeline_cache.remove(&oldest) {
                self.cache_bytes = self.cache_bytes.saturating_sub(evicted.timeline_json.len());
            }
        }
    }

    /// Synchronously retrieves or computes one round's pre-serialized JSON
    /// envelope bytes for the requested [`TimelineView`].
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::ErrorKind::Refused`] if the session or round
    /// does not exist, or [`mechcore_engine::ErrorKind::Failed`] if simulation
    /// or serialization fails.
    pub fn get_round_timeline_json(
        &mut self,
        session_id: &str,
        index: usize,
        view: TimelineView,
    ) -> Result<Vec<u8>> {
        let (spec, cache_key, round) = {
            let session = self
                .sessions
                .get(session_id)
                .ok_or_else(|| Error::refused(format!("session {session_id:?} does not exist")))?;
            let spec = session.specs.get(index).ok_or_else(|| {
                Error::refused(format!(
                    "round index {index} out of range (session has {} rounds)",
                    session.specs.len()
                ))
            })?;
            (Arc::clone(spec), (spec.key.clone(), view), spec.round)
        };

        if let Some(cached) = self.timeline_cache.get(&cache_key).cloned() {
            if view == TimelineView::Playback
                && let Some(session) = self.sessions.get_mut(session_id)
                && index < session.slots.len()
            {
                session.slots[index] = RoundSlot::Ready {
                    playback: Arc::clone(&cached),
                };
            }
            return encode_round_payload_json(session_id, index, &cached);
        }

        match compute_cached_round(round, &spec, view) {
            Ok(cached) => {
                let cached = Arc::new(cached);
                if view == TimelineView::Playback
                    && let Some(session) = self.sessions.get_mut(session_id)
                    && index < session.slots.len()
                {
                    session.slots[index] = RoundSlot::Ready {
                        playback: Arc::clone(&cached),
                    };
                }
                let encoded = encode_round_payload_json(session_id, index, &cached)?;
                self.insert_cached_timeline(cache_key, cached);
                Ok(encoded)
            }
            Err(err) => {
                if view == TimelineView::Playback
                    && let Some(session) = self.sessions.get_mut(session_id)
                    && index < session.slots.len()
                {
                    session.slots[index] = RoundSlot::Failed(err.reason().to_owned());
                }
                Err(err)
            }
        }
    }
}

/// Simulates one [`RoundSpec`] and pre-serializes its timeline payload for the
/// requested [`TimelineView`].
///
/// # Errors
///
/// Propagates simulation or JSON serialization failures.
pub fn compute_cached_round(
    round: i32,
    spec: &RoundSpec,
    view: TimelineView,
) -> Result<CachedRoundJson> {
    let ComputedRound {
        producer,
        seed,
        seed_source,
        mut timeline,
        warnings,
    } = compute_round(spec)?;
    let ticks = timeline.ticks;
    if view == TimelineView::Playback {
        // Keep `Unit.buffs` (`BuffSpan[]`) completely intact for buff VFX
        // (slow, ignite, photon coating, EMP, etc.) while omitting redundant
        // per-pulse aura refresh events from `events[]`.
        timeline.events.retain(|event| {
            !matches!(
                event.payload,
                TimelineEventPayload::BuffApplied { .. } | TimelineEventPayload::BuffRemoved { .. }
            )
        });
    }
    let timeline_json = serde_json::to_vec(&timeline)
        .map_err(|err| Error::failed(format!("failed to serialize timeline: {err}")))?;
    Ok(CachedRoundJson {
        round,
        producer,
        ticks,
        seed,
        seed_source,
        warnings,
        timeline_json: Arc::from(timeline_json),
    })
}

/// Wraps a pre-serialized [`CachedRoundJson`] in the standard round response
/// JSON envelope without deserializing or cloning the timeline DOM.
///
/// # Errors
///
/// Returns [`mechcore_engine::ErrorKind::Failed`] if header serialization fails.
pub fn encode_round_payload_json(
    session_id: &str,
    index: usize,
    cached: &CachedRoundJson,
) -> Result<Vec<u8>> {
    let header = serde_json::to_vec(&RoundEnvelopeHeader {
        session_id,
        index,
        round: cached.round,
        producer: cached.producer,
        seed: cached.seed,
        seed_source: cached.seed_source,
        warnings: &cached.warnings,
    })
    .map_err(|err| Error::failed(format!("failed to encode round header: {err}")))?;
    debug_assert!(header.ends_with(b"}"));
    let mut out = Vec::with_capacity(header.len() + 14 + cached.timeline_json.len());
    out.extend_from_slice(&header[..header.len().saturating_sub(1)]);
    out.extend_from_slice(br#","timeline":"#);
    out.extend_from_slice(&cached.timeline_json);
    out.push(b'}');
    Ok(out)
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
struct SharedState {
    store: SessionStore,
    /// Priority jobs requested synchronously by a client (`get_round_timeline_json`).
    priority_queue: VecDeque<(String, usize)>,
    /// Background prefetch jobs queued when sessions open.
    prefetch_queue: VecDeque<(String, usize)>,
    shutdown: bool,
}

/// Manages open playback sessions and background round computation on native
/// hosts.
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub struct SessionManager {
    engine: Arc<MechEngine>,
    inner: Arc<(Mutex<SharedState>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
impl SessionManager {
    /// Creates a new manager bound to `engine` with a dedicated background
    /// computation worker.
    #[must_use]
    pub fn new(engine: Arc<MechEngine>, max_sessions: usize) -> Self {
        let inner = Arc::new((
            Mutex::new(SharedState {
                store: SessionStore::new(
                    Arc::clone(&engine),
                    "s",
                    max_sessions,
                    DEFAULT_TIMELINE_CACHE_BYTES,
                ),
                priority_queue: VecDeque::new(),
                prefetch_queue: VecDeque::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_inner = Arc::clone(&inner);
        let worker = thread::Builder::new()
            .name("mechbench-round-worker".into())
            .spawn(move || worker_loop(&worker_inner))
            .ok();
        Self {
            engine,
            inner,
            worker,
        }
    }

    /// Opens a playable document (`layout`, `fight`, `match`, or `grbr`) from
    /// in-memory bytes. Offline `.mcfr` archives are refused by
    /// [`MechEngine::prepare_session`].
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] if the document cannot be recognized,
    /// is not a simulatable format, or has no playable rounds.
    pub fn open_bytes(
        &self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        let kind = identify(bytes)?;
        let prepared = self
            .engine
            .prepare_session(kind, Path::new(name), bytes, seed, None)?;
        Ok(self.insert_session(kind, name.to_owned(), prepared))
    }

    /// Opens a playable document from a verified local filesystem path.
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] if the file cannot be read,
    /// recognized, or prepared.
    pub fn open_path(
        &self,
        source_label: String,
        path: &Path,
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        let (kind, bytes) = read_file(path)?;
        let prepared = self
            .engine
            .prepare_session(kind, path, &bytes, seed, None)?;
        Ok(self.insert_session(kind, source_label, prepared))
    }

    fn insert_session(
        &self,
        kind: DocumentKind,
        source_label: String,
        prepared: PreparedSession,
    ) -> SessionSummary {
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (summary, to_queue) = guard.store.insert_prepared(kind, source_label, prepared);

        // Queue round 0 with priority and remaining rounds for background prefetch.
        if let Some((&first, rest)) = to_queue.split_first() {
            guard.priority_queue.push_back((summary.id.clone(), first));
            for &idx in rest {
                guard.prefetch_queue.push_back((summary.id.clone(), idx));
            }
            cv.notify_all();
        }
        summary
    }

    /// Lists all open sessions in most-recently-opened-first order.
    #[must_use]
    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        let (lock, _) = &*self.inner;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.store.list_sessions()
    }

    /// Returns metadata and per-round readiness for one open session.
    #[must_use]
    pub fn session_summary(&self, session_id: &str) -> Option<SessionSummary> {
        let (lock, _) = &*self.inner;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.store.session_summary(session_id)
    }

    /// Closes an open session, removing it from active state.
    #[must_use]
    pub fn close_session(&self, session_id: &str) -> bool {
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = guard.store.close_session(session_id);
        if removed {
            guard.priority_queue.retain(|(id, _)| id != session_id);
            guard.prefetch_queue.retain(|(id, _)| id != session_id);
            cv.notify_all();
        }
        removed
    }

    /// Returns a round's pre-serialized JSON response bytes for the requested
    /// [`TimelineView`], prioritizing and awaiting computation on demand if needed.
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::ErrorKind::Refused`] if the session or round
    /// does not exist, or [`mechcore_engine::ErrorKind::Failed`] if simulation
    /// failed for that round.
    pub fn get_round_timeline_json(
        &self,
        session_id: &str,
        index: usize,
        view: TimelineView,
    ) -> Result<Vec<u8>> {
        match view {
            TimelineView::Playback => {
                let cached = self.await_playback_round(session_id, index)?;
                encode_round_payload_json(session_id, index, &cached)
            }
            TimelineView::Full => {
                let cached = self.load_full_round(session_id, index)?;
                encode_round_payload_json(session_id, index, &cached)
            }
        }
    }

    fn await_playback_round(&self, session_id: &str, index: usize) -> Result<Arc<CachedRoundJson>> {
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            let Some(session) = guard.store.sessions.get(session_id) else {
                return Err(Error::refused(format!(
                    "session {session_id:?} does not exist"
                )));
            };
            if index >= session.slots.len() {
                return Err(Error::refused(format!(
                    "round index {index} out of range (session has {} rounds)",
                    session.slots.len()
                )));
            }
            match &session.slots[index] {
                RoundSlot::Ready { playback } => return Ok(Arc::clone(playback)),
                RoundSlot::Failed(err) => return Err(Error::failed(err.clone())),
                RoundSlot::Pending => {
                    let key = (session_id.to_owned(), index);
                    guard.prefetch_queue.retain(|item| item != &key);
                    guard.priority_queue.retain(|item| item != &key);
                    guard.priority_queue.push_front(key);
                    cv.notify_all();
                    guard = cv
                        .wait(guard)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                RoundSlot::Computing => {
                    guard = cv
                        .wait(guard)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }

    fn load_full_round(&self, session_id: &str, index: usize) -> Result<Arc<CachedRoundJson>> {
        let (lock, _) = &*self.inner;
        let (spec, key, round) = {
            let guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = guard.store.sessions.get(session_id) else {
                return Err(Error::refused(format!(
                    "session {session_id:?} does not exist"
                )));
            };
            let Some(spec) = session.specs.get(index) else {
                return Err(Error::refused(format!(
                    "round index {index} out of range (session has {} rounds)",
                    session.specs.len()
                )));
            };
            if let Some(cached) = guard
                .store
                .timeline_cache
                .get(&(spec.key.clone(), TimelineView::Full))
                .cloned()
            {
                return Ok(cached);
            }
            (Arc::clone(spec), spec.key.clone(), spec.round)
        };

        let cached = Arc::new(compute_cached_round(round, &spec, TimelineView::Full)?);
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .store
            .insert_cached_timeline((key, TimelineView::Full), Arc::clone(&cached));
        Ok(cached)
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
impl Drop for SessionManager {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.inner;
            if let Ok(mut guard) = lock.lock() {
                guard.shutdown = true;
                cv.notify_all();
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
fn worker_loop(inner: &(Mutex<SharedState>, Condvar)) {
    let (lock, cv) = inner;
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
                    let Some(session) = guard.store.sessions.get_mut(&session_id) else {
                        continue;
                    };
                    if index >= session.slots.len()
                        || !matches!(session.slots[index], RoundSlot::Pending)
                    {
                        continue;
                    }
                    session.slots[index] = RoundSlot::Computing;
                    let spec = Arc::clone(&session.specs[index]);
                    let key = spec.key.clone();
                    let round = spec.round;
                    break (session_id, index, key, round, spec);
                }
                guard = cv
                    .wait(guard)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };

        let (session_id, index, key, round, spec) = job;
        let result = compute_cached_round(round, &spec, TimelineView::Playback);

        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match result {
            Ok(cached) => {
                let playback = Arc::new(cached);
                guard
                    .store
                    .insert_cached_timeline((key, TimelineView::Playback), Arc::clone(&playback));
                if let Some(session_mut) = guard.store.sessions.get_mut(&session_id)
                    && index < session_mut.slots.len()
                {
                    session_mut.slots[index] = RoundSlot::Ready { playback };
                }
            }
            Err(err) => {
                if let Some(session_mut) = guard.store.sessions.get_mut(&session_id)
                    && index < session_mut.slots.len()
                {
                    session_mut.slots[index] = RoundSlot::Failed(err.reason().to_owned());
                }
            }
        }
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::path::PathBuf;

    fn test_engine() -> Arc<MechEngine> {
        let pack_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../..")
            .join("packs/mechabellum");
        Arc::new(MechEngine::load_pack(&pack_dir).expect("load mechabellum pack"))
    }

    #[test]
    fn session_store_opens_simulates_and_caches_synchronously() {
        let mut store = SessionStore::new(test_engine(), "t", 4, 16 * 1024 * 1024);
        let layout = br"
kind: layout
round: 1
seed: 4242
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -120}}
red:
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -120}}
";
        let summary = store.open_bytes("demo.yaml", layout, None).unwrap();
        assert_eq!(summary.id, "t1");
        assert!(matches!(summary.rounds[0].status, RoundStatusKind::Pending));

        let raw = store
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["round"], 1);
        assert!(payload["timeline"]["ticks"].as_u64().unwrap() > 0);

        let cached = store
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        assert_eq!(cached, raw);
        assert!(matches!(
            store.session_summary(&summary.id).unwrap().rounds[0].status,
            RoundStatusKind::Ready
        ));
        assert!(store.close_session(&summary.id));
        assert!(store.list_sessions().is_empty());
    }
}
