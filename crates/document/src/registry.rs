//! Multi-version build catalog registry and lazy compiler.
//!
//! [`CatalogRegistry`] indexes static build catalogs by exact game `build`
//! string (`catalogs/<build>.json`), compiling each [`CompiledCatalog`] lazily
//! on first lookup and rejecting unregistered builds fail-closed.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::CompiledCatalog;
use crate::build_catalog::BuildCatalog;

#[derive(Clone)]
enum CatalogSource {
    Static(&'static str),
    Owned(Arc<str>),
    Prebuilt(Arc<CompiledCatalog>),
}

struct LazyEntry {
    source: CatalogSource,
    compiled: OnceLock<Result<Arc<CompiledCatalog>, String>>,
}

impl LazyEntry {
    fn from_source(source: CatalogSource) -> Self {
        let compiled = OnceLock::new();
        if let CatalogSource::Prebuilt(ref catalog) = source {
            let _ = compiled.set(Ok(Arc::clone(catalog)));
        }
        Self { source, compiled }
    }

    fn get_or_compile(&self, expected_build: &str) -> Result<&Arc<CompiledCatalog>, String> {
        self.compiled
            .get_or_init(|| {
                let raw = match &self.source {
                    CatalogSource::Static(json) => BuildCatalog::from_json(json)?,
                    CatalogSource::Owned(json) => BuildCatalog::from_json(json)?,
                    CatalogSource::Prebuilt(catalog) => return Ok(Arc::clone(catalog)),
                };
                if raw.build != expected_build {
                    return Err(format!(
                        "catalog entry {expected_build:?} declares build {:?}",
                        raw.build
                    ));
                }
                CompiledCatalog::from_build_catalog(Arc::new(raw)).map(Arc::new)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Process-wide or test-scoped registry of build catalogs indexed by exact `build` string.
pub struct CatalogRegistry {
    default_build: String,
    entries: BTreeMap<String, LazyEntry>,
}

impl fmt::Debug for CatalogRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CatalogRegistry")
            .field("default_build", &self.default_build)
            .field("entries", &self.builds())
            .finish_non_exhaustive()
    }
}

impl CatalogRegistry {
    /// Returns the process-wide embedded catalog registry covering all `catalogs/*.json`.
    ///
    /// Individual builds are parsed and compiled lazily on first lookup; only the
    /// directory manifest and `GAME_VERSION` presence are registered up front.
    ///
    /// # Errors
    ///
    /// Returns an error if `GAME_VERSION` has no matching catalog or duplicate
    /// embedded build names exist.
    pub fn embedded() -> Result<&'static Arc<Self>, String> {
        static EMBEDDED: OnceLock<Result<Arc<CatalogRegistry>, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| Self::load_embedded().map(Arc::new))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn load_embedded() -> Result<Self, String> {
        let default_build = crate::economy::game_build().to_owned();
        let mut entries = BTreeMap::new();
        for &(build, json) in BuildCatalog::embedded_catalog_texts() {
            if entries
                .insert(
                    build.to_owned(),
                    LazyEntry::from_source(CatalogSource::Static(json)),
                )
                .is_some()
            {
                return Err(format!("duplicate embedded catalog build {build:?}"));
            }
        }
        if !entries.contains_key(&default_build) {
            return Err(format!(
                "missing embedded catalog for GAME_VERSION {default_build:?}"
            ));
        }
        Ok(Self {
            default_build,
            entries,
        })
    }

    /// Builds a registry from `(build, json)` pairs, validating that `default_build` exists.
    ///
    /// # Errors
    ///
    /// Returns an error if a build name is empty, duplicated, or `default_build` is absent.
    pub fn from_json_entries<I, B, J>(
        default_build: impl Into<String>,
        entries: I,
    ) -> Result<Self, String>
    where
        I: IntoIterator<Item = (B, J)>,
        B: Into<String>,
        J: Into<Arc<str>>,
    {
        let default_build = default_build.into();
        let mut map = BTreeMap::new();
        for (build, json) in entries {
            let build = build.into();
            if build.trim().is_empty() {
                return Err("catalog build must not be empty".into());
            }
            if map
                .insert(
                    build.clone(),
                    LazyEntry::from_source(CatalogSource::Owned(json.into())),
                )
                .is_some()
            {
                return Err(format!("duplicate catalog build {build:?}"));
            }
        }
        if !map.contains_key(&default_build) {
            return Err(format!(
                "default catalog build {default_build:?} is missing from registry"
            ));
        }
        Ok(Self {
            default_build,
            entries: map,
        })
    }

    /// Builds a registry from already-compiled catalogs, validating that `default_build` exists.
    ///
    /// # Errors
    ///
    /// Returns an error if two catalogs share the same `build` or `default_build` is absent.
    pub fn from_catalogs<I>(default_build: impl Into<String>, catalogs: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = Arc<CompiledCatalog>>,
    {
        let default_build = default_build.into();
        let mut map = BTreeMap::new();
        for catalog in catalogs {
            let build = catalog.build.clone();
            if build.trim().is_empty() {
                return Err("catalog build must not be empty".into());
            }
            if map
                .insert(
                    build.clone(),
                    LazyEntry::from_source(CatalogSource::Prebuilt(catalog)),
                )
                .is_some()
            {
                return Err(format!("duplicate catalog build {build:?}"));
            }
        }
        if !map.contains_key(&default_build) {
            return Err(format!(
                "default catalog build {default_build:?} is missing from registry"
            ));
        }
        Ok(Self {
            default_build,
            entries: map,
        })
    }

    /// Default build name when a document omits `build`/`game_build`.
    #[must_use]
    pub fn default_build(&self) -> &str {
        &self.default_build
    }

    /// Sorted list of all build names registered in this registry.
    #[must_use]
    pub fn builds(&self) -> Vec<&str> {
        self.entries.keys().map(String::as_str).collect()
    }

    /// Whether `build` is registered in this registry.
    #[must_use]
    pub fn contains(&self, build: &str) -> bool {
        self.entries.contains_key(build)
    }

    /// Compiles (on first use) and returns the catalog for `build`.
    ///
    /// # Errors
    ///
    /// Fails closed when `build` is not registered or fails catalog compilation.
    pub fn get(&self, build: &str) -> Result<&Arc<CompiledCatalog>, String> {
        let Some(entry) = self.entries.get(build) else {
            return Err(self.unsupported_build_error(build));
        };
        entry.get_or_compile(build)
    }

    /// Returns the catalog for [`Self::default_build`].
    ///
    /// # Errors
    ///
    /// Returns an error if the default build fails compilation.
    pub fn default_catalog(&self) -> Result<&Arc<CompiledCatalog>, String> {
        self.get(&self.default_build)
    }

    /// Resolves `stated` (`Some(build)`) or falls back to [`Self::default_build`] when `None`.
    ///
    /// # Errors
    ///
    /// Fails closed on unknown or invalid build strings.
    pub fn resolve(&self, stated: Option<&str>) -> Result<&Arc<CompiledCatalog>, String> {
        match stated {
            Some(build) => self.get(build),
            None => self.default_catalog(),
        }
    }

    /// Resolves `stated` against the currently active thread-local catalog scope when
    /// compatible, or otherwise against [`Self::embedded`].
    ///
    /// Compatible means either `stated` is `None` (document omitted a build while running
    /// inside an explicit catalog scope) or `stated` matches the active scope's `build`.
    ///
    /// # Errors
    ///
    /// Fails closed when no compatible active scope exists and `stated` is not in the
    /// embedded registry.
    pub fn resolve_active_or_embedded(
        stated: Option<&str>,
    ) -> Result<Arc<CompiledCatalog>, String> {
        if let Some(active) = CompiledCatalog::active()
            && stated.is_none_or(|build| build == active.build)
        {
            return Ok(active);
        }
        Self::embedded()?.resolve(stated).map(Arc::clone)
    }

    fn unsupported_build_error(&self, build: &str) -> String {
        let supported = self.builds().join(", ");
        if build.trim().is_empty() {
            format!("game build must not be empty (supported builds: {supported})")
        } else {
            format!("unsupported game build {build} (supported builds: {supported})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CatalogRegistry;
    use crate::build_catalog::BuildCatalog;
    use serde_json::json;

    #[test]
    fn embedded_registry_resolves_default_and_refuses_unknown_build() {
        let registry = CatalogRegistry::embedded().expect("embedded registry loads");
        let default_build = crate::game_build();
        assert_eq!(registry.default_build(), default_build);
        assert!(registry.contains(default_build));
        assert!(registry.builds().contains(&default_build));
        assert!(!registry.contains("0.0.0.0.1"));

        let resolved_none = registry.resolve(None).unwrap();
        let resolved_explicit = registry.resolve(Some(default_build)).unwrap();
        assert!(std::sync::Arc::ptr_eq(resolved_none, resolved_explicit));
        assert_eq!(resolved_explicit.build, default_build);

        let err = registry.get("0.0.0.0.1").unwrap_err();
        assert!(err.contains("unsupported game build 0.0.0.0.1"), "{err}");
        assert!(err.contains(default_build), "{err}");
    }

    #[test]
    fn custom_registry_isolates_multiple_builds_lazily() {
        let mut alt: BuildCatalog = serde_json::from_str(BuildCatalog::embedded_json()).unwrap();
        alt.build = "synthetic-build-a".to_owned();
        alt.units
            .get_mut("marksman")
            .unwrap()
            .price
            .as_mut()
            .unwrap()
            .supply = 150;
        let alt_json = serde_json::to_string(&alt).unwrap();

        let registry = CatalogRegistry::from_json_entries(
            crate::game_build(),
            [
                (crate::game_build(), BuildCatalog::embedded_json()),
                ("synthetic-build-a", alt_json.as_str()),
            ],
        )
        .expect("custom registry constructs");

        assert_eq!(
            registry.builds(),
            vec![crate::game_build(), "synthetic-build-a"]
        );
        let curr = registry.get(crate::game_build()).unwrap();
        let prev = registry.get("synthetic-build-a").unwrap();
        let marksman_id = curr.unit_id_from_type("marksman").unwrap();
        assert_eq!(curr.economy.unit(marksman_id).unwrap().supply, 100);
        assert_eq!(prev.economy.unit(marksman_id).unwrap().supply, 150);

        let err = registry
            .resolve(Some(
                json!("unknown-build").as_str().expect("string literal"),
            ))
            .unwrap_err();
        assert!(err.contains("unknown-build"));
        assert!(err.contains("synthetic-build-a"));
    }

    fn build_two_version_registry() -> CatalogRegistry {
        let mut alt: BuildCatalog = serde_json::from_str(BuildCatalog::embedded_json()).unwrap();
        alt.build = "synthetic-build-b".to_owned();
        alt.units
            .get_mut("marksman")
            .unwrap()
            .price
            .as_mut()
            .unwrap()
            .supply = 250;
        alt.constants.economy.reinforce_decline = 75;
        let alt_json = serde_json::to_string(&alt).unwrap();

        let default_build = crate::game_build();
        CatalogRegistry::from_json_entries(
            default_build,
            [
                (default_build, BuildCatalog::embedded_json()),
                ("synthetic-build-b", alt_json.as_str()),
            ],
        )
        .unwrap()
    }

    #[test]
    fn two_phase_parsers_route_distinct_builds_and_refuse_unknown() {
        let registry = build_two_version_registry();

        let layout_yaml = "\
kind: layout
game_build: synthetic-build-b
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
";
        let layout = crate::layout::parse_yaml_in(layout_yaml.as_bytes(), &registry).unwrap();
        assert_eq!(layout.game_build, "synthetic-build-b");
        let compiled_json = json!({
            "kind": "layout",
            "game_build": "synthetic-build-b",
            "round": 1,
            "blue": {"units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -50}}]},
            "red": {"units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -50}}]}
        });
        assert_eq!(
            crate::compile::compile_in(&compiled_json, &registry)
                .unwrap()
                .round,
            1
        );

        let fight_yaml = "\
kind: fight
source: simulator
game_build: synthetic-build-b
seed: 7
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
outcome:
  blue: {core_damage: 0}
  red: {core_damage: 0}
";
        let parsed_fight = crate::fight::parse_yaml_in(fight_yaml.as_bytes(), &registry).unwrap();
        assert_eq!(parsed_fight.game_build, "synthetic-build-b");

        let unknown_layout = layout_yaml.replace("synthetic-build-b", "0.0.0.0.1");
        let err = crate::layout::parse_yaml_in(unknown_layout.as_bytes(), &registry).unwrap_err();
        assert!(err.contains("unsupported game build 0.0.0.0.1"), "{err}");
        let err = crate::fight::parse_yaml_in(
            fight_yaml
                .replace("synthetic-build-b", "0.0.0.0.1")
                .as_bytes(),
            &registry,
        )
        .unwrap_err();
        assert!(err.contains("unsupported game build 0.0.0.0.1"), "{err}");
    }

    #[test]
    fn two_phase_state_and_match_route_distinct_builds_and_refuse_unknown() {
        let registry = build_two_version_registry();
        let state_yaml = "\
kind: state
build: synthetic-build-b
reinforce: false
max_round: 40
map_id: 1021
seed: 1
round: 1
random_state: [1, 2, 3, 4]
blue:
  random_state: [5, 6, 7, 8]
  tech_loadout: {}
  reactor_core: 4500
  supply: 300
  unlocked_units: [marksman]
  next_index: {unit: 1, contraption: 0}
  units: []
red:
  random_state: [9, 10, 11, 12]
  tech_loadout: {}
  reactor_core: 4500
  supply: 300
  unlocked_units: [arclight]
  next_index: {unit: 1, contraption: 0}
  units: []
";
        let standalone = crate::standalone::StandaloneState::from_yaml_bytes_in(
            state_yaml.as_bytes(),
            &registry,
        )
        .unwrap();
        assert_eq!(standalone.effective_build(), "synthetic-build-b");
        let projected = crate::project::read_state_in(state_yaml.as_bytes(), &registry).unwrap();
        assert_eq!(projected.game_build, "synthetic-build-b");

        let alt_catalog = registry.get("synthetic-build-b").unwrap();
        let curr_catalog = registry.default_catalog().unwrap();
        let marksman_id = curr_catalog.unit_id_from_type("marksman").unwrap();
        assert_eq!(curr_catalog.economy.reinforce_decline(), 50);
        assert_eq!(alt_catalog.economy.reinforce_decline(), 75);
        assert_eq!(curr_catalog.economy.unit(marksman_id).unwrap().supply, 100);
        assert_eq!(alt_catalog.economy.unit(marksman_id).unwrap().supply, 250);

        let buy = vec![crate::r#match::Action::BuyUnit {
            unit: marksman_id,
            position: None,
            rotated: false,
        }];
        let crate::standalone::StandaloneBody::Round(round_body) = &standalone.body else {
            panic!("expected round state");
        };
        let after_alt = alt_catalog
            .scope(|| {
                crate::transition::deployed(
                    &alt_catalog.economy,
                    &round_body.state.blue,
                    &buy,
                    false,
                    None,
                )
            })
            .unwrap();
        assert_eq!(after_alt.supply, 50);
        let after_curr = curr_catalog
            .scope(|| {
                crate::transition::deployed(
                    &curr_catalog.economy,
                    &round_body.state.blue,
                    &buy,
                    false,
                    None,
                )
            })
            .unwrap();
        assert_eq!(after_curr.supply, 200);

        let err = crate::standalone::StandaloneState::from_yaml_bytes_in(
            state_yaml
                .replace("synthetic-build-b", "0.0.0.0.1")
                .as_bytes(),
            &registry,
        )
        .unwrap_err();
        assert!(err.contains("unsupported game build 0.0.0.0.1"), "{err}");
        let err = crate::opening::stated_in(
            b"kind: match\nbuild: 0.0.0.0.1\nsource: simulator\nreinforce: false\nmap_id: 1021\nseed: 1\nblue: {tech_loadout: {}}\nred: {tech_loadout: {}}\n---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n",
            &registry,
        )
        .unwrap_err();
        assert!(err.contains("unsupported game build 0.0.0.0.1"), "{err}");
    }

    #[test]
    fn every_embedded_catalog_compiles_and_projects_economy() {
        let registry = CatalogRegistry::embedded().expect("embedded registry");
        let builds = registry.builds();
        assert!(
            builds.len() >= 2,
            "expected multiple embedded catalogs, got {builds:?}"
        );
        for build in builds {
            let compiled = registry
                .get(build)
                .unwrap_or_else(|err| panic!("failed to compile embedded catalog {build}: {err}"));
            assert_eq!(compiled.build, build);
            assert!(!compiled.raw.units.is_empty(), "empty units for {build}");
            assert!(
                !compiled.raw.equipments.is_empty(),
                "empty equipments for {build}"
            );
            assert!(
                !compiled.raw.officers.is_empty(),
                "empty officers for {build}"
            );
            assert!(
                compiled.economy.unit(1).is_some(),
                "missing fortress economy for {build}"
            );
        }
    }
}
