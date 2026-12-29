//! Unified compiled catalog for an explicitly loaded `ModPack`.
//!
//! All build-static document tables, entity specs, semantic bindings, and
//! presentation metadata live in [`CompiledCatalog`] rather than in scattered
//! hardcoded Rust constants.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::{Arc, OnceLock};

thread_local! {
    static ACTIVE_CATALOGS: RefCell<Vec<Arc<CompiledCatalog>>> = const { RefCell::new(Vec::new()) };
}

struct ActiveCatalogGuard;

impl Drop for ActiveCatalogGuard {
    fn drop(&mut self) {
        ACTIVE_CATALOGS.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

use mechcore_modpack::{
    AliasesCatalog, BehaviorSet, CompiledBehaviorSet, CompiledMovementMachine, ContraptionKind,
    ModPack, NativeIds, PACK_RULES_SCHEMA_VERSION, PackRules, ResolvedIds, SemanticBindings,
    compute_fingerprint,
    pack_rules::{
        BattleSkillMapRuleSpec, BattleSkillShapeSpec, LocomotionVisibility, PowerEffectSpec,
        StructureSpec, TechInitOrder, TerrainKind, UnitDomain, decimal_to_q32_trunc,
        derive_semantic_bindings, int_to_q32,
    },
    skills::{ResolvedSkillSlot, SkillSlotRole, SlotUnlock, resolve_unit_skill_slots},
};

use crate::catalog::{BattleSkillMapRule, BattleSkillShape, BattleSkillSpec, NativeFormation};
use crate::compile::EquipmentRow;
use crate::economy::Economy;
use crate::names::Names;
use crate::opening::Setup as OpeningSetup;
use crate::reactor_damage::Table as ReactorDamageTable;
use crate::reinforcement::Config as ReinforcementConfig;
use crate::skill_effects::EffectsTable as SkillEffectsTable;
use crate::targets::{Category, UnitRow};
use crate::territory::{MapDefaults, Territory};

/// Static locomotion transition metadata for a unit with a transition-gated
/// movement ability, in seconds and metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitLocomotionTiming {
    /// Whether this unit occupies the subterranean RVO channel (`main_layer = 0`),
    /// populating `Timeline` `Unit.underground` alongside `Unit.locomotion`.
    pub is_subterranean: bool,
    /// Base `Enter` transition duration in seconds.
    pub enter: f64,
    /// Base `Exit` transition duration in seconds.
    pub exit: f64,
    /// Optional elapsed delay into `Exit` before restoring `Normal` visibility,
    /// in seconds (`exit_reveal_at`).
    pub exit_reveal_at: Option<f64>,
    /// Optional active-phase custom exit range in metres.
    pub exit_range: Option<f64>,
    /// Optional visibility override applied while in the active moving phase.
    pub active_visibility: Option<LocomotionVisibility>,
    /// Whether `Idle -> Attacking` emits a 1-tick un-timed `PassThrough` frame.
    pub idle_to_attack_passthrough: bool,
}

impl UnitLocomotionTiming {
    /// Projects static timing and visibility metadata from a compiled
    /// [`CompiledMovementMachine`].
    #[must_use]
    pub fn from_compiled(machine: &CompiledMovementMachine) -> Self {
        Self {
            is_subterranean: machine.is_subterranean(),
            enter: machine.enter_duration().unwrap_or(0.0),
            exit: machine.exit_duration().unwrap_or(0.0),
            exit_reveal_at: machine.exit_reveal_at(),
            exit_range: machine.exit_range(),
            active_visibility: machine.active_visibility(),
            idle_to_attack_passthrough: machine.idle_to_attack_pass_through(),
        }
    }
}

/// Static locomotion transition-time scaling multipliers derived from one unit
/// technology behavior, preserving exact Q32.32 sequential multiplication and
/// EMP-disabled execution semantics (`tech.emp_immune` and `emp_policy`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocomotionTimeScale {
    pub unit: String,
    /// Sequential Q32.32 `1 + clamp(rate_q32, -1, 0)` multipliers applied on
    /// `EnterStart` when not EMP-disabled.
    pub enter_normal_q32: Vec<i64>,
    /// Sequential Q32.32 multipliers applied on `EnterStart` while EMP-disabled.
    pub enter_under_emp_q32: Vec<i64>,
    /// Sequential Q32.32 multipliers applied on `ExitStart` when not EMP-disabled.
    pub exit_normal_q32: Vec<i64>,
    /// Sequential Q32.32 multipliers applied on `ExitStart` while EMP-disabled.
    pub exit_under_emp_q32: Vec<i64>,
}

/// Build-static identity and deployment geometry for a unit type.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitCatalogEntry {
    pub id: i32,
    pub name: String,
    pub deployable: bool,
    pub footprint: Option<(i64, i64)>,
    pub members: u32,
    pub research_limit: usize,
    pub locomotion: Option<UnitLocomotionTiming>,
}

/// Build-static identity and deployment geometry for a construction type.
#[derive(Clone, Debug, PartialEq)]
pub struct ConstructionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub footprint: Option<(i64, i64)>,
    pub count: u32,
    pub segment_offsets: Vec<f64>,
}

/// Static unit metadata exposed to timeline builders and playback hosts.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitTimelineProfile {
    pub domain: UnitDomain,
    pub collision_radius: f64,
    pub locomotion: Option<UnitLocomotionTiming>,
}

/// Summary of a sweep-override technology on a unit (for timeline rendering).
#[derive(Clone, Debug, PartialEq)]
pub struct SweepOverrideTechSummary {
    pub tech_id: i32,
    pub tech_slug: String,
    pub slot: String,
    pub width_delta: f64,
    pub length_delta: f64,
    pub perpendicular: Option<bool>,
    pub reverse: bool,
    pub fixed_direction: bool,
}

/// Build-static identity and deployment geometry for a contraption type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContraptionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub kind: ContraptionKind,
    pub footprint: Option<(i64, i64)>,
    pub shield_radius: Option<i64>,
}

/// One technology and owning unit whose activation order relative to flank
/// deployment affects runtime initialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitOrderTech {
    pub tech_id: i32,
    pub tech_name: String,
    pub unit_slug: String,
    pub unit_label: String,
}

/// An air-to-ground domain-switching technology paired with an extra-weapon
/// technology on the same air unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandedExtraWeaponPair {
    pub land_tech_id: i32,
    pub land_tech_name: String,
    pub extra_weapon_tech_id: i32,
    pub extra_weapon_tech_name: String,
    pub unit_slug: String,
    pub unit_label: String,
}

/// Generic initialization-order sensitivity metadata derived from catalog
/// unit, technology, and officer effect fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitOrderMetadata {
    /// Cloak technologies whose activation order relative to flank deployment
    /// affects travelling formations.
    pub cloak_techs: Vec<InitOrderTech>,
    /// Ground-to-air domain-switching technologies whose travelling life
    /// corrections depend on research order when paired with air officers.
    pub ground_to_air_techs: Vec<InitOrderTech>,
    /// Terrain-clearing technologies whose activation order relative to flank
    /// deployment affects travelling formations.
    pub terrain_clear_techs: Vec<InitOrderTech>,
    /// Air-to-ground + extra-weapon technology pairs on the same air unit
    /// whose research order interacts with air-unit officers.
    pub landed_extra_weapon_pairs: Vec<LandedExtraWeaponPair>,
    /// Officers whose combat effect targets air units (`mech_type == 1`).
    pub air_officers: Vec<(i32, String)>,
}

/// One choice in the top HUD Energy Tower or Research Center card list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerCardChoiceEntry {
    pub id: i32,
    pub name: String,
    pub supply: i32,
    pub granted: i32,
}

/// Build-configured HUD choices for the Energy Tower and Research Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerCardCatalog {
    pub energy_tower_skills: Vec<TowerCardChoiceEntry>,
    pub blueprints: Vec<TowerCardChoiceEntry>,
}

/// Shape of a committed commander skill deployment preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillPresentationGeometry {
    Line,
    Circle,
    Path,
}

/// Presentation timing and radius (in raw Q32.32 units) for one battle skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillPresentation {
    pub id: i32,
    pub geometry: SkillPresentationGeometry,
    pub radius_q32: i64,
    pub start_time_q32: i64,
    pub interval_time_q32: i64,
    pub count: u32,
}

/// Complete compiled static catalog for one loaded [`ModPack`].
pub struct CompiledCatalog {
    pub rules: Arc<PackRules>,
    pub ids: Arc<ResolvedIds>,
    pub pack_id: String,
    pub pack_version: String,
    pub fingerprint: String,
    pub aliases: AliasesCatalog,
    pub behaviors: Arc<CompiledBehaviorSet>,
    pub build: String,
    pub units: BTreeMap<String, UnitCatalogEntry>,
    units_by_id: BTreeMap<i32, String>,
    pub constructions: BTreeMap<String, ConstructionCatalogEntry>,
    constructions_by_id: BTreeMap<i32, String>,
    pub contraptions: BTreeMap<String, ContraptionCatalogEntry>,
    contraptions_by_id: BTreeMap<i32, String>,
    battle_skills: BTreeMap<String, BattleSkillSpec>,
    battle_skills_by_id: BTreeMap<i32, String>,
    pub bindings: SemanticBindings,
    pub(crate) names: Names,
    pub economy: Economy,
    pub(crate) opening: OpeningSetup,
    pub(crate) reinforcement: ReinforcementConfig,
    pub(crate) territory: MapDefaults,
    pub(crate) experience: BTreeMap<String, Vec<i32>>,
    pub(crate) reactor_damage: ReactorDamageTable,
    pub(crate) skill_effects: SkillEffectsTable,
    pub(crate) equipment_targets: Vec<EquipmentRow>,
    pub(crate) unit_categories: BTreeMap<String, UnitRow>,
    retired_unit_card_ids: BTreeSet<i32>,
    emp_buff_ids: BTreeSet<u32>,
    unit_timeline_profiles: BTreeMap<String, UnitTimelineProfile>,
    resolved_locomotions: BTreeMap<String, CompiledMovementMachine>,
    pub tower_cards: TowerCardCatalog,
    pub skill_presentations: BTreeMap<String, SkillPresentation>,
    pub locomotion_time_scales: BTreeMap<i32, Vec<LocomotionTimeScale>>,
    pub equipment_locomotion_time_scales: BTreeMap<i32, Vec<LocomotionTimeScale>>,
    pub specialist_locomotion_time_scales: BTreeMap<i32, Vec<LocomotionTimeScale>>,
    catalog_json_cache: OnceLock<serde_json::Value>,
}

impl fmt::Debug for CompiledCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompiledCatalog")
            .field("pack_id", &self.pack_id)
            .field("pack_version", &self.pack_version)
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

/// RAII guard restoring the previous thread-local active [`CompiledCatalog`] on drop.
#[cfg(any(test, feature = "mechabellum-tests"))]
pub struct TestScopeGuard(ActiveCatalogGuard);

impl CompiledCatalog {
    /// Pushes `catalog` as the active thread-local catalog until the returned
    /// guard is dropped. Intended for test helpers.
    #[cfg(any(test, feature = "mechabellum-tests"))]
    #[must_use]
    pub fn enter_scope(catalog: &Arc<Self>) -> TestScopeGuard {
        ACTIVE_CATALOGS.with(|stack| stack.borrow_mut().push(Arc::clone(catalog)));
        TestScopeGuard(ActiveCatalogGuard)
    }

    /// Executes `f` with `catalog` bound as the active thread-local catalog for
    /// document parsing, serialization, and validation.
    ///
    /// Nested scopes are supported; the previous active catalog is always
    /// restored on return or unwind.
    pub fn scope<R>(catalog: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        ACTIVE_CATALOGS.with(|stack| stack.borrow_mut().push(Arc::clone(catalog)));
        let _guard = ActiveCatalogGuard;
        f()
    }

    /// Returns the currently scoped [`CompiledCatalog`] on this thread.
    ///
    /// # Errors
    ///
    /// Returns an error if no [`Self::scope`] is active on the current thread.
    pub fn active() -> Result<Arc<Self>, String> {
        ACTIVE_CATALOGS
            .with(|stack| stack.borrow().last().cloned())
            .ok_or_else(|| {
                "no active ModPack catalog scoped: pass a CompiledCatalog or wrap in CompiledCatalog::scope"
                    .to_owned()
            })
    }

    /// Runs `f` with a shared reference to the currently scoped catalog.
    ///
    /// # Panics
    ///
    /// Panics if no [`Self::scope`] is active on the current thread.
    pub fn with_current<R>(f: impl FnOnce(&Self) -> R) -> R {
        let catalog = Self::active()
            .unwrap_or_else(|error| panic!("active compiled catalog failed: {error}"));
        f(&catalog)
    }

    /// Fallible variant of [`Self::with_current`].
    ///
    /// # Errors
    ///
    /// Returns an error if no scope is active or if `f` returns an error.
    pub fn try_with_current<R>(f: impl FnOnce(&Self) -> Result<R, String>) -> Result<R, String> {
        let catalog = Self::active()?;
        f(&catalog)
    }

    /// Loads and caches the synthetic `packs/reference` `ModPack` for tests.
    #[cfg(test)]
    pub(crate) fn test_reference() -> &'static Arc<Self> {
        static REFERENCE: OnceLock<Arc<CompiledCatalog>> = OnceLock::new();
        REFERENCE.get_or_init(|| {
            let dir =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            Arc::new(Self::load_pack(dir).expect("packs/reference loads"))
        })
    }

    /// Loads and caches the external `packs/mechabellum` `ModPack` for opt-in
    /// compatibility and regression tests (`--features mechabellum-tests`).
    ///
    /// # Panics
    ///
    /// Panics if `packs/mechabellum` is unavailable or invalid.
    #[cfg(feature = "mechabellum-tests")]
    #[must_use]
    pub fn test_mechabellum() -> &'static Arc<Self> {
        static MECHABELLUM: OnceLock<Arc<CompiledCatalog>> = OnceLock::new();
        MECHABELLUM.get_or_init(|| {
            let dir =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum");
            Arc::new(Self::load_pack(dir).expect("packs/mechabellum loads"))
        })
    }

    /// Resolves which deployment [`crate::Region`] holds `position` under this catalog's territory.
    #[must_use]
    pub const fn region_of(&self, position: crate::Position) -> crate::Region {
        crate::Region::of_with_flank_min_y(position, self.territory.territory.left_flank.min_y)
    }

    /// Returns a deployment [`crate::Region`]'s rectangle `((min_x, min_y), (max_x, max_y))`
    /// in side-local metres under this catalog's territory.
    #[must_use]
    pub const fn region_bounds(&self, region: crate::Region) -> ((i64, i64), (i64, i64)) {
        let territory = &self.territory.territory;
        let rect = match region {
            crate::Region::Main => &territory.main,
            crate::Region::LeftFlank => &territory.left_flank,
            crate::Region::RightFlank => &territory.right_flank,
        };
        ((rect.min_x, rect.min_y), (rect.max_x, rect.max_y))
    }

    /// Validates that an optional document `build` / `game_build` targets this
    /// catalog's build version.
    ///
    /// # Errors
    ///
    /// Rejects empty strings and builds other than `self.build`.
    pub fn require_build(&self, stated: Option<&str>) -> Result<String, String> {
        match stated {
            None => Ok(self.build.clone()),
            Some(build) if build == self.build => Ok(build.to_owned()),
            Some(build) if build.trim().is_empty() => Err(format!(
                "game build must not be empty (supported build: {})",
                self.build
            )),
            Some(build) => Err(format!(
                "unsupported game build {build}: loaded pack {} targets {}; run `mechcore migrate` to migrate older documents",
                self.pack_id, self.build
            )),
        }
    }

    /// Parses and validates a public layout YAML document against this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::parse_yaml`] errors.
    pub fn parse_layout_yaml(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Layout, String> {
        Self::scope(self, || crate::parse_yaml(bytes))
    }

    /// Parses a layout YAML structure against this catalog before full gameplay validation.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::parse_embedded_yaml`] errors.
    pub fn parse_embedded_layout_yaml(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<crate::Layout, String> {
        Self::scope(self, || crate::parse_embedded_yaml(bytes))
    }

    /// Parses a canonical MCFR `layout.json` against this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::layout::parse_json`] errors.
    pub fn parse_layout_json(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Layout, String> {
        Self::scope(self, || crate::layout::parse_json(bytes))
    }

    /// Serializes a validated layout into canonical YAML under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::canonical_yaml`] errors.
    pub fn canonical_layout_yaml(
        self: &Arc<Self>,
        layout: &crate::Layout,
    ) -> Result<String, String> {
        Self::scope(self, || crate::canonical_yaml(layout.clone()))
    }

    /// Serializes a validated layout into canonical compact or expanded YAML under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::layout::canonical_yaml_with`] errors.
    pub fn canonical_layout_yaml_with(
        self: &Arc<Self>,
        layout: &crate::Layout,
        format: crate::r#match::MatchFormat,
    ) -> Result<String, String> {
        Self::scope(self, || {
            crate::layout::canonical_yaml_with(layout.clone(), format)
        })
    }

    /// Serializes a validated layout into canonical MCFR `layout.json` under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::layout::canonical_json`] errors.
    pub fn canonical_layout_json(
        self: &Arc<Self>,
        layout: &crate::Layout,
    ) -> Result<String, String> {
        Self::scope(self, || crate::layout::canonical_json(layout))
    }

    /// Compiles a validated layout into an execution plan under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::compile_layout`] errors.
    pub fn compile_layout(self: &Arc<Self>, layout: crate::Layout) -> Result<crate::Plan, String> {
        Self::scope(self, || crate::compile_layout(layout))
    }

    /// Compiles a deployment observation layout (permitting empty sides) under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::compile::compile_placement_layout`] errors.
    pub fn compile_placement_layout(
        self: &Arc<Self>,
        layout: crate::Layout,
    ) -> Result<crate::Plan, String> {
        Self::scope(self, || crate::compile::compile_placement_layout(layout))
    }

    /// Compiles a JSON layout value under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::compile`] errors.
    pub fn compile_layout_value(
        self: &Arc<Self>,
        value: &serde_json::Value,
    ) -> Result<crate::Plan, String> {
        Self::scope(self, || crate::compile(value))
    }

    /// Parses a standalone `state` YAML document under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::standalone::StandaloneState::from_yaml_bytes`] errors.
    pub fn parse_standalone_state_yaml(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<crate::standalone::StandaloneState, String> {
        Self::scope(self, || {
            crate::standalone::StandaloneState::from_yaml_bytes(bytes)
        })
    }

    /// Parses a standalone `state` JSON document under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::standalone::StandaloneState::from_json_value`] errors.
    pub fn parse_standalone_state_json(
        self: &Arc<Self>,
        value: &serde_json::Value,
    ) -> Result<crate::standalone::StandaloneState, String> {
        Self::scope(self, || {
            crate::standalone::StandaloneState::from_json_value(value)
        })
    }

    /// Captures deployment occupancy geometry for `state` under this catalog.
    #[must_use]
    pub fn board_geometry(
        self: &Arc<Self>,
        state: &crate::r#match::SideState,
    ) -> crate::rules::BoardGeometry {
        Self::scope(self, || crate::rules::BoardGeometry::new(state))
    }

    /// Validates whether `area` is legal for battle skill `skill_id` under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::rules::validate_battle_skill_area`] errors.
    pub fn validate_battle_skill_area(
        self: &Arc<Self>,
        skill_id: i32,
        area: &[crate::Position],
    ) -> Result<(), String> {
        Self::scope(self, || {
            crate::rules::validate_battle_skill_area(skill_id, area)
        })
    }

    /// Migrates a historical layout YAML document onto this catalog's build.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::migrate::migrate_layout_with_report`] errors.
    pub fn migrate_layout_with_report(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<(crate::Layout, crate::migrate::MigrationReport), String> {
        Self::scope(self, || crate::migrate::migrate_layout_with_report(bytes))
    }

    /// Projects a historical fight YAML document's starting layout onto this catalog's build.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::migrate::migrate_fight_layout`] errors.
    pub fn migrate_fight_layout(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Layout, String> {
        Self::scope(self, || crate::migrate::migrate_fight_layout(bytes))
    }

    /// Migrates one match round onto this catalog's build.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::migrate::migrate_match_turn_with_report`] errors.
    pub fn migrate_match_turn_with_report(
        self: &Arc<Self>,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<
        (
            crate::migrate::MigratedMatch,
            crate::migrate::MigrationReport,
        ),
        String,
    > {
        Self::scope(self, || {
            crate::migrate::migrate_match_turn_with_report(bytes, round)
        })
    }

    /// Adapts all rounds of a match YAML document onto this catalog's build for playback.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::migrate::adapt_match_all_rounds`] errors.
    pub fn adapt_match_all_rounds(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<crate::opening::Stated, String> {
        Self::scope(self, || crate::migrate::adapt_match_all_rounds(bytes))
    }

    /// Projects one round of a match YAML document into its starting combat layout.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::project::match_layout_bytes`] errors.
    pub fn project_match_layout_bytes(
        self: &Arc<Self>,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<crate::project::ProjectedLayout, String> {
        Self::scope(self, || crate::project::match_layout_bytes(bytes, round))
    }

    /// Loads and compiles a [`ModPack`] directory at runtime.
    ///
    /// # Errors
    ///
    /// Returns an error if the pack cannot be read or fails validation.
    pub fn load_pack(base_dir: impl AsRef<std::path::Path>) -> Result<Self, String> {
        let pack = ModPack::load(base_dir)?;
        Self::from_pack(&pack)
    }

    /// Loads and compiles a [`ModPack`] directory with overlays at runtime.
    ///
    /// # Errors
    ///
    /// Returns an error if the base pack, any overlay, or compilation fails validation.
    pub fn load_pack_with_overlays(
        base_dir: impl AsRef<std::path::Path>,
        overlays: &[impl AsRef<std::path::Path>],
    ) -> Result<Self, String> {
        let pack = ModPack::load_with_overlays(base_dir, overlays)?;
        Self::from_pack(&pack)
    }

    /// Validates a base pack or overlay (directory or `.mpack` archive),
    /// including full [`CompiledCatalog`] cross-table compilation for base packs.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest, shards, compatibility files,
    /// [`CompiledCatalog`] compilation, or declared asset manifest fail validation.
    #[cfg(feature = "archive")]
    pub fn inspect_pack(
        path: impl AsRef<std::path::Path>,
    ) -> Result<mechcore_modpack::PackInspection, String> {
        mechcore_modpack::inspect_pack_with(path, |pack| Self::from_pack(pack).map(|_| ()))
    }

    /// Validates a `ModPack` directory (including full [`CompiledCatalog`]
    /// cross-table compilation for base packs) and deterministically bundles it
    /// into a `.mpack` ZIP archive at `out_path`.
    ///
    /// # Errors
    ///
    /// Returns an error if `dir` is not a valid pack directory, `out_path`
    /// already exists without `force`, pack/asset/[`CompiledCatalog`] validation
    /// fails, or writing the archive fails.
    #[cfg(feature = "archive")]
    pub fn bundle_pack_dir(
        dir: impl AsRef<std::path::Path>,
        out_path: impl AsRef<std::path::Path>,
        force: bool,
    ) -> Result<mechcore_modpack::BundleReport, String> {
        mechcore_modpack::bundle_pack_dir_with(dir, out_path, force, |pack| {
            Self::from_pack(pack).map(|_| ())
        })
    }

    /// Compiles a [`CompiledCatalog`] from a loaded [`ModPack`].
    ///
    /// # Errors
    ///
    /// Returns an error if cross-table validation fails.
    pub fn from_pack(pack: &ModPack) -> Result<Self, String> {
        let behavior_set = BehaviorSet::from_rules(&pack.rules)?;
        let behaviors = Arc::new(behavior_set.compile_for_rules(&pack.rules)?);
        let build = pack.manifest.effective_compat_build().to_owned();
        Self::from_parts(
            Arc::clone(&pack.rules),
            pack.native_ids.as_deref(),
            pack.manifest.id.clone(),
            pack.manifest.version.clone(),
            build,
            pack.fingerprint.clone(),
            pack.aliases.clone(),
            behaviors,
        )
    }

    /// Compiles a [`CompiledCatalog`] directly from parsed [`PackRules`] and
    /// optional [`NativeIds`].
    ///
    /// # Errors
    ///
    /// Returns an error if validation or cross-table compilation fails.
    pub fn from_rules(
        rules: Arc<PackRules>,
        native_ids: Option<&NativeIds>,
    ) -> Result<Self, String> {
        rules.validate()?;
        let behavior_set = BehaviorSet::from_rules(&rules)?;
        let behaviors = Arc::new(behavior_set.compile_for_rules(&rules)?);
        let fingerprint = compute_fingerprint(&rules, native_ids, &behavior_set)?;
        let build = rules.build.clone().unwrap_or_else(|| "inline".to_owned());
        Self::from_parts(
            rules,
            native_ids,
            "inline".to_owned(),
            build.clone(),
            build,
            fingerprint,
            AliasesCatalog::default(),
            behaviors,
        )
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn from_parts(
        rules: Arc<PackRules>,
        native_ids: Option<&NativeIds>,
        pack_id: String,
        pack_version: String,
        build: String,
        fingerprint: String,
        aliases: AliasesCatalog,
        behaviors: Arc<CompiledBehaviorSet>,
    ) -> Result<Self, String> {
        let ids = Arc::new(ResolvedIds::resolve(&rules, native_ids)?);
        for (slug, tpl) in &rules.behaviors {
            tpl.validate(slug)?;
        }

        // 1. Units (deployable + spawned-only) & timeline profiles.
        let mut units = BTreeMap::new();
        let mut units_by_id = BTreeMap::new();
        let mut unit_timeline_profiles = BTreeMap::new();
        let mut resolved_locomotions = BTreeMap::new();
        for (name, spec) in &rules.units {
            let raw_id = ids
                .unit_id(name)
                .ok_or_else(|| format!("missing resolved id for unit {name:?}"))?;
            let id = i32::try_from(raw_id)
                .map_err(|_| format!("unit {name} id {raw_id} overflows i32"))?;
            #[allow(
                clippy::cast_possible_truncation,
                reason = "deployable formation footprints are validated positive whole metres"
            )]
            let footprint = spec.deployable.then_some((
                spec.formation.footprint.width.round() as i64,
                spec.formation.footprint.depth.round() as i64,
            ));
            let resolved_loco = rules.resolve_unit_locomotion(name)?;
            let locomotion = resolved_loco
                .as_ref()
                .map(UnitLocomotionTiming::from_compiled);
            if let Some(resolved) = resolved_loco {
                resolved_locomotions.insert(name.clone(), resolved);
            }
            let research_limit = spec
                .research_limit
                .unwrap_or(rules.world.default_research_limit);
            units_by_id.insert(id, name.clone());
            units.insert(
                name.clone(),
                UnitCatalogEntry {
                    id,
                    name: name.clone(),
                    deployable: spec.deployable,
                    footprint,
                    members: spec.formation.members,
                    research_limit,
                    locomotion,
                },
            );

            unit_timeline_profiles.insert(
                name.clone(),
                UnitTimelineProfile {
                    domain: spec.domain,
                    collision_radius: spec.collision_radius,
                    locomotion,
                },
            );
        }

        // 2. Constructions (fortifications).
        let mut constructions = BTreeMap::new();
        let mut constructions_by_id = BTreeMap::new();
        for (name, spec) in &rules.structures {
            let StructureSpec::Fortification {
                footprint,
                segment_offsets,
                ..
            } = spec
            else {
                continue;
            };
            let &id = ids
                .fortifications
                .get(name)
                .ok_or_else(|| format!("missing resolved id for fortification {name:?}"))?;
            let count = u32::try_from(segment_offsets.len()).map_err(|_| {
                format!("fortification {name:?} segment_offsets count overflows u32")
            })?;
            constructions_by_id.insert(id, name.clone());
            constructions.insert(
                name.clone(),
                ConstructionCatalogEntry {
                    id,
                    name: name.clone(),
                    footprint: Some((footprint.width, footprint.depth)),
                    count,
                    segment_offsets: segment_offsets.clone(),
                },
            );
        }

        // 3. Contraptions.
        let mut contraptions = BTreeMap::new();
        let mut contraptions_by_id = BTreeMap::new();
        for (name, spec) in &rules.contraptions {
            let &id = ids
                .contraptions
                .get(name)
                .ok_or_else(|| format!("missing resolved id for contraption {name:?}"))?;
            let kind = spec.kind();
            let shield_radius = spec.shield_radius_metres();
            let footprint = spec.footprint().map(|fp| (fp.width, fp.depth));
            contraptions_by_id.insert(id, name.clone());
            contraptions.insert(
                name.clone(),
                ContraptionCatalogEntry {
                    id,
                    name: name.clone(),
                    kind,
                    footprint,
                    shield_radius,
                },
            );
        }

        // 4. Battle skills (powers with deployment) & player presentation geometry.
        let mut battle_skills = BTreeMap::new();
        let mut battle_skills_by_id = BTreeMap::new();
        let mut skill_presentations = BTreeMap::new();
        for (name, power) in &rules.powers {
            let Some(deploy) = power.deployment else {
                continue;
            };
            let &power_id = ids
                .powers
                .get(name)
                .ok_or_else(|| format!("missing resolved id for power {name:?}"))?;
            let shape = match deploy.shape {
                BattleSkillShapeSpec::Circle { radius } => BattleSkillShape::Circle { radius },
                BattleSkillShapeSpec::RandomCircle {
                    outer_radius,
                    radius,
                } => BattleSkillShape::RandomCircle {
                    outer_radius,
                    radius,
                },
                BattleSkillShapeSpec::Line { width, length } => {
                    BattleSkillShape::Line { width, length }
                }
                BattleSkillShapeSpec::Path { width, max_segment } => {
                    BattleSkillShape::Path { width, max_segment }
                }
            };
            let map_rule = match deploy.map_rule {
                BattleSkillMapRuleSpec::Overlap => BattleSkillMapRule::Overlap,
                BattleSkillMapRuleSpec::Center => BattleSkillMapRule::Center,
                BattleSkillMapRuleSpec::Contained => BattleSkillMapRule::Contained,
            };
            let spec = BattleSkillSpec {
                commander_skill_id: power_id,
                positions: deploy.positions,
                shape,
                map_rule,
                tower_exclusion_radius: deploy.tower_exclusion_radius,
            };
            battle_skills_by_id.insert(power_id, name.clone());
            battle_skills.insert(name.clone(), spec);

            let geometry = match shape {
                BattleSkillShape::Line { .. } => SkillPresentationGeometry::Line,
                BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                    SkillPresentationGeometry::Circle
                }
                BattleSkillShape::Path { .. } => SkillPresentationGeometry::Path,
            };
            let outer_radius_q32 = int_to_q32(deploy.shape.outer_span_metres());
            let sub_radius_q32 = int_to_q32(deploy.shape.sub_radius_metres());
            let presentation = match &power.effect {
                PowerEffectSpec::Terrain {
                    start_time,
                    interval,
                    count,
                    ..
                } => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: sub_radius_q32,
                    start_time_q32: decimal_to_q32_trunc(*start_time)?,
                    interval_time_q32: decimal_to_q32_trunc(*interval)?,
                    count: *count,
                }),
                PowerEffectSpec::Damage {
                    start_time,
                    interval,
                    count,
                    ..
                } => {
                    let radius = match shape {
                        BattleSkillShape::Line { .. } | BattleSkillShape::Path { .. } => {
                            sub_radius_q32
                        }
                        BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                            outer_radius_q32
                        }
                    };
                    Some(SkillPresentation {
                        id: power_id,
                        geometry,
                        radius_q32: radius,
                        start_time_q32: decimal_to_q32_trunc(*start_time)?,
                        interval_time_q32: decimal_to_q32_trunc(*interval)?,
                        count: *count,
                    })
                }
                PowerEffectSpec::Support { start_time, .. } => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: outer_radius_q32,
                    // Support-unit countdown adds the 1 s appear duration (1 << 32).
                    start_time_q32: decimal_to_q32_trunc(*start_time)? + (1_i64 << 32),
                    interval_time_q32: 0,
                    count: 1,
                }),
                PowerEffectSpec::Buff { start_time, .. }
                | PowerEffectSpec::Shield { start_time, .. } => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: outer_radius_q32,
                    start_time_q32: decimal_to_q32_trunc(*start_time)?,
                    interval_time_q32: 0,
                    count: 1,
                }),
                PowerEffectSpec::Waypoint => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: sub_radius_q32,
                    start_time_q32: 0,
                    interval_time_q32: 0,
                    count: 1,
                }),
                PowerEffectSpec::DeploymentAction { .. } => None,
            };
            if let Some(pres) = presentation {
                skill_presentations.insert(name.clone(), pres);
            }
        }

        // 5. Semantic bindings.
        let bindings = derive_semantic_bindings(&rules, &ids);

        // 6. Sub-tables.
        let economy = Economy::from_pack_rules(&rules, &ids)?;
        let deployable_unit_ids: BTreeMap<String, i32> = units
            .values()
            .filter(|entry| entry.deployable)
            .map(|entry| (entry.name.clone(), entry.id))
            .collect();
        let names = Names::from_pack_rules(&rules, &ids, &deployable_unit_ids)?;
        let opening = OpeningSetup::from_pack_rules(&rules, &ids)?;
        let reinforcement = ReinforcementConfig::from_pack_rules(&rules, &ids)?;
        let territory = MapDefaults::from_pack_rules(&rules, &ids)?;
        let experience = crate::experience::from_pack_rules(&rules)?;
        let reactor_damage = ReactorDamageTable::from_pack_rules(&rules, &ids)?;
        let skill_effects = SkillEffectsTable::from_pack_rules(&rules, &ids)?;
        let equipment_targets = crate::compile::equipment_rows_from_rules(&rules, &ids);
        let unit_categories: BTreeMap<String, UnitRow> =
            crate::targets::unit_rows_from_rules(&rules)
                .into_iter()
                .map(|row| (row.type_name.clone(), row))
                .collect();

        let retired_unit_card_ids: BTreeSet<i32> = rules
            .primary_mode()
            .into_iter()
            .flat_map(|mode| mode.reinforcements.unit_cards.iter())
            .filter(|card| card.retired)
            .filter_map(|card| ids.unit_cards.get(&card.slug).copied())
            .collect();

        let emp_buff_ids: BTreeSet<u32> = rules
            .collect_emp_buff_slugs()
            .iter()
            .filter_map(|slug| ids.buff_id(slug))
            .collect();

        // 7. Player presentation tables (sorted by ID to match HUD order).
        let mut energy_tower_cards: Vec<TowerCardChoiceEntry> = rules
            .facility_actions
            .iter()
            .filter_map(|(slug, action)| {
                let &id = ids.facility_actions.get(slug)?;
                Some(TowerCardChoiceEntry {
                    id,
                    name: slug.clone(),
                    supply: action.supply,
                    granted: action.granted,
                })
            })
            .collect();
        energy_tower_cards.sort_by_key(|row| row.id);

        let mut blueprint_cards: Vec<TowerCardChoiceEntry> = rules
            .facility_upgrades
            .iter()
            .filter_map(|(slug, upg)| {
                let &id = ids.facility_upgrades.get(slug)?;
                Some(TowerCardChoiceEntry {
                    id,
                    name: slug.clone(),
                    supply: upg.supply,
                    granted: 0,
                })
            })
            .collect();
        blueprint_cards.sort_by_key(|row| row.id);

        let tower_cards = TowerCardCatalog {
            energy_tower_skills: energy_tower_cards,
            blueprints: blueprint_cards,
        };

        let mut locomotion_time_scales: BTreeMap<i32, Vec<LocomotionTimeScale>> = BTreeMap::new();
        let mut equipment_locomotion_time_scales: BTreeMap<i32, Vec<LocomotionTimeScale>> =
            BTreeMap::new();
        let mut specialist_locomotion_time_scales: BTreeMap<i32, Vec<LocomotionTimeScale>> =
            BTreeMap::new();
        for (key, machine) in behaviors.iter() {
            match key {
                mechcore_modpack::BehaviorOwnerKey::Technology { unit, tech, .. } => {
                    let Some(unit_spec) = rules.units.get(unit) else {
                        continue;
                    };
                    let Some(loco) = resolved_locomotions.get(unit) else {
                        continue;
                    };
                    let emp_immune = unit_spec
                        .technologies
                        .get(tech)
                        .is_some_and(|spec| spec.emp_immune);
                    let enter_states = loco.start_event_state_values(false);
                    let exit_states = loco.start_event_state_values(true);
                    let enter_normal_q32 = loco
                        .enter_scale_pair()
                        .map(|(ev, act)| {
                            machine.movement_transition_scale_multipliers_q32_with_states(
                                ev,
                                act,
                                false,
                                &enter_states,
                            )
                        })
                        .unwrap_or_default();
                    let enter_under_emp_q32 = if emp_immune {
                        enter_normal_q32.clone()
                    } else {
                        loco.enter_scale_pair()
                            .map(|(ev, act)| {
                                machine.movement_transition_scale_multipliers_q32_with_states(
                                    ev,
                                    act,
                                    true,
                                    &enter_states,
                                )
                            })
                            .unwrap_or_default()
                    };
                    let exit_normal_q32 = loco
                        .exit_scale_pair()
                        .map(|(ev, act)| {
                            machine.movement_transition_scale_multipliers_q32_with_states(
                                ev,
                                act,
                                false,
                                &exit_states,
                            )
                        })
                        .unwrap_or_default();
                    let exit_under_emp_q32 = if emp_immune {
                        exit_normal_q32.clone()
                    } else {
                        loco.exit_scale_pair()
                            .map(|(ev, act)| {
                                machine.movement_transition_scale_multipliers_q32_with_states(
                                    ev,
                                    act,
                                    true,
                                    &exit_states,
                                )
                            })
                            .unwrap_or_default()
                    };
                    let has_any = !enter_normal_q32.is_empty()
                        || !enter_under_emp_q32.is_empty()
                        || !exit_normal_q32.is_empty()
                        || !exit_under_emp_q32.is_empty();
                    if has_any && let Some(tech_id) = ids.technology_id(unit, tech) {
                        locomotion_time_scales.entry(tech_id).or_default().push(
                            LocomotionTimeScale {
                                unit: unit.clone(),
                                enter_normal_q32,
                                enter_under_emp_q32,
                                exit_normal_q32,
                                exit_under_emp_q32,
                            },
                        );
                    }
                }
                mechcore_modpack::BehaviorOwnerKey::Equipment { slug, .. } => {
                    let Some(&equip_id) = ids.equipments.get(slug) else {
                        continue;
                    };
                    let Some(equip_spec) = rules.equipments.get(slug) else {
                        continue;
                    };
                    for (unit_slug, unit_spec) in &rules.units {
                        let Some(loco) = resolved_locomotions.get(unit_slug) else {
                            continue;
                        };
                        if unit_spec.price.as_ref().is_some_and(|p| !p.wears_equipment) {
                            continue;
                        }
                        if equip_spec.filter.as_ref().is_some_and(|filter| {
                            unit_categories
                                .get(unit_slug)
                                .is_none_or(|row| !filter.matches(&row.as_category()))
                        }) {
                            continue;
                        }
                        let enter_states = loco.start_event_state_values(false);
                        let exit_states = loco.start_event_state_values(true);
                        // Equipment behaviors are never EMP-disabled (`affected_by_emp` is false).
                        let enter_normal_q32 = loco
                            .enter_scale_pair()
                            .map(|(ev, act)| {
                                machine.movement_transition_scale_multipliers_q32_with_states(
                                    ev,
                                    act,
                                    false,
                                    &enter_states,
                                )
                            })
                            .unwrap_or_default();
                        let exit_normal_q32 = loco
                            .exit_scale_pair()
                            .map(|(ev, act)| {
                                machine.movement_transition_scale_multipliers_q32_with_states(
                                    ev,
                                    act,
                                    false,
                                    &exit_states,
                                )
                            })
                            .unwrap_or_default();
                        if !enter_normal_q32.is_empty() || !exit_normal_q32.is_empty() {
                            equipment_locomotion_time_scales
                                .entry(equip_id)
                                .or_default()
                                .push(LocomotionTimeScale {
                                    unit: unit_slug.clone(),
                                    enter_under_emp_q32: enter_normal_q32.clone(),
                                    enter_normal_q32,
                                    exit_under_emp_q32: exit_normal_q32.clone(),
                                    exit_normal_q32,
                                });
                        }
                    }
                }
                mechcore_modpack::BehaviorOwnerKey::Specialist { slug, .. } => {
                    let Some(&spec_id) = ids.specialists.get(slug) else {
                        continue;
                    };
                    let Some(spec) = rules.specialists.get(slug) else {
                        continue;
                    };
                    if spec.deferred {
                        continue;
                    }
                    for unit_slug in rules.units.keys() {
                        let Some(loco) = resolved_locomotions.get(unit_slug) else {
                            continue;
                        };
                        if spec.filter.as_ref().is_some_and(|filter| {
                            unit_categories
                                .get(unit_slug)
                                .is_none_or(|row| !filter.matches(&row.as_category()))
                        }) {
                            continue;
                        }
                        let enter_states = loco.start_event_state_values(false);
                        let exit_states = loco.start_event_state_values(true);
                        // Specialist behaviors are EMP-immune (`affected_by_emp` is false).
                        let enter_normal_q32 = loco
                            .enter_scale_pair()
                            .map(|(ev, act)| {
                                machine.movement_transition_scale_multipliers_q32_with_states(
                                    ev,
                                    act,
                                    false,
                                    &enter_states,
                                )
                            })
                            .unwrap_or_default();
                        let exit_normal_q32 = loco
                            .exit_scale_pair()
                            .map(|(ev, act)| {
                                machine.movement_transition_scale_multipliers_q32_with_states(
                                    ev,
                                    act,
                                    false,
                                    &exit_states,
                                )
                            })
                            .unwrap_or_default();
                        if !enter_normal_q32.is_empty() || !exit_normal_q32.is_empty() {
                            specialist_locomotion_time_scales
                                .entry(spec_id)
                                .or_default()
                                .push(LocomotionTimeScale {
                                    unit: unit_slug.clone(),
                                    enter_under_emp_q32: enter_normal_q32.clone(),
                                    enter_normal_q32,
                                    exit_under_emp_q32: exit_normal_q32.clone(),
                                    exit_normal_q32,
                                });
                        }
                    }
                }
                _ => {}
            }
        }

        Ok(Self {
            rules,
            ids,
            pack_id,
            pack_version,
            fingerprint,
            aliases,
            behaviors,
            build,
            units,
            units_by_id,
            constructions,
            constructions_by_id,
            contraptions,
            contraptions_by_id,
            battle_skills,
            battle_skills_by_id,
            bindings,
            names,
            economy,
            opening,
            reinforcement,
            territory,
            experience,
            reactor_damage,
            skill_effects,
            equipment_targets,
            unit_categories,
            retired_unit_card_ids,
            emp_buff_ids,
            unit_timeline_profiles,
            resolved_locomotions,
            tower_cards,
            skill_presentations,
            locomotion_time_scales,
            equipment_locomotion_time_scales,
            specialist_locomotion_time_scales,
            catalog_json_cache: OnceLock::new(),
        })
    }

    /// Exports this catalog's lossless [`PackRules`] as cached JSON with
    /// `schema_version: 2` and `build` populated.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn export_json(&self) -> Result<serde_json::Value, String> {
        if let Some(cached) = self.catalog_json_cache.get() {
            return Ok(cached.clone());
        }
        let mut exported = (*self.rules).clone();
        exported.schema_version = PACK_RULES_SCHEMA_VERSION;
        exported.build = Some(self.build.clone());
        let value = serde_json::to_value(&exported)
            .map_err(|error| format!("cannot serialize pack rules catalog: {error}"))?;
        let _ = self.catalog_json_cache.set(value.clone());
        Ok(value)
    }

    // ---- Entity lookups ----

    /// Resolves a deployable unit type ID to its canonical name and deployment footprint.
    #[must_use]
    pub fn unit_type_from_id(&self, id: i32) -> Option<(&str, (i64, i64))> {
        let name = self.units_by_id.get(&id)?;
        let entry = self.units.get(name)?;
        if !entry.deployable {
            return None;
        }
        Some((entry.name.as_str(), entry.footprint?))
    }

    /// Resolves any unit type ID (including spawned-only units) to its canonical name.
    #[must_use]
    pub fn any_unit_name_from_id(&self, id: u32) -> Option<&str> {
        let id = i32::try_from(id).ok()?;
        self.units_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a deployable unit type name to its native unit ID.
    #[must_use]
    pub fn unit_id_from_type(&self, type_name: &str) -> Option<i32> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(entry.id)
    }

    /// Resolves a deployable unit type name to its formation spec.
    #[must_use]
    pub(crate) fn resolve_unit_type(
        &self,
        type_name: &str,
    ) -> Option<crate::catalog::FormationSpec> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(crate::catalog::FormationSpec {
            native: NativeFormation::Unit(entry.id),
            footprint: entry.footprint,
        })
    }

    /// Returns whether `name` identifies any unit type in this build (deployable or spawned).
    #[must_use]
    pub fn is_known_unit_name(&self, name: &str) -> bool {
        self.units.contains_key(name)
    }

    /// Returns static member count per placement for a deployable unit type.
    #[must_use]
    pub fn unit_member_count(&self, type_name: &str) -> Option<u32> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(entry.members)
    }

    /// Returns static locomotion timing metadata for a unit with a special
    /// movement ability, if configured.
    #[must_use]
    pub fn unit_locomotion(&self, type_name: &str) -> Option<UnitLocomotionTiming> {
        self.units.get(type_name)?.locomotion
    }

    /// Returns the compile-time compiled [`CompiledMovementMachine`] for a unit
    /// (with movement templates already expanded and validated), if configured.
    #[must_use]
    pub fn resolved_unit_locomotion(&self, type_name: &str) -> Option<&CompiledMovementMachine> {
        self.resolved_locomotions.get(type_name)
    }

    /// Resolves a native construction type ID to its canonical name and footprint.
    #[must_use]
    pub fn construction_type_from_id(&self, id: i32) -> Option<(&str, (i64, i64))> {
        let name = self.constructions_by_id.get(&id)?;
        let entry = self.constructions.get(name)?;
        Some((entry.name.as_str(), entry.footprint?))
    }

    /// Resolves a construction type name to its formation spec.
    #[must_use]
    pub(crate) fn resolve_construction_type(
        &self,
        type_name: &str,
    ) -> Option<crate::catalog::FormationSpec> {
        let entry = self.constructions.get(type_name)?;
        Some(crate::catalog::FormationSpec {
            native: NativeFormation::Construction(entry.id),
            footprint: entry.footprint,
        })
    }

    /// Static segment count per placement for a construction type.
    #[must_use]
    pub fn construction_segment_count(&self, type_name: &str) -> Option<u32> {
        Some(self.constructions.get(type_name)?.count)
    }

    /// Resolves a native contraption type ID to its canonical name.
    #[must_use]
    pub fn contraption_type_from_id(&self, id: i32) -> Option<&str> {
        self.contraptions_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a contraption type name to its semantic [`ContraptionKind`].
    #[must_use]
    pub fn contraption_kind(&self, type_name: &str) -> Option<ContraptionKind> {
        self.contraptions.get(type_name).map(|entry| entry.kind)
    }

    /// Resolves a native contraption type ID to its semantic [`ContraptionKind`].
    #[must_use]
    pub fn contraption_kind_from_id(&self, id: i32) -> Option<ContraptionKind> {
        let name = self.contraptions_by_id.get(&id)?;
        self.contraptions.get(name).map(|entry| entry.kind)
    }

    /// Returns the shield radius in whole metres for a shield contraption ID.
    #[must_use]
    pub fn contraption_shield_radius(&self, id: i32) -> Option<i64> {
        let name = self.contraptions_by_id.get(&id)?;
        self.contraptions.get(name)?.shield_radius
    }

    /// Returns the shield radius in whole metres for the pack's shield contraption.
    #[must_use]
    pub fn default_shield_radius(&self) -> i64 {
        self.contraptions
            .values()
            .find_map(|entry| entry.shield_radius)
            .unwrap_or(70)
    }

    /// Resolves a contraption type name to its formation spec.
    #[must_use]
    pub(crate) fn resolve_contraption_type(
        &self,
        type_name: &str,
    ) -> Option<crate::catalog::FormationSpec> {
        let entry = self.contraptions.get(type_name)?;
        Some(crate::catalog::FormationSpec {
            native: NativeFormation::Contraption(entry.id),
            footprint: entry.footprint,
        })
    }

    /// Resolves a native commander-skill ID to its public battle-skill name.
    #[must_use]
    pub fn battle_skill_type_from_id(&self, id: i32) -> Option<&str> {
        self.battle_skills_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a public battle-skill name to its spec.
    #[must_use]
    pub(crate) fn resolve_battle_skill_type(&self, type_name: &str) -> Option<BattleSkillSpec> {
        self.battle_skills.get(type_name).copied()
    }

    /// Resolves a public battle-skill name to its native commander-skill ID.
    #[must_use]
    pub fn battle_skill_id(&self, type_name: &str) -> Option<i32> {
        self.battle_skills
            .get(type_name)
            .map(|spec| spec.commander_skill_id)
    }

    // ---- Semantic bindings ----

    /// Maximum researched technologies for one unit type on one side.
    #[must_use]
    pub fn research_limit(&self, unit_id: i32) -> usize {
        self.units_by_id
            .get(&unit_id)
            .and_then(|name| self.units.get(name))
            .map_or(self.bindings.default_research_limit, |entry| {
                entry.research_limit
            })
    }

    /// The officer a chain blueprint grants.
    #[must_use]
    pub fn chain_officer(&self, blueprint: i32) -> Option<i32> {
        self.bindings
            .chain_blueprints
            .iter()
            .find(|(chain, _)| *chain == blueprint)
            .map(|(_, officer)| *officer)
    }

    /// The chain blueprint that grants an officer.
    #[must_use]
    pub fn chain_blueprint(&self, officer: i32) -> Option<i32> {
        self.bindings
            .chain_blueprints
            .iter()
            .find(|(_, granted)| *granted == officer)
            .map(|(blueprint, _)| *blueprint)
    }

    /// Whether an equipment item grants persistent mobility.
    #[must_use]
    pub fn is_mobility_equipment(&self, equipment_id: i32) -> bool {
        self.bindings.mobility_equipments.contains(&equipment_id)
    }

    /// Whether a technology grants persistent mobility to `unit_type_name`.
    #[must_use]
    pub fn is_mobility_tech_for(&self, tech_id: i32, unit_type_name: &str) -> bool {
        self.bindings
            .mobility_techs
            .iter()
            .any(|(id, unit)| *id == tech_id && unit == unit_type_name)
    }

    /// Whether a commander skill is a redeploy skill.
    #[must_use]
    pub fn is_redeploy_skill(&self, skill_id: i32) -> bool {
        self.bindings.redeploy_skills.contains(&skill_id)
    }

    /// Whether a commander skill is a formation recovery skill.
    #[must_use]
    pub fn is_recovery_skill(&self, skill_id: i32) -> bool {
        self.bindings.recovery_skills.contains(&skill_id)
    }

    /// Whether a commander skill is a formation training skill.
    #[must_use]
    pub fn is_training_skill(&self, skill_id: i32) -> bool {
        self.bindings.training_skills.contains(&skill_id)
    }

    /// Whether an energy tower skill grants an extra unit buy this round.
    #[must_use]
    pub fn is_mass_recruit_skill(&self, skill_id: i32) -> bool {
        self.bindings.mass_recruit_skills.contains(&skill_id)
    }

    /// Per-round unit purchase allowance delta granted by an officer, or 0
    /// when the officer does not change it.
    #[must_use]
    pub fn officer_shop_buy_count(&self, officer_id: i32) -> i32 {
        self.economy
            .officer(officer_id)
            .map_or(0, |officer| officer.shop_buy_count)
    }

    /// Energy tower skill IDs whose combat effects are visible to fights.
    #[must_use]
    pub fn fight_visible_energy_tower_skills(&self) -> &[i32] {
        &self.bindings.fight_visible_energy_tower_skills
    }

    /// Whether an energy tower skill has combat-visible effects.
    #[must_use]
    pub fn is_fight_visible_energy_tower_skill(&self, skill_id: i32) -> bool {
        self.bindings
            .fight_visible_energy_tower_skills
            .contains(&skill_id)
    }

    /// Commander skill ID for standing battlefield shield airdrops.
    #[must_use]
    pub const fn standing_shield_skill(&self) -> i32 {
        self.bindings.standing_shield_skill
    }

    /// Commander skill ID for standing battlefield oil pools.
    #[must_use]
    pub const fn standing_oil_skill(&self) -> i32 {
        self.bindings.standing_oil_skill
    }

    /// Whether `skill_id` is the pack's standing shield skill.
    #[must_use]
    pub const fn is_standing_shield_skill(&self, skill_id: i32) -> bool {
        skill_id == self.bindings.standing_shield_skill
    }

    /// Whether `skill_id` is the pack's standing oil skill.
    #[must_use]
    pub const fn is_standing_oil_skill(&self, skill_id: i32) -> bool {
        skill_id == self.bindings.standing_oil_skill
    }

    /// Layout name of the pack's standing shield skill.
    #[must_use]
    pub fn standing_shield_skill_name(&self) -> String {
        self.battle_skill_type_from_id(self.bindings.standing_shield_skill)
            .map_or_else(
                || self.bindings.standing_shield_skill.to_string(),
                str::to_owned,
            )
    }

    /// Layout name of the pack's standing oil skill.
    #[must_use]
    pub fn standing_oil_skill_name(&self) -> String {
        self.battle_skill_type_from_id(self.bindings.standing_oil_skill)
            .map_or_else(
                || self.bindings.standing_oil_skill.to_string(),
                str::to_owned,
            )
    }

    /// Radius in whole metres of a single standing oil terrain point.
    #[must_use]
    pub fn standing_oil_radius(&self) -> i64 {
        self.battle_skill_type_from_id(self.bindings.standing_oil_skill)
            .and_then(|slug| self.rules.powers.get(slug))
            .and_then(|power| power.deployment.map(|dep| dep.shape.sub_radius_metres()))
            .unwrap_or(30)
    }

    // ---- Cross-crate facade queries (MCFR, timeline, playback, CLI) ----

    /// Resolves a tower structure slug to its fixed [`crate::TowerName`] slot.
    #[must_use]
    pub fn tower_slot(&self, name: &str) -> Option<crate::TowerName> {
        match self
            .rules
            .world
            .tower_slots
            .iter()
            .position(|s| s == name)?
        {
            0 => Some(crate::TowerName::EnergyTower),
            1 => Some(crate::TowerName::ResearchCenter),
            _ => None,
        }
    }

    /// Returns whether `type_name` is a standing shield power by binding or effect category.
    #[must_use]
    pub fn is_standing_shield_skill_name(&self, type_name: &str) -> bool {
        self.battle_skill_id(type_name) == Some(self.bindings.standing_shield_skill)
            || matches!(
                self.rules.powers.get(type_name).map(|p| &p.effect),
                Some(PowerEffectSpec::Shield { .. })
            )
    }

    /// Returns whether `type_name` is a standing oil terrain power by binding or effect category.
    #[must_use]
    pub fn is_standing_oil_skill_name(&self, type_name: &str) -> bool {
        self.battle_skill_id(type_name) == Some(self.bindings.standing_oil_skill)
            || matches!(
                self.rules.powers.get(type_name).map(|p| &p.effect),
                Some(PowerEffectSpec::Terrain {
                    kind: TerrainKind::Oil,
                    ..
                })
            )
    }

    /// Returns whether `type_name` is a waypoint power (`PowerEffectSpec::Waypoint`).
    #[must_use]
    pub fn is_waypoint_skill_name(&self, type_name: &str) -> bool {
        matches!(
            self.rules.powers.get(type_name).map(|p| &p.effect),
            Some(PowerEffectSpec::Waypoint)
        )
    }

    /// Returns whether unit reinforcement card `id` is marked retired.
    #[must_use]
    pub fn is_retired_unit_card(&self, id: i32) -> bool {
        self.retired_unit_card_ids.contains(&id)
    }

    /// Resolves active skill slots for `unit_slug` given a set of researched tech IDs.
    #[must_use]
    pub fn resolve_unit_skill_slots<S: std::hash::BuildHasher>(
        &self,
        unit_slug: &str,
        researched_techs: &HashSet<i32, S>,
    ) -> Vec<ResolvedSkillSlot<'_>> {
        resolve_unit_skill_slots(&self.rules, &self.ids, unit_slug, researched_techs)
    }

    /// Resolves a buff slug to its numeric runtime buff ID.
    #[must_use]
    pub fn buff_id(&self, slug: &str) -> Option<u32> {
        self.ids.buff_id(slug)
    }

    /// Resolves a numeric runtime buff ID to its canonical buff slug.
    #[must_use]
    pub fn buff_slug(&self, id: u32) -> Option<&str> {
        self.ids.buff_slug(id)
    }

    /// Set of numeric buff IDs that disable technology (`disable_technology == true`).
    #[must_use]
    pub const fn emp_buff_ids(&self) -> &BTreeSet<u32> {
        &self.emp_buff_ids
    }

    /// Per-segment longitudinal offsets (metres) for a fortification structure.
    #[must_use]
    pub fn structure_segment_offsets(&self, name: &str) -> Option<&[f64]> {
        self.constructions
            .get(name)
            .map(|entry| entry.segment_offsets.as_slice())
    }

    /// Returns the first missile contraption slug defined in this pack, if any.
    #[must_use]
    pub fn missile_contraption_slug(&self) -> Option<&str> {
        self.contraptions
            .values()
            .find(|entry| entry.kind == ContraptionKind::Missile)
            .map(|entry| entry.name.as_str())
    }

    /// Static timeline profile for `unit_slug`.
    #[must_use]
    pub fn unit_timeline_profile(&self, unit_slug: &str) -> Option<&UnitTimelineProfile> {
        self.unit_timeline_profiles.get(unit_slug)
    }

    /// Returns all sweep-override technologies configured on `unit_slug`,
    /// ordered deterministically by `(tech_id, effect_order)`.
    #[must_use]
    pub fn sweep_override_techs(&self, unit_slug: &str) -> Vec<SweepOverrideTechSummary> {
        let Some(unit) = self.rules.units.get(unit_slug) else {
            return Vec::new();
        };
        let mut by_id: Vec<(i32, &str, &mechcore_modpack::pack_rules::TechSpec)> = unit
            .technologies
            .iter()
            .filter_map(|(tech_slug, tech)| {
                let tech_id = self.ids.technology_id(unit_slug, tech_slug)?;
                Some((tech_id, tech_slug.as_str(), tech))
            })
            .collect();
        by_id.sort_by_key(|&(tech_id, _, _)| tech_id);
        let mut out = Vec::new();
        for (tech_id, tech_slug, tech) in by_id {
            for effect in &tech.effects {
                if let mechcore_modpack::pack_rules::Effect::SweepOverride(ov) = effect {
                    out.push(SweepOverrideTechSummary {
                        tech_id,
                        tech_slug: tech_slug.to_owned(),
                        slot: String::new(),
                        width_delta: ov.width_add,
                        length_delta: ov.length_add,
                        perpendicular: ov.perpendicular,
                        reverse: ov.reverse,
                        fixed_direction: ov.disable_direction_change,
                    });
                }
            }
        }
        out
    }

    /// Returns whether technology `tech_slug` on `unit_slug` is EMP-immune.
    #[must_use]
    pub fn is_tech_emp_immune(&self, unit_slug: &str, tech_slug: &str) -> bool {
        self.rules
            .units
            .get(unit_slug)
            .and_then(|u| u.technologies.get(tech_slug))
            .is_some_and(|t| t.emp_immune)
    }

    /// Returns the Q32.32 permanent preemption delay for a unit skill slot
    /// driven by a currently researched behavior technology, if any.
    #[must_use]
    pub fn slot_permanent_preemption(
        &self,
        unit_slug: &str,
        slot_id: &str,
        active_tech_ids: &HashSet<i32>,
    ) -> Option<i64> {
        self.behaviors
            .slot_permanent_preemption(unit_slug, slot_id, |tech_slug| {
                self.ids
                    .technology_id(unit_slug, tech_slug)
                    .is_some_and(|tid| active_tech_ids.contains(&tid))
            })
    }

    /// Semantic slug for specialist ID `id`.
    #[must_use]
    pub fn specialist_key(&self, id: i32) -> Option<&str> {
        self.names.officers.name(id)
    }

    /// Semantic slug for power (commander skill) ID `id`.
    #[must_use]
    pub fn power_key(&self, id: i32) -> Option<&str> {
        self.names.commander_skills.name(id)
    }

    /// Semantic slug for equipment ID `id`.
    #[must_use]
    pub fn equipment_key(&self, id: i32) -> Option<&str> {
        self.names.equipment.name(id)
    }

    /// Semantic slug for technology `tech_id` belonging to `unit_id`.
    #[must_use]
    pub fn technology_key(&self, unit_id: i32, tech_id: i32) -> Option<&str> {
        self.names.technologies.get(&unit_id)?.name(tech_id)
    }

    /// Semantic slug for facility action (energy tower skill) ID `id`.
    #[must_use]
    pub fn facility_action_key(&self, id: i32) -> Option<&str> {
        self.names.energy_tower_skills.name(id)
    }

    /// Semantic slug for facility upgrade (blueprint) ID `id`.
    #[must_use]
    pub fn facility_upgrade_key(&self, id: i32) -> Option<&str> {
        self.names.blueprints.name(id)
    }

    /// Semantic slug for starter (advance team) ID `id`.
    #[must_use]
    pub fn starter_key(&self, id: i32) -> Option<&str> {
        self.names.teams.name(id)
    }

    /// Semantic slug for unit reinforcement card ID `id`.
    #[must_use]
    pub fn unit_card_key(&self, id: i32) -> Option<&str> {
        self.names.unit_cards.get(&id).map(String::as_str)
    }

    /// Semantic slug for runtime buff ID `id`.
    #[must_use]
    pub fn buff_key(&self, id: u32) -> Option<&str> {
        self.ids.buff_slug(id)
    }

    // ---- Sub-table accessors ----

    /// Default map ID for layouts that omit `map_id`.
    #[must_use]
    pub const fn default_map_id(&self) -> i32 {
        self.territory.default_map_id
    }

    /// Standard 1v1 territory geometry.
    #[must_use]
    pub const fn territory(&self) -> &Territory {
        &self.territory.territory
    }

    /// Own-side fixed tower centres in side-local metres.
    #[must_use]
    pub const fn own_towers_local(&self) -> [(i64, i64); crate::layout::TOWER_COUNT] {
        self.territory.own_towers
    }

    /// Opposing-side fixed tower centres in side-local metres.
    #[must_use]
    pub const fn enemy_towers_local(&self) -> [(i64, i64); crate::layout::TOWER_COUNT] {
        self.territory.enemy_towers
    }

    /// Base enemy tower protection radius in metres for tower-excluded skills.
    #[must_use]
    pub const fn enemy_tower_protection_range(&self) -> i64 {
        self.territory.enemy_tower_protection_range
    }

    /// Generic initialization-order sensitivity rules derived from catalog effects.
    #[must_use]
    pub const fn init_order(&self) -> &InitOrderMetadata {
        &self.economy.init_order
    }

    /// Unit target category used by target-filter checks.
    #[must_use]
    pub fn unit_category(&self, type_name: &str) -> Option<Category<'_>> {
        self.unit_categories
            .get(type_name)
            .map(UnitRow::as_category)
    }

    /// Returns whether an optional stated build matches this catalog's build.
    #[must_use]
    pub fn is_current_build(&self, stated: Option<&str>) -> bool {
        stated.is_none_or(|build| build == self.build)
    }

    /// Parses a `kind: fight` YAML document against this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::parse_yaml`] errors.
    pub fn parse_fight_yaml(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Fight, String> {
        Self::scope(self, || crate::fight::parse_yaml(bytes))
    }

    /// Validates a [`crate::Fight`] against this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::validate`] errors.
    pub fn validate_fight(self: &Arc<Self>, fight: &crate::Fight) -> Result<(), String> {
        Self::scope(self, || crate::fight::validate(fight))
    }

    /// Serializes a [`crate::Fight`] into canonical compact or expanded YAML under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::canonical_yaml_with`] errors.
    pub fn canonical_fight_yaml_with(
        self: &Arc<Self>,
        fight: crate::Fight,
        format: crate::r#match::MatchFormat,
    ) -> Result<String, String> {
        Self::scope(self, || crate::fight::canonical_yaml_with(fight, format))
    }

    /// Serializes a [`crate::Fight`] into a JSON value under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::to_json_value`] errors.
    pub fn fight_to_json_value(
        self: &Arc<Self>,
        fight: crate::Fight,
        format: crate::r#match::MatchFormat,
    ) -> Result<serde_json::Value, String> {
        Self::scope(self, || crate::fight::to_json_value(fight, format))
    }

    /// Parses a `kind: match` YAML document against this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::r#match::read`] errors.
    pub fn parse_match_yaml(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<Option<crate::r#match::Match>, String> {
        Self::scope(self, || crate::r#match::read(bytes))
    }

    /// Parses a `kind: match` YAML document once against this catalog,
    /// returning both the typed [`Match`](crate::r#match::Match) and its raw
    /// JSON header/action segments.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::r#match::read_with_segments`] errors.
    pub fn parse_match_with_segments(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<Option<(crate::r#match::Match, crate::r#match::MatchSegmentsJson)>, String> {
        Self::scope(self, || crate::r#match::read_with_segments(bytes))
    }

    /// Serializes a [`crate::r#match::Match`] into canonical YAML under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::r#match::canonical_yaml`] errors.
    pub fn canonical_match_yaml(
        self: &Arc<Self>,
        document: &crate::r#match::Match,
    ) -> Result<String, String> {
        Self::scope(self, || crate::r#match::canonical_yaml(document))
    }

    /// Reads a match document's stated opening and turns under this catalog.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::opening::stated`] errors.
    pub fn stated_match(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<Option<crate::opening::Stated>, String> {
        Self::scope(self, || crate::opening::stated(bytes))
    }

    /// Experience bar threshold for `(type_name, level)`.
    #[must_use]
    pub fn experience_full(&self, type_name: &str, level: i32) -> Option<i32> {
        if !(1..=crate::experience::MAX_LEVEL).contains(&level) {
            return None;
        }
        let row = self.experience.get(type_name)?;
        let at = usize::try_from(level - 1)
            .ok()?
            .min(row.len().checked_sub(1)?);
        row.get(at).copied()
    }

    /// Evaluates one surviving unit's reactor score against this catalog.
    ///
    /// # Errors
    ///
    /// Returns an error if the unit type has no score table or requires a level.
    pub fn reactor_damage_score(
        &self,
        unit: crate::reactor_damage::Survivor,
    ) -> Result<i64, String> {
        self.reactor_damage.score(unit)
    }

    /// Returns the Lv1..Lv9 per-member reactor damage scores for `unit_id`.
    #[must_use]
    pub fn reactor_damage_scores(&self, unit_id: u32) -> Option<&[i32]> {
        self.reactor_damage.scores(unit_id)
    }

    /// Static summon schedule and spawn geometry for an airdrop support skill.
    ///
    /// # Errors
    ///
    /// Returns an error if landing ticks fail validation.
    pub fn summon_skill_info(
        &self,
        skill_id: i32,
    ) -> Result<Option<crate::skill_effects::SummonSkillInfo>, String> {
        self.skill_effects.summon_skill_info(skill_id)
    }

    /// Supported 1v1 opening map IDs in ascending order.
    #[must_use]
    pub fn opening_maps(&self) -> Vec<i32> {
        self.opening.map_ids()
    }

    /// Opening reactor core for `seat` (`0` blue, `1` red) on `map_id`.
    ///
    /// # Errors
    ///
    /// Refuses unsupported maps or missing seat entries.
    pub fn opening_reactor_core(&self, map_id: i32, seat: usize) -> Result<i32, String> {
        self.opening.reactor_core_for(map_id, seat)
    }

    /// Round limit of `map_id`'s opening preset.
    ///
    /// # Errors
    ///
    /// Refuses unsupported maps.
    pub fn opening_max_round(&self, map_id: i32) -> Result<i32, String> {
        self.opening.max_round_for(map_id)
    }

    /// Unit type ID owning technology `tech_id`, if any.
    #[must_use]
    pub fn technology_owner(&self, tech_id: i32) -> Option<i32> {
        self.economy.technology_owner(tech_id)
    }
}

/// Returns the cached lossless [`PackRules`] JSON for the requested `build`
/// (defaulting to the active pack's build when `None`).
///
/// # Errors
///
/// Fails closed if `build` mismatches the active pack's build or serialization fails.
pub fn catalog_json(build: Option<&str>) -> Result<serde_json::Value, String> {
    let catalog = CompiledCatalog::active()?;
    catalog.require_build(build)?;
    catalog.export_json()
}

fn slug_to_display_label(slug: &str) -> String {
    slug.split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn build_init_order_metadata(rules: &PackRules, ids: &ResolvedIds) -> InitOrderMetadata {
    let mut meta = InitOrderMetadata::default();
    for (unit_slug, unit) in &rules.units {
        let unit_label = slug_to_display_label(unit_slug);
        let mut air_to_ground: Vec<(i32, String)> = Vec::new();
        let mut extra_weapons: Vec<(i32, String)> = Vec::new();

        for (tech_slug, tech) in &unit.technologies {
            let Some(tech_id) = ids.technology_id(unit_slug, tech_slug) else {
                continue;
            };
            let tech_label = slug_to_display_label(tech_slug);
            match tech.init_order {
                Some(TechInitOrder::Cloak) => {
                    meta.cloak_techs.push(InitOrderTech {
                        tech_id,
                        tech_name: tech_label,
                        unit_slug: unit_slug.clone(),
                        unit_label: unit_label.clone(),
                    });
                }
                Some(TechInitOrder::DomainTransition) => match unit.domain {
                    UnitDomain::Ground => {
                        meta.ground_to_air_techs.push(InitOrderTech {
                            tech_id,
                            tech_name: tech_label,
                            unit_slug: unit_slug.clone(),
                            unit_label: unit_label.clone(),
                        });
                    }
                    UnitDomain::Air => {
                        air_to_ground.push((tech_id, tech_label));
                    }
                },
                Some(TechInitOrder::TerrainClear) => {
                    meta.terrain_clear_techs.push(InitOrderTech {
                        tech_id,
                        tech_name: tech_label,
                        unit_slug: unit_slug.clone(),
                        unit_label: unit_label.clone(),
                    });
                }
                Some(TechInitOrder::ExtraWeapon) if unit.domain == UnitDomain::Air => {
                    extra_weapons.push((tech_id, tech_label));
                }
                Some(TechInitOrder::ExtraWeapon) | None => {}
            }
        }

        if unit.domain == UnitDomain::Air {
            for slot in unit.skill_slots.values() {
                if slot.role() == SkillSlotRole::Extra
                    && let SlotUnlock::Tech { tech } = &slot.unlock
                    && let Some(tech_id) = ids.technology_id(unit_slug, tech)
                {
                    extra_weapons.push((tech_id, slug_to_display_label(tech)));
                }
            }
        }

        air_to_ground.sort_by_key(|(id, _)| *id);
        extra_weapons.sort_by_key(|(id, _)| *id);
        extra_weapons.dedup_by_key(|(id, _)| *id);
        for (land_tech_id, land_tech_name) in &air_to_ground {
            for (extra_weapon_tech_id, extra_weapon_tech_name) in &extra_weapons {
                meta.landed_extra_weapon_pairs.push(LandedExtraWeaponPair {
                    land_tech_id: *land_tech_id,
                    land_tech_name: land_tech_name.clone(),
                    extra_weapon_tech_id: *extra_weapon_tech_id,
                    extra_weapon_tech_name: extra_weapon_tech_name.clone(),
                    unit_slug: unit_slug.clone(),
                    unit_label: unit_label.clone(),
                });
            }
        }
    }
    meta.cloak_techs.sort_by_key(|entry| entry.tech_id);
    meta.ground_to_air_techs.sort_by_key(|entry| entry.tech_id);
    meta.terrain_clear_techs.sort_by_key(|entry| entry.tech_id);
    meta.landed_extra_weapon_pairs
        .sort_by_key(|entry| (entry.land_tech_id, entry.extra_weapon_tech_id));

    for (slug, specialist) in &rules.specialists {
        if specialist
            .filter
            .as_ref()
            .is_some_and(|filter| filter.domain == Some(UnitDomain::Air))
            && let Some(&id) = ids.specialists.get(slug)
        {
            meta.air_officers.push((id, slug_to_display_label(slug)));
        }
    }
    meta.air_officers.sort_by_key(|(id, _)| *id);
    meta
}

#[cfg(test)]
mod reference_pack_tests {
    use super::*;
    use crate::reactor_damage::Survivor;
    use mechcore_modpack::PACK_RULES_SCHEMA_VERSION;
    use std::path::{Path, PathBuf};

    fn repo_packs_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs")
    }

    #[test]
    fn loads_and_compiles_reference_pack_and_roundtrips_layout_in_scope() {
        let pack = ModPack::load(repo_packs_dir().join("reference"))
            .expect("reference pack loads cleanly");
        let compiled =
            Arc::new(CompiledCatalog::from_pack(&pack).expect("reference pack compiles cleanly"));
        assert_eq!(compiled.pack_id, "reference");
        assert_eq!(compiled.build, "1.0.0");
        assert_eq!(compiled.fingerprint, pack.fingerprint);
        assert!(compiled.is_known_unit_name("trooper"));
        assert!(compiled.is_known_unit_name("sniper"));
        assert!(!compiled.is_known_unit_name("marksman"));

        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [supply_officer]
  techs:
    sniper: [long_barrel]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
        let layout = compiled
            .parse_layout_yaml(yaml)
            .expect("reference layout parses and compiles");
        assert_eq!(layout.game_build, "1.0.0");
        assert_eq!(layout.blue.units[0].type_name, "sniper");
        assert_eq!(layout.red.units[0].type_name, "trooper");

        let plan = compiled
            .compile_layout(layout.clone())
            .expect("reference layout compiles to plan");
        assert_eq!(plan.blue.units.len(), 1);
        assert_eq!(plan.red.units.len(), 1);

        let canonical = compiled
            .canonical_layout_yaml(&layout)
            .expect("reference layout serializes canonically");
        let reparsed = compiled
            .parse_layout_yaml(canonical.as_bytes())
            .expect("canonical reference layout round-trips");
        assert_eq!(reparsed, layout);

        let alien = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: trooper, index: 0, position: {x: 0, y: -50}}]
";
        assert!(compiled.parse_layout_yaml(alien).is_err());
    }

    #[cfg(feature = "archive")]
    #[test]
    fn compiles_reference_pack_from_mpack_archive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mpack = tmp.path().join("reference.mpack");
        CompiledCatalog::bundle_pack_dir(repo_packs_dir().join("reference"), &mpack, false)
            .expect("bundle reference pack");
        let compiled = CompiledCatalog::load_pack(&mpack).expect("compile .mpack");
        assert!(compiled.is_known_unit_name("trooper"));
        assert!(compiled.is_known_unit_name("sniper"));
    }

    #[cfg(feature = "archive")]
    #[test]
    fn inspect_and_bundle_reject_base_pack_with_uncompilable_native_unit_id() {
        fn copy_dir_all(src: &Path, dst: &Path) {
            std::fs::create_dir_all(dst).expect("mkdir");
            for entry in std::fs::read_dir(src).expect("read_dir") {
                let entry = entry.expect("entry");
                let target = dst.join(entry.file_name());
                if entry.file_type().expect("file_type").is_dir() {
                    copy_dir_all(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), &target).expect("copy");
                }
            }
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let bad_pack = tmp.path().join("bad_reference");
        copy_dir_all(&repo_packs_dir().join("reference"), &bad_pack);
        std::fs::create_dir_all(bad_pack.join("compat")).expect("mkdir compat");
        std::fs::write(
            bad_pack.join("compat/native_ids.json"),
            r#"{"units":{"trooper":2147483648}}"#,
        )
        .expect("write native_ids");

        let inspect_err = CompiledCatalog::inspect_pack(&bad_pack).unwrap_err();
        assert!(inspect_err.contains("overflows i32"), "{inspect_err}");

        let out_mpack = tmp.path().join("bad.mpack");
        let bundle_err =
            CompiledCatalog::bundle_pack_dir(&bad_pack, &out_mpack, false).unwrap_err();
        assert!(bundle_err.contains("overflows i32"), "{bundle_err}");
        assert!(!out_mpack.exists());
    }

    #[test]
    fn active_fails_closed_without_a_scope() {
        let err = CompiledCatalog::active().unwrap_err();
        assert!(err.contains("no active ModPack catalog scoped"), "{err}");
    }

    #[test]
    fn reference_pack_catalog_json_layout_economy_experience_and_opening_work() {
        let catalog = CompiledCatalog::test_reference();
        assert_eq!(catalog.pack_id, "reference");
        assert_eq!(catalog.build, "1.0.0");
        assert_eq!(catalog.units.len(), 6);
        assert_eq!(catalog.constructions.len(), 1);
        assert_eq!(catalog.contraptions.len(), 3);
        assert_eq!(
            catalog.region_of(crate::Position { x: 0, y: -120 }),
            crate::Region::Main
        );
        assert_eq!(
            catalog.region_of(crate::Position { x: -320, y: 100 }),
            crate::Region::LeftFlank
        );
        assert_eq!(
            catalog.region_of(crate::Position { x: 320, y: 100 }),
            crate::Region::RightFlank
        );

        let exported = CompiledCatalog::scope(catalog, || catalog_json(None))
            .expect("export reference catalog");
        assert_eq!(exported["schema_version"], PACK_RULES_SCHEMA_VERSION);
        assert_eq!(exported["build"], "1.0.0");
        assert!(!exported.as_object().unwrap().contains_key("version"));
        assert!(CompiledCatalog::scope(catalog, || catalog_json(Some("0.0.0"))).is_err());

        let parsed: PackRules =
            serde_json::from_value(exported).expect("reference catalog round-trips");
        assert_eq!(parsed.units.len(), 6);

        let layout = catalog
            .parse_layout_yaml(
                br"kind: layout
round: 1
seed: 77
blue:
  officers: [supply_officer]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -120}}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -120}}
",
            )
            .expect("reference layout parses and compiles");
        let yaml = catalog
            .canonical_layout_yaml(&layout)
            .expect("canonical layout yaml");
        assert!(yaml.contains("sniper"));
        assert!(yaml.contains("trooper"));

        assert!(catalog.experience_full("sniper", 1).is_some());
        let sniper_id = u32::try_from(catalog.unit_id_from_type("sniper").unwrap()).unwrap();
        let score = catalog
            .reactor_damage_score(Survivor {
                unit_type: sniper_id,
                level: Some(1),
                support: false,
                reborn: false,
                team_changed: false,
            })
            .expect("sniper reactor score");
        assert!(score > 0);

        let maps = catalog.opening_maps();
        assert_ne!(maps, [] as [i32; 0]);
        assert!(catalog.opening_reactor_core(maps[0], 0).is_ok());
        assert!(catalog.opening_max_round(maps[0]).is_ok());
    }

    #[test]
    fn reference_pack_map_towers_contraptions_and_standing_bindings() {
        let catalog = CompiledCatalog::test_reference();
        assert_eq!(catalog.default_map_id(), 1);
        assert_eq!(catalog.own_towers_local(), [(-140, -170), (140, -170)]);
        assert_eq!(catalog.enemy_towers_local(), [(-140, 170), (140, 170)]);
        assert_eq!(catalog.enemy_tower_protection_range(), 140);
        assert_eq!(
            catalog.contraption_kind("shield"),
            Some(ContraptionKind::Shield)
        );
        assert_eq!(
            catalog.contraption_kind("missile"),
            Some(ContraptionKind::Missile)
        );
        assert_eq!(
            catalog.contraption_kind("interceptor"),
            Some(ContraptionKind::Interceptor)
        );
        assert_eq!(catalog.default_shield_radius(), 70);
        assert_eq!(catalog.standing_shield_skill_name(), "shield_drop");
        assert_eq!(catalog.standing_oil_skill_name(), "oil_drop");
        CompiledCatalog::scope(catalog, || {
            let shield = crate::Standing::Shield {
                position: crate::Position { x: 0, y: 0 },
            };
            let oil = crate::Standing::Oil(crate::OilArea {
                control_points: vec![
                    crate::Position { x: -30, y: 0 },
                    crate::Position { x: 30, y: 0 },
                ],
                grid_rows: BTreeMap::new(),
            });
            assert_eq!(shield.skill_name(), "shield_drop");
            assert_eq!(oil.skill_name(), "oil_drop");
            assert!(
                shield
                    .require_skill(catalog.standing_shield_skill())
                    .is_ok()
            );
            assert!(oil.require_skill(catalog.standing_oil_skill()).is_ok());
            assert!(shield.require_skill(catalog.standing_oil_skill()).is_err());
        });

        // Layout normalization with standing entries must succeed without an
        // active thread-local catalog scope (e.g. `Fight::normalized()`).
        let unscoped = crate::Layout {
            kind: crate::DocumentKind::Layout,
            game_build: catalog.build.clone(),
            map_id: Some(catalog.default_map_id()),
            seed: Some(1),
            round: 2,
            blue: crate::Side {
                officers: Vec::new(),
                techs: Vec::new(),
                blueprints: Vec::new(),
                energy_tower_skills: Vec::new(),
                tower_strengthen_levels: Vec::new(),
                units: Vec::new(),
                recovered: Vec::new(),
                constructions: Vec::new(),
                contraptions: Vec::new(),
                battle_skills: vec![
                    crate::BattleSkillEntry::Standing(crate::Standing::Oil(crate::OilArea {
                        control_points: vec![
                            crate::Position { x: -30, y: 0 },
                            crate::Position { x: 30, y: 0 },
                        ],
                        grid_rows: BTreeMap::new(),
                    })),
                    crate::BattleSkillEntry::Standing(crate::Standing::Shield {
                        position: crate::Position { x: 0, y: 0 },
                    }),
                ],
            },
            red: crate::Side {
                officers: Vec::new(),
                techs: Vec::new(),
                blueprints: Vec::new(),
                energy_tower_skills: Vec::new(),
                tower_strengthen_levels: Vec::new(),
                units: Vec::new(),
                recovered: Vec::new(),
                constructions: Vec::new(),
                contraptions: Vec::new(),
                battle_skills: Vec::new(),
            },
        };
        let normalized = unscoped.normalized();
        assert!(matches!(
            normalized.blue.battle_skills[0],
            crate::BattleSkillEntry::Standing(crate::Standing::Shield { .. })
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn compiled_catalog_derives_generic_locomotion_timings_and_time_factors() {
        let mut rules = (*CompiledCatalog::test_reference().rules).clone();

        // 1. Visible-throughout declarative `transition` unit scaling BOTH enter and exit
        //    under custom exported event/action names.
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(
            serde_json::from_str(
                r#"{
                    "initial": "grounded",
                    "states": {
                        "grounded": {},
                        "leaping": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 1.5},
                                {"kind": "emit_event", "event": "leap_start"}
                            ]
                        },
                        "airborne": {
                            "phase": "active",
                            "export_states": ["airborne"],
                            "overlays": [
                                {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "leap"}},
                                {"type": "suppress_main_attack"}
                            ]
                        },
                        "landing": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 2.0},
                                {"kind": "emit_event", "event": "land_start"}
                            ]
                        }
                    },
                    "transitions": [
                        {"from": "grounded", "on": "enter_moving", "to": "leaping"},
                        {"from": "leaping", "on": "timer_complete", "to": "airborne"},
                        {"from": "airborne", "on": "leave_moving", "to": "landing"},
                        {"from": "landing", "on": "timer_complete", "to": "grounded"}
                    ],
                    "exposed_actions": {
                        "scale_leap": {"op": "scale_active_timer", "allowed_on_event": "leap_start"},
                        "scale_land": {"op": "scale_active_timer", "allowed_on_event": "land_start"}
                    },
                    "arrival": {"exit_range": 25}
                }"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "rapid_leap".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [
                        {
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "leap_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_leap",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "ready"
                            }]
                        },
                        {
                            "type": "behavior",
                            "initial": "ready",
                            "states": {"ready": {}},
                            "transitions": [{
                                "from": "ready",
                                "on": {"machine": "movement", "event": "land_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": {"rate": -0.25}
                                }],
                                "to": "ready"
                            }]
                        }
                    ]
                }"#,
            )
            .unwrap(),
        );

        let catalog = CompiledCatalog::from_rules(Arc::new(rules), None).expect("compiles");
        let timing = catalog
            .unit_locomotion("brawler")
            .expect("locomotion timing derived");
        assert!(!timing.is_subterranean);
        assert!((timing.enter - 1.5).abs() < 1e-12);
        assert!((timing.exit - 2.0).abs() < 1e-12);
        assert_eq!(timing.exit_reveal_at, None);
        assert_eq!(timing.exit_range, Some(25.0));
        assert_eq!(timing.active_visibility, None);
        assert!(!timing.idle_to_attack_passthrough);

        let tech_id = catalog
            .ids
            .technology_id("brawler", "rapid_leap")
            .expect("tech id");
        let scales = catalog
            .locomotion_time_scales
            .get(&tech_id)
            .expect("locomotion time scales derived");
        assert_eq!(scales.len(), 2);
        assert_eq!(scales[0].unit, "brawler");
        assert_eq!(
            scales[0].enter_normal_q32,
            vec![mechcore_modpack::fixed::Q32_ONE / 2]
        );
        assert_eq!(scales[0].enter_under_emp_q32, Vec::<i64>::new());
        assert_eq!(
            scales[1].exit_normal_q32,
            vec![(mechcore_modpack::fixed::Q32_ONE / 4) * 3]
        );
        assert_eq!(scales[1].exit_under_emp_q32, Vec::<i64>::new());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn compiled_catalog_filters_specialist_and_equipment_locomotion_time_scales() {
        // Specialist & Equipment locomotion time scales respect unit filters and `wears_equipment`.
        let mut filtered_rules = (*CompiledCatalog::test_reference().rules).clone();
        for slug in ["brawler", "sniper"] {
            let u = filtered_rules.units.get_mut(slug).unwrap();
            u.locomotion = Some(
                serde_json::from_str(
                    r#"{
                        "initial": "grounded",
                        "states": {
                            "grounded": {},
                            "leaping": {
                                "phase": "transitioning",
                                "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                                "on_enter": [
                                    {"kind": "start_timer", "duration": 1.0},
                                    {"kind": "emit_event", "event": "leap_start"}
                                ]
                            },
                            "airborne": {"phase": "active"},
                            "landing": {
                                "phase": "transitioning",
                                "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                                "on_enter": [{"kind": "start_timer", "duration": 1.0}]
                            }
                        },
                        "transitions": [
                            {"from": "grounded", "on": "enter_moving", "to": "leaping"},
                            {"from": "leaping", "on": "timer_complete", "to": "airborne"},
                            {"from": "airborne", "on": "leave_moving", "to": "landing"},
                            {"from": "landing", "on": "timer_complete", "to": "grounded"}
                        ],
                        "exposed_actions": {
                            "scale_leap": {"op": "scale_active_timer", "allowed_on_event": "leap_start"}
                        }
                    }"#,
                )
                .unwrap(),
            );
        }
        if let Some(price) = filtered_rules
            .units
            .get_mut("sniper")
            .unwrap()
            .price
            .as_mut()
        {
            price.wears_equipment = false;
        }
        let scale_leap_effect: mechcore_modpack::pack_rules::Effect =
            serde_json::from_value(serde_json::json!({
                "type": "behavior",
                "initial": "ready",
                "states": { "ready": {} },
                "transitions": [{
                    "from": "ready",
                    "on": { "machine": "movement", "event": "leap_start" },
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_leap",
                        "params": { "rate": -0.5 }
                    }],
                    "to": "ready"
                }]
            }))
            .unwrap();
        filtered_rules.equipments.insert(
            "leap_boots".to_owned(),
            mechcore_modpack::pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                effects: vec![scale_leap_effect.clone()],
                deferred: false,
            },
        );
        filtered_rules.specialists.insert(
            "brawler_ace".to_owned(),
            mechcore_modpack::pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: Some(
                    serde_json::from_value(serde_json::json!({ "units": ["brawler"] })).unwrap(),
                ),
                effects: vec![scale_leap_effect],
                deferred: false,
            },
        );
        let filtered_catalog =
            CompiledCatalog::from_rules(Arc::new(filtered_rules), None).expect("compiles");
        let equip_id = *filtered_catalog.ids.equipments.get("leap_boots").unwrap();
        let equip_scales = filtered_catalog
            .equipment_locomotion_time_scales
            .get(&equip_id)
            .expect("equipment scale derived");
        // Only `brawler` wears equipment (`sniper` has `wears_equipment = false`).
        assert_eq!(
            equip_scales
                .iter()
                .map(|s| s.unit.as_str())
                .collect::<Vec<_>>(),
            vec!["brawler"]
        );
        let spec_id = *filtered_catalog.ids.specialists.get("brawler_ace").unwrap();
        let spec_scales = filtered_catalog
            .specialist_locomotion_time_scales
            .get(&spec_id)
            .expect("specialist scale derived");
        assert_eq!(
            spec_scales
                .iter()
                .map(|s| s.unit.as_str())
                .collect::<Vec<_>>(),
            vec!["brawler"]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn compiled_catalog_expands_movement_behavior_templates_and_fails_closed() {
        let mut rules = (*CompiledCatalog::test_reference().rules).clone();
        rules.behaviors.insert(
            "leap".to_owned(),
            serde_json::from_str(
                r#"{
                    "kind": "movement",
                    "params": {"enter": "seconds", "exit": "seconds", "range": "meters"},
                    "initial": "grounded",
                    "states": {
                        "grounded": {},
                        "leaping": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": {"param": "enter"}},
                                {"kind": "emit_event", "event": "leap_start"}
                            ]
                        },
                        "airborne": {
                            "phase": "active",
                            "export_states": ["airborne"],
                            "overlays": [
                                {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "leap_tpl"}},
                                {"type": "suppress_main_attack"}
                            ]
                        },
                        "landing": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": {"param": "exit"}},
                                {"kind": "emit_event", "event": "land_start"}
                            ]
                        }
                    },
                    "transitions": [
                        {"from": "grounded", "on": "enter_moving", "to": "leaping"},
                        {"from": "leaping", "on": "timer_complete", "to": "airborne"},
                        {"from": "airborne", "on": "leave_moving", "to": "landing"},
                        {"from": "landing", "on": "timer_complete", "to": "grounded"}
                    ],
                    "exposed_actions": {
                        "scale_leap": {"op": "scale_active_timer", "allowed_on_event": "leap_start"}
                    },
                    "arrival": {"exit_range": {"param": "range"}}
                }"#,
            )
            .expect("valid movement template"),
        );
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(
            serde_json::from_str(
                r#"{"template":"leap","params":{"enter":1.0,"exit":1.5,"range":20.0}}"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "fast_leap".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "ready",
                        "states": {"ready": {}},
                        "transitions": [{
                            "from": "ready",
                            "on": {"machine": "movement", "event": "leap_start"},
                            "actions": [{
                                "kind": "machine_action",
                                "machine": "movement",
                                "action": "scale_leap",
                                "params": {"rate": -0.5}
                            }],
                            "to": "ready"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );

        let catalog = CompiledCatalog::from_rules(Arc::new(rules.clone()), None)
            .expect("movement template expands in catalog");
        let timing = catalog.unit_locomotion("brawler").expect("timing derived");
        assert!(!timing.is_subterranean);
        assert!((timing.enter - 1.0).abs() < 1e-12);
        assert!((timing.exit - 1.5).abs() < 1e-12);
        assert_eq!(timing.exit_range, Some(20.0));
        let resolved = catalog
            .resolved_unit_locomotion("brawler")
            .expect("resolved locomotion cached");
        assert_eq!(
            resolved.enter_scale_pair(),
            Some(("leap_start", "scale_leap"))
        );
        let tech_id = catalog.ids.technology_id("brawler", "fast_leap").unwrap();
        assert_eq!(
            catalog.locomotion_time_scales[&tech_id][0].enter_normal_q32,
            vec![mechcore_modpack::fixed::Q32_ONE / 2]
        );

        // Missing movement template fails closed even on direct `from_rules`.
        let mut missing_rules = rules;
        missing_rules.behaviors.remove("leap");
        assert!(CompiledCatalog::from_rules(Arc::new(missing_rules), None).is_err());
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use mechcore_modpack::PACK_RULES_SCHEMA_VERSION;

    #[test]
    fn loads_and_compiles_mechabellum_pack() {
        let compiled = CompiledCatalog::test_mechabellum();
        assert_eq!(compiled.pack_id, "mechabellum");
        assert_ne!(compiled.build, "");
        assert_eq!(compiled.units.len(), 35);
    }

    #[test]
    fn compiled_catalog_covers_all_player_presentation_and_semantic_bindings() {
        let catalog = CompiledCatalog::test_mechabellum();
        assert_eq!(catalog.units.len(), 35);
        assert_eq!(catalog.constructions.len(), 3);
        assert_eq!(catalog.contraptions.len(), 3);
        assert_eq!(catalog.skill_presentations.len(), 22);
        assert_ne!(catalog.tower_cards.energy_tower_skills.as_slice(), []);
        assert_ne!(catalog.tower_cards.blueprints.as_slice(), []);
        assert!(
            catalog
                .unit_locomotion("sandworm")
                .is_some_and(|l| l.is_subterranean)
        );
        assert!(
            catalog
                .unit_locomotion("larva")
                .is_some_and(|l| l.is_subterranean)
        );
        assert!(
            catalog
                .rules
                .behaviors
                .get("burrow")
                .is_some_and(|tpl| tpl.as_movement().is_some())
        );
        assert_eq!(catalog.research_limit(17), 6);
        assert_eq!(catalog.research_limit(29), 6);
        assert_eq!(catalog.research_limit(2002), 6);
        assert_eq!(catalog.research_limit(2), 4);
        assert_eq!(catalog.default_map_id(), 1021);
        assert_eq!(catalog.init_order().cloak_techs.len(), 1);
        assert_eq!(catalog.init_order().ground_to_air_techs.len(), 1);
        assert_eq!(catalog.init_order().terrain_clear_techs.len(), 1);
        assert_eq!(catalog.init_order().landed_extra_weapon_pairs.len(), 1);
        assert_eq!(catalog.init_order().air_officers.len(), 1);
        assert!(!catalog.emp_buff_ids().is_empty());
        assert!(catalog.missile_contraption_slug().is_some());
        let mut expected = Vec::new();
        let mut record = |owner: String, effects: &[mechcore_modpack::pack_rules::Effect]| {
            for (index, effect) in effects.iter().enumerate() {
                if matches!(effect, mechcore_modpack::pack_rules::Effect::Behavior(_)) {
                    expected.push(format!("{owner}#{index}"));
                }
            }
        };
        for (unit, spec) in &catalog.rules.units {
            for (tech, technology) in &spec.technologies {
                record(format!("tech:{unit}.{tech}"), &technology.effects);
            }
        }
        for (slug, equipment) in &catalog.rules.equipments {
            record(format!("equipment:{slug}"), &equipment.effects);
        }
        for (slug, specialist) in &catalog.rules.specialists {
            record(format!("specialist:{slug}"), &specialist.effects);
        }
        for (slug, action) in &catalog.rules.facility_actions {
            record(format!("facility_action:{slug}"), &action.effects);
        }
        for (slug, upgrade) in &catalog.rules.facility_upgrades {
            record(format!("facility_upgrade:{slug}"), &upgrade.effects);
        }
        assert_ne!(expected, Vec::<String>::new());
        assert_eq!(catalog.behaviors.machine_ids(), expected);
    }

    #[test]
    fn exported_catalog_json_matches_pack_rules_without_rev() {
        let catalog = CompiledCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(catalog);
        let value = catalog_json(None).expect("catalog builds cleanly");
        let obj = value.as_object().expect("catalog is a JSON object");

        // No mechcore git revision / version field.
        assert!(!obj.contains_key("version"));
        assert_eq!(value["schema_version"], PACK_RULES_SCHEMA_VERSION);
        assert_eq!(value["build"], catalog.build);
        assert_eq!(value["world"]["tick_rate"], 20);
        assert_eq!(value["world"]["max_fight_ticks"], 2360);

        // Lossless round-trip back to PackRules.
        let parsed: PackRules =
            serde_json::from_value(value).expect("exported catalog parses as PackRules");
        assert_eq!(parsed.units.len(), 35);
        assert_eq!(parsed.structures.len(), 5);
        assert_eq!(parsed.contraptions.len(), 3);
        assert_eq!(parsed.powers.len(), 25);
        assert_eq!(parsed.equipments.len(), 28);
        assert_eq!(parsed.specialists.len(), 105);
        assert_eq!(parsed.facility_upgrades.len(), 7);
        assert_eq!(parsed.facility_actions.len(), 5);
        let mode = parsed.primary_mode().unwrap();
        assert_eq!(mode.opening.starters.len(), 29);
        assert_eq!(
            mode.reinforcements
                .unit_cards
                .iter()
                .filter(|card| !card.retired)
                .count(),
            491
        );
        assert_eq!(mode.reinforcements.unit_cards.len(), 537);
        assert!(catalog_json(Some("0.0.0.0.1")).is_err());
    }
}
