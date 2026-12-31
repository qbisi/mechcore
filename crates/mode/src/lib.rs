//! Standard 1v1 match policy. Each operation receives an explicit mode or
//! shared static rules. The host runs combat and supplies its outcome.

pub mod codec;
pub mod economy;
pub mod landing;
pub(crate) mod ledger;
pub mod maps;
pub mod migrate;
pub(crate) mod mobility;
pub mod normalize;
pub mod opening;
pub mod project;
pub mod reinforcement;
pub mod rules;
mod script;
pub mod transition;

#[cfg(test)]
mod codec_tests;
#[cfg(test)]
mod entities_tests;
#[cfg(test)]
mod grants_tests;
#[cfg(test)]
mod parity_tests;
#[cfg(test)]
mod structures_tests;

use std::collections::BTreeSet;
use std::sync::Arc;
#[cfg(any(test, feature = "mechabellum-tests"))]
use std::sync::OnceLock;

use mechcore_document::r#match::{
    Match, MatchFormat, MatchSegmentsJson, SideState, State, Stated, TurnActions,
};
use mechcore_document::migrate::MigrationReport;
use mechcore_document::standalone::StandaloneState;
use mechcore_document::territory::Standard1v1Map;
use mechcore_document::{DocumentKind, Layout, ModeReferenceTable, Position, scope_document};
use mechcore_modpack::{CompiledRules, ModeResolvedIds};

use self::economy::Economy;
use self::maps::ScenarioMapRegistry;
use self::opening::Setup as OpeningSetup;
use self::reinforcement::{Config as ReinforcementConfig, OrdinaryCatalog, OrdinaryCatalogBuilder};

/// Explicit standard-mode context owning all mode-derived tables on top of
/// shared immutable [`CompiledRules`].
///
/// Constructed by `mechcore-engine` and passed explicitly to mode policy
/// operations. Never stored in `mechcore-document` or in thread-local storage.
#[derive(Clone, Debug)]
pub struct StandardMode {
    pub rules: Arc<CompiledRules>,
    pub mode_slug: String,
    pub mode_ids: ModeResolvedIds,
    pub ordinary_catalog: Arc<OrdinaryCatalog>,
    _script: script::Script,
    pub economy: Economy,
    pub opening: OpeningSetup,
    pub reinforcement: ReinforcementConfig,
    pub maps: ScenarioMapRegistry,
    pub name_refs: Arc<ModeReferenceTable>,
    retired_unit_card_ids: BTreeSet<i32>,
}

impl StandardMode {
    /// Compiles the single unambiguous mode declared in `rules`.
    ///
    /// # Errors
    ///
    /// Fails closed if `rules` declares zero modes, declares multiple modes
    /// (ambiguous), or fails cross-table mode validation.
    pub fn from_compiled_rules(rules: Arc<CompiledRules>) -> Result<Self, String> {
        Self::from_compiled_rules_with_catalog(rules, |_| Ok(()))
    }

    /// Compiles the single unambiguous mode declared in `rules`, allowing the
    /// caller to inspect, exclude, or override ordinary cards in
    /// [`OrdinaryCatalogBuilder`] before freezing.
    ///
    /// # Errors
    ///
    /// Fails closed if `rules` declares zero or multiple modes, catalog
    /// customization fails, or cross-table mode validation fails.
    pub fn from_compiled_rules_with_catalog<F>(
        rules: Arc<CompiledRules>,
        configure_catalog: F,
    ) -> Result<Self, String>
    where
        F: FnOnce(&mut OrdinaryCatalogBuilder) -> Result<(), String>,
    {
        let Some((slug, _)) = rules.rules.single_mode()? else {
            return Err(format!(
                "pack {:?} declares no game modes: mode-dependent match operations require an active mode",
                rules.pack_id
            ));
        };
        let slug = slug.to_owned();
        Self::from_mode_with_catalog(rules, &slug, configure_catalog)
    }

    /// Compiles an explicitly named mode `mode_slug` declared in `rules`.
    ///
    /// # Errors
    ///
    /// Fails closed if `mode_slug` is unknown or fails cross-table mode validation.
    pub fn from_mode(rules: Arc<CompiledRules>, mode_slug: &str) -> Result<Self, String> {
        Self::from_mode_with_catalog(rules, mode_slug, |_| Ok(()))
    }

    /// Compiles an explicitly named mode `mode_slug` declared in `rules`,
    /// running `configure_catalog` on the auto-discovered
    /// [`OrdinaryCatalogBuilder`] before freezing the shared read-only
    /// [`OrdinaryCatalog`].
    ///
    /// # Errors
    ///
    /// Fails closed if `mode_slug` is unknown, catalog customization or
    /// disjointness validation fails, or cross-table mode validation fails.
    pub fn from_mode_with_catalog<F>(
        rules: Arc<CompiledRules>,
        mode_slug: &str,
        configure_catalog: F,
    ) -> Result<Self, String>
    where
        F: FnOnce(&mut OrdinaryCatalogBuilder) -> Result<(), String>,
    {
        let mode = rules
            .rules
            .modes
            .get(mode_slug)
            .ok_or_else(|| format!("unknown mode {mode_slug:?} in pack {:?}", rules.pack_id))?;
        let mode_ids = rules.resolve_mode_ids(mode_slug)?;

        let mut catalog_builder = OrdinaryCatalogBuilder::from_rules(&rules)?;
        configure_catalog(&mut catalog_builder)?;
        let script = script::Script::compile(mode_slug, &mode.scripts)
            .map_err(|e| format!("mode {mode_slug:?}: {e:#}"))?;
        let mut catalog_builder = script
            .initialize(catalog_builder)
            .map_err(|e| format!("mode {mode_slug:?} initialize: {e:#}"))?;
        // Temporary bridge until Starlark pool policy owns non-default
        // repeatability exceptions: apply explicit `repeated` values declared
        // in `mode.reinforcements.cards` unless the caller already excluded or
        // explicitly overrode that card.
        for (card_ref, spec) in &mode.reinforcements.cards {
            if !catalog_builder.contains(card_ref) && !catalog_builder.is_excluded(card_ref) {
                return Err(format!(
                    "mode {mode_slug:?} reinforcements.cards entry {card_ref:?} does not name an ordinary reinforcement card"
                ));
            }
            if let Some(repeated) = spec.repeated
                && !catalog_builder.is_excluded(card_ref)
                && !catalog_builder.has_repeatable_override(card_ref)
            {
                catalog_builder.override_repeatable(card_ref, repeated)?;
            }
        }
        let ordinary_catalog = Arc::new(catalog_builder.freeze()?);
        for spec_slug in mode.opening.specialists.keys() {
            if ordinary_catalog.contains(spec_slug)
                || rules
                    .ids
                    .perk_id(spec_slug)
                    .is_some_and(|id| ordinary_catalog.contains_id(id))
            {
                return Err(format!(
                    "opening specialist {spec_slug:?} cannot overlap with the ordinary reinforcement catalog"
                ));
            }
        }

        let pair = Some((mode, &mode_ids));
        let economy = Economy::from_pack_rules(&rules.rules, &rules.ids, pair, &ordinary_catalog)?;
        let mut raw_refs = ModeReferenceTable::from_mode(&rules, mode, &mode_ids)?;
        raw_refs.apply_ordinary_card_costs(
            ordinary_catalog
                .cards()
                .map(|entry| (entry.native_id, entry.supply)),
        );
        let name_refs = Arc::new(raw_refs);
        let opening = OpeningSetup::from_mode(&rules.ids, pair, &ordinary_catalog)?;
        let reinforcement = ReinforcementConfig::from_pack_rules(
            &rules.rules,
            &rules.ids,
            pair,
            &ordinary_catalog,
        )?;
        let maps = ScenarioMapRegistry::from_mode(&rules, mode, &mode_ids)?;
        let retired_unit_card_ids = mode
            .reinforcements
            .unit_cards
            .iter()
            .filter(|card| card.retired)
            .filter_map(|card| mode_ids.unit_cards.get(&card.slug).copied())
            .collect();
        Ok(Self {
            rules,
            mode_slug: mode_slug.to_owned(),
            _script: script,
            mode_ids,
            ordinary_catalog,
            economy,
            opening,
            reinforcement,
            maps,
            name_refs,
            retired_unit_card_ids,
        })
    }

    /// Validates cross-table mode compilation for every mode declared in `rules`.
    ///
    /// # Errors
    ///
    /// Returns the first mode compilation error, labeled with its mode slug.
    pub fn validate_all_modes(rules: &Arc<CompiledRules>) -> Result<(), String> {
        for mode_slug in rules.rules.modes.keys() {
            let _ = Self::from_mode(Arc::clone(rules), mode_slug)
                .map_err(|error| format!("mode {mode_slug:?}: {error}"))?;
        }
        Ok(())
    }

    /// Runs `f` with this mode's static [`CompiledRules`] and passive
    /// [`ModeReferenceTable`] bound for `mechcore-document` serde codecs.
    pub fn scope<R>(&self, f: impl FnOnce() -> R) -> R {
        scope_document(&self.rules, Some(&self.name_refs), f)
    }

    /// Per-round unit purchase allowance delta granted by an officer, or 0.
    #[must_use]
    pub fn officer_shop_buy_count(&self, officer_id: i32) -> i32 {
        self.economy
            .officer(officer_id)
            .map_or(0, |officer| officer.shop_buy_count)
    }

    /// Returns whether unit reinforcement card `id` is marked retired.
    #[must_use]
    pub fn is_retired_unit_card(&self, id: i32) -> bool {
        self.retired_unit_card_ids.contains(&id)
    }

    /// Semantic slug for starter (advance team) ID `id`.
    #[must_use]
    pub fn starter_key(&self, id: i32) -> Option<&str> {
        self.name_refs.teams.name(id)
    }

    /// Semantic slug for unit reinforcement card ID `id`.
    #[must_use]
    pub fn unit_card_key(&self, id: i32) -> Option<&str> {
        self.name_refs.unit_cards.get(&id).map(String::as_str)
    }

    /// Resolves and binds a physical map to the standard 1v1 executor from an
    /// optional scenario `map_id`.
    ///
    /// # Errors
    ///
    /// Propagates [`ScenarioMapRegistry::resolve_1v1`] errors.
    pub fn resolve_1v1_map(&self, map_id: Option<i32>) -> Result<Standard1v1Map, String> {
        self.maps.resolve_1v1(&self.rules, map_id)
    }

    /// Default scenario `map_id` for match/state documents that omit `map_id`.
    #[must_use]
    pub const fn default_map_id(&self) -> i32 {
        self.maps.default_map_id
    }

    /// Supported 1v1 opening scenario map IDs in ascending order.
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

    /// Maximum number of technologies a single formation of `unit` may hold.
    #[must_use]
    pub fn research_limit(&self, unit: i32) -> usize {
        mechcore_document::r#match::research_limit_in(&self.rules, unit)
    }

    // ---- Mode-scoped document codecs ----

    /// Reads a match document's stated opening and turns.
    ///
    /// # Errors
    ///
    /// Propagates structural parsing, build, or mode validation errors.
    pub fn stated_match(&self, bytes: &[u8]) -> Result<Option<Stated>, String> {
        codec::stated_match(self, bytes)
    }

    /// Parses a `kind: match` YAML document.
    ///
    /// # Errors
    ///
    /// Propagates structural parsing, build, or mode validation errors.
    pub fn parse_match_yaml(&self, bytes: &[u8]) -> Result<Option<Match>, String> {
        codec::read_match(self, bytes)
    }

    /// Parses a `kind: match` YAML document once, returning both the typed
    /// [`Match`] and its raw JSON header/action segments.
    ///
    /// # Errors
    ///
    /// Propagates parsing, build, or segment conversion errors.
    pub fn parse_match_with_segments(
        &self,
        bytes: &[u8],
    ) -> Result<Option<(Match, MatchSegmentsJson)>, String> {
        codec::read_match_with_segments(self, bytes)
    }

    /// Serializes a [`Match`] into canonical compact YAML.
    ///
    /// # Errors
    ///
    /// Propagates build or serialization errors.
    pub fn canonical_match_yaml(&self, game: &Match) -> Result<String, String> {
        codec::canonical_match_yaml_with(self, game, MatchFormat::Compact)
    }

    /// Serializes a [`Match`] into canonical compact or expanded YAML.
    ///
    /// # Errors
    ///
    /// Propagates build, pool expansion, or serialization errors.
    pub fn canonical_match_yaml_with(
        &self,
        game: &Match,
        format: MatchFormat,
    ) -> Result<String, String> {
        codec::canonical_match_yaml_with(self, game, format)
    }

    /// Parses a standalone `kind: state` YAML document.
    ///
    /// # Errors
    ///
    /// Propagates parsing or state invariant errors.
    pub fn parse_standalone_state_yaml(&self, bytes: &[u8]) -> Result<StandaloneState, String> {
        codec::parse_standalone_yaml_bytes(self, bytes)
    }

    /// Parses a standalone `kind: state` JSON value.
    ///
    /// # Errors
    ///
    /// Propagates parsing or state invariant errors.
    pub fn parse_standalone_state_json(
        &self,
        value: &serde_json::Value,
    ) -> Result<StandaloneState, String> {
        codec::parse_standalone_json_value(self, value)
    }

    /// Validates all structural, reinforcement, board, and stream invariants of `state`.
    ///
    /// # Errors
    ///
    /// Propagates state invariant errors.
    pub fn validate_standalone_state(&self, state: &StandaloneState) -> Result<(), String> {
        codec::validate_standalone_state(self, state)
    }

    /// Returns whether `state` is a clean round-opening checkpoint with no
    /// in-round deployment edits applied yet.
    #[must_use]
    pub fn standalone_is_round_opening(&self, state: &StandaloneState) -> bool {
        codec::standalone_is_round_opening(self, state)
    }

    /// Extracts the standalone opening state of `round` from an immutable [`Match`].
    ///
    /// # Errors
    ///
    /// Propagates extraction or validation errors.
    pub fn standalone_from_match_round(
        &self,
        game: &Match,
        round: i32,
    ) -> Result<StandaloneState, String> {
        codec::standalone_from_match_round(self, game, round)
    }

    /// Serializes a standalone state into a pure JSON `kind: state` object.
    ///
    /// # Errors
    ///
    /// Propagates pool expansion or serialization errors.
    pub fn standalone_to_json_value(
        &self,
        state: &StandaloneState,
        format: MatchFormat,
        runtime_fields: bool,
    ) -> Result<serde_json::Value, String> {
        codec::standalone_to_json_value(self, state, format, runtime_fields)
    }

    /// Builds an expanded pure-JSON `problem` object for a standalone state.
    ///
    /// # Errors
    ///
    /// Propagates build or serialization errors.
    pub fn standalone_problem_json(
        &self,
        state: &StandaloneState,
        ref_id: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        codec::standalone_problem_json(self, state, ref_id)
    }

    /// Builds an expanded pure-JSON `problem` object for `target_round` in `game`.
    ///
    /// # Errors
    ///
    /// Propagates build, round lookup, or normalization errors.
    pub fn match_problem_json(
        &self,
        game: &Match,
        target_round: i32,
        ref_id: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        codec::match_problem_json(self, game, target_round, ref_id)
    }

    // ---- Deployment, rules, projection, normalization, migration ----

    /// Captures deployment occupancy geometry for `state` on the default 1v1 map.
    ///
    /// # Errors
    ///
    /// Returns an error if the default scenario map cannot bind as 1v1.
    pub fn board_geometry(&self, state: &SideState) -> Result<rules::BoardGeometry, String> {
        let map = self.maps.require_default_1v1(&self.rules)?;
        Ok(rules::BoardGeometry::on_map(&self.rules, map, state))
    }

    /// Validates whether `area` is legal for battle skill `skill_id`.
    ///
    /// # Errors
    ///
    /// Propagates skill lookup or area geometry errors.
    pub fn validate_battle_skill_area(
        &self,
        skill_id: i32,
        area: &[Position],
    ) -> Result<(), String> {
        rules::validate_battle_skill_area(self, skill_id, area)
    }

    /// Projects commander skill `skill_id`'s target coordinates to canonical placement endpoints.
    ///
    /// # Errors
    ///
    /// Propagates skill lookup or coordinate count errors.
    pub fn project_battle_skill_area(
        &self,
        skill_id: i32,
        area: &[Position],
    ) -> Result<Vec<Position>, String> {
        rules::project_battle_skill_area(&self.rules, skill_id, area)
    }

    /// Effective shop prices and starting level for `unit` given `state`.
    #[must_use]
    pub fn unit_shop_price(&self, state: &SideState, unit: i32) -> Option<rules::ShopPrice> {
        rules::unit_shop_price(self, state, unit)
    }

    /// Effective upgrade cost for formation `formation_index` given `state`.
    #[must_use]
    pub fn formation_upgrade_price(&self, state: &SideState, formation_index: i32) -> Option<i32> {
        rules::formation_upgrade_price(self, state, formation_index)
    }

    /// Creates a single-side [`rules::SideDeployer`] bound to this mode.
    #[must_use]
    pub fn side_deployer(
        &self,
        round: i32,
        red: bool,
        state: SideState,
    ) -> rules::SideDeployer<'_> {
        rules::SideDeployer::new(self, round, red, state)
    }

    /// Projects a match turn's opening state and actions into a combat deployment.
    ///
    /// # Errors
    ///
    /// Propagates transition or layout compilation errors.
    pub fn project_deployment(
        &self,
        opening: &State,
        actions: &TurnActions,
        round: i32,
        map_id: i32,
        seed: i32,
    ) -> Result<project::Deployment, String> {
        project::deployment(self, opening, actions, round, map_id, seed)
    }

    /// Projects a standalone state's deployed positions into a combat [`Layout`].
    ///
    /// # Errors
    ///
    /// Propagates map binding or layout compilation errors.
    pub fn project_standalone(
        &self,
        opening: &State,
        deployed: &State,
        round: i32,
        build: &str,
        map_id: Option<i32>,
        seed: Option<i32>,
    ) -> Result<Layout, String> {
        project::project_standalone(self, opening, deployed, round, build, map_id, seed)
    }

    /// Projects one round of a match YAML document into its starting combat layout.
    ///
    /// # Errors
    ///
    /// Propagates parsing, round selection, or projection errors.
    pub fn project_match_layout_bytes(
        &self,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<project::ProjectedLayout, String> {
        project::match_layout_bytes(self, bytes, round)
    }

    /// Projects a `layout`, `fight`, or `match` document into a starting combat layout.
    ///
    /// # Errors
    ///
    /// Propagates parsing, round selection, or projection errors.
    pub fn layout_from_document(
        &self,
        kind: DocumentKind,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<project::ProjectedLayout, String> {
        project::layout_from_document(self, kind, bytes, round)
    }

    /// Normalizes a `kind: match` YAML document into canonical compact or expanded form.
    ///
    /// # Errors
    ///
    /// Propagates parsing, normalization, or serialization errors.
    pub fn normalize_match_yaml(
        &self,
        bytes: &[u8],
        format: MatchFormat,
    ) -> Result<String, String> {
        normalize::match_yaml_with(self, bytes, format)
    }

    /// Extracts and migrates one playable match round onto this mode's pack build.
    ///
    /// # Errors
    ///
    /// Propagates match migration errors.
    pub fn migrate_match_turn_with_report(
        &self,
        bytes: &[u8],
        round: Option<i32>,
    ) -> Result<(migrate::MigratedMatch, MigrationReport), String> {
        migrate::migrate_match_turn_with_report(self, bytes, round)
    }

    /// Adapts all rounds of a match YAML document onto this mode's pack build for playback.
    ///
    /// # Errors
    ///
    /// Propagates match adaptation errors.
    pub fn adapt_match_all_rounds(&self, bytes: &[u8]) -> Result<Stated, String> {
        migrate::adapt_match_all_rounds(self, bytes)
    }

    /// Neutral in-memory sandbox [`StandardMode`] for zero-pack unit tests.
    #[cfg(test)]
    pub(crate) fn test_reference() -> &'static Arc<Self> {
        static REFERENCE: OnceLock<Arc<StandardMode>> = OnceLock::new();
        REFERENCE.get_or_init(|| {
            let rules = mechcore_modpack::testing::sandbox_pack()
                .try_compiled_rules()
                .expect("sandbox rules compile");
            Arc::new(Self::from_compiled_rules(rules).expect("sandbox standard mode compiles"))
        })
    }

    /// External `packs/mechabellum` [`StandardMode`] for opt-in regression tests.
    ///
    /// # Panics
    ///
    /// Panics if `packs/mechabellum` is unavailable or invalid.
    #[cfg(feature = "mechabellum-tests")]
    #[must_use]
    pub fn test_mechabellum() -> &'static Arc<Self> {
        static MECHABELLUM: OnceLock<Arc<StandardMode>> = OnceLock::new();
        MECHABELLUM.get_or_init(|| {
            let dir =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum");
            let pack = mechcore_modpack::ModPack::load(dir).expect("packs/mechabellum loads");
            let rules = pack
                .try_compiled_rules()
                .expect("packs/mechabellum rules compile");
            Arc::new(
                Self::from_compiled_rules(rules).expect("packs/mechabellum standard mode compiles"),
            )
        })
    }
}
