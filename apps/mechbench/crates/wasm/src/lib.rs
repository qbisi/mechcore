//! WebAssembly battle engine wrapper (`mechbench-wasm`) for pure static web
//! deployments (e.g., GitHub Pages).
//!
//! Runs inside a Dedicated Web Worker with zero local HTTP ports or OS
//! filesystem access, exposing the exact same session, timeline, and stateless
//! engine RPC contract as `mechbench-core`.

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::atomic::AtomicBool,
};

use mechcore_document::r#match::{Action, MatchFormat, TurnActions};
use mechcore_engine::{
    ActActions, AdvanceOptions, ComputedRound, DocumentKind, Error, PreparedSession, Result,
    RoundSpec, Side, StateContext, TimelineEventPayload, catalog, compute_round, identify,
    prepare_session, preview_layout, timeline_from_recording,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

const MAX_SESSIONS: usize = 8;
const MAX_TIMELINE_CACHE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TimelineView {
    Playback,
    Full,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum RoundStatusKind {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
struct RoundSummary {
    index: usize,
    round: i32,
    key: String,
    status: RoundStatusKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    ticks: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct SessionSummary {
    id: String,
    title: String,
    kind: &'static str,
    producer: &'static str,
    source_label: String,
    single_round: bool,
    warnings: Vec<String>,
    rounds: Vec<RoundSummary>,
}

#[derive(Clone)]
struct CachedRoundJson {
    round: i32,
    producer: &'static str,
    ticks: u32,
    seed: Option<i32>,
    seed_source: Option<&'static str>,
    warnings: Vec<String>,
    timeline_json: Vec<u8>,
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
    Ready {
        ticks: u32,
        seed: Option<i32>,
        seed_source: Option<&'static str>,
        warnings: Vec<String>,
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
    specs: Vec<RoundSpec>,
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
                RoundSlot::Ready {
                    ticks,
                    seed,
                    seed_source,
                    warnings,
                } => RoundSummary {
                    index,
                    round: spec.round,
                    key: spec.key.clone(),
                    status: RoundStatusKind::Ready,
                    ticks: Some(*ticks),
                    seed: *seed,
                    seed_source: *seed_source,
                    error: None,
                    warnings: warnings.clone(),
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

#[derive(Debug, Deserialize)]
struct ActRequest {
    state: Value,
    #[serde(default)]
    blue: Option<Vec<Value>>,
    #[serde(default)]
    red: Option<Vec<Value>>,
}

#[derive(Debug, Deserialize)]
struct AdvanceRequest {
    state: Value,
    #[serde(default)]
    blue: Vec<Value>,
    #[serde(default)]
    red: Vec<Value>,
    #[serde(default)]
    seed: Option<i32>,
    #[serde(default)]
    capture_timeline: bool,
}

/// Pure-Rust single-threaded workbench state backing [`MechbenchWasmEngine`].
struct WasmWorkbench {
    next_id: u64,
    sessions: HashMap<String, SessionRecord>,
    session_order: VecDeque<String>,
    timeline_cache: HashMap<(String, TimelineView), CachedRoundJson>,
    cache_order: VecDeque<(String, TimelineView)>,
    cache_bytes: usize,
    catalog_json: Option<String>,
}

impl WasmWorkbench {
    fn new() -> Self {
        Self {
            next_id: 1,
            sessions: HashMap::new(),
            session_order: VecDeque::new(),
            timeline_cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            catalog_json: None,
        }
    }

    fn catalog_json(&mut self) -> Result<&str> {
        if self.catalog_json.is_none() {
            let exported = catalog::export_json(None)?;
            let serialized = serde_json::to_string(&exported)
                .map_err(|err| Error::failed(format!("failed to serialize catalog: {err}")))?;
            self.catalog_json = Some(serialized);
        }
        Ok(self.catalog_json.as_deref().unwrap_or("{}"))
    }

    fn open_bytes(
        &mut self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        let kind = identify(bytes)?;
        let prepared = prepare_session(kind, Path::new(name), bytes, seed, None)?;
        Ok(self.insert_session(kind, name.to_owned(), prepared))
    }

    fn insert_session(
        &mut self,
        kind: DocumentKind,
        source_label: String,
        prepared: PreparedSession,
    ) -> SessionSummary {
        let id = format!("w{}", self.next_id);
        self.next_id = self.next_id.saturating_add(1);

        let slots = prepared
            .specs
            .iter()
            .map(|spec| {
                if let Some(cached) = self
                    .timeline_cache
                    .get(&(spec.key.clone(), TimelineView::Playback))
                {
                    RoundSlot::Ready {
                        ticks: cached.ticks,
                        seed: cached.seed,
                        seed_source: cached.seed_source,
                        warnings: cached.warnings.clone(),
                    }
                } else {
                    RoundSlot::Pending
                }
            })
            .collect();

        let record = SessionRecord {
            id: id.clone(),
            kind: kind.name(),
            title: prepared.title,
            producer: prepared.producer,
            single_round: prepared.single_round,
            warnings: prepared.warnings,
            source_label,
            specs: prepared.specs,
            slots,
        };
        let summary = record.summary();

        while self.session_order.len() >= MAX_SESSIONS {
            if let Some(evicted) = self.session_order.pop_front() {
                self.sessions.remove(&evicted);
            }
        }
        self.sessions.insert(id.clone(), record);
        self.session_order.push_back(id);
        summary
    }

    fn list_sessions(&self) -> Vec<SessionSummary> {
        self.session_order
            .iter()
            .rev()
            .filter_map(|id| self.sessions.get(id).map(SessionRecord::summary))
            .collect()
    }

    fn session_summary(&self, session_id: &str) -> Result<SessionSummary> {
        self.sessions
            .get(session_id)
            .map(SessionRecord::summary)
            .ok_or_else(|| Error::refused(format!("session {session_id:?} does not exist")))
    }

    fn close_session(&mut self, session_id: &str) -> bool {
        let removed = self.sessions.remove(session_id).is_some();
        if removed {
            self.session_order.retain(|id| id != session_id);
        }
        removed
    }

    fn insert_cached(&mut self, key: (String, TimelineView), entry: CachedRoundJson) {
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

    fn get_round_timeline_json(
        &mut self,
        session_id: &str,
        index: usize,
        view: TimelineView,
    ) -> Result<Vec<u8>> {
        let (cache_key, round) = {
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
            ((spec.key.clone(), view), spec.round)
        };

        if let Some(cached) = self.timeline_cache.get(&cache_key) {
            if view == TimelineView::Playback
                && let Some(session) = self.sessions.get_mut(session_id)
                && index < session.slots.len()
            {
                session.slots[index] = RoundSlot::Ready {
                    ticks: cached.ticks,
                    seed: cached.seed,
                    seed_source: cached.seed_source,
                    warnings: cached.warnings.clone(),
                };
            }
            return encode_round_payload_json(session_id, index, cached);
        }

        let computed = {
            let session = self
                .sessions
                .get(session_id)
                .ok_or_else(|| Error::refused(format!("session {session_id:?} does not exist")))?;
            compute_cached_round(round, &session.specs[index], view)
        };

        match computed {
            Ok(cached) => {
                if view == TimelineView::Playback
                    && let Some(session) = self.sessions.get_mut(session_id)
                    && index < session.slots.len()
                {
                    session.slots[index] = RoundSlot::Ready {
                        ticks: cached.ticks,
                        seed: cached.seed,
                        seed_source: cached.seed_source,
                        warnings: cached.warnings.clone(),
                    };
                }
                let encoded = encode_round_payload_json(session_id, index, &cached)?;
                self.insert_cached(cache_key, cached);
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

    fn act_json(req_json: &str) -> Result<String> {
        let req: ActRequest = serde_json::from_str(req_json)
            .map_err(|err| Error::usage(format!("invalid act request JSON: {err}")))?;
        let cancel = AtomicBool::new(false);
        let ctx = StateContext::from_json_state(&req.state)?;
        let blue_actions = parse_optional_actions(&ctx, Side::Blue, req.blue.as_deref())?;
        let red_actions = parse_optional_actions(&ctx, Side::Red, req.red.as_deref())?;
        let acted = ctx.act(
            ActActions {
                blue: blue_actions.as_deref(),
                red: red_actions.as_deref(),
            },
            &cancel,
        )?;
        let state_json = acted
            .state
            .to_json_value(MatchFormat::Expanded, true)
            .map_err(Error::failed)?;
        serde_json::to_string(&json!({
            "state": state_json,
            "warnings": acted.warnings,
            "either_conceded": acted.either_conceded,
        }))
        .map_err(|err| Error::failed(format!("failed to serialize act result: {err}")))
    }

    fn preview_layout_json(layout_json: &str) -> Result<String> {
        let layout =
            mechcore_document::parse_yaml(layout_json.as_bytes()).map_err(Error::refused)?;
        let cancel = AtomicBool::new(false);
        let preview = preview_layout(layout, &cancel)?;
        serde_json::to_string(&preview)
            .map_err(|err| Error::failed(format!("failed to serialize preview: {err}")))
    }

    fn advance_json(req_json: &str) -> Result<String> {
        let req: AdvanceRequest = serde_json::from_str(req_json)
            .map_err(|err| Error::usage(format!("invalid advance request JSON: {err}")))?;
        let cancel = AtomicBool::new(false);
        let ctx = StateContext::from_json_state(&req.state)?;
        let (blue, _, _) = ctx.validate_raw_side_actions(Side::Blue, &req.blue)?;
        let (red, _, _) = ctx.validate_raw_side_actions(Side::Red, &req.red)?;
        let advanced = ctx.advance(
            &TurnActions { blue, red },
            AdvanceOptions {
                seed: req.seed,
                capture_recording: req.capture_timeline,
            },
            &cancel,
        )?;
        let next_state = advanced
            .next_state
            .as_ref()
            .map(|st| st.to_json_value(MatchFormat::Expanded, true))
            .transpose()
            .map_err(Error::failed)?;
        let fight = advanced
            .fight
            .map(|f| mechcore_document::fight::to_json_value(f, MatchFormat::Expanded))
            .transpose()
            .map_err(Error::failed)?;
        let timeline = advanced
            .recording
            .as_ref()
            .map(|rec| timeline_from_recording(rec, None))
            .transpose()?
            .map(|(tl, _)| tl);
        serde_json::to_string(&json!({
            "round": advanced.round,
            "next_state": next_state,
            "fight": fight,
            "result": advanced.result,
            "warnings": advanced.warnings,
            "timeline": timeline,
        }))
        .map_err(|err| Error::failed(format!("failed to serialize advance result: {err}")))
    }
}

fn parse_optional_actions(
    ctx: &StateContext,
    side: Side,
    raw: Option<&[Value]>,
) -> Result<Option<Vec<Action>>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let (actions, _, _) = ctx.validate_raw_side_actions(side, raw)?;
    Ok(Some(actions))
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
        // Keep `Unit.buffs` (`BuffSpan[]`) intact while omitting high-frequency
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
        timeline_json,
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

fn encode_js_error(err: &Error) -> JsValue {
    let mut obj = json!({
        "kind": err.kind().name(),
        "reason": err.reason(),
    });
    if !err.sites().is_empty() {
        obj["sites"] = json!(err.sites());
    }
    if let Some(details) = err.details() {
        obj["details"] = details.clone();
    }
    JsValue::from_str(&obj.to_string())
}

fn to_json_string<T: Serialize>(value: &T) -> std::result::Result<String, JsValue> {
    serde_json::to_string(value)
        .map_err(|err| encode_js_error(&Error::failed(format!("serialization failed: {err}"))))
}

/// JavaScript-facing WebAssembly engine instance hosted inside a Web Worker.
#[wasm_bindgen]
pub struct MechbenchWasmEngine {
    inner: WasmWorkbench,
}

#[wasm_bindgen]
impl MechbenchWasmEngine {
    /// Creates a new in-memory WASM workbench engine.
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: WasmWorkbench::new(),
        }
    }

    /// Returns the embedded active `GAME_VERSION` build string.
    #[wasm_bindgen(js_name = gameBuild)]
    #[must_use]
    pub fn game_build(&self) -> String {
        catalog::game_build().to_owned()
    }

    /// Exports the active `GAME_VERSION` lossless catalog as a JSON string.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string on failure.
    #[wasm_bindgen(js_name = getCatalogJson)]
    pub fn get_catalog_json(&mut self) -> std::result::Result<String, JsValue> {
        self.inner
            .catalog_json()
            .map(ToOwned::to_owned)
            .map_err(|err| encode_js_error(&err))
    }

    /// Lists all active sessions as a JSON string (`SessionSummary[]`).
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded error string if serialization fails.
    #[wasm_bindgen(js_name = listSessionsJson)]
    pub fn list_sessions_json(&self) -> std::result::Result<String, JsValue> {
        to_json_string(&self.inner.list_sessions())
    }

    /// Opens a playable document (`layout`, `fight`, `match`, or `grbr`) from
    /// raw bytes and returns its JSON-encoded `SessionSummary`.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string on recognition
    /// or preparation failure.
    #[wasm_bindgen(js_name = openBytesJson)]
    pub fn open_bytes_json(
        &mut self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> std::result::Result<String, JsValue> {
        let summary = self
            .inner
            .open_bytes(name, bytes, seed)
            .map_err(|err| encode_js_error(&err))?;
        to_json_string(&summary)
    }

    /// Returns one open session's JSON-encoded `SessionSummary`.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded `refused` error if the session does not exist.
    #[wasm_bindgen(js_name = getSessionJson)]
    pub fn get_session_json(&self, session_id: &str) -> std::result::Result<String, JsValue> {
        let summary = self
            .inner
            .session_summary(session_id)
            .map_err(|err| encode_js_error(&err))?;
        to_json_string(&summary)
    }

    /// Closes an open session, returning whether it existed.
    #[wasm_bindgen(js_name = closeSession)]
    pub fn close_session(&mut self, session_id: &str) -> bool {
        self.inner.close_session(session_id)
    }

    /// Computes (or retrieves from cache) one round's pre-serialized JSON
    /// envelope bytes (`Uint8Array`), suitable for zero-copy Worker transfer.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string if the session
    /// or round is missing or simulation fails.
    #[wasm_bindgen(js_name = getRoundTimelineBytes)]
    pub fn get_round_timeline_bytes(
        &mut self,
        session_id: &str,
        index: usize,
        full: bool,
    ) -> std::result::Result<Vec<u8>, JsValue> {
        let view = if full {
            TimelineView::Full
        } else {
            TimelineView::Playback
        };
        self.inner
            .get_round_timeline_json(session_id, index, view)
            .map_err(|err| encode_js_error(&err))
    }

    /// Statelessly validates and applies deployment actions onto a round state.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string on failure.
    #[wasm_bindgen(js_name = engineActJson)]
    pub fn engine_act_json(&self, req_json: &str) -> std::result::Result<String, JsValue> {
        WasmWorkbench::act_json(req_json).map_err(|err| encode_js_error(&err))
    }

    /// Runs a zero-tick deployment preview on a layout JSON/YAML string.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string on failure.
    #[wasm_bindgen(js_name = enginePreviewJson)]
    pub fn engine_preview_json(&self, layout_json: &str) -> std::result::Result<String, JsValue> {
        WasmWorkbench::preview_layout_json(layout_json).map_err(|err| encode_js_error(&err))
    }

    /// Statelessly advances one round from a round-opening state JSON string.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string on failure.
    #[wasm_bindgen(js_name = engineAdvanceJson)]
    pub fn engine_advance_json(&self, req_json: &str) -> std::result::Result<String, JsValue> {
        WasmWorkbench::advance_json(req_json).map_err(|err| encode_js_error(&err))
    }
}

impl Default for MechbenchWasmEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_workbench_opens_simulates_and_caches_layout_round() {
        let mut wb = WasmWorkbench::new();
        let cat: Value = serde_json::from_str(wb.catalog_json().unwrap()).unwrap();
        assert_eq!(cat["build"], catalog::game_build());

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
        let summary = wb.open_bytes("demo.yaml", layout, None).unwrap();
        assert_eq!(summary.kind, "layout");
        assert_eq!(summary.rounds.len(), 1);
        assert!(matches!(summary.rounds[0].status, RoundStatusKind::Pending));

        let raw = wb
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["round"], 1);
        assert!(payload["timeline"]["ticks"].as_u64().unwrap() > 0);
        assert!(
            payload["timeline"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["kind"] != "buff_applied" && e["kind"] != "buff_removed")
        );

        let updated = wb.session_summary(&summary.id).unwrap();
        assert!(matches!(updated.rounds[0].status, RoundStatusKind::Ready));

        // Second call serves from cache with identical bytes.
        let cached = wb
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        assert_eq!(cached, raw);
        assert!(wb.close_session(&summary.id));
        assert!(wb.list_sessions().is_empty());
    }

    #[test]
    fn wasm_workbench_refuses_mcfr_recordings() {
        let mut wb = WasmWorkbench::new();
        let err = wb
            .open_bytes("fight.mcfr", b"PK\x03\x04fake", None)
            .unwrap_err();
        assert_eq!(err.kind(), mechcore_engine::ErrorKind::Refused);
    }
}
