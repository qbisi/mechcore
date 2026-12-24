//! Unified compiled catalog for the active game build's combat simulation.
//!
//! All simulation-side tables (unit rules, towers, maps, experience, super
//! deployment, constructions, contraptions, commander skills, technologies,
//! equipment, officers, and energy tower skills) are parsed once into
//! [`SimulationCatalog`] alongside [`mechcore_document::CompiledCatalog`].

use std::fmt;
use std::sync::{Arc, OnceLock};

use mechcore_document::CompiledCatalog;

use crate::fight::ExperienceTable;
use crate::layout::{CommanderSkillEffects, Constructions, Contraptions};
use crate::modifier::{
    EnergyTowerSkillEffects, EquipmentEffects, OfficerEffects, TechnologyEffects,
};
use crate::rules::SimulationConfig;
use crate::{Error, Result};

/// Complete compiled simulation catalog for `GAME_VERSION`.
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
    /// Returns the process-wide embedded simulation catalog for `GAME_VERSION`.
    ///
    /// # Errors
    ///
    /// Returns an error if any embedded document or simulation table fails validation.
    pub fn embedded() -> Result<&'static Arc<Self>> {
        static EMBEDDED: OnceLock<std::result::Result<Arc<SimulationCatalog>, String>> =
            OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                let document = CompiledCatalog::embedded()?;
                Self::from_document(Arc::clone(document))
                    .map(Arc::new)
                    .map_err(|error| error.to_string())
            })
            .as_ref()
            .map_err(|message| Error::new(message.clone()))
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

    #[test]
    fn embedded_catalog_compiles_for_simulation_and_refuses_foreign_build() {
        let sim = SimulationCatalog::embedded().expect("sim catalog");
        let build = mechcore_document::game_build();
        assert_eq!(sim.build(), build);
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
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
",
        )
        .expect("parse layout");
        foreign.game_build = "0.0.0.0.1".to_owned();
        let err = crate::simulate(
            &foreign,
            crate::Record::Hash,
            &crate::SimulationOptions::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("unsupported game build 0.0.0.0.1"),
            "{err}"
        );
    }

    #[test]
    fn reference_pack_compiles_for_simulation() {
        let pack_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let doc = Arc::new(
            CompiledCatalog::load_pack(&pack_dir).expect("reference document catalog compiles"),
        );
        let sim = SimulationCatalog::from_document(Arc::clone(&doc))
            .expect("reference simulation catalog compiles");
        assert_eq!(sim.build(), "1.0.0");
    }
}
