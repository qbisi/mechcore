//! Thread-local rules/document scoping and pure static `&Arc<CompiledRules>`
//! entry points for `Layout` and `Fight` codecs, compilation, and migration.
//!
//! Static entity tables, physical maps, semantic bindings, experience, reactor
//! damage, tactical schedules, movement machines, and compiled behavior IR all
//! live in [`mechcore_modpack::CompiledRules`]. Pure static `Layout` and
//! `Fight` entry points run under [`scope_rules`] without selecting any mode.
//! Match-mode policy (`economy`, `opening`, `reinforcement`, `transition`,
//! `rules`, `project`, `normalize`, match migration) lives in `mechcore-mode`.

use std::cell::RefCell;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::OnceLock;

use mechcore_modpack::CompiledRules;

use crate::names::ModeReferenceTable;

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
    with_active_rules(|rules| rules.build_or_empty().to_owned())
}

/// Whether a layout or fight writer leaves the build out: when it matches the
/// active pack's build, so a version is written only where it differs.
pub(crate) fn is_this_build(stated: &str) -> bool {
    with_active_rules(|rules| stated == rules.build_or_empty())
}

/// Validates that an optional document `build` / `game_build` targets the
/// active pack's build.
///
/// # Errors
///
/// Rejects empty strings and builds other than the active pack's build.
pub fn require_current_build(stated: Option<&str>) -> Result<String, String> {
    try_with_active_rules(|rules| rules.require_build(stated).map(Option::unwrap_or_default))
}

/// Validates an already-parsed document's `game_build` / `build` string
/// against the active pack's `compat_build` (`""` matches when the pack
/// declares no `compat_build`).
///
/// # Errors
///
/// Rejects mismatched or missing builds when the active pack declares a
/// `compat_build`.
pub fn check_current_document_build(doc_build: &str) -> Result<(), String> {
    try_with_active_rules(|rules| rules.check_document_build(doc_build))
}

struct ActiveScope {
    rules: Arc<CompiledRules>,
    mode_refs: Option<Arc<ModeReferenceTable>>,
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
/// Nested scopes are supported and always restore on return or unwind.
pub fn scope_document<R>(
    rules: &Arc<CompiledRules>,
    mode_refs: Option<&Arc<ModeReferenceTable>>,
    f: impl FnOnce() -> R,
) -> R {
    ACTIVE_SCOPES.with(|stack| {
        stack.borrow_mut().push(ActiveScope {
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
/// Returns an error if no rules or document scope is active on this thread.
pub fn active_rules() -> Result<Arc<CompiledRules>, String> {
    ACTIVE_SCOPES
        .with(|stack| stack.borrow().last().map(|scope| Arc::clone(&scope.rules)))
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
        Some(ActiveScope {
            mode_refs: Some(refs),
            ..
        }) => Ok(Arc::clone(refs)),
        Some(ActiveScope {
            mode_refs: None, ..
        }) => Err(
            "active document scope carries no mode reference table: pass ModeReferenceTable via scope_document"
                .to_owned(),
        ),
        None => Err("no active document scope: wrap in scope_document".to_owned()),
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
#[cfg(any(test, feature = "test-support"))]
pub struct TestScopeGuard(ActiveScopeGuard);

/// Pushes static `rules` as the active thread-local scope until the returned
/// guard is dropped.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn enter_rules_scope(rules: &Arc<CompiledRules>) -> TestScopeGuard {
    ACTIVE_SCOPES.with(|stack| {
        stack.borrow_mut().push(ActiveScope {
            rules: Arc::clone(rules),
            mode_refs: None,
        });
    });
    TestScopeGuard(ActiveScopeGuard)
}

/// Loads and caches the in-memory neutral sandbox `ModPack` static rules for tests.
#[cfg(test)]
pub(crate) fn test_reference_rules() -> &'static Arc<CompiledRules> {
    static REFERENCE: OnceLock<Arc<CompiledRules>> = OnceLock::new();
    REFERENCE.get_or_init(|| {
        mechcore_modpack::testing::sandbox_pack()
            .try_compiled_rules()
            .expect("sandbox pack compiles")
    })
}

/// Loads and caches the default `packs/mechabellum` `ModPack` static rules for
/// workspace tests.
///
/// # Panics
///
/// Panics if `packs/mechabellum` is unavailable or invalid.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn test_mechabellum_rules() -> &'static Arc<CompiledRules> {
    static MECHABELLUM: OnceLock<Arc<CompiledRules>> = OnceLock::new();
    MECHABELLUM.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum");
        mechcore_modpack::ModPack::load(dir)
            .expect("packs/mechabellum loads")
            .try_compiled_rules()
            .expect("packs/mechabellum compiles")
    })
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

/// Migrates a historical layout YAML document onto `rules.build`.
///
/// # Errors
///
/// Propagates [`crate::migrate::migrate_layout_with_report`] errors.
pub fn migrate_layout_with_report_with(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<(crate::Layout, crate::migrate::MigrationReport), String> {
    scope_rules(rules, || crate::migrate::migrate_layout_with_report(bytes))
}

/// Projects a historical fight YAML document's starting layout onto `rules.build`.
///
/// # Errors
///
/// Propagates [`crate::migrate::migrate_fight_layout`] errors.
pub fn migrate_fight_layout_with(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<crate::Layout, String> {
    scope_rules(rules, || crate::migrate::migrate_fight_layout(bytes))
}

/// Returns the cached lossless [`mechcore_modpack::PackRules`] JSON for `rules`,
/// validating an optional requested `build`.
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

/// Returns the cached lossless [`mechcore_modpack::PackRules`] JSON for the
/// requested `build` (defaulting to the active pack's build when `None`).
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

    use crate::r#match::MatchFormat;
    use crate::reactor_damage::Survivor;
    use crate::territory::resolve_1v1_physical;
    use mechcore_modpack::{
        ContraptionKind, PACK_RULES_SCHEMA_VERSION, PackRules, testing::sandbox_pack,
    };

    #[test]
    fn loads_and_compiles_reference_pack_and_roundtrips_layout_in_scope() {
        let pack = sandbox_pack();
        let compiled = pack.try_compiled_rules().expect("sandbox pack compiles");
        assert_eq!(compiled.pack_id, "reference");
        assert_eq!(compiled.compat_build(), Some("1.0.0"));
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
        let layout =
            parse_layout_yaml_with(&compiled, yaml).expect("reference layout parses and compiles");
        assert_eq!(layout.game_build, "1.0.0");
        assert_eq!(layout.blue().unwrap().units[0].type_name, "sniper");
        assert_eq!(layout.red().unwrap().units[0].type_name, "trooper");

        let plan =
            compile_layout_with(&compiled, layout.clone()).expect("reference layout compiles");
        assert_eq!(plan.blue.units.len(), 1);
        assert_eq!(plan.red.units.len(), 1);

        let canonical = canonical_layout_yaml_with(&compiled, &layout, MatchFormat::Compact)
            .expect("reference layout serializes canonically");
        let reparsed = parse_layout_yaml_with(&compiled, canonical.as_bytes())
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
        assert!(parse_layout_yaml_with(&compiled, alien).is_err());
    }

    #[test]
    fn shared_modpack_reuses_one_compiled_rules_and_behavior_set() {
        let pack = sandbox_pack();
        let rules_a = pack.compiled_rules();
        let rules_b = pack.try_compiled_rules().expect("second rules");

        assert!(Arc::ptr_eq(&rules_a, &rules_b));
        assert!(Arc::ptr_eq(&rules_a.behaviors, &rules_b.behaviors));
    }

    #[test]
    fn zero_mode_and_multi_mode_packs_compile_explicit_layouts_and_refuse_ambiguous_match_entries()
    {
        let base_rules = (*test_reference_rules().rules).clone();
        let default_map = test_reference_rules().default_physical_map().to_owned();
        let layout_yaml = format!(
            "kind: layout\nmap: {default_map}\nround: 1\nseed: 7\nsides:\n  south:\n    team: blue\n    units: [{{name: sniper, index: 0, position: {{x: 0, y: -120}}}}]\n  north:\n    team: red\n    units: [{{name: trooper, index: 0, position: {{x: 5, y: -120}}}}]\n"
        );

        let mut modeless_rules = base_rules.clone();
        modeless_rules.modes.clear();
        let modeless = CompiledRules::from_rules(Arc::new(modeless_rules), None).unwrap();
        assert!(modeless.rules.single_mode().unwrap().is_none());
        let layout = parse_layout_yaml_with(&modeless, layout_yaml.as_bytes()).unwrap();
        let plan = compile_layout_with(&modeless, layout).unwrap();
        assert_eq!(plan.map, default_map);

        let mut multi_rules = base_rules;
        let standard = multi_rules.modes["standard"].clone();
        multi_rules.modes.insert("blitz_1v1".to_owned(), standard);
        let multi = CompiledRules::from_rules(Arc::new(multi_rules), None).unwrap();
        assert!(
            multi
                .rules
                .single_mode()
                .unwrap_err()
                .contains("multiple modes")
        );

        let multi_layout = parse_layout_yaml_with(&multi, layout_yaml.as_bytes()).unwrap();
        let multi_plan = compile_layout_with(&multi, multi_layout).unwrap();
        assert_eq!(multi_plan.map, default_map);
    }

    #[test]
    fn nested_and_parallel_scopes_never_cross_contaminate_packs_or_leak_mode() {
        let pack_a = Arc::clone(test_reference_rules());
        let mut rules_b = (*pack_a.rules).clone();
        rules_b.build = Some("2.0.0".to_owned());
        let trooper = rules_b.units.remove("trooper").unwrap();
        rules_b.units.insert("vanguard".to_owned(), trooper);
        rules_b.modes.clear();
        let pack_b = CompiledRules::from_rules(Arc::new(rules_b), None).unwrap();
        let refs_a = Arc::new(ModeReferenceTable::default());

        scope_document(&pack_a, Some(&refs_a), || {
            assert!(crate::catalog::is_known_unit_name("trooper"));
            assert!(!crate::catalog::is_known_unit_name("vanguard"));
            assert!(active_mode_refs().is_ok());

            scope_rules(&pack_b, || {
                assert!(crate::catalog::is_known_unit_name("vanguard"));
                assert!(!crate::catalog::is_known_unit_name("trooper"));
                assert_eq!(this_build(), "2.0.0");
                // Must NOT inherit outer mode_refs across a pure static rules scope.
                assert!(active_mode_refs().is_err());
            });

            assert!(crate::catalog::is_known_unit_name("trooper"));
            assert!(!crate::catalog::is_known_unit_name("vanguard"));
            assert_eq!(this_build(), "1.0.0");
            assert!(active_mode_refs().is_ok());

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
        let err = active_rules().unwrap_err();
        assert!(err.contains("no active ModPack rules scoped"), "{err}");
    }

    #[test]
    fn reference_pack_catalog_json_layout_experience_and_reactor_score_work() {
        let rules = test_reference_rules();
        let map = resolve_1v1_physical(rules, None, None).unwrap();
        assert_eq!(rules.pack_id, "reference");
        assert_eq!(rules.compat_build(), Some("1.0.0"));
        assert_eq!(rules.units.len(), 6);
        assert_eq!(rules.constructions.len(), 1);
        assert_eq!(rules.contraptions.len(), 3);
        assert_eq!(
            map.region_of(false, crate::Position { x: 0, y: -120 }),
            crate::Region::Main
        );
        assert_eq!(
            map.region_of(false, crate::Position { x: -320, y: 100 }),
            crate::Region::LeftFlank
        );
        assert_eq!(
            map.region_of(false, crate::Position { x: 320, y: 100 }),
            crate::Region::RightFlank
        );

        let exported = scope_rules(rules, || catalog_json(None)).expect("export reference catalog");
        assert_eq!(exported["schema_version"], PACK_RULES_SCHEMA_VERSION);
        assert_eq!(exported["build"], "1.0.0");
        assert!(!exported.as_object().unwrap().contains_key("version"));
        assert!(scope_rules(rules, || catalog_json(Some("0.0.0"))).is_err());

        let parsed: PackRules =
            serde_json::from_value(exported).expect("reference catalog round-trips");
        assert_eq!(parsed.units.len(), 6);

        let layout = parse_layout_yaml_with(
            rules,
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
        let yaml = canonical_layout_yaml_with(rules, &layout, MatchFormat::Compact)
            .expect("canonical layout yaml");
        assert!(yaml.contains("sniper"));
        assert!(yaml.contains("trooper"));

        assert!(rules.experience_full("sniper", 1).is_some());
        let sniper_id = u32::try_from(rules.unit_id_from_type("sniper").unwrap()).unwrap();
        let score = rules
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
        let rules = test_reference_rules();
        let map = resolve_1v1_physical(rules, None, None).unwrap();
        assert_eq!(
            crate::territory::fixed_two_tower_centers(&map.own_towers[0]),
            [(-140, -170), (140, -170)]
        );
        assert_eq!(
            crate::territory::fixed_two_positions(&map.enemy_towers[0]),
            [(-140, 170), (140, 170)]
        );
        assert_eq!(map.enemy_tower_protection_range(false), 140);
        assert_eq!(
            rules.contraption_kind("shield"),
            Some(ContraptionKind::Shield)
        );
        assert_eq!(
            rules.contraption_kind("missile"),
            Some(ContraptionKind::Missile)
        );
        assert_eq!(
            rules.contraption_kind("interceptor"),
            Some(ContraptionKind::Interceptor)
        );
        assert_eq!(rules.default_shield_radius(), 70);
        assert!(rules.is_standing_shield_skill_name("shield_drop"));
        assert!(rules.is_standing_oil_skill_name("oil_drop"));
        let shield_id = rules.battle_skill_id("shield_drop").unwrap();
        let oil_id = rules.battle_skill_id("oil_drop").unwrap();
        assert_eq!(rules.standing_shield_skills(), &[shield_id]);
        assert_eq!(rules.standing_oil_skills(), &[oil_id]);
        let oil_spec = rules.oil_power_spec("oil_drop").unwrap().unwrap();
        assert_eq!(
            (
                oil_spec.count,
                oil_spec.grid_size_x,
                oil_spec.grid_size_y,
                oil_spec.recoverable
            ),
            (7, 12, 12, true)
        );
        scope_rules(rules, || {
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
    }

    #[test]
    fn unscoped_layout_normalizes_standing_entries() {
        let rules = test_reference_rules();
        let unscoped = crate::Layout {
            kind: crate::DocumentKind::Layout,
            game_build: rules.build_or_empty().to_owned(),
            map: Some(rules.default_physical_map().to_owned()),
            seed: Some(1),
            round: 2,
            sides: BTreeMap::from([
                (
                    "south".to_owned(),
                    crate::Side {
                        team: crate::Team::Blue,
                        modifiers: Vec::new(),
                        variants: Vec::new(),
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
            variants: Vec::new(),
            techs: Vec::new(),
            units: Vec::new(),
            constructions: Vec::new(),
            contraptions: Vec::new(),
            tactics: Vec::new(),
        }
    }

    fn multi_source_standing_rules() -> Arc<CompiledRules> {
        let mut rules = (*test_reference_rules().rules).clone();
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
        CompiledRules::from_rules(Arc::new(rules), None).unwrap()
    }

    #[test]
    fn multi_source_standing_powers_coexist_with_ordinals() {
        let rules = multi_source_standing_rules();
        assert!(
            rules.is_standing_shield_skill_name("shield_drop")
                && rules.is_standing_shield_skill_name("zz_shield")
                && rules.is_standing_oil_skill_name("oil_drop")
                && rules.is_standing_oil_skill_name("aa_oil")
                && rules.is_standing_oil_skill_name("zz_oil")
                && !rules.is_standing_oil_skill_name("single_oil")
                && rules.is_oil_terrain_skill_name("single_oil")
        );

        let layout = parse_layout_yaml_with(
            &rules,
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
        let plan = compile_layout_with(&rules, layout).unwrap();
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
        let full_aa = scope_rules(&rules, || {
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
        let rules = multi_source_standing_rules();
        let aa_spec = rules.oil_power_spec("aa_oil").unwrap().unwrap();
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
                parse_layout_yaml_with(&rules, bad_yaml.as_bytes())
                    .and_then(|l| compile_layout_with(&rules, l))
                    .is_err(),
                "expected failure for {bad_entry}"
            );
        }

        let mut oversized = (*test_reference_rules().rules).clone();
        oversized.tactics.insert(
            "huge_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":80,"length":160},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":2,"rounds":2,"start_time":0,"fire_life_time":10}}"#,
            )
            .unwrap(),
        );
        assert!(
            CompiledRules::from_rules(Arc::new(oversized), None)
                .unwrap_err()
                .contains("32 cells")
        );
    }

    #[test]
    fn compiled_rules_expands_movement_behavior_templates_and_fails_closed() {
        let mut rules = (*test_reference_rules().rules).clone();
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

        let compiled = CompiledRules::from_rules(Arc::new(rules.clone()), None)
            .expect("movement template expands in compiled rules");
        let resolved = compiled
            .resolved_unit_locomotion("brawler")
            .expect("resolved locomotion cached");
        assert!(!resolved.is_subterranean());
        assert_eq!(resolved.enter_duration(), Some(1.0));
        assert_eq!(resolved.exit_duration(), Some(1.5));
        assert_eq!(resolved.exit_range(), Some(20.0));

        let mut missing_rules = rules;
        missing_rules.behaviors.remove("leap");
        assert!(CompiledRules::from_rules(Arc::new(missing_rules), None).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_modpack::{CompiledMovementMachine, PACK_RULES_SCHEMA_VERSION, PackRules};

    #[test]
    fn loads_and_compiles_mechabellum_pack() {
        let compiled = test_mechabellum_rules();
        assert_eq!(compiled.pack_id, "mechabellum");
        assert!(compiled.compat_build().is_some());
        assert_eq!(compiled.units.len(), 35);
    }

    #[test]
    fn compiled_rules_covers_all_player_presentation_and_semantic_bindings() {
        let rules = test_mechabellum_rules();
        assert_eq!(rules.units.len(), 35);
        assert_eq!(rules.constructions.len(), 3);
        assert_eq!(rules.contraptions.len(), 3);
        assert_eq!(rules.skill_presentations.len(), 22);
        assert_ne!(rules.tower_cards.energy_tower_skills.as_slice(), []);
        assert_ne!(rules.tower_cards.blueprints.as_slice(), []);
        assert!(
            rules
                .resolved_unit_locomotion("sandworm")
                .is_some_and(CompiledMovementMachine::is_subterranean)
        );
        assert!(
            rules
                .resolved_unit_locomotion("larva")
                .is_some_and(CompiledMovementMachine::is_subterranean)
        );
        assert!(
            rules
                .rules
                .behaviors
                .get("burrow")
                .is_some_and(|tpl| tpl.as_movement().is_some())
        );
        assert_eq!(rules.research_limit(17), 6);
        assert_eq!(rules.research_limit(29), 6);
        assert_eq!(rules.research_limit(2002), 6);
        assert_eq!(rules.research_limit(2), 4);
        assert_eq!(rules.init_order().cloak_techs.len(), 1);
        assert_eq!(rules.init_order().ground_to_air_techs.len(), 1);
        assert_eq!(rules.init_order().terrain_clear_techs.len(), 1);
        assert_eq!(rules.init_order().landed_extra_weapon_pairs.len(), 1);
        assert_eq!(rules.init_order().air_officers.len(), 1);
        assert!(!rules.emp_buff_ids().is_empty());
        assert!(rules.missile_contraption_slug().is_some());
        let mut expected = Vec::new();
        let mut record = |owner: String, effects: &[mechcore_modpack::pack_rules::Effect]| {
            for (index, effect) in effects.iter().enumerate() {
                if matches!(effect, mechcore_modpack::pack_rules::Effect::Behavior(_)) {
                    expected.push(format!("{owner}#{index}"));
                }
            }
        };
        for (unit, spec) in &rules.rules.units {
            for (tech, technology) in &spec.technologies {
                record(format!("tech:{unit}.{tech}"), &technology.effects);
            }
        }
        for (unit, spec) in &rules.rules.units {
            for (variant, var_spec) in &spec.variants {
                record(format!("variant:{unit}.{variant}"), &var_spec.effects);
            }
        }
        for (slug, equipment) in &rules.rules.equipments {
            record(format!("equipment:{slug}"), &equipment.effects);
        }
        for (slug, perk) in &rules.rules.perks {
            record(format!("perk:{slug}"), &perk.effects);
        }
        for (slug, (_, action)) in rules.rules.facility_actions() {
            record(format!("facility_action:{slug}"), &action.effects);
        }
        for (slug, (_, upgrade)) in rules.rules.facility_upgrades() {
            record(format!("facility_upgrade:{slug}"), &upgrade.effects);
        }
        for (slug, structure) in &rules.rules.structures {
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
        assert_eq!(rules.behaviors.machine_ids(), expected);
    }

    #[test]
    fn exported_catalog_json_matches_pack_rules_without_rev() {
        let rules = test_mechabellum_rules();
        let _scope = enter_rules_scope(rules);
        let value = catalog_json(None).expect("catalog builds cleanly");
        let obj = value.as_object().expect("catalog is a JSON object");

        assert!(!obj.contains_key("version"));
        assert_eq!(value["schema_version"], PACK_RULES_SCHEMA_VERSION);
        assert_eq!(value["build"].as_str(), rules.compat_build());
        assert_eq!(value["world"]["tick_rate"], 20);
        assert_eq!(value["world"]["max_fight_ticks"], 2360);

        let parsed: PackRules =
            serde_json::from_value(value).expect("exported catalog parses as PackRules");
        assert_eq!(parsed.units.len(), 35);
        assert_eq!(parsed.structures.len(), 5);
        assert_eq!(parsed.contraptions.len(), 3);
        assert_eq!(parsed.tactics.len(), 25);
        assert_eq!(parsed.equipments.len(), 28);
        assert_eq!(parsed.perks.len(), 34);
        assert_eq!(parsed.all_variants().count(), 71);
        assert_eq!(parsed.facility_upgrades().len(), 7);
        assert_eq!(parsed.facility_actions().len(), 5);
        let mode = parsed.primary_mode().unwrap();
        assert_eq!(
            mode.scripts.keys().map(String::as_str).collect::<Vec<_>>(),
            vec![
                "economy.star",
                "mode.star",
                "opening.star",
                "pool.star",
                "reinforcements.star",
                "unit_cards.star",
            ]
        );
        assert!(catalog_json(Some("0.0.0.0.1")).is_err());
    }
}
