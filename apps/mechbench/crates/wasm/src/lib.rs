//! WebAssembly battle engine wrapper (`mechbench-wasm`) for pure static web
//! deployments (e.g., GitHub Pages).
//!
//! Runs inside a Dedicated Web Worker with zero local HTTP ports or OS
//! filesystem access, delegating all session state, pre-serialized timeline
//! caching, and round computation to `mechbench-core` (`default-features = false`).

use mechbench_core::session::{SessionStore, SessionSummary, TimelineView};
use mechcore_engine::{Error, Result, catalog};
use serde::Serialize;
use serde_json::json;
use wasm_bindgen::prelude::*;

const MAX_SESSIONS: usize = 8;
const MAX_TIMELINE_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// Pure-Rust single-threaded workbench state backing [`MechbenchWasmEngine`].
struct WasmWorkbench {
    sessions: SessionStore,
    catalog_json: Option<String>,
}

impl WasmWorkbench {
    fn new() -> Self {
        Self {
            sessions: SessionStore::new("w", MAX_SESSIONS, MAX_TIMELINE_CACHE_BYTES),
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
        self.sessions.open_bytes(name, bytes, seed)
    }

    fn list_sessions(&self) -> Vec<SessionSummary> {
        self.sessions.list_sessions()
    }

    fn session_summary(&self, session_id: &str) -> Result<SessionSummary> {
        self.sessions
            .session_summary(session_id)
            .ok_or_else(|| Error::refused(format!("session {session_id:?} does not exist")))
    }

    fn close_session(&mut self, session_id: &str) -> bool {
        self.sessions.close_session(session_id)
    }

    fn get_round_timeline_json(
        &mut self,
        session_id: &str,
        index: usize,
        view: TimelineView,
    ) -> Result<Vec<u8>> {
        self.sessions
            .get_round_timeline_json(session_id, index, view)
    }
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
}

impl Default for MechbenchWasmEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechbench_core::session::RoundStatusKind;
    use serde_json::Value;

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
