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
        collections::BTreeSet,
        fs,
        path::Path,
        sync::{Arc, OnceLock, RwLock},
    };

    use mechcore_engine::{AssetRef, Error, LoadedAssets, MechEngine, Result};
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
        pub has_pack_assets: bool,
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
        assets_cache: OnceLock<Option<Arc<LoadedAssets>>>,
        assets_json_cache: OnceLock<Option<Value>>,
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
                assets_cache: OnceLock::new(),
                assets_json_cache: OnceLock::new(),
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
                has_pack_assets: self.engine.has_assets(),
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

        /// Loads and caches the active pack stack's validated [`LoadedAssets`]
        /// (`assets/manifest.json` + `assets/i18n/`), or `Ok(None)` when no
        /// `assets_manifest` is declared.
        ///
        /// # Errors
        ///
        /// Propagates [`MechEngine::load_assets`] validation errors.
        pub fn loaded_assets(&self) -> Result<Option<&Arc<LoadedAssets>>> {
            if let Some(cached) = self.assets_cache.get() {
                return Ok(cached.as_ref());
            }
            let loaded = self.engine.load_assets()?.map(Arc::new);
            Ok(self.assets_cache.get_or_init(|| loaded).as_ref())
        }

        /// Returns the merged `ModPack` assets JSON (`{ "manifest", "i18n" }`)
        /// without exposing host filesystem roots (cached once).
        ///
        /// # Errors
        ///
        /// Propagates asset validation or serialization errors.
        pub fn assets_json(&self) -> Result<Option<&Value>> {
            if let Some(cached) = self.assets_json_cache.get() {
                return Ok(cached.as_ref());
            }
            let exported = match self.loaded_assets()? {
                Some(loaded) => Some(MechEngine::serialize_loaded_assets_json(loaded)?),
                None => None,
            };
            Ok(self.assets_json_cache.get_or_init(|| exported).as_ref())
        }

        /// Safely reads a declared rebased `ModPack` asset file `(pack_id, rel_path)`
        /// and returns `(bytes, content_type)`.
        ///
        /// Enforces strict path validation, allowlisting against the merged
        /// `assets/manifest.json`, and canonical containment inside the
        /// declaring pack's root directory.
        ///
        /// # Errors
        ///
        /// Returns [`mechcore_engine::ErrorKind::Refused`] if the active pack
        /// has no assets, the path is unsafe or undeclared, or the resolved
        /// file escapes the declaring pack root; returns
        /// [`mechcore_engine::ErrorKind::Failed`] on I/O errors.
        pub fn read_pack_asset(
            &self,
            pack_id: &str,
            rel_path: &str,
        ) -> Result<(Vec<u8>, &'static str)> {
            let clean_path = validate_asset_rel_path(rel_path)?;
            let loaded = self
                .loaded_assets()?
                .ok_or_else(|| Error::refused("active pack declares no visual assets"))?;

            let mut declared = BTreeSet::new();
            loaded.manifest.visit_asset_refs(|_, asset_ref| {
                declared.insert((asset_ref.pack_id.as_str(), asset_ref.path.as_str()));
            });
            if !declared.contains(&(pack_id, clean_path)) {
                return Err(Error::refused(format!(
                    "asset {clean_path:?} is not declared for pack {pack_id:?}"
                )));
            }

            let pack_root = loaded.pack_roots.get(pack_id).ok_or_else(|| {
                Error::refused(format!(
                    "pack {pack_id:?} has no filesystem root for serving asset files"
                ))
            })?;
            let asset_ref = AssetRef {
                pack_id: pack_id.to_owned(),
                path: clean_path.to_owned(),
            };
            let target = loaded.resolve_path(&asset_ref).ok_or_else(|| {
                Error::refused(format!(
                    "cannot resolve asset {clean_path:?} for pack {pack_id:?}"
                ))
            })?;

            let canonical_root = fs::canonicalize(pack_root).map_err(|err| {
                Error::failed(format!(
                    "cannot resolve pack root {}: {err}",
                    pack_root.display()
                ))
            })?;
            let canonical_target = fs::canonicalize(&target).map_err(|err| {
                Error::refused(format!(
                    "asset file {clean_path:?} in pack {pack_id:?} is unavailable: {err}"
                ))
            })?;
            if !canonical_target.starts_with(&canonical_root) || !canonical_target.is_file() {
                return Err(Error::refused(format!(
                    "asset {clean_path:?} escapes pack {pack_id:?} root"
                )));
            }

            let bytes = fs::read(&canonical_target).map_err(|err| {
                Error::failed(format!(
                    "failed to read asset {clean_path:?} in pack {pack_id:?}: {err}"
                ))
            })?;
            Ok((bytes, content_type_for_path(clean_path)))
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

    fn validate_asset_rel_path(raw: &str) -> Result<&str> {
        let trimmed = raw.trim_start_matches('/');
        if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') || trimmed != raw
        {
            return Err(Error::refused(format!("invalid asset path {raw:?}")));
        }
        for segment in trimmed.split('/') {
            if segment.is_empty() || segment == "." || segment == ".." {
                return Err(Error::refused(format!(
                    "invalid asset path segment in {raw:?}"
                )));
            }
        }
        Ok(trimmed)
    }

    fn content_type_for_path(path: &str) -> &'static str {
        let ext = Path::new(path)
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("svg") => "image/svg+xml",
            Some("glb") => "model/gltf-binary",
            Some("gltf") => "model/gltf+json",
            Some("json") => "application/json; charset=utf-8",
            Some("woff2") => "font/woff2",
            Some("ttf") => "font/ttf",
            Some("otf") => "font/otf",
            Some("css") => "text/css; charset=utf-8",
            _ => "application/octet-stream",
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

    #[test]
    fn serves_reference_pack_assets_and_enforces_strict_containment() {
        let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs/reference");
        let overlay = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(overlay.path().join("assets/icons")).unwrap();
        std::fs::write(
            overlay.path().join("pack.json"),
            r#"{
  "schema_version": 1,
  "kind": "overlay",
  "id": "ref-icon-overlay",
  "version": "1.0.0",
  "extends": "reference",
  "assets_manifest": "assets/manifest.json"
}"#,
        )
        .unwrap();
        let fake_png = b"\x89PNG\r\n\x1a\nTEST";
        std::fs::write(overlay.path().join("assets/icons/sniper.png"), fake_png).unwrap();
        std::fs::write(
            overlay.path().join("assets/manifest.json"),
            r#"{
  "schema_version": 1,
  "units": {
    "sniper": { "portrait": "icons/sniper.png" }
  }
}"#,
        )
        .unwrap();

        let engine = Arc::new(
            MechEngine::load_pack_with_overlays(&ref_dir, &[overlay.path()]).expect("pack loads"),
        );
        let service = WorkbenchService::new(WorkbenchConfig::with_engine(HostMode::Http, engine));
        assert!(service.capabilities().has_pack_assets);

        let assets = service
            .assets_json()
            .expect("assets json loads")
            .expect("assets present");
        assert_eq!(
            assets["manifest"]["units"]["sniper"]["portrait"]["pack_id"],
            "ref-icon-overlay"
        );
        assert_eq!(
            assets["manifest"]["units"]["sniper"]["portrait"]["path"],
            "assets/icons/sniper.png"
        );
        assert_eq!(assets["i18n"]["en"]["units"]["sniper"]["name"], "Sniper");

        // Declared overlay file is served with proper MIME type.
        let (bytes, mime) = service
            .read_pack_asset("ref-icon-overlay", "assets/icons/sniper.png")
            .expect("overlay png readable");
        assert_eq!(bytes, fake_png);
        assert_eq!(mime, "image/png");

        // Declared base pack i18n JSON file is readable too.
        let (en_bytes, en_mime) = service
            .read_pack_asset("reference", "assets/i18n/en.json")
            .expect("base i18n readable");
        assert!(en_mime.starts_with("application/json"));
        assert_ne!(en_bytes.len(), 0);

        // Undeclared files (e.g. pack.json) and traversal paths are refused.
        assert_eq!(
            service
                .read_pack_asset("reference", "pack.json")
                .unwrap_err()
                .kind(),
            mechcore_engine::ErrorKind::Refused
        );
        assert_eq!(
            service
                .read_pack_asset("reference", "../pack.json")
                .unwrap_err()
                .kind(),
            mechcore_engine::ErrorKind::Refused
        );
        assert_eq!(
            service
                .read_pack_asset("unknown-pack", "assets/i18n/en.json")
                .unwrap_err()
                .kind(),
            mechcore_engine::ErrorKind::Refused
        );
    }
}
