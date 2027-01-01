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
    Fight, Layout, Position,
    r#match::{Match, MatchFormat, MatchSegmentsJson, SideState, State, Stated, TurnActions},
    migrate::MigrationReport,
    standalone::StandaloneState,
};
use mechcore_frame::SettlementEvidence;
use mechcore_modpack::{AssetsManifest, CompiledRules, LoadedAssets, ModPack, ResolvedProfile};
use mechcore_simulation::SimulationCatalog;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::timeline::{self, ComputedRound, PreparedSession, RoundSpec};
use crate::{
    document::DocumentKind,
    error::{Error, Result},
    mode::{
        StandardMode,
        migrate::MigratedMatch,
        project::{Deployment, ProjectedLayout},
        rules::BoardGeometry,
    },
    outcome,
    simulate::{
        self, ObservationOutput, ObservationPlan, Parallelism, SimulationOptions,
        StreamSimulationResult,
    },
    state::{AdvanceOptions, MatchGame, MatchOptions, StateContext, StatelessAdvance},
};

/// Metadata describing the loaded [`ModPack`] bound to a [`MechEngine`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    pub id: String,
    pub version: String,
    pub schema_version: u32,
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

type ModeSelection = std::result::Result<Arc<StandardMode>, String>;

/// Top-level pack-bound engine facade holding a compiled [`SimulationCatalog`]
/// and optional single-mode [`StandardMode`] context.
#[derive(Clone, Debug)]
pub struct MechEngine {
    simulation: Arc<SimulationCatalog>,
    mode: ModeSelection,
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

    /// Loads a [`ResolvedProfile`] (base pack + ordered overlays).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if loading, merging, or
    /// validation fails.
    pub fn load_resolved_profile(profile: &ResolvedProfile) -> Result<Self> {
        Self::load_pack_with_overlays(&profile.base, &profile.overlays)
    }

    /// Compiles a [`MechEngine`] from an already-loaded [`ModPack`].
    ///
    /// Validates every declared game mode up front so broken references fail
    /// closed immediately; packs with zero or multiple valid modes still
    /// construct cleanly for standalone `Layout`/`Fight` simulation while
    /// mode-dependent match operations refuse missing or ambiguous mode selection.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if compilation fails.
    pub fn from_pack(pack: &ModPack) -> Result<Self> {
        Self::compile_pack(
            pack,
            AssetSource::Pack {
                pack: Arc::new(pack.clone()),
                loaded: Arc::new(OnceLock::new()),
            },
        )
    }

    /// Compiles a [`MechEngine`] from in-memory `ModPack` v2 JSON strings
    /// (for embedded hosts, RPC, and tests).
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
        rules_json: &str,
        aliases_json: Option<&str>,
    ) -> Result<Self> {
        Self::from_pack_json_with_compat(manifest_json, rules_json, None, aliases_json)
    }

    /// Compiles a [`MechEngine`] from in-memory `ModPack` v2 JSON strings,
    /// including optional `native_ids` and `aliases` compat JSON tables.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if parsing or validation fails.
    pub fn from_pack_json_with_compat(
        manifest_json: Option<&str>,
        rules_json: &str,
        native_ids_json: Option<&str>,
        aliases_json: Option<&str>,
    ) -> Result<Self> {
        let pack = ModPack::from_json_with_compat(
            manifest_json,
            rules_json,
            native_ids_json,
            aliases_json,
        )
        .map_err(Error::refused)?;
        Self::compile_pack(&pack, AssetSource::Inline(None))
    }

    fn compile_pack(pack: &ModPack, assets: AssetSource) -> Result<Self> {
        let rules = pack.try_compiled_rules().map_err(Error::refused)?;
        let mode = Self::bind_modes(&rules).map_err(Error::refused)?;
        let simulation = SimulationCatalog::from_compiled_rules(rules)
            .map(Arc::new)
            .map_err(|error| Error::refused(error.to_string()))?;
        Ok(Self {
            simulation,
            mode,
            assets,
        })
    }

    // Reject invalid declarations at load time. Defer missing/ambiguous selection
    // errors until a match operation actually needs a mode.
    fn bind_modes(rules: &Arc<CompiledRules>) -> std::result::Result<ModeSelection, String> {
        if let Ok(Some((slug, _))) = rules.rules.single_mode() {
            let mode = StandardMode::from_mode(Arc::clone(rules), slug)
                .map_err(|error| format!("mode {slug:?}: {error}"))?;
            return Ok(Ok(Arc::new(mode)));
        }
        StandardMode::validate_all_modes(rules)?;
        Ok(StandardMode::from_compiled_rules(Arc::clone(rules)).map(Arc::new))
    }

    /// Wraps an already-compiled [`SimulationCatalog`].
    #[must_use]
    pub fn from_simulation_catalog(simulation: Arc<SimulationCatalog>) -> Self {
        let mode = Self::bind_modes(&simulation.rules).unwrap_or_else(Err);
        Self {
            simulation,
            mode,
            assets: AssetSource::Inline(None),
        }
    }

    /// Attaches pre-validated in-memory [`LoadedAssets`] (for embedded, RPC, or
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
    fn serialize_loaded_assets_json(assets: &LoadedAssets) -> Result<Value> {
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

    /// Explicitly loads and exports the pack's merged `assets/manifest.yaml`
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

    /// Shared immutable static rules bound to this engine.
    #[must_use]
    pub fn rules(&self) -> &Arc<CompiledRules> {
        &self.simulation.rules
    }

    /// Simulation catalog bound to this engine.
    #[must_use]
    pub const fn simulation_catalog(&self) -> &Arc<SimulationCatalog> {
        &self.simulation
    }

    /// Effective `game_build` string targeted by this engine's loaded pack.
    #[must_use]
    pub fn game_build(&self) -> &str {
        &self.simulation.rules.build
    }

    /// Active single-mode [`StandardMode`] context, if this pack declares
    /// exactly one unambiguous mode.
    #[must_use]
    pub fn try_mode(&self) -> Option<&Arc<StandardMode>> {
        self.mode.as_ref().ok()
    }

    /// Requires this pack's single unambiguous [`StandardMode`] context.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if the pack declares zero
    /// modes, declares multiple modes (ambiguous), or failed mode compilation.
    pub fn mode(&self) -> Result<&Arc<StandardMode>> {
        self.mode
            .as_ref()
            .map_err(|err| Error::refused(err.clone()))
    }

    /// Resolves this pack's default map ID for documents that omit `map_id`
    /// (scenario ID when a single mode is active, else physical map ID).
    #[must_use]
    pub fn default_map_id(&self) -> Option<i32> {
        self.try_mode()
            .map(|mode| mode.default_map_id())
            .or_else(|| {
                self.rules()
                    .ids
                    .maps
                    .get(self.rules().default_physical_map())
                    .copied()
            })
    }

    /// Identity and content fingerprint of the loaded pack.
    #[must_use]
    pub fn pack_info(&self) -> PackInfo {
        let rules = self.rules();
        PackInfo {
            id: rules.pack_id.clone(),
            version: rules.pack_version.clone(),
            schema_version: rules.rules.schema_version,
            compat_build: rules.build.clone(),
            fingerprint: rules.fingerprint.clone(),
            behavior_machines: rules.behaviors.machine_ids().to_vec(),
        }
    }

    /// Executes `f` with this engine's static [`mechcore_modpack::CompiledRules`]
    /// and optional passive [`mechcore_document::ModeReferenceTable`] bound on
    /// the current thread for `mechcore-document` serde helpers.
    pub fn scope<R>(&self, f: impl FnOnce() -> R) -> R {
        mechcore_document::scope_document(
            self.rules(),
            self.mode.as_ref().ok().map(|mode| &mode.name_refs),
            f,
        )
    }

    /// Validates that an optional caller-declared build matches this engine's pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mismatch or empty build string.
    pub fn require_build(&self, build: Option<&str>) -> Result<String> {
        self.rules().require_build(build).map_err(Error::refused)
    }

    /// Exports the lossless static catalog JSON for this engine's loaded pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if `build` mismatches the pack's build,
    /// or [`crate::error::ErrorKind::Failed`] on serialization error.
    pub fn export_catalog_json(&self, build: Option<&str>) -> Result<Value> {
        self.require_build(build)?;
        self.rules().export_json().map_err(Error::failed)
    }

    // ---- Document helpers ----

    /// Parses and validates a YAML/JSON `kind: layout` document against this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when parsing or validation fails.
    pub fn parse_layout(&self, bytes: &[u8]) -> Result<Layout> {
        mechcore_document::parse_layout_yaml_with(self.rules(), bytes).map_err(Error::refused)
    }

    /// Parses and validates a `kind: fight` YAML document against this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when parsing or validation fails.
    pub fn parse_fight(&self, bytes: &[u8]) -> Result<Fight> {
        mechcore_document::parse_fight_yaml_with(self.rules(), bytes).map_err(Error::refused)
    }

    /// Serializes a [`Fight`] into a JSON value under this pack's rules.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] if serialization fails.
    pub fn fight_to_json(&self, fight: Fight, format: MatchFormat) -> Result<Value> {
        mechcore_document::fight_to_json_value_with(self.rules(), fight, format)
            .map_err(Error::failed)
    }

    /// Projects a match turn's opening state and actions into a combat deployment.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when no active mode is
    /// available or any decision/placement violates the pack's rules.
    pub fn project_match(
        &self,
        opening: &State,
        actions: &TurnActions,
        round: i32,
        map_id: i32,
        seed: i32,
    ) -> Result<Deployment> {
        let mode = self.mode()?;
        mode.project_deployment(opening, actions, round, map_id, seed)
            .map_err(Error::refused)
    }

    /// Reads a match document's stated opening and turns under this pack's active mode.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when mode or parsing fails.
    pub fn stated_match(&self, bytes: &[u8]) -> Result<Option<Stated>> {
        self.mode()?.stated_match(bytes).map_err(Error::refused)
    }

    /// Parses a `kind: match` YAML document under this pack's active mode.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when mode or parsing fails.
    pub fn parse_match_yaml(&self, bytes: &[u8]) -> Result<Option<Match>> {
        self.mode()?.parse_match_yaml(bytes).map_err(Error::refused)
    }

    /// Parses a `kind: match` YAML document once, returning both the typed
    /// [`Match`] and its raw JSON header/action segments.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when mode or parsing fails.
    pub fn parse_match_with_segments(
        &self,
        bytes: &[u8],
    ) -> Result<Option<(Match, MatchSegmentsJson)>> {
        self.mode()?
            .parse_match_with_segments(bytes)
            .map_err(Error::refused)
    }

    /// Serializes a [`Match`] into canonical compact YAML.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or serialization errors.
    pub fn canonical_match_yaml(&self, game: &Match) -> Result<String> {
        self.mode()?
            .canonical_match_yaml(game)
            .map_err(Error::refused)
    }

    /// Parses a standalone `kind: state` YAML document under this pack's active mode.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or parse errors.
    pub fn parse_standalone_state_yaml(&self, bytes: &[u8]) -> Result<StandaloneState> {
        self.mode()?
            .parse_standalone_state_yaml(bytes)
            .map_err(Error::refused)
    }

    /// Parses a standalone `kind: state` JSON value under this pack's active mode.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or parse errors.
    pub fn parse_standalone_state_json(&self, value: &Value) -> Result<StandaloneState> {
        self.mode()?
            .parse_standalone_state_json(value)
            .map_err(Error::refused)
    }

    /// Returns whether `state` is a clean round-opening checkpoint.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if no active mode is available.
    pub fn standalone_is_round_opening(&self, state: &StandaloneState) -> Result<bool> {
        Ok(self.mode()?.standalone_is_round_opening(state))
    }

    /// Extracts the standalone opening state of `round` from `game`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or extraction errors.
    pub fn standalone_from_match_round(&self, game: &Match, round: i32) -> Result<StandaloneState> {
        self.mode()?
            .standalone_from_match_round(game, round)
            .map_err(Error::refused)
    }

    /// Serializes a standalone state into a pure JSON `kind: state` object.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or serialization errors.
    pub fn standalone_to_json_value(
        &self,
        state: &StandaloneState,
        format: MatchFormat,
        runtime_fields: bool,
    ) -> Result<Value> {
        self.mode()?
            .standalone_to_json_value(state, format, runtime_fields)
            .map_err(Error::refused)
    }

    /// Builds an expanded pure-JSON `problem` object for a standalone state.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or serialization errors.
    pub fn standalone_problem_json(
        &self,
        state: &StandaloneState,
        ref_id: Option<&str>,
    ) -> Result<Value> {
        self.mode()?
            .standalone_problem_json(state, ref_id)
            .map_err(Error::refused)
    }

    /// Builds an expanded pure-JSON `problem` object for `target_round` in `game`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode, lookup, or normalization errors.
    pub fn match_problem_json(
        &self,
        game: &Match,
        target_round: i32,
        ref_id: Option<&str>,
    ) -> Result<Value> {
        self.mode()?
            .match_problem_json(game, target_round, ref_id)
            .map_err(Error::refused)
    }

    /// Normalizes a `kind: match` YAML document into canonical compact or expanded form.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode, parsing, or normalization errors.
    pub fn normalize_match_yaml(&self, bytes: &[u8], format: MatchFormat) -> Result<String> {
        self.mode()?
            .normalize_match_yaml(bytes, format)
            .map_err(Error::refused)
    }

    /// Migrates one playable round of a `kind: match` YAML document onto this pack's build.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or migration errors.
    pub fn migrate_match_turn_with_report(
        &self,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<(MigratedMatch, MigrationReport)> {
        self.mode()?
            .migrate_match_turn_with_report(bytes, round)
            .map_err(Error::refused)
    }

    /// Projects one round of a `kind: match` YAML document into its starting combat layout.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or projection errors.
    pub fn project_match_layout_bytes(
        &self,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<ProjectedLayout> {
        self.mode()?
            .project_match_layout_bytes(bytes, round)
            .map_err(Error::refused)
    }

    /// Projects a `layout`, `fight`, or `match` YAML document into its starting
    /// combat [`Layout`], migrating older builds automatically.
    ///
    /// `layout` and `fight` run purely against static [`mechcore_modpack::CompiledRules`]
    /// without requiring any game mode; `match` delegates to the active [`StandardMode`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on unsupported kind, parse,
    /// migration, mode, or projection errors.
    pub fn layout_from_document(
        &self,
        kind: DocumentKind,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<ProjectedLayout> {
        let rules = self.rules();
        match kind {
            DocumentKind::Layout => {
                let stated =
                    mechcore_document::migrate::peek_build(bytes).map_err(Error::refused)?;
                let layout = if rules.is_current_build(stated.as_deref()) {
                    mechcore_document::parse_layout_yaml_with(rules, bytes)
                        .map_err(Error::refused)?
                } else {
                    mechcore_document::migrate::migrate_layout_with_report_in(rules, bytes)
                        .map_err(Error::refused)?
                        .0
                };
                Ok(ProjectedLayout {
                    layout,
                    warnings: Vec::new(),
                })
            }
            DocumentKind::Fight => {
                let stated =
                    mechcore_document::migrate::peek_build(bytes).map_err(Error::refused)?;
                let layout = if rules.is_current_build(stated.as_deref()) {
                    let fight = mechcore_document::parse_fight_yaml_with(rules, bytes)
                        .map_err(Error::refused)?;
                    mechcore_document::fight::project(&fight)
                } else {
                    mechcore_document::migrate::migrate_fight_layout_in(rules, bytes)
                        .map_err(Error::refused)?
                };
                Ok(ProjectedLayout {
                    layout,
                    warnings: Vec::new(),
                })
            }
            DocumentKind::Match => self.project_match_layout_bytes(bytes, round),
            _ => Err(Error::refused(format!(
                "cannot project a combat layout from a {} document",
                kind.name()
            ))),
        }
    }

    /// Captures deployment occupancy geometry for `state` on the active mode's default 1v1 map.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] if no active mode or default 1v1 map exists.
    pub fn board_geometry(&self, state: &SideState) -> Result<BoardGeometry> {
        self.mode()?.board_geometry(state).map_err(Error::refused)
    }

    /// Validates whether `area` is legal for battle skill `skill_id`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode, skill, or area errors.
    pub fn validate_battle_skill_area(&self, skill_id: i32, area: &[Position]) -> Result<()> {
        self.mode()?
            .validate_battle_skill_area(skill_id, area)
            .map_err(Error::refused)
    }

    // ---- Simulation & outcomes ----

    /// Streams canonical frames into a caller-owned sink.
    ///
    /// # Errors
    /// Propagates cancellation, simulation and sink errors.
    pub fn simulate_into<S: mechcore_frame::FrameSink + Send>(
        &self,
        layout: &Layout,
        options: &SimulationOptions<'_>,
        sink: S,
    ) -> Result<StreamSimulationResult<S::Output>> {
        mechcore_simulation::simulate_into_pipelined(&self.simulation, layout, options, sink)
            .map_err(|error| Error::from_simulation(&error))
    }

    /// Streams annotated frames into a caller-owned sink.
    ///
    /// # Errors
    /// Propagates cancellation, simulation and sink errors.
    pub fn simulate_annotated_into<S: mechcore_frame::AnnotatedFrameSink + Send>(
        &self,
        layout: &Layout,
        options: &SimulationOptions<'_>,
        sink: S,
    ) -> Result<StreamSimulationResult<S::Output>> {
        mechcore_simulation::simulate_annotated_into_pipelined(
            &self.simulation,
            layout,
            options,
            sink,
        )
        .map_err(|error| Error::from_simulation(&error))
    }

    /// Collects trajectory hashes and settlement evidence alongside the run summary.
    /// Use this when a host needs duration or surviving units as well as the outcome.
    /// Set `expanded` to collect entity statistics.
    ///
    /// # Errors
    /// Propagates simulation, cancellation and stream validation errors.
    pub fn simulate_settlement(
        &self,
        layout: &Layout,
        options: &SimulationOptions<'_>,
        expanded: bool,
    ) -> Result<StreamSimulationResult<(mechcore_frame::Hashes, SettlementEvidence)>> {
        self.simulate_annotated_into(layout, options, simulate::FightSink::new(expanded))
    }

    /// Computes a fight including its trajectory without retaining the tick history.
    ///
    /// # Errors
    /// Propagates simulation, cancellation and settlement errors.
    pub fn simulate_fight(
        &self,
        layout: &Layout,
        options: &SimulationOptions<'_>,
        expanded: bool,
    ) -> Result<Fight> {
        let run = self.simulate_settlement(layout, options, expanded)?;
        let (hashes, facts) = run
            .output
            .ok_or_else(|| Error::failed("fight did not settle"))?;
        let mut layout = layout.clone().normalized();
        layout.seed = Some(run.seed);
        layout
            .map
            .get_or_insert_with(|| self.rules().default_physical_map().to_owned());
        let trajectory = mechcore_document::fight::Trajectory {
            ticks: u32::try_from(run.steps)
                .map_err(|_| Error::failed("simulation tick count exceeds u32"))?,
            hash: mechcore_document::FightHash {
                profile: mechcore_frame::HASH_PROFILE.to_owned(),
                result: hashes.result_hash,
            },
        };
        self.project_fight(
            layout,
            facts,
            trajectory,
            mechcore_document::Source::Simulator,
            expanded,
        )
    }

    /// Projects settled evidence with its original trajectory and producer.
    ///
    /// # Errors
    /// Returns an error for incompatible builds or unresolved settlement.
    pub fn project_fight(
        &self,
        layout: Layout,
        facts: SettlementEvidence,
        trajectory: mechcore_document::fight::Trajectory,
        source: mechcore_document::Source,
        expanded: bool,
    ) -> Result<Fight> {
        outcome::project(
            self.rules(),
            layout,
            facts,
            trajectory.ticks,
            source,
            Some(trajectory.hash),
            expanded,
        )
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

    /// Simulates `layout` to completion and returns its settled [`Fight`].
    ///
    /// # Errors
    ///
    /// Propagates cancellation, simulator refusals, and settlement errors.
    pub fn fight_outcome(&self, layout: Layout, cancel: &AtomicBool) -> Result<Fight> {
        simulate::fight_outcome_with(&self.simulation, layout, cancel)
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
        outcome::observed_with(self.rules(), layout, facts, tick)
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
        outcome::observed_expanded_with(self.rules(), layout, facts, tick)
    }

    // ---- State & match progression ----

    /// Builds a stateless [`StateContext`] bound to this engine's pack and active mode.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on missing/ambiguous mode or build mismatch.
    pub fn state_context(&self, state: StandaloneState) -> Result<StateContext> {
        let mode = Arc::clone(self.mode()?);
        StateContext::from_standalone_in_mode(Arc::clone(&self.simulation), mode, state)
    }

    /// Parses a JSON `kind: state` object into a [`StateContext`] bound to this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] for non-objects or
    /// [`crate::error::ErrorKind::Refused`] on mode or parse/build failures.
    pub fn state_context_from_json(&self, value: &Value) -> Result<StateContext> {
        let mode = Arc::clone(self.mode()?);
        StateContext::from_json_state_in_mode(Arc::clone(&self.simulation), mode, value)
    }

    /// Parses a YAML `kind: state` document into a [`StateContext`] bound to this pack.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on mode or parse/build failures.
    pub fn state_context_from_yaml(&self, bytes: &[u8]) -> Result<StateContext> {
        let mode = Arc::clone(self.mode()?);
        let state = mode
            .parse_standalone_state_yaml(bytes)
            .map_err(Error::refused)?;
        StateContext::from_standalone_in_mode(Arc::clone(&self.simulation), mode, state)
    }

    /// Deals a new 1v1 [`MatchGame`] in memory bound to this engine's pack.
    ///
    /// # Errors
    ///
    /// Propagates missing/ambiguous mode or invalid seed/map/option refusals.
    pub fn new_match(
        &self,
        seed: Option<i32>,
        map: Option<i32>,
        options: MatchOptions,
    ) -> Result<MatchGame> {
        let mode = Arc::clone(self.mode()?);
        MatchGame::new_match_in_mode(Arc::clone(&self.simulation), mode, seed, map, options)
    }

    /// Loads a `kind: match` file from disk and reopens `round` under this pack.
    ///
    /// # Errors
    ///
    /// Propagates I/O, mode, or reopen validation errors.
    pub fn load_match_file(
        &self,
        path: &Path,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<MatchGame> {
        let mode = Arc::clone(self.mode()?);
        MatchGame::load_match_file_in_mode(
            Arc::clone(&self.simulation),
            mode,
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
    /// Propagates mode or reopen validation errors.
    pub fn reopen_match(
        &self,
        document: Match,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<MatchGame> {
        let mode = Arc::clone(self.mode()?);
        MatchGame::reopen_match_in_mode(
            Arc::clone(&self.simulation),
            mode,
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
    pub fn prepare_session(
        &self,
        kind: DocumentKind,
        input: &Path,
        bytes: &[u8],
        seed: Option<i32>,
        round_filter: Option<i32>,
    ) -> Result<PreparedSession> {
        timeline::prepare_session_with(
            &self.simulation,
            self.mode.as_ref().map_err(String::as_str),
            kind,
            input,
            bytes,
            seed,
            round_filter,
        )
    }

    /// Computes one round [`Timeline`] from a [`RoundSpec`].
    ///
    /// # Errors
    ///
    /// Propagates simulation or timeline assembly errors.
    pub fn compute_round(&self, spec: &RoundSpec) -> Result<ComputedRound> {
        timeline::compute_round(spec)
    }

    /// Computes one round [`Timeline`] with cooperative cancellation.
    ///
    /// # Errors
    ///
    /// Propagates cancellation, simulation, or timeline assembly errors.
    pub fn compute_round_cancellable(
        &self,
        spec: &RoundSpec,
        cancel: &AtomicBool,
    ) -> Result<ComputedRound> {
        timeline::compute_round_cancellable(spec, cancel)
    }

    /// Computes a single-round [`timeline::Timeline`] directly from a [`Layout`].
    ///
    /// # Errors
    ///
    /// Propagates cancellation, build mismatch, layout validation, or simulation
    /// refusal errors.
    pub fn timeline_from_layout(
        &self,
        layout: &Layout,
        seed: Option<i32>,
        parallelism: Parallelism,
        cancel: &AtomicBool,
    ) -> Result<ComputedRound> {
        timeline::timeline_from_layout_with(&self.simulation, layout, seed, parallelism, cancel)
    }
}

/// Validates a base pack or overlay (directory or `.mpack` archive),
/// including full static [`mechcore_modpack::CompiledRules`] and mode
/// cross-table compilation for base packs.
///
/// # Errors
///
/// Returns an error if the manifest, shards, compatibility files, cross-table
/// rule/mode compilation, or declared asset manifest fail validation.
#[cfg(feature = "archive")]
pub fn inspect_pack(
    path: impl AsRef<Path>,
) -> std::result::Result<mechcore_modpack::PackInspection, String> {
    mechcore_modpack::inspect_pack_with(path, |pack| {
        let rules = pack.try_compiled_rules()?;
        StandardMode::validate_all_modes(&rules)
    })
}

/// Validates a `ModPack` directory (including full static and mode cross-table
/// compilation for base packs) and deterministically bundles it into a `.mpack`
/// ZIP archive at `out_path`.
///
/// # Errors
///
/// Returns an error if `dir` is not a valid pack directory, `out_path` already
/// exists without `force`, pack/asset/mode validation fails, or writing fails.
#[cfg(feature = "archive")]
pub fn bundle_pack_dir(
    dir: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
    force: bool,
) -> std::result::Result<mechcore_modpack::BundleReport, String> {
    mechcore_modpack::bundle_pack_dir_with(dir, out_path, force, |pack| {
        let rules = pack.try_compiled_rules()?;
        StandardMode::validate_all_modes(&rules)
    })
}

#[cfg(test)]
mod rules_sharing_tests {
    use super::*;

    #[test]
    fn ambiguous_selection_defers_only_valid_modes() {
        let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
        let mut extra = pack.rules.modes["standard_1v1"].clone();
        Arc::make_mut(&mut pack.rules)
            .modes
            .insert("second".into(), extra.clone());
        let engine = MechEngine::from_pack(&pack).unwrap();
        assert!(
            engine
                .mode()
                .unwrap_err()
                .to_string()
                .contains("multiple modes")
        );

        let broken_opening = extra.scripts["opening.star"]
            .replace("        centers = [(0, -160), (0, -160)],\n", "");
        extra.scripts.insert("opening.star".into(), broken_opening);
        Arc::make_mut(&mut pack.rules)
            .modes
            .insert("second".into(), extra);
        for multiple in [true, false] {
            if !multiple {
                Arc::make_mut(&mut pack.rules).modes.remove("standard_1v1");
            }
            let error = MechEngine::from_pack(&pack).unwrap_err().to_string();
            assert!(
                error.contains("second") && error.contains("centers"),
                "{error}"
            );
        }
    }

    #[test]
    fn engine_shares_one_compiled_rules_arc_and_isolates_parallel_packs() {
        let pack_a = mechcore_modpack::testing::sandbox_pack();
        let engine_a = Arc::new(MechEngine::from_pack(pack_a).expect("sandbox engine"));
        let mode_a = engine_a.mode().expect("sandbox single mode");
        assert!(Arc::ptr_eq(
            engine_a.rules(),
            &engine_a.simulation_catalog().rules
        ));
        assert!(Arc::ptr_eq(engine_a.rules(), &mode_a.rules));
        assert!(Arc::ptr_eq(
            &engine_a.rules().behaviors,
            &mode_a.rules.behaviors
        ));

        // Modeless pack constructs cleanly for standalone Layout/Fight simulation,
        // while mode-dependent match entry points fail closed.
        let mut modeless_pack = pack_a.clone();
        modeless_pack.manifest.version = "2.0.0".to_owned();
        modeless_pack.manifest.compat_build = Some("2.0.0".to_owned());
        let rules_b = Arc::make_mut(&mut modeless_pack.rules);
        let trooper = rules_b.units.remove("trooper").unwrap();
        rules_b.units.insert("vanguard".to_owned(), trooper);
        rules_b.modes.clear();
        let engine_b = Arc::new(MechEngine::from_pack(&modeless_pack).expect("modeless engine"));
        assert!(engine_b.mode().is_err());

        let layout_a = b"kind: layout\nround: 1\nseed: 7\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\n  north:\n    team: red\n    units: [{name: trooper, index: 0, position: {x: 5, y: -50}}]\n";
        let layout_b = b"kind: layout\nround: 1\nseed: 7\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\n  north:\n    team: red\n    units: [{name: vanguard, index: 0, position: {x: 5, y: -50}}]\n";

        let handles: Vec<_> = (0..4)
            .map(|idx| {
                let eng = if idx % 2 == 0 {
                    Arc::clone(&engine_a)
                } else {
                    Arc::clone(&engine_b)
                };
                let (good, bad, expected_build) = if idx % 2 == 0 {
                    (&layout_a[..], &layout_b[..], "1.0.0")
                } else {
                    (&layout_b[..], &layout_a[..], "2.0.0")
                };
                std::thread::spawn(move || {
                    let cancel = AtomicBool::new(false);
                    for _ in 0..4 {
                        assert!(eng.parse_layout(bad).is_err());
                        let parsed = eng.parse_layout(good).expect("own layout parses");
                        assert_eq!(parsed.game_build, expected_build);
                        let fight = eng
                            .fight_outcome(parsed, &cancel)
                            .expect("standalone combat settles");
                        assert_eq!(fight.game_build, expected_build);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    }
}

#[cfg(all(test, feature = "archive"))]
mod archive_pack_tests {
    use super::*;
    use mechcore_modpack::testing::write_sandbox_dir;

    #[test]
    fn compiles_reference_pack_from_mpack_archive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src_dir = tmp.path().join("sandbox");
        write_sandbox_dir(&src_dir).expect("write sandbox dir");
        let mpack = tmp.path().join("reference.mpack");
        bundle_pack_dir(&src_dir, &mpack, false).expect("bundle sandbox pack");
        let engine = MechEngine::load_pack(&mpack).expect("compile .mpack");
        assert!(engine.rules().is_known_unit_name("trooper"));
        assert!(engine.rules().is_known_unit_name("sniper"));
    }

    #[test]
    fn inspect_and_bundle_reject_base_pack_with_uncompilable_native_unit_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bad_pack = tmp.path().join("bad_reference");
        write_sandbox_dir(&bad_pack).expect("write sandbox dir");
        std::fs::create_dir_all(bad_pack.join("compat")).expect("mkdir compat");
        std::fs::write(
            bad_pack.join("compat/native_ids.yaml"),
            "units:\n  trooper: 2147483648\n",
        )
        .expect("write native_ids");

        let inspect_err = inspect_pack(&bad_pack).unwrap_err();
        assert!(inspect_err.contains("overflows i32"), "{inspect_err}");

        let out_mpack = tmp.path().join("bad.mpack");
        let bundle_err = bundle_pack_dir(&bad_pack, &out_mpack, false).unwrap_err();
        assert!(bundle_err.contains("overflows i32"), "{bundle_err}");
        assert!(!out_mpack.exists());
    }
}
