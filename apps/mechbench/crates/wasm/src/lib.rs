//! WebAssembly battle engine wrapper (`mechbench-wasm`) for pure static web
//! deployments (e.g., GitHub Pages).
//!
//! Runs inside a Dedicated Web Worker with zero local HTTP ports or OS
//! filesystem access, delegating all session state, pre-serialized timeline
//! caching, and round computation to `mechbench-core` (`default-features = false`).

use std::{collections::BTreeMap, sync::Arc};

use mechbench_core::session::{SessionStore, SessionSummary, TimelineView};
use mechcore_engine::{Error, MechEngine, Result, assets::LoadedAssets};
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
    assets_json: Option<String>,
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
            assets_json: None,
        }
    }

    fn from_pack_json(
        manifest_json: Option<&str>,
        catalog_json: &str,
        aliases_json: Option<&str>,
        behaviors_json: Option<&str>,
    ) -> Result<Self> {
        let engine = Arc::new(MechEngine::from_pack_json_with_behaviors(
            manifest_json,
            catalog_json,
            aliases_json,
            behaviors_json,
        )?);
        Ok(Self::from_engine(engine))
    }

    fn from_pack_bytes(base_bytes: &[u8], overlay_bundle: Option<&[u8]>) -> Result<Self> {
        let overlays = decode_overlay_bundle(overlay_bundle)?;
        let engine = Arc::new(MechEngine::from_pack_bytes(base_bytes, &overlays)?);
        let assets_json =
            match engine.export_assets_json()? {
                Some(exported) => Some(serde_json::to_string(&exported).map_err(|err| {
                    Error::failed(format!("failed to serialize pack assets: {err}"))
                })?),
                None => None,
            };
        let mut wb = Self::from_engine(engine);
        wb.assets_json = assets_json;
        Ok(wb)
    }

    fn load_assets_json(
        &mut self,
        manifest_dir_rel: &str,
        manifest_json: &str,
        i18n_files_json: &str,
    ) -> Result<&str> {
        let i18n_files: BTreeMap<String, String> = serde_json::from_str(i18n_files_json)
            .map_err(|err| Error::refused(format!("invalid i18n files map JSON: {err}")))?;
        let pack_id = self.engine.pack_info().id;
        let loaded =
            LoadedAssets::from_json(&pack_id, manifest_dir_rel, manifest_json, &i18n_files)
                .map_err(Error::refused)?;
        let exported = MechEngine::serialize_loaded_assets_json(&loaded)?;
        let serialized = serde_json::to_string(&exported)
            .map_err(|err| Error::failed(format!("failed to serialize pack assets: {err}")))?;
        self.engine = Arc::new((*self.engine).clone().with_loaded_assets(loaded));
        self.assets_json = Some(serialized);
        Ok(self.assets_json.as_deref().unwrap_or("null"))
    }

    fn assets_json(&self) -> &str {
        self.assets_json.as_deref().unwrap_or("null")
    }

    fn read_pack_asset(&self, pack_id: &str, rel_path: &str) -> Result<Vec<u8>> {
        self.engine.read_asset_bytes(pack_id, rel_path)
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

fn decode_overlay_bundle(bundle: Option<&[u8]>) -> Result<Vec<&[u8]>> {
    let Some(mut rest) = bundle else {
        return Ok(Vec::new());
    };
    let mut slices = Vec::new();
    while !rest.is_empty() {
        if rest.len() < 4 {
            return Err(Error::usage("truncated overlay bundle length prefix"));
        }
        let len = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        rest = &rest[4..];
        if rest.len() < len {
            return Err(Error::usage("truncated overlay bundle payload"));
        }
        let (chunk, tail) = rest.split_at(len);
        slices.push(chunk);
        rest = tail;
    }
    Ok(slices)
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
        behaviors_json: Option<String>,
    ) -> std::result::Result<Self, JsValue> {
        let inner = WasmWorkbench::from_pack_json(
            manifest_json.as_deref(),
            catalog_json,
            aliases_json.as_deref(),
            behaviors_json.as_deref(),
        )
        .map_err(|err| encode_js_error(&err))?;
        Ok(Self { inner })
    }

    /// Creates a new in-memory WASM workbench engine directly from `.mpack`
    /// archive bytes (`base_bytes` plus an optional length-prefixed bundle of
    /// overlay `.mpack` archives), automatically validating and caching any
    /// declared `assets_manifest` and `behaviors_v1` FSM machines.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string if any archive,
    /// catalog shard, asset manifest, or behavior FSM fails validation.
    #[wasm_bindgen(js_name = fromPackBytes)]
    #[allow(clippy::needless_pass_by_value)]
    pub fn from_pack_bytes(
        base_bytes: &[u8],
        overlay_bundle: Option<Vec<u8>>,
    ) -> std::result::Result<Self, JsValue> {
        let inner = WasmWorkbench::from_pack_bytes(base_bytes, overlay_bundle.as_deref())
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

    /// Parses, rebases, and strictly validates an in-memory `assets/manifest.json`
    /// and its locale JSON files map (`{ "<locale>": "<json string>" }`),
    /// returning the normalized `{ "manifest", "i18n" }` JSON payload.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string if validation fails.
    #[wasm_bindgen(js_name = loadAssetsJson)]
    pub fn load_assets_json(
        &mut self,
        manifest_dir_rel: &str,
        manifest_json: &str,
        i18n_files_json: &str,
    ) -> std::result::Result<String, JsValue> {
        self.inner
            .load_assets_json(manifest_dir_rel, manifest_json, i18n_files_json)
            .map(ToOwned::to_owned)
            .map_err(|err| encode_js_error(&err))
    }

    /// Returns the loaded pack's validated `{ "manifest", "i18n" }` JSON string,
    /// or `"null"` when no assets were loaded.
    #[wasm_bindgen(js_name = getAssetsJson)]
    #[must_use]
    pub fn get_assets_json(&self) -> String {
        self.inner.assets_json().to_owned()
    }

    /// Reads the raw bytes of a declared asset file `(pack_id, rel_path)` from
    /// an in-memory `.mpack` archive stack.
    ///
    /// # Errors
    ///
    /// Returns a JSON-encoded [`mechcore_engine::Error`] string if the asset
    /// is undeclared, unsafe, or backed by no readable archive.
    #[wasm_bindgen(js_name = readPackAsset)]
    pub fn read_pack_asset(
        &self,
        pack_id: &str,
        rel_path: &str,
    ) -> std::result::Result<Vec<u8>, JsValue> {
        self.inner
            .read_pack_asset(pack_id, rel_path)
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
        let behaviors_json = (!pack.behaviors.is_empty())
            .then(|| serde_json::to_string(pack.behaviors.as_ref()).unwrap());
        WasmWorkbench::from_pack_json(
            Some(&manifest_json),
            &catalog_json,
            Some(&aliases_json),
            behaviors_json.as_deref(),
        )
        .expect("wasm workbench loads from pack json")
    }

    #[test]
    fn wasm_workbench_opens_simulates_and_caches_layout_round() {
        let mut wb = pack_workbench("reference");
        let expected_build = wb.engine.game_build().to_owned();
        let cat: Value = serde_json::from_str(wb.catalog_json().unwrap()).unwrap();
        assert_eq!(cat["build"], expected_build);

        let layout = br"
kind: layout
round: 1
seed: 4242
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -120}}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -120}}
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

    #[test]
    fn wasm_workbench_validates_and_exports_in_memory_assets() {
        let mut wb = pack_workbench("reference");
        assert_eq!(wb.assets_json(), "null");

        let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs/reference");
        let manifest_json = std::fs::read_to_string(ref_dir.join("assets/manifest.json")).unwrap();
        let mut i18n_map = BTreeMap::new();
        i18n_map.insert(
            "en".to_owned(),
            std::fs::read_to_string(ref_dir.join("assets/i18n/en.json")).unwrap(),
        );
        i18n_map.insert(
            "zh".to_owned(),
            std::fs::read_to_string(ref_dir.join("assets/i18n/zh.json")).unwrap(),
        );
        let i18n_json = serde_json::to_string(&i18n_map).unwrap();

        let exported: Value = serde_json::from_str(
            wb.load_assets_json("assets", &manifest_json, &i18n_json)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(exported["manifest"]["schema_version"], 1);
        assert_eq!(exported["i18n"]["zh"]["units"]["sniper"]["name"], "狙击手");
        assert_eq!(exported["manifest"]["i18n"]["en"]["pack_id"], "reference");
        assert_eq!(
            exported["manifest"]["i18n"]["en"]["path"],
            "assets/i18n/en.json"
        );

        let err = wb
            .load_assets_json("assets", r#"{"schema_version":99}"#, "{}")
            .unwrap_err();
        assert_eq!(err.kind(), mechcore_engine::ErrorKind::Refused);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn wasm_workbench_loads_mpack_bytes_and_executes_custom_fsm_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs/reference");
        let base_mpack = tmp.path().join("reference.mpack");
        mechcore_engine::bundle_pack_dir(&ref_dir, &base_mpack, true).unwrap();
        let base_bytes = std::fs::read(&base_mpack).unwrap();

        // Build a custom ModPack behaviors_v1 overlay giving `brawler` a 3-charge
        // -60% Aegis shield that flips into Berserk (+80% speed, +60% damage)
        // once HP drops to <= 50% (Q32.32: 0.5 = 2_147_483_648).
        let overlay_dir = tmp.path().join("aegis-berserk-overlay");
        std::fs::create_dir_all(&overlay_dir).unwrap();
        std::fs::write(
            overlay_dir.join("pack.json"),
            r#"{
                "schema_version": 1,
                "kind": "overlay",
                "id": "aegis-berserk-fsm",
                "version": "1.0.0",
                "extends": "reference",
                "capabilities": ["builtin_v1", "behaviors_v1"],
                "behaviors": "behaviors.json"
            }"#,
        )
        .unwrap();
        std::fs::write(
            overlay_dir.join("behaviors.json"),
            r#"{
                "schema_version": 1,
                "machines": [
                    {
                        "id": "brawler_aegis_berserk",
                        "bind": { "kind": "unit", "unit": "brawler" },
                        "phase": "none",
                        "vars": { "charges": 3 },
                        "initial": "ready",
                        "states": [
                            { "name": "ready" },
                            {
                                "name": "aegis",
                                "overlays": [
                                    { "channel": "unit", "stat": "amplify_damage", "mode": "rate", "value": -2576980378 }
                                ]
                            },
                            { "name": "normal" },
                            {
                                "name": "berserk",
                                "overlays": [
                                    { "channel": "unit", "stat": "move_speed", "mode": "rate", "value": 3435973837 },
                                    { "channel": "skill", "stat": "damage", "mode": "rate", "value": 2576980378 }
                                ]
                            }
                        ],
                        "transitions": [
                            {
                                "on": "fight_start",
                                "from": ["ready"],
                                "guard": { "op": "not_travelling" },
                                "to": "aegis",
                                "actions": [{ "op": "set_var", "var": "charges", "value": 3 }]
                            },
                            {
                                "on": "damaged",
                                "from": ["aegis"],
                                "guard": { "op": "damage_gt_zero" },
                                "actions": [{ "op": "sub_var", "var": "charges", "value": 1 }],
                                "stop": false
                            },
                            {
                                "on": "damaged",
                                "from": ["aegis"],
                                "guard": { "op": "var_cmp", "var": "charges", "cmp": "le", "rhs": 0 },
                                "to": "normal"
                            },
                            {
                                "on": "damaged",
                                "from": ["aegis", "normal"],
                                "guard": { "op": "life_ratio_le", "ratio_q32": 2147483648 },
                                "to": "berserk"
                            }
                        ]
                    }
                ]
            }"#,
        )
        .unwrap();
        let overlay_mpack = tmp.path().join("aegis-berserk.mpack");
        mechcore_engine::bundle_pack_dir(&overlay_dir, &overlay_mpack, true).unwrap();
        let overlay_bytes = std::fs::read(&overlay_mpack).unwrap();

        let mut bundle = Vec::with_capacity(4 + overlay_bytes.len());
        bundle.extend_from_slice(&u32::try_from(overlay_bytes.len()).unwrap().to_le_bytes());
        bundle.extend_from_slice(&overlay_bytes);

        let layout = br"
kind: layout
round: 1
seed: 77
blue:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -55}}
red:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -150}}
  - {name: sniper, index: 1, position: {x: 30, y: -150}}
";

        // 1. Baseline `.mpack` (no FSM overlay): verify assets auto-load and read_pack_asset works!
        let mut base_wb = WasmWorkbench::from_pack_bytes(&base_bytes, None).unwrap();
        assert_eq!(
            base_wb.engine.pack_info().behavior_machines,
            Vec::<String>::new()
        );
        assert_ne!(base_wb.assets_json(), "null");
        let en_bytes = base_wb
            .read_pack_asset("reference", "assets/i18n/en.json")
            .expect("read declared asset straight from in-memory .mpack");
        assert!(String::from_utf8(en_bytes).unwrap().contains("Sniper"));
        assert!(base_wb.read_pack_asset("reference", "pack.json").is_err());
        let base_sess = base_wb.open_bytes("duel.yaml", layout, None).unwrap();
        let base_tl: Value = serde_json::from_slice(
            &base_wb
                .get_round_timeline_json(&base_sess.id, 0, TimelineView::Playback)
                .unwrap(),
        )
        .unwrap();

        // 2. `.mpack` + custom FSM overlay: fingerprint changes, FSM is advertised,
        //    and the brawler survives longer / alters combat outcome!
        let mut mod_wb = WasmWorkbench::from_pack_bytes(&base_bytes, Some(&bundle)).unwrap();
        assert_eq!(
            mod_wb.engine.pack_info().behavior_machines,
            vec!["brawler_aegis_berserk"]
        );
        assert_ne!(
            base_wb.engine.pack_info().fingerprint,
            mod_wb.engine.pack_info().fingerprint
        );
        let mod_sess = mod_wb.open_bytes("duel.yaml", layout, None).unwrap();
        let mod_tl: Value = serde_json::from_slice(
            &mod_wb
                .get_round_timeline_json(&mod_sess.id, 0, TimelineView::Playback)
                .unwrap(),
        )
        .unwrap();
        assert_ne!(
            base_tl["timeline"]["ticks"], mod_tl["timeline"]["ticks"],
            "custom ModPack FSM must visibly alter the battle timeline"
        );
    }
}
