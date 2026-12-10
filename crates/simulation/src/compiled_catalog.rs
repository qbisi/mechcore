//! Unified compiled catalog for one game build's combat simulation.
//!
//! All simulation-side tables (unit rules, towers, maps, experience, super
//! deployment, constructions, contraptions, commander skills, technologies,
//! equipment, officers, and energy tower skills) are parsed once into
//! [`SimulationCatalog`] alongside the build's [`mechcore_document::CompiledCatalog`],
//! eliminating per-fight YAML re-parsing and scattered process-wide singletons.

use std::sync::{Arc, OnceLock};

use mechcore_document::CompiledCatalog;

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

impl SimulationCatalog {
    /// Returns the single embedded build's simulation catalog, initializing it once.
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
