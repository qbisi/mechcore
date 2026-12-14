//! Multi-session playback manager with background round prefetching,
//! on-demand priority scheduling, and pre-serialized JSON caching.

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use mechcore_engine::{
    ComputedRound, DocumentKind, Error, PreparedSession, Result, RoundSpec, TimelineEventPayload,
    compute_round, identify, prepare_session, read_file,
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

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
/// every HTTP or Tauri IPC read.
struct CachedRoundJson {
    round: i32,
    producer: &'static str,
    ticks: u32,
    seed: Option<i32>,
    seed_source: Option<&'static str>,
    warnings: Vec<String>,
    timeline_json: Arc<[u8]>,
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
    seed_source: Option<&'static str>,
    #[serde(skip_serializing_if = "is_empty_slice")]
    warnings: &'a [String],
}

fn is_empty_slice(items: &[String]) -> bool {
    items.is_empty()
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
    /// Keeps uploaded `.mcfr` temporary archives alive for the session's lifetime.
    _temp_archive: Option<NamedTempFile>,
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

/// Soft RAM budget for pre-serialized timeline JSON blobs kept in memory.
const MAX_TIMELINE_CACHE_BYTES: usize = 256 * 1024 * 1024;

struct SharedState {
    sessions: HashMap<String, SessionRecord>,
    session_order: VecDeque<String>,
    /// Priority jobs requested synchronously by a client (`get_round_timeline_json`).
    priority_queue: VecDeque<(String, usize)>,
    /// Background prefetch jobs queued when sessions open.
    prefetch_queue: VecDeque<(String, usize)>,
    /// Memoized pre-serialized timelines by `(RoundSpec.key, TimelineView)`.
    timeline_cache: HashMap<(String, TimelineView), Arc<CachedRoundJson>>,
    /// Insertion order for FIFO eviction once `cache_bytes > MAX_TIMELINE_CACHE_BYTES`.
    cache_order: VecDeque<(String, TimelineView)>,
    cache_bytes: usize,
    max_sessions: usize,
    shutdown: bool,
}

impl SharedState {
    fn insert_cached_timeline(&mut self, key: (String, TimelineView), entry: Arc<CachedRoundJson>) {
        let added = entry.timeline_json.len();
        if let Some(prev) = self.timeline_cache.insert(key.clone(), entry) {
            self.cache_bytes = self.cache_bytes.saturating_sub(prev.timeline_json.len());
            self.cache_order.retain(|existing| existing != &key);
        }
        self.cache_order.push_back(key);
        self.cache_bytes = self.cache_bytes.saturating_add(added);

        while self.cache_bytes > MAX_TIMELINE_CACHE_BYTES && self.cache_order.len() > 1 {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.timeline_cache.remove(&oldest) {
                self.cache_bytes = self.cache_bytes.saturating_sub(evicted.timeline_json.len());
            }
        }
    }
}

/// Manages open playback sessions and background round computation.
pub struct SessionManager {
    inner: Arc<(Mutex<SharedState>, Condvar)>,
    next_id: AtomicU64,
    worker: Option<thread::JoinHandle<()>>,
}

impl SessionManager {
    /// Creates a new manager with a dedicated background computation worker.
    #[must_use]
    pub fn new(max_sessions: usize) -> Self {
        let inner = Arc::new((
            Mutex::new(SharedState {
                sessions: HashMap::new(),
                session_order: VecDeque::new(),
                priority_queue: VecDeque::new(),
                prefetch_queue: VecDeque::new(),
                timeline_cache: HashMap::new(),
                cache_order: VecDeque::new(),
                cache_bytes: 0,
                max_sessions: max_sessions.max(1),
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
            inner,
            next_id: AtomicU64::new(1),
            worker,
        }
    }

    /// Opens a playable document from in-memory bytes (works for all 5 playable
    /// formats across HTTP upload, Tauri drop, and future WASM).
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] if the document cannot be recognized
    /// or has no playable rounds.
    pub fn open_bytes(
        &self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        let kind = identify(bytes)?;
        let (prepared, temp_archive) = if kind == DocumentKind::Mcfr {
            let mut temp = NamedTempFile::new()
                .map_err(|err| Error::failed(format!("cannot stage uploaded mcfr: {err}")))?;
            std::io::Write::write_all(&mut temp, bytes)
                .map_err(|err| Error::failed(format!("cannot write uploaded mcfr: {err}")))?;
            let prepared = prepare_session(kind, temp.path(), &[], seed, None)?;
            (prepared, Some(temp))
        } else {
            let prepared = prepare_session(kind, Path::new(name), bytes, seed, None)?;
            (prepared, None)
        };
        Ok(self.insert_session(kind, name.to_owned(), prepared, temp_archive))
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
        let prepared = prepare_session(kind, path, &bytes, seed, None)?;
        Ok(self.insert_session(kind, source_label, prepared, None))
    }

    fn insert_session(
        &self,
        kind: DocumentKind,
        source_label: String,
        prepared: PreparedSession,
        temp_archive: Option<NamedTempFile>,
    ) -> SessionSummary {
        let id = format!("s{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let specs: Vec<Arc<RoundSpec>> = prepared.specs.into_iter().map(Arc::new).collect();
        let mut slots = Vec::with_capacity(specs.len());
        let mut to_queue = Vec::new();
        for (index, spec) in specs.iter().enumerate() {
            if let Some(playback) = guard
                .timeline_cache
                .get(&(spec.key.clone(), TimelineView::Playback))
                .cloned()
            {
                slots.push(RoundSlot::Ready { playback });
            } else {
                slots.push(RoundSlot::Pending);
                to_queue.push(index);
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
            _temp_archive: temp_archive,
        };
        let summary = record.summary();

        // Evict oldest sessions when above capacity.
        while guard.session_order.len() >= guard.max_sessions {
            if let Some(evicted) = guard.session_order.pop_front() {
                guard.sessions.remove(&evicted);
            }
        }
        guard.sessions.insert(id.clone(), record);
        guard.session_order.push_back(id.clone());

        // Queue round 0 with priority and remaining rounds for background prefetch.
        if let Some((&first, rest)) = to_queue.split_first() {
            guard.priority_queue.push_back((id.clone(), first));
            for &idx in rest {
                guard.prefetch_queue.push_back((id.clone(), idx));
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
        guard
            .session_order
            .iter()
            .rev()
            .filter_map(|id| guard.sessions.get(id).map(SessionRecord::summary))
            .collect()
    }

    /// Returns metadata and per-round readiness for one open session.
    #[must_use]
    pub fn session_summary(&self, session_id: &str) -> Option<SessionSummary> {
        let (lock, _) = &*self.inner;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sessions.get(session_id).map(SessionRecord::summary)
    }

    /// Closes an open session, removing it from active state.
    #[must_use]
    pub fn close_session(&self, session_id: &str) -> bool {
        let (lock, cv) = &*self.inner;
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = guard.sessions.remove(session_id).is_some();
        if removed {
            guard.session_order.retain(|id| id != session_id);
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
            let Some(session) = guard.sessions.get(session_id) else {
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
            let Some(session) = guard.sessions.get(session_id) else {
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
        guard.insert_cached_timeline((key, TimelineView::Full), Arc::clone(&cached));
        Ok(cached)
    }
}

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
                guard.insert_cached_timeline((key, TimelineView::Playback), Arc::clone(&playback));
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

fn compute_cached_round(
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

fn encode_round_payload_json(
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
