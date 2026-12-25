//! Pack-bound top-level [`MechEngine`] facade.
//!
//! Every engine operation — catalog inspection, document parsing/projection,
//! deployment validation, battle simulation, settlement extraction, match
//! advancement, and playback timeline assembly — runs against the explicit
//! [`SimulationCatalog`] held by a [`MechEngine`] instance.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock, atomic::AtomicBool};

use mechcore_document::{
    AssetsManifest, CompiledCatalog, Fight, Layout, LoadedAssets, ModPack,
    r#match::{Match, MatchFormat, State, TurnActions},
    project::Deployment,
    standalone::StandaloneState,
};
#[cfg(feature = "archive")]
use mechcore_mcfr::McfrReader;
use mechcore_mcfr::{MemoryRecording, Recording, SettlementEvidence};
use mechcore_simulation::SimulationCatalog;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(feature = "archive")]
use crate::simulate::SimulationComparison;
#[cfg(feature = "timeline")]
use crate::{
    document::DocumentKind,
    timeline::{self, ComputedRound, PreparedSession, RoundSpec, Timeline},
};
use crate::{
    error::{Error, Result},
    outcome,
    simulate::{
        self, ObservationOutput, ObservationPlan, Parallelism, Record, SimulationOptions,
        SimulationResult,
    },
    state::{AdvanceOptions, MatchGame, MatchOptions, StateContext, StatelessAdvance},
};

/// Metadata describing the loaded [`ModPack`] bound to a [`MechEngine`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    pub id: String,
    pub version: String,
    pub compat_build: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behavior_machines: Vec<String>,
}

#[derive(Clone, Debug)]
enum AssetSource {
    /// Loaded from a [`ModPack`] (lazy opt-in disk/archive asset loading; zero
    /// I/O during simulation; cached once loaded so repeated reads reuse the
    /// validated manifest and open archive handles).
    Pack {
        pack: Arc<ModPack>,
        loaded: Arc<OnceLock<Option<Arc<LoadedAssets>>>>,
    },
    /// In-memory pack or pre-validated [`LoadedAssets`].
    Inline(Option<Arc<LoadedAssets>>),
}

#[derive(Serialize)]
struct ExportedAssetsRef<'a> {
    manifest: &'a AssetsManifest,
    i18n: &'a BTreeMap<String, Value>,
}

/// Top-level pack-bound engine facade holding a compiled [`SimulationCatalog`].
#[derive(Clone, Debug)]
pub struct MechEngine {
    simulation: Arc<SimulationCatalog>,
    assets: AssetSource,
}

impl MechEngine {
    /// Loads a `ModPack` directory from disk and compiles its simulation catalog.
    ///
    /// Pure simulation loading performs zero asset file I/O; call
    /// [`MechEngine::load_assets`] or [`MechEngine::export_assets_json`]
    /// explicitly when rendering visuals or localized text.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if the pack manifest, shards,
    /// or cross-table validation fail.
    pub fn load_pack(path: impl AsRef<Path>) -> Result<Self> {
        Self::load_pack_with_overlays(path, &[] as &[&Path])
    }

    /// Loads a base `ModPack` directory with ordered RFC 7396 overlay directories.
    ///
    /// Pure simulation loading performs zero asset file I/O; asset overlays are
    /// loaded and validated lazily on [`MechEngine::load_assets`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if loading, merging, or
    /// validation fails.
    pub fn load_pack_with_overlays(
        path: impl AsRef<Path>,
        overlays: &[impl AsRef<Path>],
    ) -> Result<Self> {
        let pack = ModPack::load_with_overlays(path, overlays).map_err(Error::refused)?;
        Self::from_pack(&pack)
    }

    /// Loads a [`mechcore_document::ResolvedProfile`] (base pack + ordered overlays).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if loading, merging, or
    /// validation fails.
    pub fn load_resolved_profile(profile: &mechcore_document::ResolvedProfile) -> Result<Self> {
        Self::load_pack_with_overlays(&profile.base, &profile.overlays)
    }

    /// Compiles a [`MechEngine`] from an already-loaded [`ModPack`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if compilation fails.
    pub fn from_pack(pack: &ModPack) -> Result<Self> {
        let simulation = SimulationCatalog::from_pack(pack)
            .map(Arc::new)
            .map_err(|error| Error::refused(error.to_string()))?;
        Ok(Self {
            simulation,
            assets: AssetSource::Pack {
                pack: Arc::new(pack.clone()),
                loaded: Arc::new(OnceLock::new()),
            },
        })
    }

    /// Loads a base `.mpack` archive and ordered overlay `.mpack` archives
    /// purely from in-memory bytes (works on both native and `wasm32` targets).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if archive parsing,
    /// overlay merging, or catalog/behavior validation fails.
    #[cfg(feature = "archive-memory")]
    pub fn from_pack_bytes(base_bytes: &[u8], overlay_bytes: &[&[u8]]) -> Result<Self> {
        let pack = ModPack::load_mpack_bytes(base_bytes, overlay_bytes).map_err(Error::refused)?;
        Self::from_pack(&pack)
    }

    /// Compiles a [`MechEngine`] from in-memory JSON strings (for WASM, RPC, and tests).
    ///
    /// In-memory engines start with no loaded assets; chain
    /// [`MechEngine::with_loaded_assets`] to attach assets validated via
    /// [`LoadedAssets::from_json`] or [`LoadedAssets::from_json_layers`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if parsing or validation fails.
    pub fn from_pack_json(
        manifest_json: Option<&str>,
        catalog_json: &str,
        aliases_json: Option<&str>,
    ) -> Result<Self> {
        Self::from_pack_json_with_behaviors(manifest_json, catalog_json, aliases_json, None)
    }

    /// Compiles a [`MechEngine`] from in-memory JSON strings, including an
    /// optional pre-merged `behaviors` JSON document.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if parsing or validation fails.
    pub fn from_pack_json_with_behaviors(
        manifest_json: Option<&str>,
        catalog_json: &str,
        aliases_json: Option<&str>,
        behaviors_json: Option<&str>,
    ) -> Result<Self> {
        let pack = ModPack::from_json_with_behaviors(
            manifest_json,
            catalog_json,
            aliases_json,
            behaviors_json,
        )
        .map_err(Error::refused)?;
        let simulation = SimulationCatalog::from_pack(&pack)
            .map(Arc::new)
            .map_err(|error| Error::refused(error.to_string()))?;
        Ok(Self {
            simulation,
            assets: AssetSource::Inline(None),
        })
    }

    /// Wraps an already-compiled [`SimulationCatalog`].
    #[must_use]
    pub const fn from_simulation_catalog(simulation: Arc<SimulationCatalog>) -> Self {
        Self {
            simulation,
            assets: AssetSource::Inline(None),
        }
    }

    /// Attaches pre-validated in-memory [`LoadedAssets`] (for WASM, RPC, or
    /// test hosts) without affecting simulation state or pack fingerprinting.
    #[must_use]
    pub fn with_loaded_assets(mut self, assets: LoadedAssets) -> Self {
        self.assets = AssetSource::Inline(Some(Arc::new(assets)));
        self
    }

    /// Returns `true` if this engine's pack stack declares `assets_manifest` or
    /// carries attached in-memory [`LoadedAssets`].
    #[must_use]
    pub fn has_assets(&self) -> bool {
        match &self.assets {
            AssetSource::Pack { pack, .. } => pack.has_assets(),
            AssetSource::Inline(assets) => assets.is_some(),
        }
    }

    fn cached_assets(&self) -> Result<Option<Arc<LoadedAssets>>> {
        match &self.assets {
            AssetSource::Pack { pack, loaded } => {
                if let Some(cached) = loaded.get() {
                    return Ok(cached.clone());
                }
                let parsed = pack.load_assets().map_err(Error::refused)?.map(Arc::new);
                Ok(loaded.get_or_init(|| parsed).clone())
            }
            AssetSource::Inline(assets) => Ok(assets.clone()),
        }
    }

    /// Explicitly loads, merges, rebases, and fail-closed validates the
    /// `ModPack` visual asset manifest and localization tables.
    ///
    /// Returns `Ok(None)` when neither the base pack nor any overlay declares
    /// `assets_manifest` (or for in-memory engines without attached assets).
    /// Does not affect simulation state or `pack_info().fingerprint`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if any asset manifest, i18n
    /// file, path-safety invariant, or referenced resource fails validation.
    pub fn load_assets(&self) -> Result<Option<LoadedAssets>> {
        Ok(self.cached_assets()?.map(|arc| (*arc).clone()))
    }

    /// Serializes a validated [`LoadedAssets`] bundle into its host-portable
    /// JSON representation (`{ "manifest": ..., "i18n": ... }`), omitting
    /// machine-local filesystem roots.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] on serialization error.
    pub fn serialize_loaded_assets_json(assets: &LoadedAssets) -> Result<Value> {
        serde_json::to_value(ExportedAssetsRef {
            manifest: &assets.manifest,
            i18n: &assets.i18n,
        })
        .map_err(|error| Error::failed(format!("failed to serialize loaded assets: {error}")))
    }

    /// Reads the raw bytes of a declared asset file `(pack_id, rel_path)` from
    /// this engine's cached pack assets (directory, disk `.mpack`, or in-memory
    /// `.mpack`), reusing indexed archive handles across reads.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if the active pack declares
    /// no assets, the path is unsafe or undeclared, or reading fails.
    pub fn read_asset_bytes(&self, pack_id: &str, rel_path: &str) -> Result<Vec<u8>> {
        let loaded = self
            .cached_assets()?
            .ok_or_else(|| Error::refused("active pack declares no visual assets"))?;
        loaded.read_file(pack_id, rel_path).map_err(Error::refused)
    }

    /// Explicitly loads and exports the pack's merged `assets/manifest.json`
    /// and `assets/i18n/` tables as host-portable JSON (`{ "manifest", "i18n" }`).
    ///
    /// Returns `Ok(None)` when no assets are declared or attached.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if asset validation fails,
    /// or [`crate::error::ErrorKind::Failed`] on serialization error.
    pub fn export_assets_json(&self) -> Result<Option<Value>> {
        let Some(loaded) = self.cached_assets()? else {
            return Ok(None);
        };
        Self::serialize_loaded_assets_json(&loaded).map(Some)
    }

    /// Document catalog bound to this engine.
    #[must_use]
    pub fn catalog(&self) -> &Arc<CompiledCatalog> {
        &self.simulation.document
    }

    /// Simulation catalog bound to this engine.
    #[must_use]
    pub const fn simulation_catalog(&self) -> &Arc<SimulationCatalog> {
        &self.simulation
    }

    /// Effective `game_build` string targeted by this engine's loaded pack.
    #[must_use]
    pub fn game_build(&self) -> &str {
        &self.simulation.document.build
    }

    /// Resolves this pack's default map ID for layouts that omit `map_id`.
    #[must_use]
    pub fn default_map_id(&self) -> Option<i32> {
        Some(self.catalog().default_map_id())
    }

    /// Identity and content fingerprint of the loaded pack.
    #[must_use]
    pub fn pack_info(&self) -> PackInfo {
        let doc = &self.simulation.document;
        PackInfo {
            id: doc.pack_id.clone(),
            version: doc.pack_version.clone(),
            compat_build: doc.build.clone(),
            fingerprint: doc.fingerprint.clone(),
            behavior_machines: doc
                .behaviors
                .machines
                .iter()
                .map(|m| m.id.clone())
                .collect(),
        }
    }

    /// Executes `f` with this engine's [`CompiledCatalog`] bound on the current thread
    /// for document serde helpers.
    pub fn scope<R>(&self, f: impl FnOnce() -> R) -> R {
        CompiledCatalog::scope(self.catalog(), f)
    }

    /// Validates that an optional caller-declared build matches this engine's pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mismatch or empty build string.
    pub fn require_build(&self, build: Option<&str>) -> Result<String> {
        self.catalog().require_build(build).map_err(Error::refused)
    }

    /// Exports the lossless static catalog JSON for this engine's loaded pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if `build` mismatches the pack's build,
    /// or [`crate::error::ErrorKind::Failed`] on serialization error.
    pub fn export_catalog_json(&self, build: Option<&str>) -> Result<Value> {
        self.require_build(build)?;
        self.catalog().export_json().map_err(Error::failed)
    }

    // ---- Document helpers ----

    /// Parses and validates a YAML/JSON `kind: layout` document against this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when parsing or validation fails.
    pub fn parse_layout(&self, bytes: &[u8]) -> Result<Layout> {
        self.catalog()
            .parse_layout_yaml(bytes)
            .map_err(Error::refused)
    }

    /// Parses and validates a `kind: fight` YAML document against this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when parsing or validation fails.
    pub fn parse_fight(&self, bytes: &[u8]) -> Result<Fight> {
        self.catalog()
            .parse_fight_yaml(bytes)
            .map_err(Error::refused)
    }

    /// Serializes a [`Fight`] into a JSON value under this pack's catalog.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] if serialization fails.
    pub fn fight_to_json(&self, fight: Fight, format: MatchFormat) -> Result<Value> {
        self.catalog()
            .fight_to_json_value(fight, format)
            .map_err(Error::failed)
    }

    /// Projects a match turn's opening state and actions into a combat deployment.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when any decision or placement
    /// violates the pack's rules.
    pub fn project_match(
        &self,
        opening: &State,
        actions: &TurnActions,
        round: i32,
        map_id: i32,
        seed: i32,
    ) -> Result<Deployment> {
        self.scope(|| {
            mechcore_document::project::deployment(
                &self.catalog().economy,
                opening,
                actions,
                round,
                map_id,
                seed,
            )
            .map_err(Error::refused)
        })
    }

    // ---- Simulation & outcomes ----

    /// Simulates `layout` against this pack's simulation catalog.
    ///
    /// # Errors
    ///
    /// Maps cancellation, build mismatch, layout invalidity, and simulator refusals.
    pub fn simulate_fight(
        &self,
        layout: &Layout,
        record: Record<'_>,
        options: &SimulationOptions<'_>,
    ) -> Result<SimulationResult> {
        simulate::simulate_with(&self.simulation, layout, record, options)
    }

    /// Simulates `layout` to completion in memory and returns its [`MemoryRecording`].
    ///
    /// # Errors
    ///
    /// Propagates cancellation, simulator refusals, or internal errors.
    pub fn simulate_recording(
        &self,
        layout: &Layout,
        seed: Option<i32>,
        parallelism: Parallelism,
        cancel: &AtomicBool,
    ) -> Result<(SimulationResult, MemoryRecording)> {
        simulate::simulate_recording_with(&self.simulation, layout, seed, parallelism, cancel)
    }

    /// Runs an [`ObservationPlan`] against `layout` using this pack's catalog.
    ///
    /// # Errors
    ///
    /// Propagates cancellation, build/layout errors, and simulator refusals.
    pub fn simulate_observed(
        &self,
        layout: Layout,
        is_tick_zero: bool,
        plan: ObservationPlan,
        cancel: &AtomicBool,
        parallelism: Parallelism,
    ) -> Result<ObservationOutput> {
        simulate::simulate_observed_with(
            &self.simulation,
            layout,
            is_tick_zero,
            plan,
            cancel,
            parallelism,
        )
    }

    /// Computes the zero-tick pre-search deployment preview for `layout`.
    ///
    /// # Errors
    ///
    /// Propagates cancellation, layout compilation failures, or internal errors.
    pub fn preview_layout(&self, layout: Layout, cancel: &AtomicBool) -> Result<Value> {
        simulate::preview_layout_with(&self.simulation, layout, cancel)
    }

    /// Simulates `layout` to completion and returns its settled [`Fight`].
    ///
    /// # Errors
    ///
    /// Propagates cancellation, simulator refusals, and settlement errors.
    pub fn fight_outcome(&self, layout: Layout, cancel: &AtomicBool) -> Result<Fight> {
        simulate::fight_outcome_with(&self.simulation, layout, cancel)
    }

    /// Simulates the layout embedded in `recording` and compares ticks directly.
    ///
    /// # Errors
    ///
    /// Propagates cancellation, build mismatches, and simulator refusals.
    #[cfg(feature = "archive")]
    pub fn compare_recording(
        &self,
        recording: &McfrReader,
        cancel: &AtomicBool,
    ) -> Result<SimulationComparison> {
        simulate::compare_recording_with(&self.simulation, recording, cancel)
    }

    /// Opens an MCFR recording on disk validated against this pack's catalog.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if the recording is invalid or
    /// targets a different build.
    #[cfg(feature = "archive")]
    pub fn open_recording(&self, path: &Path) -> Result<McfrReader> {
        outcome::open_with(self.catalog(), path)
    }

    /// Extracts a compact [`Fight`] from an MCFR recording on disk.
    ///
    /// # Errors
    ///
    /// Propagates recording open or settlement extraction errors.
    #[cfg(feature = "archive")]
    pub fn recording_fight(&self, path: &Path) -> Result<Fight> {
        outcome::fight_with(self.catalog(), path)
    }

    /// Extracts an expanded [`Fight`] from an MCFR recording on disk.
    ///
    /// # Errors
    ///
    /// Propagates recording open or settlement extraction errors.
    #[cfg(feature = "archive")]
    pub fn recording_fight_expanded(&self, path: &Path) -> Result<Fight> {
        outcome::fight_expanded_with(self.catalog(), path)
    }

    /// Reads settlement facts from any in-memory or on-disk [`Recording`].
    ///
    /// # Errors
    ///
    /// Propagates reading or build mismatch errors.
    pub fn read_outcome(&self, reader: &dyn Recording) -> Result<outcome::Reading> {
        outcome::read_with(self.catalog(), reader)
    }

    /// Reads expanded settlement facts from any [`Recording`].
    ///
    /// # Errors
    ///
    /// Propagates reading or build mismatch errors.
    pub fn read_outcome_expanded(&self, reader: &dyn Recording) -> Result<outcome::Reading> {
        outcome::read_expanded_with(self.catalog(), reader)
    }

    /// Builds a compact [`Fight`] from simulator settlement evidence.
    ///
    /// # Errors
    ///
    /// Propagates build mismatch or incomplete settlement errors.
    pub fn observed_outcome(
        &self,
        layout: Layout,
        facts: SettlementEvidence,
        tick: u32,
    ) -> Result<Fight> {
        outcome::observed_with(self.catalog(), layout, facts, tick)
    }

    /// Builds an expanded [`Fight`] from simulator settlement evidence.
    ///
    /// # Errors
    ///
    /// Propagates build mismatch or incomplete settlement errors.
    pub fn observed_outcome_expanded(
        &self,
        layout: Layout,
        facts: SettlementEvidence,
        tick: u32,
    ) -> Result<Fight> {
        outcome::observed_expanded_with(self.catalog(), layout, facts, tick)
    }

    // ---- State & match progression ----

    /// Builds a stateless [`StateContext`] bound to this engine's pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on build mismatch.
    pub fn state_context(&self, state: StandaloneState) -> Result<StateContext> {
        StateContext::from_standalone_with(Arc::clone(&self.simulation), state)
    }

    /// Parses a JSON `kind: state` object into a [`StateContext`] bound to this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] for non-objects or
    /// [`crate::error::ErrorKind::Refused`] on parse/build failures.
    pub fn state_context_from_json(&self, value: &Value) -> Result<StateContext> {
        StateContext::from_json_state_with(Arc::clone(&self.simulation), value)
    }

    /// Parses a YAML `kind: state` document into a [`StateContext`] bound to this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on parse/build failures.
    pub fn state_context_from_yaml(&self, bytes: &[u8]) -> Result<StateContext> {
        let state = self
            .catalog()
            .parse_standalone_state_yaml(bytes)
            .map_err(Error::refused)?;
        self.state_context(state)
    }

    /// Deals a new 1v1 [`MatchGame`] in memory bound to this engine's pack.
    ///
    /// # Errors
    ///
    /// Propagates invalid seed/map/option refusals.
    pub fn new_match(
        &self,
        seed: Option<i32>,
        map: Option<i32>,
        options: MatchOptions,
    ) -> Result<MatchGame> {
        MatchGame::new_match_with(Arc::clone(&self.simulation), seed, map, options)
    }

    /// Loads a `kind: match` file from disk and reopens `round` under this pack.
    ///
    /// # Errors
    ///
    /// Propagates I/O or reopen validation errors.
    pub fn load_match_file(
        &self,
        path: &Path,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<MatchGame> {
        MatchGame::load_match_file_with(
            Arc::clone(&self.simulation),
            path,
            round,
            max_round,
            base_core,
        )
    }

    /// Reopens an in-memory [`Match`] at `round` under this pack.
    ///
    /// # Errors
    ///
    /// Propagates reopen validation errors.
    pub fn reopen_match(
        &self,
        document: Match,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<MatchGame> {
        MatchGame::reopen_match_with(
            Arc::clone(&self.simulation),
            document,
            round,
            max_round,
            base_core,
        )
    }

    /// Statelessly advances a round-opening [`StandaloneState`] by one full round.
    ///
    /// # Errors
    ///
    /// Propagates validation, simulation, cancellation, and settlement errors.
    pub fn advance(
        &self,
        state: &StandaloneState,
        actions: &TurnActions,
        options: AdvanceOptions,
        cancel: &AtomicBool,
    ) -> Result<StatelessAdvance> {
        let ctx = self.state_context(state.clone())?;
        ctx.advance(actions, options, cancel)
    }

    // ---- Playback timeline ----

    /// Prepares a playable [`PreparedSession`] from `bytes` under this engine's pack.
    ///
    /// # Errors
    ///
    /// Propagates kind, parse, migration, or empty-session errors.
    #[cfg(feature = "timeline")]
    pub fn prepare_session(
        &self,
        kind: DocumentKind,
        input: &Path,
        bytes: &[u8],
        seed: Option<i32>,
        round_filter: Option<i32>,
    ) -> Result<PreparedSession> {
        timeline::prepare_session_with(&self.simulation, kind, input, bytes, seed, round_filter)
    }

    /// Computes one round [`Timeline`] from a [`RoundSpec`].
    ///
    /// # Errors
    ///
    /// Propagates simulation or timeline assembly errors.
    #[cfg(feature = "timeline")]
    pub fn compute_round(&self, spec: &RoundSpec) -> Result<ComputedRound> {
        timeline::compute_round(spec)
    }

    /// Computes one round [`Timeline`] with cooperative cancellation.
    ///
    /// # Errors
    ///
    /// Propagates cancellation, simulation, or timeline assembly errors.
    #[cfg(feature = "timeline")]
    pub fn compute_round_cancellable(
        &self,
        spec: &RoundSpec,
        cancel: &AtomicBool,
    ) -> Result<ComputedRound> {
        timeline::compute_round_cancellable(spec, cancel)
    }

    /// Builds an enriched [`Timeline`] from any [`Recording`] against this pack.
    ///
    /// # Errors
    ///
    /// Propagates build mismatch or timeline assembly errors.
    #[cfg(feature = "timeline")]
    pub fn timeline_from_recording(
        &self,
        recording: &dyn Recording,
    ) -> Result<(Timeline, Vec<String>)> {
        timeline::timeline_from_recording_with(self.catalog(), recording)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn reference_pack_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference")
    }

    #[test]
    fn reference_pack_runs_end_to_end_through_mech_engine() {
        let engine = MechEngine::load_pack(reference_pack_dir()).expect("load reference pack");
        let info = engine.pack_info();
        assert_eq!(info.id, "reference");
        assert_eq!(info.compat_build, "1.0.0");
        assert_eq!(engine.game_build(), "1.0.0");
        assert_ne!(info.fingerprint, "");

        let exported = engine.export_catalog_json(None).expect("export catalog");
        assert_eq!(exported["build"], "1.0.0");
        assert!(exported["units"]["sniper"].is_object());
        assert!(exported["units"]["trooper"].is_object());

        let yaml = br"
kind: layout
round: 1
seed: 101
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -120}}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -120}}
";
        let layout = engine.parse_layout(yaml).expect("parse reference layout");
        let cancel = AtomicBool::new(false);

        let preview = engine
            .preview_layout(layout.clone(), &cancel)
            .expect("preview reference layout");
        assert_eq!(preview["tick"], 0);
        assert_ne!(preview["objects"].as_array().unwrap().len(), 0);

        let (result, recording) = engine
            .simulate_recording(&layout, None, Parallelism::default(), &cancel)
            .expect("simulate reference layout");
        assert!(result.steps > 0);
        let read = engine
            .read_outcome(&recording)
            .expect("read outcome from reference recording");
        let read_fight = read.fight().expect("extract fight from reading");
        assert!(read_fight.outcome.blue.core_damage > 0 || read_fight.outcome.red.core_damage > 0);

        let fight = engine
            .fight_outcome(layout, &cancel)
            .expect("fight_outcome on reference layout");
        assert_eq!(fight.outcome, read_fight.outcome);

        #[cfg(feature = "timeline")]
        {
            let session = engine
                .prepare_session(
                    DocumentKind::Layout,
                    Path::new("reference.yaml"),
                    yaml,
                    None,
                    None,
                )
                .expect("prepare timeline session");
            assert_eq!(session.specs.len(), 1);
            let computed = engine
                .compute_round(&session.specs[0])
                .expect("compute reference timeline");
            assert_eq!(u64::from(computed.timeline.ticks), result.steps);
        }
    }
}
