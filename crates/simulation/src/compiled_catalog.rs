//! Unified compiled catalog for the active game build's combat simulation.
//!
//! All simulation-side tables (unit rules, towers, maps, experience, super
//! deployment, constructions, contraptions, commander skills, technologies,
//! equipment, officers, and energy tower skills) are parsed once into
//! [`SimulationCatalog`] alongside [`mechcore_document::CompiledCatalog`].

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use mechcore_document::{CompiledCatalog, ModPack};

use crate::fight::ExperienceTable;
use crate::layout::{CommanderSkillEffects, Constructions, Contraptions};
use crate::modifier::{
    EnergyTowerSkillEffects, EquipmentEffects, OfficerEffects, TechnologyEffects,
};
use crate::rules::SimulationConfig;
use crate::{Error, Result};

/// Validate stat selectors and reach before combat. Only level radii allow rounding.
fn validate_area_damage(machine: &mechcore_document::CompiledMachine) -> Result<()> {
    use mechcore_document::{CompiledAction, CompiledValue};
    for action in machine.transitions.iter().flat_map(|tr| &tr.actions) {
        let CompiledAction::AreaDamage(spec) = action else {
            continue;
        };
        if let mechcore_document::behaviors::DamageAmount::Scaled {
            basis: CompiledValue::TechParam(slot),
            ..
        } = spec.damage
            && machine
                .tech_params
                .values()
                .chain(machine.equipment_params.values())
                .any(|params| !(0..=2).contains(&params[usize::from(slot)]))
        {
            return Err(Error::new(format!(
                "FSM {}: invalid area_damage basis",
                machine.id
            )));
        }
        match spec.radius_q32 {
            CompiledValue::Literal(v) => validate_radius(v, &machine.id)?,
            CompiledValue::TechParam(slot) => {
                for params in machine
                    .tech_params
                    .values()
                    .chain(machine.equipment_params.values())
                {
                    validate_radius(params[usize::from(slot)], &machine.id)?;
                }
            }
            CompiledValue::TechLevel(slot) => {
                for levels in machine.tech_levels.values() {
                    for &v in &levels[usize::from(slot)] {
                        if v < 0 {
                            return Err(Error::new("negative area_damage radius"));
                        }
                    }
                }
            }
            CompiledValue::SkillSplash => {}
            _ => unreachable!("validated area radius"),
        }
    }
    Ok(())
}

fn validate_radius(radius: i64, machine: &str) -> Result<()> {
    let scaled = i128::from(radius) * i128::from(crate::rules::SPACE_UNITS_PER_METER_SCALE);
    if scaled < 0 || scaled & 0xffff_ffff != 0 {
        return Err(Error::new(format!(
            "FSM {machine}: area_damage radius must be a nonnegative whole number of space units"
        )));
    }
    Ok(())
}

/// Terrain slots by machine index and bound technology ID.
pub(crate) type FsmTerrains =
    std::collections::BTreeMap<(usize, i32), Vec<crate::layout::TerrainSpec>>;

/// Complete compiled simulation catalog bound to a loaded [`ModPack`].
pub struct SimulationCatalog {
    pub(crate) fsm_terrains: Arc<FsmTerrains>,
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
        let equipment = EquipmentEffects::from_build_catalog(raw, &document.behaviors)?;
        let officers = OfficerEffects::from_build_catalog(raw)?;
        let energy_tower = EnergyTowerSkillEffects::from_build_catalog(raw)?;
        let mut terrains = FsmTerrains::new();
        for (idx, machine) in document.behaviors.machines.iter().enumerate() {
            validate_area_damage(machine)?;
            for (&tech, blocks) in &machine.tech_terrains {
                let specs = blocks
                    .iter()
                    .map(|block| {
                        use mechcore_document::behaviors::TerrainBlock;
                        let who = format!("FSM {} technology {tech}", machine.id);
                        match block {
                            TerrainBlock::Buff(block) => crate::modifier::acid_terrain(
                                &who,
                                (block.range, 0, block.rounds),
                                &block.buff,
                            )
                            .map_err(Error::new),
                            TerrainBlock::TimedFog(fog) => {
                                crate::layout::timed_fog_terrain(&who, fog)
                            }
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                terrains.insert((idx, tech), specs);
            }
        }
        Ok(Self {
            fsm_terrains: Arc::new(terrains),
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
    fn area_damage_rejects_negative_or_fractional_space_units() {
        assert!(validate_radius(-1_i64 << 32, "demo").is_err());
        assert!(validate_radius(1, "demo").is_err());
        assert!(validate_radius(1_i64 << 29, "demo").is_ok());
    }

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
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
",
        )
        .expect("parse layout");
        foreign.game_build = "0.0.0.0.1".to_owned();
        let err = crate::simulate(
            sim,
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
    fn reference_pack_runs_end_to_end_combat_simulation() {
        let pack_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let sim =
            SimulationCatalog::load_pack(&pack_dir).expect("reference simulation catalog compiles");
        assert_eq!(sim.build(), "1.0.0");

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
        let layout = sim
            .document
            .parse_layout_yaml(yaml)
            .expect("reference layout parses");

        let result = crate::simulate(
            &sim,
            &layout,
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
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
        let recording = result
            .recording
            .as_ref()
            .expect("memory recording produced");
        let fight = mechcore_mcfr::outcome::read_with(&sim.document, recording)
            .expect("outcome reads reference recording")
            .fight()
            .expect("reference fight settles cleanly");
        assert_eq!(fight.game_build, "1.0.0");
        assert!(
            fight.outcome.blue.core_damage > 0 || fight.outcome.red.core_damage > 0,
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
