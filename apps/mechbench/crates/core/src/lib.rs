//! Shared headless workbench service layer (`mechbench-core`).
//!
//! Used identically by the local HTTP backend (`mechbench-server`) and the
//! desktop Tauri wrapper (`mechbench-tauri`), keeping all session state,
//! background round simulation, library browsing, and engine RPC calls free of
//! transport dependencies.

pub mod library;
pub mod session;

use std::{
    path::Path,
    sync::{OnceLock, RwLock, atomic::AtomicBool},
};

use mechcore_document::r#match::{Action, MatchFormat, TurnActions};
use mechcore_engine::{
    ActActions, AdvanceOptions, Error, Result, Side, StateContext, catalog, preview_layout,
    timeline_from_recording,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    library::{LibraryEntry, LibraryRoot, resolve_entry, scan_roots},
    session::{SessionManager, SessionSummary, TimelineView},
};

/// Active host runtime mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostMode {
    Http,
    Tauri,
}

/// Capabilities advertised to the web frontend so UI controls degrade cleanly
/// across HTTP server, Tauri desktop, and static WASM modes.
#[derive(Clone, Debug, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct HostCapabilities {
    pub mode: HostMode,
    pub game_build: &'static str,
    pub local_library: bool,
    pub native_file_dialog: bool,
    pub external_bots: bool,
    pub multi_thread: bool,
}

/// Configuration for constructing a [`WorkbenchService`].
#[derive(Clone, Debug)]
pub struct WorkbenchConfig {
    pub mode: HostMode,
    pub library_roots: Vec<LibraryRoot>,
    pub max_sessions: usize,
}

impl Default for WorkbenchConfig {
    fn default() -> Self {
        Self {
            mode: HostMode::Http,
            library_roots: Vec::new(),
            max_sessions: 16,
        }
    }
}

/// Request payload for stateless deployment action application (`act`).
#[derive(Debug, Deserialize)]
pub struct ActRequest {
    pub state: Value,
    #[serde(default)]
    pub blue: Option<Vec<Value>>,
    #[serde(default)]
    pub red: Option<Vec<Value>>,
}

/// Request payload for stateless cross-round advancement (`advance`).
#[derive(Debug, Deserialize)]
pub struct AdvanceRequest {
    pub state: Value,
    #[serde(default)]
    pub blue: Vec<Value>,
    #[serde(default)]
    pub red: Vec<Value>,
    #[serde(default)]
    pub seed: Option<i32>,
    #[serde(default)]
    pub capture_timeline: bool,
}

/// Core transport-agnostic service shared by HTTP and Tauri hosts.
pub struct WorkbenchService {
    mode: HostMode,
    library_roots: RwLock<Vec<LibraryRoot>>,
    sessions: SessionManager,
    catalog_cache: OnceLock<Value>,
}

impl WorkbenchService {
    /// Creates a new [`WorkbenchService`] with the given configuration.
    #[must_use]
    pub fn new(config: WorkbenchConfig) -> Self {
        let sessions = SessionManager::new(config.max_sessions);
        Self {
            mode: config.mode,
            library_roots: RwLock::new(config.library_roots),
            sessions,
            catalog_cache: OnceLock::new(),
        }
    }

    /// Returns runtime capabilities for the frontend's transport/UI layer.
    #[must_use]
    pub fn capabilities(&self) -> HostCapabilities {
        let has_library = !self
            .library_roots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        HostCapabilities {
            mode: self.mode,
            game_build: catalog::game_build(),
            local_library: has_library,
            native_file_dialog: self.mode == HostMode::Tauri,
            external_bots: true,
            multi_thread: true,
        }
    }

    /// Replaces the mounted local library roots at runtime (used by desktop
    /// hosts after the user selects a replay directory via native dialog).
    pub fn set_library_roots(&self, roots: Vec<LibraryRoot>) {
        let mut guard = self
            .library_roots
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = roots;
    }

    /// Returns the active `GAME_VERSION` lossless JSON catalog (cached once).
    ///
    /// # Errors
    ///
    /// Propagates [`mechcore_engine::catalog::export_json`] errors.
    pub fn catalog_json(&self) -> Result<&Value> {
        if let Some(cached) = self.catalog_cache.get() {
            return Ok(cached);
        }
        let exported = catalog::export_json(None)?;
        Ok(self.catalog_cache.get_or_init(|| exported))
    }

    /// Scans configured local library directories for playable files matching
    /// an optional case-insensitive substring `query`.
    #[must_use]
    pub fn list_library(&self, query: Option<&str>, limit: usize) -> Vec<LibraryEntry> {
        let roots = self
            .library_roots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scan_roots(&roots, query, limit)
    }

    /// Opens an uploaded/dropped document from raw bytes.
    ///
    /// # Errors
    ///
    /// Propagates recognition and session preparation errors.
    pub fn open_bytes(
        &self,
        name: &str,
        bytes: &[u8],
        seed: Option<i32>,
    ) -> Result<SessionSummary> {
        self.sessions.open_bytes(name, bytes, seed)
    }

    /// Opens a file directly from a local path selected via a native OS file
    /// dialog (desktop hosts only; bypasses byte-copy over IPC).
    ///
    /// # Errors
    ///
    /// Propagates I/O, recognition, and session preparation errors.
    pub fn open_local_path(&self, path: &Path, seed: Option<i32>) -> Result<SessionSummary> {
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .map_or_else(|| path.display().to_string(), ToOwned::to_owned);
        self.sessions.open_path(label, path, seed)
    }

    /// Opens a file by library entry ID (`<root_label>/<relative_path>`),
    /// rejecting any path outside configured library roots.
    ///
    /// # Errors
    ///
    /// Propagates path validation, I/O, and session preparation errors.
    pub fn open_library_entry(&self, entry_id: &str, seed: Option<i32>) -> Result<SessionSummary> {
        let path = {
            let roots = self
                .library_roots
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            resolve_entry(&roots, entry_id)?
        };
        self.sessions.open_path(entry_id.to_owned(), &path, seed)
    }

    /// Lists all active sessions.
    #[must_use]
    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        self.sessions.list_sessions()
    }

    /// Returns one active session's metadata and per-round readiness.
    #[must_use]
    pub fn session_summary(&self, session_id: &str) -> Option<SessionSummary> {
        self.sessions.session_summary(session_id)
    }

    /// Closes an active session.
    #[must_use]
    pub fn close_session(&self, session_id: &str) -> bool {
        self.sessions.close_session(session_id)
    }

    /// Returns a round's pre-serialized JSON timeline envelope for the
    /// requested [`TimelineView`], computing it on demand if needed.
    ///
    /// # Errors
    ///
    /// Propagates missing-session, out-of-range, or simulation errors.
    pub fn get_round_timeline_json(
        &self,
        session_id: &str,
        index: usize,
        view: TimelineView,
    ) -> Result<Vec<u8>> {
        self.sessions
            .get_round_timeline_json(session_id, index, view)
    }

    /// Statelessly validates and applies deployment actions onto a round state.
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] on malformed JSON or illegal actions.
    pub fn act(&self, req: &ActRequest) -> Result<Value> {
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
        Ok(json!({
            "state": state_json,
            "warnings": acted.warnings,
            "either_conceded": acted.either_conceded,
        }))
    }

    /// Runs a zero-tick deployment preview on a layout JSON value.
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] on invalid layout JSON or compilation refusal.
    pub fn preview_layout_json(&self, layout_json: &Value) -> Result<Value> {
        let bytes = serde_json::to_vec(layout_json)
            .map_err(|err| Error::usage(format!("invalid layout JSON: {err}")))?;
        let layout = mechcore_document::parse_yaml(&bytes).map_err(Error::refused)?;
        let cancel = AtomicBool::new(false);
        preview_layout(layout, &cancel)
    }

    /// Statelessly advances one round from a round-opening state JSON value.
    ///
    /// # Errors
    ///
    /// Returns [`mechcore_engine::Error`] on invalid input, illegal actions, or
    /// simulation/settlement failure.
    pub fn advance(&self, req: &AdvanceRequest) -> Result<Value> {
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
        Ok(json!({
            "round": advanced.round,
            "next_state": next_state,
            "fight": fight,
            "result": advanced.result,
            "warnings": advanced.warnings,
            "timeline": timeline,
        }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_layout_bytes_and_computes_timeline() {
        let service = WorkbenchService::new(WorkbenchConfig::default());
        assert_eq!(service.capabilities().game_build, catalog::game_build());
        let cat = service.catalog_json().unwrap();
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
        let summary = service.open_bytes("demo.yaml", layout, None).unwrap();
        assert_eq!(summary.kind, "layout");
        assert_eq!(summary.rounds.len(), 1);

        let raw = service
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["round"], 1);
        assert!(payload["timeline"]["ticks"].as_u64().unwrap() > 0);
        assert!(payload["timeline"]["opening"]["formations"].is_array());
        assert_eq!(payload["timeline"]["cores"][0]["begin"], 1);
        assert!(
            payload["timeline"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["kind"] != "buff_applied" && e["kind"] != "buff_removed")
        );

        let full_raw = service
            .get_round_timeline_json(&summary.id, 0, TimelineView::Full)
            .unwrap();
        let full_payload: Value = serde_json::from_slice(&full_raw).unwrap();
        assert_eq!(full_payload["round"], 1);
        assert_eq!(
            full_payload["timeline"]["units"].as_array().unwrap().len(),
            payload["timeline"]["units"].as_array().unwrap().len()
        );
    }

    #[test]
    fn playback_view_preserves_unit_buff_spans_while_omitting_buff_events() {
        let service = WorkbenchService::new(WorkbenchConfig::default());
        let layout = br"
kind: layout
round: 1
seed: 4242
blue:
  techs:
    farseer: [scanning_radar]
  units:
  - {name: farseer, index: 0, position: {x: 5, y: -125}}
  - {name: marksman, index: 1, position: {x: 40, y: -120}}
red:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -120}}
";
        let summary = service.open_bytes("buffs.yaml", layout, None).unwrap();
        let playback: Value = serde_json::from_slice(
            &service
                .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
                .unwrap(),
        )
        .unwrap();
        let full: Value = serde_json::from_slice(
            &service
                .get_round_timeline_json(&summary.id, 0, TimelineView::Full)
                .unwrap(),
        )
        .unwrap();

        let full_buff_events = full["timeline"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "buff_applied")
            .count();
        assert!(
            full_buff_events > 0,
            "expected scanning_radar buff_applied events in full view"
        );
        assert!(
            playback["timeline"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["kind"] != "buff_applied" && e["kind"] != "buff_removed")
        );

        let playback_buff_spans: usize = playback["timeline"]["units"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|u| u["buffs"].as_array())
            .map(Vec::len)
            .sum();
        let full_buff_spans: usize = full["timeline"]["units"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|u| u["buffs"].as_array())
            .map(Vec::len)
            .sum();
        assert!(
            playback_buff_spans > 0,
            "Unit.buffs spans must be preserved in playback view"
        );
        assert_eq!(playback_buff_spans, full_buff_spans);
    }

    #[test]
    fn open_bytes_refuses_mcfr_recordings() {
        let service = WorkbenchService::new(WorkbenchConfig::default());
        let err = service
            .open_bytes("fight.mcfr", b"PK\x03\x04fake", None)
            .unwrap_err();
        assert_eq!(err.kind(), mechcore_engine::ErrorKind::Refused);
    }
}
