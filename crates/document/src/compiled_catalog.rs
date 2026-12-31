//! Transitional static [`CompiledCatalog`] wrapper over shared immutable
//! [`mechcore_modpack::CompiledRules`], plus pure static document entry points
//! and scoped codec helpers.
//!
//! Static entity tables, physical maps, semantic bindings, experience, reactor
//! damage, tactical schedules, movement machines, and compiled behavior IR all
//! live in [`mechcore_modpack::CompiledRules`]. Pure static `Layout` and
//! `Fight` entry points run under [`scope_rules`] without selecting any mode.
//! Match-mode policy (`economy`, `opening`, `reinforcement`, `transition`,
//! `rules`, `project`, `normalize`, match migration) lives in `mechcore-engine::mode`.

use std::cell::RefCell;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;
#[cfg(any(test, feature = "mechabellum-tests"))]
use std::sync::OnceLock;

use mechcore_modpack::{CompiledRules, ModPack, NativeIds, PackRules};

use crate::names::ModeReferenceTable;
use crate::territory::{Standard1v1Map, Territory, resolve_1v1_physical};

pub use mechcore_modpack::compiled::{
    CompiledSideModifier, ConstructionCatalogEntry, ContraptionCatalogEntry, InitOrderMetadata,
    InitOrderTech, LandedExtraWeaponPair, TowerCardCatalog, TowerCardChoiceEntry, UnitCatalogEntry,
    UnitTimelineProfile,
};
pub use mechcore_modpack::tactics::{OilTacticSpec, SkillPresentation, SkillPresentationGeometry};

/// Binary build version formatted as `<pkg_version>-<rev>`.
#[must_use]
pub const fn version() -> &'static str {
    env!("MECHCORE_VERSION")
}

/// Default build version when a document omits `build`/`game_build`.
pub(crate) fn this_build() -> String {
    with_active_rules(|rules| rules.build.clone())
}

/// Whether a layout or fight writer leaves the build out: when it matches the
/// active pack's build, so a version is written only where it differs.
pub(crate) fn is_this_build(stated: &str) -> bool {
    with_active_rules(|rules| stated == rules.build)
}

/// Validates that an optional document `build` / `game_build` targets the
/// active pack's build.
///
/// # Errors
///
/// Rejects empty strings and builds other than the active pack's build.
pub fn require_current_build(stated: Option<&str>) -> Result<String, String> {
    try_with_active_rules(|rules| rules.require_build(stated))
}

enum ActiveScope {
    Document {
        rules: Arc<CompiledRules>,
        mode_refs: Option<Arc<ModeReferenceTable>>,
    },
    Catalog(Arc<CompiledCatalog>),
}

thread_local! {
    static ACTIVE_SCOPES: RefCell<Vec<ActiveScope>> = const { RefCell::new(Vec::new()) };
}

struct ActiveScopeGuard;

impl Drop for ActiveScopeGuard {
    fn drop(&mut self) {
        ACTIVE_SCOPES.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

/// Executes `f` with static `rules` and an optional passive
/// [`ModeReferenceTable`] bound for structural document parsing and writing.
///
/// Nested scopes are supported and always restore on return or unwind. While a
/// `scope_document` / `scope_rules` frame is active on top of the stack,
/// mode-scoped [`CompiledCatalog::active`] fails closed instead of inheriting
/// an enclosing catalog from another frame.
pub fn scope_document<R>(
    rules: &Arc<CompiledRules>,
    mode_refs: Option<&Arc<ModeReferenceTable>>,
    f: impl FnOnce() -> R,
) -> R {
    ACTIVE_SCOPES.with(|stack| {
        stack.borrow_mut().push(ActiveScope::Document {
            rules: Arc::clone(rules),
            mode_refs: mode_refs.cloned(),
        });
    });
    let _guard = ActiveScopeGuard;
    f()
}

/// Executes `f` with static `rules` bound as the active thread-local rules for
/// pure document parsing, serialization, and layout/fight compilation.
pub fn scope_rules<R>(rules: &Arc<CompiledRules>, f: impl FnOnce() -> R) -> R {
    scope_document(rules, None, f)
}

/// Returns the currently scoped static [`CompiledRules`] on this thread.
///
/// # Errors
///
/// Returns an error if no rules or catalog scope is active on this thread.
pub fn active_rules() -> Result<Arc<CompiledRules>, String> {
    ACTIVE_SCOPES
        .with(|stack| match stack.borrow().last() {
            Some(ActiveScope::Document { rules, .. }) => Some(Arc::clone(rules)),
            Some(ActiveScope::Catalog(catalog)) => Some(Arc::clone(&catalog.static_rules)),
            None => None,
        })
        .ok_or_else(|| {
            "no active ModPack rules scoped: pass CompiledRules or wrap in scope_rules / scope_document"
                .to_owned()
        })
}

/// Returns the currently scoped passive [`ModeReferenceTable`] on this thread.
///
/// # Errors
///
/// Returns an error if no document scope is active or the active scope carries
/// no mode reference table (e.g. a pure static `scope_rules` or a pack without
/// a single unambiguous mode).
pub fn active_mode_refs() -> Result<Arc<ModeReferenceTable>, String> {
    ACTIVE_SCOPES.with(|stack| match stack.borrow().last() {
        Some(ActiveScope::Document {
            mode_refs: Some(refs),
            ..
        }) => Ok(Arc::clone(refs)),
        Some(ActiveScope::Document {
            mode_refs: None, ..
        }) => Err(
            "active document scope carries no mode reference table: pass ModeReferenceTable via scope_document"
                .to_owned(),
        ),
        Some(ActiveScope::Catalog(_)) => Err(
            "active CompiledCatalog scope carries no mode reference table: pass ModeReferenceTable via scope_document"
                .to_owned(),
        ),
        None => Err(
            "no active document scope: wrap in scope_document / CompiledCatalog::scope".to_owned(),
        ),
    })
}

/// Runs `f` with a shared reference to the currently scoped [`CompiledRules`].
///
/// # Panics
///
/// Panics if no scope is active on the current thread.
pub(crate) fn with_active_rules<R>(f: impl FnOnce(&CompiledRules) -> R) -> R {
    let rules =
        active_rules().unwrap_or_else(|error| panic!("active compiled rules failed: {error}"));
    f(&rules)
}

/// Fallible variant of [`with_active_rules`].
///
/// # Errors
///
/// Returns an error if no scope is active or if `f` returns an error.
pub(crate) fn try_with_active_rules<R>(
    f: impl FnOnce(&CompiledRules) -> Result<R, String>,
) -> Result<R, String> {
    let rules = active_rules()?;
    f(&rules)
}

/// Fallible helper over [`active_mode_refs`].
///
/// # Errors
///
/// Returns an error if no mode reference table is scoped or if `f` returns an error.
pub(crate) fn try_with_active_mode_refs<R>(
    f: impl FnOnce(&ModeReferenceTable) -> Result<R, String>,
) -> Result<R, String> {
    let refs = active_mode_refs()?;
    f(&refs)
}

/// RAII guard restoring the previous thread-local scope on drop.
#[cfg(any(test, feature = "mechabellum-tests"))]
pub struct TestScopeGuard(ActiveScopeGuard);

/// Pushes static `rules` as the active thread-local scope until the returned
/// guard is dropped.
#[cfg(any(test, feature = "mechabellum-tests"))]
#[must_use]
pub fn enter_rules_scope(rules: &Arc<CompiledRules>) -> TestScopeGuard {
    ACTIVE_SCOPES.with(|stack| {
        stack.borrow_mut().push(ActiveScope::Document {
            rules: Arc::clone(rules),
            mode_refs: None,
        });
    });
    TestScopeGuard(ActiveScopeGuard)
}

// ---- Pure static `&Arc<CompiledRules>` document entry points ----

/// Parses and validates a public layout YAML document against static `rules`.
///
/// # Errors
///
/// Propagates [`crate::parse_yaml`] errors.
pub fn parse_layout_yaml_with(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<crate::Layout, String> {
    scope_rules(rules, || crate::parse_yaml(bytes))
}

/// Parses a layout YAML structure against static `rules` before full gameplay validation.
///
/// # Errors
///
/// Propagates [`crate::parse_embedded_yaml`] errors.
pub fn parse_embedded_layout_yaml_with(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<crate::Layout, String> {
    scope_rules(rules, || crate::parse_embedded_yaml(bytes))
}

/// Parses a canonical MCFR `layout.json` against static `rules`.
///
/// # Errors
///
/// Propagates [`crate::layout::parse_json`] errors.
pub fn parse_layout_json_with(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<crate::Layout, String> {
    scope_rules(rules, || crate::layout::parse_json(bytes))
}

/// Serializes a validated layout into canonical compact or expanded YAML under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::layout::canonical_yaml_with`] errors.
pub fn canonical_layout_yaml_with(
    rules: &Arc<CompiledRules>,
    layout: &crate::Layout,
    format: crate::r#match::MatchFormat,
) -> Result<String, String> {
    scope_rules(rules, || {
        crate::layout::canonical_yaml_with(layout.clone(), format)
    })
}

/// Serializes a validated layout into canonical MCFR `layout.json` under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::layout::canonical_json`] errors.
pub fn canonical_layout_json_with(
    rules: &Arc<CompiledRules>,
    layout: &crate::Layout,
) -> Result<String, String> {
    scope_rules(rules, || crate::layout::canonical_json(layout))
}

/// Compiles a validated layout into an execution plan under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::compile_layout`] errors.
pub fn compile_layout_with(
    rules: &Arc<CompiledRules>,
    layout: crate::Layout,
) -> Result<crate::Plan, String> {
    scope_rules(rules, || crate::compile_layout(layout))
}

/// Compiles a deployment observation layout (permitting empty sides) under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::compile::compile_placement_layout`] errors.
pub fn compile_placement_layout_with(
    rules: &Arc<CompiledRules>,
    layout: crate::Layout,
) -> Result<crate::Plan, String> {
    scope_rules(rules, || crate::compile::compile_placement_layout(layout))
}

/// Compiles a JSON layout value under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::compile`] errors.
pub fn compile_layout_value_with(
    rules: &Arc<CompiledRules>,
    value: &serde_json::Value,
) -> Result<crate::Plan, String> {
    scope_rules(rules, || crate::compile(value))
}

/// Parses a `kind: fight` YAML document against static `rules`.
///
/// # Errors
///
/// Propagates [`crate::fight::parse_yaml`] errors.
pub fn parse_fight_yaml_with(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<crate::Fight, String> {
    scope_rules(rules, || crate::fight::parse_yaml(bytes))
}

/// Validates a [`crate::Fight`] against static `rules`.
///
/// # Errors
///
/// Propagates [`crate::fight::validate`] errors.
pub fn validate_fight_with(rules: &Arc<CompiledRules>, fight: &crate::Fight) -> Result<(), String> {
    scope_rules(rules, || crate::fight::validate(fight))
}

/// Serializes a [`crate::Fight`] into canonical compact or expanded YAML under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::fight::canonical_yaml_with`] errors.
pub fn canonical_fight_yaml_with(
    rules: &Arc<CompiledRules>,
    fight: crate::Fight,
    format: crate::r#match::MatchFormat,
) -> Result<String, String> {
    scope_rules(rules, || crate::fight::canonical_yaml_with(fight, format))
}

/// Serializes a [`crate::Fight`] into a JSON value under static `rules`.
///
/// # Errors
///
/// Propagates [`crate::fight::to_json_value`] errors.
pub fn fight_to_json_value_with(
    rules: &Arc<CompiledRules>,
    fight: crate::Fight,
    format: crate::r#match::MatchFormat,
) -> Result<serde_json::Value, String> {
    scope_rules(rules, || crate::fight::to_json_value(fight, format))
}

/// Returns the cached lossless [`PackRules`] JSON for `rules`, validating an
/// optional requested `build`.
///
/// # Errors
///
/// Fails closed if `build` mismatches `rules.build` or serialization fails.
pub fn catalog_json_with(
    rules: &CompiledRules,
    build: Option<&str>,
) -> Result<serde_json::Value, String> {
    rules.require_build(build)?;
    rules.export_json()
}

/// Transitional thin wrapper over shared immutable [`CompiledRules`] pending
/// task 07 retirement in favor of `Arc<CompiledRules>` directly.
pub struct CompiledCatalog {
    pub static_rules: Arc<CompiledRules>,
    default_physical_1v1: Option<Standard1v1Map>,
}

impl Deref for CompiledCatalog {
    type Target = CompiledRules;

    fn deref(&self) -> &Self::Target {
        &self.static_rules
    }
}

impl fmt::Debug for CompiledCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompiledCatalog")
            .field("pack_id", &self.static_rules.pack_id)
            .field("pack_version", &self.static_rules.pack_version)
            .field("build", &self.static_rules.build)
            .finish_non_exhaustive()
    }
}

impl CompiledCatalog {
    /// Pushes `catalog` as the active thread-local catalog until the returned
    /// guard is dropped. Intended for test helpers.
    #[cfg(any(test, feature = "mechabellum-tests"))]
    #[must_use]
    pub fn enter_scope(catalog: &Arc<Self>) -> TestScopeGuard {
        ACTIVE_SCOPES.with(|stack| {
            stack
                .borrow_mut()
                .push(ActiveScope::Catalog(Arc::clone(catalog)));
        });
        TestScopeGuard(ActiveScopeGuard)
    }

    /// Executes `f` with `catalog` bound as the active thread-local catalog for
    /// document parsing, serialization, and validation.
    ///
    /// Nested scopes are supported; the previous active scope is always
    /// restored on return or unwind.
    pub fn scope<R>(catalog: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        ACTIVE_SCOPES.with(|stack| {
            stack
                .borrow_mut()
                .push(ActiveScope::Catalog(Arc::clone(catalog)));
        });
        let _guard = ActiveScopeGuard;
        f()
    }

    /// Returns the currently scoped [`CompiledCatalog`] on this thread.
    ///
    /// # Errors
    ///
    /// Returns an error if no scope is active or if the top scope is a pure
    /// static [`scope_rules`] scope without a mode catalog.
    pub fn active() -> Result<Arc<Self>, String> {
        ACTIVE_SCOPES.with(|stack| match stack.borrow().last() {
            Some(ActiveScope::Catalog(catalog)) => Ok(Arc::clone(catalog)),
            Some(ActiveScope::Document { .. }) => Err(
                "active scope is static CompiledRules without a mode catalog: mode operations require CompiledCatalog::scope"
                    .to_owned(),
            ),
            None => Err(
                "no active ModPack catalog scoped: pass a CompiledCatalog or wrap in CompiledCatalog::scope"
                    .to_owned(),
            ),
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

    /// Loads and caches the in-memory neutral sandbox `ModPack` for tests.
    #[cfg(test)]
    pub(crate) fn test_reference() -> &'static Arc<Self> {
        static REFERENCE: OnceLock<Arc<CompiledCatalog>> = OnceLock::new();
        REFERENCE.get_or_init(|| {
            Arc::new(
                Self::from_pack(mechcore_modpack::testing::sandbox_pack())
                    .expect("sandbox pack compiles"),
            )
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

    /// Builds a [`CompiledCatalog`] reusing the shared [`Arc<CompiledRules>`]
    /// already compiled on `pack` (without re-compiling behaviors or static tables).
    ///
    /// # Errors
    ///
    /// Returns an error if any declared mode's cross-table validation fails.
    pub fn from_pack(pack: &ModPack) -> Result<Self, String> {
        Self::from_compiled_rules(pack.try_compiled_rules()?)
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
        let static_rules = CompiledRules::from_rules(rules, native_ids)?;
        Self::from_compiled_rules(static_rules)
    }

    /// Wraps already-compiled static [`CompiledRules`].
    ///
    /// # Errors
    ///
    /// Currently infallible once static [`CompiledRules`] has compiled.
    pub fn from_compiled_rules(static_rules: Arc<CompiledRules>) -> Result<Self, String> {
        let default_physical_1v1 = resolve_1v1_physical(&static_rules, None, None).ok();
        Ok(Self {
            static_rules,
            default_physical_1v1,
        })
    }

    // ---- Static-delegating convenience wrappers ----

    /// Parses and validates a public layout YAML document against this catalog's static rules.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::parse_yaml`] errors.
    pub fn parse_layout_yaml(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Layout, String> {
        parse_layout_yaml_with(&self.static_rules, bytes)
    }

    /// Parses a layout YAML structure against this catalog's static rules.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::parse_embedded_yaml`] errors.
    pub fn parse_embedded_layout_yaml(
        self: &Arc<Self>,
        bytes: &[u8],
    ) -> Result<crate::Layout, String> {
        parse_embedded_layout_yaml_with(&self.static_rules, bytes)
    }

    /// Parses a canonical MCFR `layout.json` against this catalog's static rules.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::layout::parse_json`] errors.
    pub fn parse_layout_json(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Layout, String> {
        parse_layout_json_with(&self.static_rules, bytes)
    }

    /// Serializes a validated layout into canonical YAML under this catalog's static rules.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::canonical_yaml`] errors.
    pub fn canonical_layout_yaml(
        self: &Arc<Self>,
        layout: &crate::Layout,
    ) -> Result<String, String> {
        scope_rules(&self.static_rules, || crate::canonical_yaml(layout.clone()))
    }

    /// Serializes a validated layout into canonical compact or expanded YAML.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::layout::canonical_yaml_with`] errors.
    pub fn canonical_layout_yaml_with(
        self: &Arc<Self>,
        layout: &crate::Layout,
        format: crate::r#match::MatchFormat,
    ) -> Result<String, String> {
        canonical_layout_yaml_with(&self.static_rules, layout, format)
    }

    /// Serializes a validated layout into canonical MCFR `layout.json`.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::layout::canonical_json`] errors.
    pub fn canonical_layout_json(
        self: &Arc<Self>,
        layout: &crate::Layout,
    ) -> Result<String, String> {
        canonical_layout_json_with(&self.static_rules, layout)
    }

    /// Compiles a validated layout into an execution plan.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::compile_layout`] errors.
    pub fn compile_layout(self: &Arc<Self>, layout: crate::Layout) -> Result<crate::Plan, String> {
        compile_layout_with(&self.static_rules, layout)
    }

    /// Compiles a deployment observation layout (permitting empty sides).
    ///
    /// # Errors
    ///
    /// Propagates [`crate::compile::compile_placement_layout`] errors.
    pub fn compile_placement_layout(
        self: &Arc<Self>,
        layout: crate::Layout,
    ) -> Result<crate::Plan, String> {
        compile_placement_layout_with(&self.static_rules, layout)
    }

    /// Compiles a JSON layout value.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::compile`] errors.
    pub fn compile_layout_value(
        self: &Arc<Self>,
        value: &serde_json::Value,
    ) -> Result<crate::Plan, String> {
        compile_layout_value_with(&self.static_rules, value)
    }

    /// Parses a `kind: fight` YAML document against this catalog's static rules.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::parse_yaml`] errors.
    pub fn parse_fight_yaml(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Fight, String> {
        parse_fight_yaml_with(&self.static_rules, bytes)
    }

    /// Validates a [`crate::Fight`] against this catalog's static rules.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::validate`] errors.
    pub fn validate_fight(self: &Arc<Self>, fight: &crate::Fight) -> Result<(), String> {
        validate_fight_with(&self.static_rules, fight)
    }

    /// Serializes a [`crate::Fight`] into canonical compact or expanded YAML.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::canonical_yaml_with`] errors.
    pub fn canonical_fight_yaml_with(
        self: &Arc<Self>,
        fight: crate::Fight,
        format: crate::r#match::MatchFormat,
    ) -> Result<String, String> {
        canonical_fight_yaml_with(&self.static_rules, fight, format)
    }

    /// Serializes a [`crate::Fight`] into a JSON value.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::fight::to_json_value`] errors.
    pub fn fight_to_json_value(
        self: &Arc<Self>,
        fight: crate::Fight,
        format: crate::r#match::MatchFormat,
    ) -> Result<serde_json::Value, String> {
        fight_to_json_value_with(&self.static_rules, fight, format)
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
        scope_rules(&self.static_rules, || {
            crate::migrate::migrate_layout_with_report(bytes)
        })
    }

    /// Projects a historical fight YAML document's starting layout onto this catalog's build.
    ///
    /// # Errors
    ///
    /// Propagates [`crate::migrate::migrate_fight_layout`] errors.
    pub fn migrate_fight_layout(self: &Arc<Self>, bytes: &[u8]) -> Result<crate::Layout, String> {
        scope_rules(&self.static_rules, || {
            crate::migrate::migrate_fight_layout(bytes)
        })
    }

    // ---- Static physical map & territory helpers ----

    /// Resolves a physical map by optional slug and optional explicit `[blue_slot, red_slot]`
    /// pair into a 1v1 execution binding without consulting mode scenarios.
    ///
    /// # Errors
    ///
    /// Returns an error if the map slug is unknown or cannot execute under standard 1v1 rules.
    pub fn resolve_1v1_physical_map(
        &self,
        map_slug: Option<&str>,
        slots: Option<&[String; 2]>,
    ) -> Result<Standard1v1Map, String> {
        resolve_1v1_physical(&self.static_rules, map_slug, slots)
    }

    /// Resolves and binds a physical map directly by slug, without consulting mode scenarios.
    ///
    /// # Errors
    ///
    /// Returns an error if `map_slug` is unknown or cannot be bound for 1v1.
    pub fn resolve_1v1_map_by_slug(
        &self,
        map_slug: &str,
        slots: Option<&[String; 2]>,
    ) -> Result<Standard1v1Map, String> {
        resolve_1v1_physical(&self.static_rules, Some(map_slug), slots)
    }

    /// Resolves which deployment [`crate::Region`] holds `position` under this catalog's default physical 1v1 territory.
    #[must_use]
    pub fn region_of(&self, position: crate::Position) -> crate::Region {
        self.default_physical_1v1
            .as_ref()
            .map_or(crate::Region::Main, |m| m.region_of(false, position))
    }

    /// Returns a deployment [`crate::Region`]'s rectangle `((min_x, min_y), (max_x, max_y))`
    /// in side-local metres under this catalog's default physical 1v1 territory.
    #[must_use]
    pub fn region_bounds(&self, region: crate::Region) -> ((i64, i64), (i64, i64)) {
        let territory = self.territory();
        let rect = match region {
            crate::Region::Main => &territory.main,
            crate::Region::LeftFlank => &territory.left_flank,
            crate::Region::RightFlank => &territory.right_flank,
        };
        ((rect.min_x, rect.min_y), (rect.max_x, rect.max_y))
    }

    /// Standard 1v1 territory geometry for the default physical map.
    ///
    /// # Panics
    ///
    /// Panics if the pack's default physical map is not a standard 1v1 map.
    #[must_use]
    pub fn territory(&self) -> &Territory {
        &self
            .default_physical_1v1
            .as_ref()
            .expect("default map is not a standard 1v1 map")
            .side_territories[0]
    }

    /// Own-side fixed tower centres on the default physical 1v1 map in side-local metres.
    ///
    /// # Panics
    ///
    /// Panics if the pack's default physical map is not a standard 1v1 map.
    #[must_use]
    pub fn own_towers_local(&self) -> [(i64, i64); crate::layout::TOWER_COUNT] {
        let map = self
            .default_physical_1v1
            .as_ref()
            .expect("default map is not a standard 1v1 map");
        crate::territory::fixed_two_tower_centers(&map.own_towers[0])
    }

    /// Opposing-side fixed tower centres on the default physical 1v1 map in side-local metres.
    ///
    /// # Panics
    ///
    /// Panics if the pack's default physical map is not a standard 1v1 map.
    #[must_use]
    pub fn enemy_towers_local(&self) -> [(i64, i64); crate::layout::TOWER_COUNT] {
        let map = self
            .default_physical_1v1
            .as_ref()
            .expect("default map is not a standard 1v1 map");
        crate::territory::fixed_two_positions(&map.enemy_towers[0])
    }

    /// Base enemy tower protection radius in metres for tower-excluded skills
    /// on the default physical 1v1 map.
    #[must_use]
    pub fn enemy_tower_protection_range(&self) -> i64 {
        self.default_physical_1v1
            .as_ref()
            .map_or(0, |m| m.enemy_tower_protection_range(false))
    }
}

/// Returns the cached lossless [`PackRules`] JSON for the requested `build`
/// (defaulting to the active pack's build when `None`).
///
/// # Errors
///
/// Fails closed if `build` mismatches the active pack's build or serialization fails.
pub fn catalog_json(build: Option<&str>) -> Result<serde_json::Value, String> {
    let rules = active_rules()?;
    catalog_json_with(&rules, build)
}

#[cfg(test)]
mod reference_pack_tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::reactor_damage::Survivor;
    use mechcore_modpack::{ContraptionKind, PACK_RULES_SCHEMA_VERSION, testing::sandbox_pack};

    #[test]
    fn loads_and_compiles_reference_pack_and_roundtrips_layout_in_scope() {
        let pack = sandbox_pack();
        let compiled =
            Arc::new(CompiledCatalog::from_pack(pack).expect("sandbox pack compiles cleanly"));
        assert_eq!(compiled.pack_id, "reference");
        assert_eq!(compiled.build, "1.0.0");
        assert_eq!(compiled.fingerprint, pack.fingerprint);
        assert!(compiled.is_known_unit_name("trooper"));
        assert!(compiled.is_known_unit_name("sniper"));
        assert!(!compiled.is_known_unit_name("marksman"));

        let yaml = br"kind: layout
round: 1
seed: 42
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    techs:
      sniper: [long_barrel]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
        let layout = compiled
            .parse_layout_yaml(yaml)
            .expect("reference layout parses and compiles");
        assert_eq!(layout.game_build, "1.0.0");
        assert_eq!(layout.blue().unwrap().units[0].type_name, "sniper");
        assert_eq!(layout.red().unwrap().units[0].type_name, "trooper");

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
sides:
  south:
    team: blue
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
  north:
    team: red
    units: [{name: trooper, index: 0, position: {x: 0, y: -50}}]
";
        assert!(compiled.parse_layout_yaml(alien).is_err());
    }

    #[test]
    fn shared_modpack_reuses_one_compiled_rules_and_behavior_set() {
        let pack = sandbox_pack();
        let rules_a = pack.compiled_rules();
        let cat_a = CompiledCatalog::from_pack(pack).expect("first catalog");
        let cat_b = CompiledCatalog::from_pack(pack).expect("second catalog");

        assert!(Arc::ptr_eq(&rules_a, &cat_a.static_rules));
        assert!(Arc::ptr_eq(&cat_a.static_rules, &cat_b.static_rules));
        assert!(Arc::ptr_eq(&cat_a.behaviors, &cat_b.behaviors));
    }

    #[test]
    fn zero_mode_and_multi_mode_packs_compile_explicit_layouts_and_refuse_ambiguous_match_entries()
    {
        let base_rules = (*CompiledCatalog::test_reference().rules).clone();
        let default_map = CompiledCatalog::test_reference()
            .default_physical_map()
            .to_owned();
        let layout_yaml = format!(
            "kind: layout\nmap: {default_map}\nround: 1\nseed: 7\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -120}}}}]\n  north:\n    team: red\n    units: [{{name: trooper, index: 0, position: {{x: 5, y: -120}}}}]\n"
        );

        // 1. Zero-mode pack compiles CompiledRules + explicit Layout without any mode.
        let mut modeless_rules = base_rules.clone();
        modeless_rules.modes.clear();
        let modeless = CompiledRules::from_rules(Arc::new(modeless_rules), None).unwrap();
        assert!(modeless.resolve_single_mode_ids().unwrap().is_none());
        let layout = parse_layout_yaml_with(&modeless, layout_yaml.as_bytes()).unwrap();
        let plan = compile_layout_with(&modeless, layout).unwrap();
        assert_eq!(plan.map, default_map);

        // 2. Two valid modes sharing the same physical map compile CompiledRules + explicit Layout
        //    while `resolve_single_mode_ids()` fails closed on ambiguity.
        let mut multi_rules = base_rules;
        let standard = multi_rules.modes["standard_1v1"].clone();
        let mut blitz = standard;
        blitz.economy.reinforce_decline = 80;
        multi_rules.modes.insert("blitz_1v1".to_owned(), blitz);
        let multi = CompiledRules::from_rules(Arc::new(multi_rules), None).unwrap();
        assert!(
            multi
                .resolve_single_mode_ids()
                .unwrap_err()
                .contains("multiple modes")
        );

        let multi_layout = parse_layout_yaml_with(&multi, layout_yaml.as_bytes()).unwrap();
        let multi_plan = compile_layout_with(&multi, multi_layout).unwrap();
        assert_eq!(multi_plan.map, default_map);
    }

    #[test]
    fn nested_and_parallel_scopes_never_cross_contaminate_packs_or_leak_mode() {
        let pack_a = Arc::clone(&CompiledCatalog::test_reference().static_rules);
        let mut rules_b = (*pack_a.rules).clone();
        rules_b.build = Some("2.0.0".to_owned());
        let trooper = rules_b.units.remove("trooper").unwrap();
        rules_b.units.insert("vanguard".to_owned(), trooper);
        rules_b.modes.clear();
        let pack_b = CompiledRules::from_rules(Arc::new(rules_b), None).unwrap();

        let cat_a = Arc::clone(CompiledCatalog::test_reference());
        // Nested static scope inside catalog scope must restore cleanly and never leak outer catalog.
        CompiledCatalog::scope(&cat_a, || {
            assert!(crate::catalog::is_known_unit_name("trooper"));
            assert!(!crate::catalog::is_known_unit_name("vanguard"));
            assert!(CompiledCatalog::active().is_ok());

            scope_rules(&pack_b, || {
                assert!(crate::catalog::is_known_unit_name("vanguard"));
                assert!(!crate::catalog::is_known_unit_name("trooper"));
                assert_eq!(this_build(), "2.0.0");
                // Must NOT inherit outer CompiledCatalog across a static rules scope!
                assert!(CompiledCatalog::active().is_err());
            });

            // Outer scope restored immediately on exit.
            assert!(crate::catalog::is_known_unit_name("trooper"));
            assert!(!crate::catalog::is_known_unit_name("vanguard"));
            assert_eq!(this_build(), "1.0.0");
            assert!(CompiledCatalog::active().is_ok());

            // Unwind restores the outer scope cleanly.
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                scope_rules(&pack_b, || {
                    assert_eq!(this_build(), "2.0.0");
                    panic!("deliberate unwind inside nested scope");
                });
            }));
            assert!(caught.is_err());
            assert_eq!(this_build(), "1.0.0");
            assert!(crate::catalog::is_known_unit_name("trooper"));
        });
        assert!(active_rules().is_err());

        // Parallel threads with different packs stay completely isolated.
        let handles: Vec<_> = (0..4)
            .map(|idx| {
                let target = if idx % 2 == 0 {
                    Arc::clone(&pack_a)
                } else {
                    Arc::clone(&pack_b)
                };
                let expected_build = if idx % 2 == 0 { "1.0.0" } else { "2.0.0" };
                let expected_unit = if idx % 2 == 0 { "trooper" } else { "vanguard" };
                std::thread::spawn(move || {
                    for _ in 0..32 {
                        scope_rules(&target, || {
                            assert_eq!(this_build(), expected_build);
                            assert!(crate::catalog::is_known_unit_name(expected_unit));
                        });
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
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
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -120}}
  north:
    team: red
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
    }

    #[test]
    fn reference_pack_map_towers_contraptions_and_standing_bindings() {
        let catalog = CompiledCatalog::test_reference();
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
        assert!(catalog.is_standing_shield_skill_name("shield_drop"));
        assert!(catalog.is_standing_oil_skill_name("oil_drop"));
        let shield_id = catalog.battle_skill_id("shield_drop").unwrap();
        let oil_id = catalog.battle_skill_id("oil_drop").unwrap();
        assert_eq!(catalog.standing_shield_skills(), &[shield_id]);
        assert_eq!(catalog.standing_oil_skills(), &[oil_id]);
        let oil_spec = catalog.oil_power_spec("oil_drop").unwrap().unwrap();
        assert_eq!(
            (
                oil_spec.count,
                oil_spec.grid_size_x,
                oil_spec.grid_size_y,
                oil_spec.recoverable
            ),
            (7, 12, 12, true)
        );
        scope_rules(&catalog.static_rules, || {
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
            assert!(shield.require_skill(shield_id).is_ok());
            assert!(oil.require_skill(oil_id).is_ok());
            assert!(shield.require_skill(oil_id).is_err());
        });

        // Layout normalization with standing entries must succeed without an
        // active thread-local catalog scope (e.g. `Fight::normalized()`).
        let unscoped = crate::Layout {
            kind: crate::DocumentKind::Layout,
            game_build: catalog.build.clone(),
            map: Some(catalog.default_physical_map().to_owned()),
            seed: Some(1),
            round: 2,
            sides: BTreeMap::from([
                (
                    "south".to_owned(),
                    crate::Side {
                        team: crate::Team::Blue,
                        modifiers: Vec::new(),
                        techs: Vec::new(),
                        units: Vec::new(),
                        constructions: Vec::new(),
                        contraptions: Vec::new(),
                        tactics: vec![
                            crate::BattleSkillEntry::Standing(crate::StandingBattleSkill {
                                type_name: "oil_drop".to_owned(),
                                standing: crate::Standing::Oil(crate::OilArea {
                                    control_points: vec![
                                        crate::Position { x: -30, y: 0 },
                                        crate::Position { x: 30, y: 0 },
                                    ],
                                    grid_rows: BTreeMap::new(),
                                }),
                            }),
                            crate::BattleSkillEntry::Standing(crate::StandingBattleSkill {
                                type_name: "shield_drop".to_owned(),
                                standing: crate::Standing::Shield {
                                    position: crate::Position { x: 0, y: 0 },
                                },
                            }),
                        ],
                    },
                ),
                ("north".to_owned(), empty_side(crate::Team::Red)),
            ]),
            structure_levels: BTreeMap::new(),
        };
        let normalized = unscoped.normalized();
        assert!(matches!(
            &normalized.blue().unwrap().tactics[0],
            crate::BattleSkillEntry::Standing(s) if s.type_name == "oil_drop"
        ));
        assert!(matches!(
            &normalized.blue().unwrap().tactics[1],
            crate::BattleSkillEntry::Standing(s) if s.type_name == "shield_drop"
        ));
    }

    fn empty_side(team: crate::Team) -> crate::Side {
        crate::Side {
            team,
            modifiers: Vec::new(),
            techs: Vec::new(),
            units: Vec::new(),
            constructions: Vec::new(),
            contraptions: Vec::new(),
            tactics: Vec::new(),
        }
    }

    fn multi_source_standing_catalog() -> Arc<CompiledCatalog> {
        let mut rules = (*CompiledCatalog::test_reference().rules).clone();
        for (slug, json) in [
            (
                "aa_oil",
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":60},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":4,"rounds":2,"start_time":0,"fire_life_time":8}}"#,
            ),
            (
                "zz_shield",
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":40},"map_rule":"overlap"},"effect":{"category":"shield","energy":20000,"start_time":0}}"#,
            ),
            (
                "zz_oil",
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":30,"length":105},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":7,"rounds":2,"start_time":0,"fire_life_time":12}}"#,
            ),
            (
                "single_oil",
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":25},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":1,"rounds":1,"start_time":0,"fire_life_time":5}}"#,
            ),
        ] {
            rules
                .tactics
                .insert(slug.to_owned(), serde_json::from_str(json).unwrap());
        }
        Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap())
    }

    #[test]
    fn multi_source_standing_powers_coexist_with_ordinals() {
        let catalog = multi_source_standing_catalog();
        assert!(
            catalog.is_standing_shield_skill_name("shield_drop")
                && catalog.is_standing_shield_skill_name("zz_shield")
                && catalog.is_standing_oil_skill_name("oil_drop")
                && catalog.is_standing_oil_skill_name("aa_oil")
                && catalog.is_standing_oil_skill_name("zz_oil")
                && !catalog.is_standing_oil_skill_name("single_oil")
                && catalog.is_oil_terrain_skill_name("single_oil")
        );

        let layout = catalog
            .parse_layout_yaml(
                br"kind: layout
round: 2
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
    tactics:
      - {name: zz_shield, standing: {position: {x: 50, y: -100}}}
      - {name: oil_drop, standing: {control_points: [{x: -50, y: 0}, {x: 55, y: 0}]}}
      - {name: shield_drop, standing: {position: {x: -50, y: -100}}}
      - {name: aa_oil, standing: {control_points: [{x: -30, y: 40}, {x: 30, y: 40}], grid_rows: {0: [], 3: [1, 0, 0, 0, 0, 0, 0, 0]}}}
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
",
            )
            .unwrap();
        let plan = catalog.compile_layout(layout).unwrap();
        let oils: Vec<_> = plan
            .blue
            .standing_oil
            .iter()
            .map(|o| (o.type_name.as_str(), o.layout_ordinal))
            .collect();
        let shields: Vec<_> = plan
            .blue
            .standing_shields
            .iter()
            .map(|s| (s.type_name.as_str(), s.layout_ordinal))
            .collect();
        assert_eq!(oils, vec![("aa_oil", 0), ("oil_drop", 1)]);
        assert_eq!(shields, vec![("shield_drop", 2), ("zz_shield", 3)]);

        let full_aa_yaml = br"kind: layout
round: 2
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
    tactics:
      - {name: aa_oil, standing: {control_points: [{x: -30, y: 40}, {x: 30, y: 40}], grid_rows: {0: [], 1: [], 2: [], 3: []}}}
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
";
        let full_aa = scope_rules(&catalog.static_rules, || {
            crate::parse_yaml(full_aa_yaml).unwrap().normalized()
        });
        assert!(matches!(
            &full_aa.blue().unwrap().tactics[0],
            crate::BattleSkillEntry::Standing(s)
                if matches!(&s.standing, crate::Standing::Oil(area) if area.grid_rows.is_empty())
        ));
    }

    #[test]
    fn oil_power_spec_enforces_source_grid_bounds_and_32_cell_limit() {
        let catalog = multi_source_standing_catalog();
        let aa_spec = catalog.oil_power_spec("aa_oil").unwrap().unwrap();
        assert_eq!(
            (
                aa_spec.count,
                aa_spec.grid_size_x,
                aa_spec.grid_size_y,
                aa_spec.row_mask()
            ),
            (4, 8, 8, 0xff)
        );
        let sample = vec![1, 0, 0, 0, 0, 0, 0, 0];
        let rotated = crate::rotate_oil_grid_rows_sized(&sample, 8);
        assert_eq!(rotated, vec![0, 0, 0, 0, 0, 0, 0, 1 << 7]);
        assert_eq!(crate::rotate_oil_grid_rows_sized(&rotated, 8), sample);

        for bad_entry in [
            "{name: aa_oil, standing: {control_points: [{x: -30, y: 40}, {x: 30, y: 40}], grid_rows: {4: []}}}",
            "{name: aa_oil, standing: {control_points: [{x: -30, y: 40}, {x: 30, y: 40}], grid_rows: {0: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]}}}",
            "{name: aa_oil, standing: {control_points: [{x: -30, y: 40}, {x: 30, y: 40}], grid_rows: {0: [256, 0, 0, 0, 0, 0, 0, 0]}}}",
            "{name: single_oil, standing: {control_points: [{x: -30, y: 40}, {x: 30, y: 40}]}}",
        ] {
            let bad_yaml = format!(
                "kind: layout\nround: 2\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n    tactics:\n      - {bad_entry}\n  north:\n    team: red\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n"
            );
            assert!(
                catalog
                    .parse_layout_yaml(bad_yaml.as_bytes())
                    .and_then(|l| catalog.compile_layout(l))
                    .is_err(),
                "expected failure for {bad_entry}"
            );
        }

        let mut oversized = (*CompiledCatalog::test_reference().rules).clone();
        oversized.tactics.insert(
            "huge_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":80,"length":160},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":2,"rounds":2,"start_time":0,"fire_life_time":10}}"#,
            )
            .unwrap(),
        );
        assert!(
            CompiledCatalog::from_rules(Arc::new(oversized), None)
                .unwrap_err()
                .contains("32 cells")
        );
    }

    #[test]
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
        rules.units.get_mut("brawler").unwrap().locomotion = Some(
            serde_json::from_str(
                r#"{"template":"leap","params":{"enter":1.0,"exit":1.5,"range":20.0}}"#,
            )
            .unwrap(),
        );

        let catalog = CompiledCatalog::from_rules(Arc::new(rules.clone()), None)
            .expect("movement template expands in catalog");
        let resolved = catalog
            .resolved_unit_locomotion("brawler")
            .expect("resolved locomotion cached");
        assert!(!resolved.is_subterranean());
        assert_eq!(resolved.enter_duration(), Some(1.0));
        assert_eq!(resolved.exit_duration(), Some(1.5));
        assert_eq!(resolved.exit_range(), Some(20.0));

        // Missing movement template fails closed even on direct `from_rules`.
        let mut missing_rules = rules;
        missing_rules.behaviors.remove("leap");
        assert!(CompiledCatalog::from_rules(Arc::new(missing_rules), None).is_err());
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use mechcore_modpack::{CompiledMovementMachine, PACK_RULES_SCHEMA_VERSION};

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
                .resolved_unit_locomotion("sandworm")
                .is_some_and(CompiledMovementMachine::is_subterranean)
        );
        assert!(
            catalog
                .resolved_unit_locomotion("larva")
                .is_some_and(CompiledMovementMachine::is_subterranean)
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
        for (slug, (_, action)) in catalog.rules.facility_actions() {
            record(format!("facility_action:{slug}"), &action.effects);
        }
        for (slug, (_, upgrade)) in catalog.rules.facility_upgrades() {
            record(format!("facility_upgrade:{slug}"), &upgrade.effects);
        }
        for (slug, structure) in &catalog.rules.structures {
            if let mechcore_modpack::pack_rules::StructureSpec::Fortification {
                behaviors, ..
            } = structure
            {
                for index in 0..behaviors.len() {
                    expected.push(format!("structure:{slug}#{index}"));
                }
            }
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
        assert_eq!(parsed.tactics.len(), 25);
        assert_eq!(parsed.equipments.len(), 28);
        assert_eq!(parsed.specialists.len(), 105);
        assert_eq!(parsed.facility_upgrades().len(), 7);
        assert_eq!(parsed.facility_actions().len(), 5);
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
