//! Unified compiled catalog for one game build's combat simulation.
//!
//! All simulation-side tables (unit rules, towers, maps, experience, super
//! deployment, constructions, contraptions, commander skills, technologies,
//! equipment, officers, and energy tower skills) are parsed once into
//! [`SimulationCatalog`] alongside the build's [`mechcore_document::CompiledCatalog`],
//! eliminating per-fight YAML re-parsing and scattered process-wide singletons.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use mechcore_document::{CatalogRegistry, CompiledCatalog};

use crate::fight::ExperienceTable;
use crate::layout::{CommanderSkillEffects, Constructions, Contraptions};
use crate::modifier::{
    EnergyTowerSkillEffects, EquipmentEffects, OfficerEffects, TechnologyEffects,
};
use crate::rules::SimulationConfig;
use crate::{Error, Result};

/// Complete compiled simulation catalog for one game build.
pub struct SimulationCatalog {
    pub document: Arc<CompiledCatalog>,
    pub(crate) config: SimulationConfig,
    pub(crate) experience: Arc<ExperienceTable>,
    pub(crate) super_deployment: (i64, i64),
    pub(crate) constructions: Constructions,
    pub(crate) contraptions: Contraptions,
    pub(crate) commander_skills: CommanderSkillEffects,
    pub(crate) technologies: TechnologyEffects,
    pub(crate) equipment: EquipmentEffects,
    pub(crate) officers: OfficerEffects,
    pub(crate) energy_tower: EnergyTowerSkillEffects,
    pub(crate) combat_catalog_cache: OnceLock<serde_json::Value>,
}

impl fmt::Debug for SimulationCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SimulationCatalog")
            .field("build", &self.config.game_build)
            .finish_non_exhaustive()
    }
}

impl SimulationCatalog {
    /// Returns the default embedded build's simulation catalog via [`SimulationCatalogRegistry`].
    ///
    /// # Errors
    ///
    /// Returns an error if any embedded document or simulation table fails validation.
    pub fn embedded() -> Result<&'static Arc<Self>> {
        SimulationCatalogRegistry::embedded()?.default_catalog()
    }

    /// Loads a fresh [`SimulationCatalog`] from the [`mechcore_document::BuildCatalog`]
    /// held inside `document`.
    ///
    /// # Errors
    ///
    /// Returns an error if any simulation table fails validation.
    pub fn from_document(document: Arc<CompiledCatalog>) -> Result<Self> {
        let raw = &document.raw;
        let config = SimulationConfig::from_build_catalog(raw)?;
        let experience = Arc::new(ExperienceTable::from_build_catalog(raw));
        let super_deployment = (
            raw.constants.super_deployment.travel_time,
            raw.constants.super_deployment.life_rate,
        );
        let constructions = Constructions::from_build_catalog(raw)?;
        let contraptions = Contraptions::from_build_catalog(raw);
        let commander_skills = CommanderSkillEffects::from_build_catalog(raw);
        let technologies = TechnologyEffects::from_build_catalog(raw, &config.units, &document)?;
        let equipment = EquipmentEffects::from_build_catalog(raw)?;
        let officers = OfficerEffects::from_build_catalog(raw)?;
        let energy_tower = EnergyTowerSkillEffects::from_build_catalog(raw)?;
        Ok(Self {
            document,
            config,
            experience,
            super_deployment,
            constructions,
            contraptions,
            commander_skills,
            technologies,
            equipment,
            officers,
            energy_tower,
            combat_catalog_cache: OnceLock::new(),
        })
    }

    /// Loads a fresh [`SimulationCatalog`] from the embedded catalog using `document`.
    ///
    /// # Errors
    ///
    /// Returns an error if any simulation table fails validation.
    pub fn load_embedded(document: Arc<CompiledCatalog>) -> Result<Self> {
        Self::from_document(document)
    }

    /// Game build string this simulation catalog targets.
    #[must_use]
    pub fn build(&self) -> &str {
        &self.config.game_build
    }
}

/// Multi-version registry of simulation catalogs backed by a [`CatalogRegistry`].
///
/// Each build's [`SimulationCatalog`] is lazily compiled on first access and cached
/// in a per-build [`OnceLock`]; requests for unregistered builds fail closed.
pub struct SimulationCatalogRegistry {
    documents: Arc<CatalogRegistry>,
    entries: BTreeMap<String, OnceLock<std::result::Result<Arc<SimulationCatalog>, String>>>,
}

impl fmt::Debug for SimulationCatalogRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SimulationCatalogRegistry")
            .field("default_build", &self.default_build())
            .field("builds", &self.builds())
            .finish()
    }
}

impl SimulationCatalogRegistry {
    /// Returns the process-wide embedded simulation catalog registry covering all `catalogs/*.json`.
    ///
    /// # Errors
    ///
    /// Returns an error if the embedded document registry cannot be initialized.
    pub fn embedded() -> Result<&'static Arc<Self>> {
        static EMBEDDED: OnceLock<std::result::Result<Arc<SimulationCatalogRegistry>, String>> =
            OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                let documents = CatalogRegistry::embedded()?;
                Ok(Arc::new(Self::from_document_registry(Arc::clone(
                    documents,
                ))))
            })
            .as_ref()
            .map_err(|message| Error::new(message.clone()))
    }

    /// Wraps an explicit [`CatalogRegistry`], preparing lazy [`SimulationCatalog`] slots
    /// for every registered build.
    #[must_use]
    pub fn from_document_registry(documents: Arc<CatalogRegistry>) -> Self {
        let entries = documents
            .builds()
            .into_iter()
            .map(|build| (build.to_owned(), OnceLock::new()))
            .collect();
        Self { documents, entries }
    }

    /// Default build name when a request omits `build`/`game_build`.
    #[must_use]
    pub fn default_build(&self) -> &str {
        self.documents.default_build()
    }

    /// Sorted list of all supported build strings.
    #[must_use]
    pub fn builds(&self) -> Vec<&str> {
        self.documents.builds()
    }

    /// Whether `build` is registered in this registry.
    #[must_use]
    pub fn contains(&self, build: &str) -> bool {
        self.entries.contains_key(build)
    }

    /// Lazily compiles and returns the [`SimulationCatalog`] for `build`.
    ///
    /// # Errors
    ///
    /// Fails closed when `build` is unregistered or fails catalog validation.
    pub fn get(&self, build: &str) -> Result<&Arc<SimulationCatalog>> {
        let Some(cell) = self.entries.get(build) else {
            let supported = self.builds().join(", ");
            let message = if build.trim().is_empty() {
                format!("game build must not be empty (supported builds: {supported})")
            } else {
                format!("unsupported game build {build} (supported builds: {supported})")
            };
            return Err(Error::new(message));
        };
        cell.get_or_init(|| {
            let doc = self.documents.get(build)?;
            SimulationCatalog::from_document(Arc::clone(doc))
                .map(Arc::new)
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|message| Error::new(message.clone()))
    }

    /// Returns the default build's [`SimulationCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if the default build fails compilation.
    pub fn default_catalog(&self) -> Result<&Arc<SimulationCatalog>> {
        self.get(self.default_build())
    }

    /// Resolves `stated` (`Some(build)`) or falls back to [`Self::default_build`] when `None`.
    ///
    /// # Errors
    ///
    /// Fails closed on unknown or invalid build strings.
    pub fn resolve(&self, stated: Option<&str>) -> Result<&Arc<SimulationCatalog>> {
        match stated {
            Some(build) => self.get(build),
            None => self.default_catalog(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_document::build_catalog::BuildCatalog;
    use mechcore_mcfr::Recording;

    #[test]
    fn simulation_registry_isolates_multiple_builds_and_refuses_unknown() {
        let mut alt: BuildCatalog = serde_json::from_str(BuildCatalog::embedded_json()).unwrap();
        alt.build = "synthetic-sim-a".to_owned();
        alt.units.get_mut("marksman").unwrap().max_life = 777_777;
        let alt_json = serde_json::to_string(&alt).unwrap();

        let docs = Arc::new(
            CatalogRegistry::from_json_entries(
                mechcore_document::game_build(),
                [
                    (
                        mechcore_document::game_build(),
                        BuildCatalog::embedded_json(),
                    ),
                    ("synthetic-sim-a", alt_json.as_str()),
                ],
            )
            .unwrap(),
        );
        let registry = SimulationCatalogRegistry::from_document_registry(docs);

        let curr = registry.default_catalog().unwrap();
        let alt_sim = registry.get("synthetic-sim-a").unwrap();
        assert_eq!(curr.build(), mechcore_document::game_build());
        assert_eq!(alt_sim.build(), "synthetic-sim-a");
        assert_ne!(
            curr.config.units.get("marksman").unwrap().max_life,
            alt_sim.config.units.get("marksman").unwrap().max_life
        );
        assert_eq!(
            alt_sim.config.units.get("marksman").unwrap().max_life,
            777_777
        );

        let err = registry.get("unknown-build").unwrap_err();
        assert!(
            err.to_string()
                .contains("unsupported game build unknown-build")
        );
    }

    #[test]
    fn multi_build_simulation_routes_independently_and_fails_closed() {
        let mut alt: BuildCatalog = serde_json::from_str(BuildCatalog::embedded_json()).unwrap();
        alt.build = "synthetic-sim-b".to_owned();
        alt.units.get_mut("marksman").unwrap().max_life = 500_000;
        let alt_json = serde_json::to_string(&alt).unwrap();

        let default_build = mechcore_document::game_build();
        let docs = Arc::new(
            CatalogRegistry::from_json_entries(
                default_build,
                [
                    (default_build, BuildCatalog::embedded_json()),
                    ("synthetic-sim-b", alt_json.as_str()),
                ],
            )
            .unwrap(),
        );
        let registry = SimulationCatalogRegistry::from_document_registry(docs);
        let curr_sim = registry.default_catalog().unwrap();
        let alt_sim = registry.get("synthetic-sim-b").unwrap();

        let layout_for = |build: &str| {
            format!(
                "\
kind: layout
game_build: {build}
seed: 7
round: 1
blue:
  units: [{{name: marksman, index: 0, position: {{x: 0, y: -50}}}}]
red:
  units: [{{name: arclight, index: 0, position: {{x: 0, y: -50}}}}]
"
            )
        };

        let alt_yaml = layout_for("synthetic-sim-b");
        let curr_yaml = layout_for(default_build);

        let alt_res = crate::simulate_document_with_catalog(
            alt_yaml.as_bytes(),
            alt_sim,
            crate::Record::Memory,
            None,
        )
        .unwrap();
        assert_eq!(alt_res.game_build, "synthetic-sim-b");
        assert_eq!(alt_res.winner, Some("blue"));
        assert_eq!(
            alt_res.recording.as_ref().unwrap().game_build(),
            "synthetic-sim-b"
        );

        let curr_res = crate::simulate_document_with_catalog(
            curr_yaml.as_bytes(),
            curr_sim,
            crate::Record::Hash,
            None,
        )
        .unwrap();
        assert_eq!(curr_res.game_build, default_build);
        assert_ne!(alt_res.hashes.result_hash, curr_res.hashes.result_hash);

        let mismatched = crate::simulate_document_with_catalog(
            curr_yaml.as_bytes(),
            alt_sim,
            crate::Record::Hash,
            None,
        )
        .unwrap_err();
        assert!(
            mismatched
                .to_string()
                .contains("simulation catalog is synthetic-sim-b"),
            "{mismatched}"
        );

        let unknown = crate::simulate_document(
            layout_for("0.0.0.0.1").as_bytes(),
            crate::Record::Hash,
            None,
        )
        .unwrap_err();
        assert!(
            unknown
                .to_string()
                .contains("unsupported game build 0.0.0.0.1"),
            "{unknown}"
        );
    }

    #[test]
    fn every_embedded_catalog_compiles_for_simulation_and_combat_catalog() {
        let doc_registry = mechcore_document::CatalogRegistry::embedded().expect("doc registry");
        let sim_registry = SimulationCatalogRegistry::embedded().expect("sim registry");
        let builds = doc_registry.builds();
        assert!(
            builds.len() >= 2,
            "expected multiple embedded catalogs, got {builds:?}"
        );
        for build in builds {
            let sim = sim_registry.get(build).unwrap_or_else(|err| {
                panic!("failed to compile simulation catalog {build}: {err}")
            });
            assert_eq!(sim.build(), build);
            let combat = crate::catalog::combat_catalog_for(Some(build))
                .unwrap_or_else(|err| panic!("failed to project combat catalog {build}: {err}"));
            assert_eq!(combat["build"].as_str(), Some(build));
            assert!(
                combat["units"]
                    .as_object()
                    .is_some_and(|units| !units.is_empty()),
                "empty combat units for {build}"
            );
            assert!(
                combat["equipments"]
                    .as_object()
                    .is_some_and(|equipments| !equipments.is_empty()),
                "empty combat equipments for {build}"
            );
        }
    }
}
