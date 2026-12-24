//! WebAssembly battle engine wrapper (`mechbench-wasm`) for pure static web
//! deployments (e.g., GitHub Pages).
//!
//! Runs inside a Dedicated Web Worker with zero local HTTP ports or OS
//! filesystem access, delegating all session state, pre-serialized timeline
//! caching, and round computation to `mechbench-core` (`default-features = false`).

use std::sync::Arc;

use mechbench_core::session::{SessionStore, SessionSummary, TimelineView};
use mechcore_engine::{Error, MechEngine, Result};
use serde::Serialize;
use serde_json::json;
use wasm_bindgen::prelude::*;

const MAX_SESSIONS: usize = 8;
const MAX_TIMELINE_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// Pure-Rust single-threaded workbench state backing [`MechbenchWasmEngine`].
struct WasmWorkbench {
    engine: Arc<MechEngine>,
    sessions: SessionStore,
    catalog_json: Option<String>,
}

impl WasmWorkbench {
    fn from_engine(engine: Arc<MechEngine>) -> Self {
        let sessions = SessionStore::new(
            Arc::clone(&engine),
            "w",
            MAX_SESSIONS,
            MAX_TIMELINE_CACHE_BYTES,
        );
        Self {
            engine,
            sessions,
            catalog_json: None,
        }
    }

    fn from_pack_json(
        manifest_json: Option<&str>,
        catalog_json: &str,
        aliases_json: Option<&str>,
    ) -> Result<Self> {
        let engine = Arc::new(MechEngine::from_pack_json(
            manifest_json,
            catalog_json,
            aliases_json,
        )?);
        Ok(Self::from_engine(engine))
    }

    fn embedded() -> Result<Self> {
        let engine = Arc::new(MechEngine::embedded()?);
        Ok(Self::from_engine(engine))
    }

    fn catalog_json(&mut self) -> Result<&str> {
        if self.catalog_json.is_none() {
            let exported = self.engine.export_catalog_json(None)?;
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
    /// Transitional constructor creating an in-memory WASM workbench engine
    /// from the embedded catalog. Prefer [`Self::from_pack_json`] for runtime
    /// `ModPack` loading.
    ///
    /// # Panics
    ///
    /// Panics if the transitional embedded catalog fails to initialize.
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: WasmWorkbench::embedded().expect("embedded catalog loads"),
        }
    }

    /// Creates a new in-memory WASM workbench engine from runtime `ModPack`
    /// JSON strings (`pack.json`, assembled `BuildCatalog` JSON, and optional
    /// `aliases.json`).
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string if any JSON
    /// payload fails validation.
    #[wasm_bindgen(js_name = fromPackJson)]
    #[allow(clippy::needless_pass_by_value)]
    pub fn from_pack_json(
        manifest_json: Option<String>,
        catalog_json: &str,
        aliases_json: Option<String>,
    ) -> std::result::Result<Self, JsValue> {
        let inner = WasmWorkbench::from_pack_json(
            manifest_json.as_deref(),
            catalog_json,
            aliases_json.as_deref(),
        )
        .map_err(|err| encode_js_error(&err))?;
        Ok(Self { inner })
    }

    /// Returns the loaded pack's effective `game_build` string.
    #[wasm_bindgen(js_name = gameBuild)]
    #[must_use]
    pub fn game_build(&self) -> String {
        self.inner.engine.game_build().to_owned()
    }

    /// Returns the loaded pack's metadata (`id`, `version`, `compat_build`,
    /// `fingerprint`) as a JSON string.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded error string if serialization fails.
    #[wasm_bindgen(js_name = packInfoJson)]
    pub fn pack_info_json(&self) -> std::result::Result<String, JsValue> {
        to_json_string(&self.inner.engine.pack_info())
    }

    /// Exports the loaded pack's lossless catalog as a JSON string.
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
    use mechcore_engine::ModPack;
    use serde_json::Value;
    use std::path::Path;

    fn pack_workbench(name: &str) -> WasmWorkbench {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../packs")
            .join(name);
        let pack = ModPack::load_dir(&dir).expect("pack loads");
        let manifest_json = serde_json::to_string(&pack.manifest).unwrap();
        let catalog_json = serde_json::to_string(pack.catalog.as_ref()).unwrap();
        let aliases_json = serde_json::to_string(&pack.aliases).unwrap();
        WasmWorkbench::from_pack_json(Some(&manifest_json), &catalog_json, Some(&aliases_json))
            .expect("wasm workbench loads from pack json")
    }

    #[test]
    fn wasm_workbench_opens_simulates_and_caches_layout_round() {
        let mut wb = pack_workbench("mechabellum");
        let expected_build = wb.engine.game_build().to_owned();
        let cat: Value = serde_json::from_str(wb.catalog_json().unwrap()).unwrap();
        assert_eq!(cat["build"], expected_build);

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
    fn wasm_workbench_from_pack_json_runs_reference_pack() {
        let mut wb = pack_workbench("reference");
        assert_eq!(wb.engine.pack_info().id, "reference");
        assert_eq!(wb.engine.game_build(), "1.0.0");

        let layout = br"
kind: layout
round: 1
seed: 42
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
        let summary = wb.open_bytes("ref.yaml", layout, None).unwrap();
        let raw = wb
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["round"], 1);
        assert!(payload["timeline"]["ticks"].as_u64().unwrap() > 0);
    }

    #[test]
    fn wasm_workbench_refuses_mcfr_recordings() {
        let mut wb = pack_workbench("reference");
        let err = wb
            .open_bytes("fight.mcfr", b"PK\x03\x04fake", None)
            .unwrap_err();
        assert_eq!(err.kind(), mechcore_engine::ErrorKind::Refused);
    }
}
