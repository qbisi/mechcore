//! Unified compiled catalog for the active game build's combat simulation.
//!
//! All simulation-side tables (unit rules, towers, maps, experience, and
//! pre-battle modifier tables) are compiled once into [`SimulationCatalog`]
//! alongside [`mechcore_document::CompiledCatalog`].

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use mechcore_document::CompiledCatalog;
use mechcore_modpack::ModPack;

use crate::fight::ExperienceTable;
use crate::modifier::ModifierTable;
use crate::rules::SimulationConfig;
use crate::{Error, Result};

/// Complete compiled simulation catalog bound to a loaded [`ModPack`].
pub struct SimulationCatalog {
    pub document: Arc<CompiledCatalog>,
    pub(crate) config: SimulationConfig,
    pub(crate) experience: Arc<ExperienceTable>,
    pub(crate) modifiers: ModifierTable,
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
    /// Loads and caches the external `packs/mechabellum` `ModPack` for opt-in
    /// compatibility and regression tests (`--features mechabellum-tests`).
    ///
    /// # Panics
    ///
    /// Panics if `packs/mechabellum` is unavailable or invalid.
    #[cfg(feature = "mechabellum-tests")]
    #[must_use]
    pub fn test_mechabellum() -> &'static Arc<Self> {
        static MECHABELLUM: std::sync::OnceLock<Arc<SimulationCatalog>> =
            std::sync::OnceLock::new();
        MECHABELLUM.get_or_init(|| {
            let document = Arc::clone(CompiledCatalog::test_mechabellum());
            Arc::new(Self::from_document(document).expect("packs/mechabellum simulation catalog"))
        })
    }

    /// Loads a [`SimulationCatalog`] from a `ModPack` directory at runtime.
    ///
    /// # Errors
    ///
    /// Returns an error if the pack cannot be read or fails document/simulation validation.
    pub fn load_pack(base_dir: impl AsRef<Path>) -> Result<Self> {
        let document = Arc::new(CompiledCatalog::load_pack(base_dir).map_err(Error::new)?);
        Self::from_document(document)
    }

    /// Loads a [`SimulationCatalog`] from a `ModPack` directory with overlays at runtime.
    ///
    /// # Errors
    ///
    /// Returns an error if the base pack, any overlay, or compilation fails validation.
    pub fn load_pack_with_overlays(
        base_dir: impl AsRef<Path>,
        overlays: &[impl AsRef<Path>],
    ) -> Result<Self> {
        let document = Arc::new(
            CompiledCatalog::load_pack_with_overlays(base_dir, overlays).map_err(Error::new)?,
        );
        Self::from_document(document)
    }

    /// Compiles a [`SimulationCatalog`] from a loaded [`ModPack`].
    ///
    /// # Errors
    ///
    /// Returns an error if document or simulation table validation fails.
    pub fn from_pack(pack: &ModPack) -> Result<Self> {
        let document = Arc::new(CompiledCatalog::from_pack(pack).map_err(Error::new)?);
        Self::from_document(document)
    }

    /// Compiles a [`SimulationCatalog`] from a validated [`CompiledCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if any simulation table fails validation.
    pub fn from_document(document: Arc<CompiledCatalog>) -> Result<Self> {
        let config = SimulationConfig::from_document(&document)?;
        let experience = Arc::new(ExperienceTable::from_document(&document)?);
        let modifiers = ModifierTable::from_document(&document, &config.units);
        Ok(Self {
            document,
            config,
            experience,
            modifiers,
        })
    }

    /// Game build string this simulation catalog targets.
    #[must_use]
    pub fn build(&self) -> &str {
        &self.config.game_build
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn mechabellum_catalog_compiles_for_simulation_and_refuses_foreign_build() {
        let sim = SimulationCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(&sim.document);
        let build = sim.build();
        let combat =
            mechcore_document::catalog_json(Some(build)).expect("catalog JSON for current build");
        assert_eq!(combat["build"].as_str(), Some(build));
        assert!(
            combat["units"]
                .as_object()
                .is_some_and(|units| !units.is_empty()),
        );
        assert!(
            combat["equipments"]
                .as_object()
                .is_some_and(|equipments| !equipments.is_empty()),
        );

        let mut foreign = mechcore_document::parse_yaml(
            br"kind: layout
seed: 7
round: 1
sides:
  south:
    team: blue
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
  north:
    team: red
    units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
",
        )
        .expect("parse layout");
        foreign.game_build = "0.0.0.0.1".to_owned();
        let err =
            crate::test_support::hash_layout(sim, &foreign, &crate::SimulationOptions::default())
                .unwrap_err();
        assert!(
            err.to_string().contains("unsupported game build 0.0.0.0.1"),
            "{err}"
        );
    }

    #[test]
    fn reference_pack_runs_end_to_end_combat_simulation() {
        let sim = SimulationCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
            .expect("sandbox simulation catalog compiles");
        assert_eq!(sim.build(), "1.0.0");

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
        let layout = sim
            .document
            .parse_layout_yaml(yaml)
            .expect("reference layout parses");

        let result =
            crate::test_support::record_layout(&sim, &layout, &crate::SimulationOptions::default())
                .expect("reference pack combat fight runs cleanly");
        assert_eq!(result.game_build, "1.0.0");
        assert!(
            result.steps > 1,
            "expected multi-tick combat: {}",
            result.steps
        );
        assert!(
            result.winner.is_some(),
            "expected a winner in sniper vs trooper"
        );
        let frames = result.output.expect("memory frames produced");
        assert!(
            frames.settlement().teams.iter().any(|t| t.score > 0),
            "expected non-zero core damage in settled fight"
        );

        let plan =
            crate::ObservationPlan::parse(None, Some(serde_json::json!({"damage": "core_damage"})))
                .expect("plan parses");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let obs = plan
            .run(&sim, &layout, &cancel)
            .expect("observation plan runs against reference pack");
        assert!(obs.settled);
        assert!(obs.tick > 1);
        assert!(obs.values.contains_key("damage"));
    }
}
