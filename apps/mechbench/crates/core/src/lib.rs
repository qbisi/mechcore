//! Shared headless workbench service layer (`mechbench-core`).
//!
//! Shared by the local HTTP backend (`mechbench-server`), the desktop Tauri
//! wrapper (`mechbench-tauri`), and the static WebAssembly build
//! (`mechbench-wasm`, with `default-features = false`), keeping session state,
//! pre-serialized timeline caching, and (on native hosts) background round
//! simulation and library browsing free of transport dependencies.

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod library;
pub mod session;

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod native {
    use std::{
        path::Path,
        sync::{Arc, OnceLock, RwLock},
    };

    use mechcore_engine::{MechEngine, Result};
    use serde::Serialize;
    use serde_json::Value;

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

    /// Capabilities advertised to the web frontend so UI controls degrade
    /// cleanly across HTTP server, Tauri desktop, and static WASM modes.
    #[derive(Clone, Debug, Serialize)]
    pub struct HostCapabilities {
        pub mode: HostMode,
        pub game_build: String,
        pub pack_id: String,
        pub pack_version: String,
        pub fingerprint: String,
        pub local_library: bool,
        pub native_file_dialog: bool,
    }

    /// Configuration for constructing a [`WorkbenchService`].
    #[derive(Clone, Debug)]
    pub struct WorkbenchConfig {
        pub mode: HostMode,
        pub engine: Arc<MechEngine>,
        pub library_roots: Vec<LibraryRoot>,
        pub max_sessions: usize,
    }

    impl WorkbenchConfig {
        /// Creates a default [`WorkbenchConfig`] bound to `engine`.
        #[must_use]
        pub const fn with_engine(mode: HostMode, engine: Arc<MechEngine>) -> Self {
            Self {
                mode,
                engine,
                library_roots: Vec::new(),
                max_sessions: 16,
            }
        }
    }

    /// Core transport-agnostic service shared by HTTP and Tauri hosts.
    pub struct WorkbenchService {
        mode: HostMode,
        engine: Arc<MechEngine>,
        library_roots: RwLock<Vec<LibraryRoot>>,
        sessions: SessionManager,
        catalog_cache: OnceLock<Value>,
    }

    impl WorkbenchService {
        /// Creates a new [`WorkbenchService`] with the given configuration.
        #[must_use]
        pub fn new(config: WorkbenchConfig) -> Self {
            let sessions = SessionManager::new(Arc::clone(&config.engine), config.max_sessions);
            Self {
                mode: config.mode,
                engine: config.engine,
                library_roots: RwLock::new(config.library_roots),
                sessions,
                catalog_cache: OnceLock::new(),
            }
        }

        /// Returns the underlying pack-bound [`MechEngine`].
        #[must_use]
        pub const fn engine(&self) -> &Arc<MechEngine> {
            &self.engine
        }

        /// Returns runtime capabilities for the frontend's transport/UI layer.
        #[must_use]
        pub fn capabilities(&self) -> HostCapabilities {
            let has_library = !self
                .library_roots
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty();
            let info = self.engine.pack_info();
            HostCapabilities {
                mode: self.mode,
                game_build: info.compat_build,
                pack_id: info.id,
                pack_version: info.version,
                fingerprint: info.fingerprint,
                local_library: has_library,
                native_file_dialog: self.mode == HostMode::Tauri,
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

        /// Returns the loaded pack's lossless JSON catalog (cached once).
        ///
        /// # Errors
        ///
        /// Propagates [`MechEngine::export_catalog_json`] errors.
        pub fn catalog_json(&self) -> Result<&Value> {
            if let Some(cached) = self.catalog_cache.get() {
                return Ok(cached);
            }
            let exported = self.engine.export_catalog_json(None)?;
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
        pub fn open_library_entry(
            &self,
            entry_id: &str,
            seed: Option<i32>,
        ) -> Result<SessionSummary> {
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
    }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub use native::{HostCapabilities, HostMode, WorkbenchConfig, WorkbenchService};

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::session::TimelineView;
    use mechcore_engine::MechEngine;
    use serde_json::Value;
    use std::path::Path;
    use std::sync::Arc;

    fn pack_engine(name: &str) -> Arc<MechEngine> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../packs")
            .join(name);
        Arc::new(MechEngine::load_pack(dir).expect("pack loads"))
    }

    #[test]
    fn opens_layout_bytes_and_computes_timeline() {
        let engine = pack_engine("reference");
        let service = WorkbenchService::new(WorkbenchConfig::with_engine(
            HostMode::Http,
            Arc::clone(&engine),
        ));
        let caps = service.capabilities();
        assert_eq!(caps.game_build, engine.game_build());
        assert_eq!(caps.pack_id, "reference");
        assert_eq!(caps.fingerprint.len(), 64);
        let cat = service.catalog_json().unwrap();
        assert_eq!(cat["build"], engine.game_build());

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
        let summary = service.open_bytes("demo.yaml", layout, None).unwrap();
        assert_eq!(summary.kind, "layout");
        assert_eq!(summary.rounds.len(), 1);

        let raw = service
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["round"], 1);
        assert_eq!(payload["timeline"]["schema"], "mechcore.timeline");
        assert_eq!(payload["timeline"]["schema_version"], 2);
        assert!(payload["timeline"]["ticks"].as_u64().unwrap() > 0);
        assert!(payload["timeline"]["opening"]["formations"].is_array());
        assert_eq!(payload["timeline"]["cores"][0]["seat"], "blue");
        assert_eq!(payload["timeline"]["cores"][1]["seat"], "red");
        assert!(payload["timeline"]["cores"][0].get("name").is_none());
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
    fn opens_reference_pack_layout_and_computes_timeline() {
        let engine = pack_engine("reference");
        let service = WorkbenchService::new(WorkbenchConfig::with_engine(
            HostMode::Http,
            Arc::clone(&engine),
        ));
        let caps = service.capabilities();
        assert_eq!(caps.pack_id, "reference");
        assert_eq!(caps.game_build, "1.0.0");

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
        let summary = service.open_bytes("ref.yaml", layout, None).unwrap();
        let raw = service
            .get_round_timeline_json(&summary.id, 0, TimelineView::Playback)
            .unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["round"], 1);
        assert!(payload["timeline"]["ticks"].as_u64().unwrap() > 0);
    }

    #[test]
    fn playback_view_preserves_unit_buff_spans_while_omitting_buff_events() {
        let service = WorkbenchService::new(WorkbenchConfig::with_engine(
            HostMode::Http,
            pack_engine("reference"),
        ));
        let layout = br"
kind: layout
round: 1
seed: 4242
blue:
  units:
  - {name: guardian, index: 0, position: {x: -210, y: -40}}
red:
  units:
  - {name: sniper, index: 0, position: {x: -210, y: -300}}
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
        let service = WorkbenchService::new(WorkbenchConfig::with_engine(
            HostMode::Http,
            pack_engine("reference"),
        ));
        let err = service
            .open_bytes("fight.mcfr", b"PK\x03\x04fake", None)
            .unwrap_err();
        assert_eq!(err.kind(), mechcore_engine::ErrorKind::Refused);
    }
}
