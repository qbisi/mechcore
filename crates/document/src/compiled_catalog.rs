//! Unified compiled catalog for one game build.
//!
//! All build-static document tables, entity specs, semantic bindings, and
//! presentation metadata live in [`CompiledCatalog`] rather than in scattered
//! process-wide singletons or hardcoded Rust constants.
//!
//! Callers with explicit catalog handles query `&CompiledCatalog` directly.
//! Serde hooks and free-function facades resolve against the active
//! thread-local scope established by [`CompiledCatalog::scope`], falling back
//! to [`CompiledCatalog::embedded`] when no scope is active.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use serde::Deserialize;

use crate::board::{TOWER_FOOTPRINT, TOWER_NAMES};
use crate::catalog::{
    BattleSkillShape, BattleSkillSpec, NativeFormation, UNIT_CONFIGS,
    bootstrap_battle_skill_entries, bootstrap_construction_entries, bootstrap_contraption_entries,
    bootstrap_unit_entries,
};
use crate::compile::EquipmentRow;
use crate::economy::Economy;
use crate::layout::{MAX_TOWER_STRENGTHEN_LEVEL, Position, TOWER_COUNT};
use crate::names::{Names, TechLoadoutCatalog};
use crate::opening::Setup as OpeningSetup;
use crate::reactor_damage::Table as ReactorDamageTable;
use crate::reinforcement::Config as ReinforcementConfig;
use crate::skill_effects::EffectsTable as SkillEffectsTable;
use crate::targets::{Category, UnitRow};
use crate::territory::{MapDefaults, Territory};

const CONSTRUCTIONS_YAML: &str = include_str!("../../../config/constructions.yaml");
const ECONOMY_YAML: &str = include_str!("../../../config/economy.yaml");
const COMMANDER_SKILL_EFFECTS_YAML: &str =
    include_str!("../../../config/commander_skill_effects.yaml");
const TECHNOLOGY_EFFECTS_YAML: &str = include_str!("../../../config/technology_effects.yaml");

thread_local! {
    static SCOPED_CATALOGS: RefCell<Vec<Arc<CompiledCatalog>>> = const { RefCell::new(Vec::new()) };
}

struct ScopeGuard;

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        SCOPED_CATALOGS.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

/// Burrowing transition timings for an underground unit type, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitUndergroundTiming {
    pub enter: f64,
    pub exit: f64,
    pub exit_keep: f64,
    pub attack_range: f64,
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
    pub underground: Option<UnitUndergroundTiming>,
}

/// Build-static identity and deployment geometry for a construction type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstructionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub footprint: Option<(i64, i64)>,
    pub count: u32,
    pub segment_offsets: Vec<i64>,
}

/// Build-static identity and deployment geometry for a contraption type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContraptionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub footprint: Option<(i64, i64)>,
}

/// Fixed side tower metadata in canonical document order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerLocalPosition {
    pub name: String,
    pub index: i32,
    pub position: Position,
}

/// Static tower geometry and limits for a build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerCatalog {
    pub footprint: (i64, i64),
    pub local_positions: Vec<TowerLocalPosition>,
    pub count: usize,
    pub max_strengthen_level: i32,
}

/// Data-driven semantic ID bindings that replace hardcoded build constants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemanticBindings {
    /// Research Center enhancement chains: `(blueprint_id, granted_officer_id)`.
    pub chain_blueprints: Vec<(i32, i32)>,
    /// Equipment IDs that grant persistent redeployment mobility.
    pub mobility_equipments: Vec<i32>,
    /// Technology `(tech_id, unit_type_name)` pairs that grant persistent mobility.
    pub mobility_techs: Vec<(i32, String)>,
    /// Commander skill IDs that allow moving a formation for the current round.
    pub redeploy_skills: Vec<i32>,
    /// Commander skill IDs that recover a formation and refund its value.
    pub recovery_skills: Vec<i32>,
    /// Commander skill IDs that fill a formation's experience bar.
    pub training_skills: Vec<i32>,
    /// Energy tower skill IDs that grant an extra unit purchase this round.
    pub mass_recruit_skills: Vec<i32>,
    /// Officer/card IDs that grant a persistent extra unit purchase per round.
    pub extra_deployment_officers: Vec<i32>,
    /// Energy tower skill IDs whose combat effects are visible to fights.
    pub fight_visible_energy_tower_skills: Vec<i32>,
    /// Commander skill ID for standing battlefield shield airdrops.
    pub standing_shield_skill: i32,
    /// Commander skill ID for standing battlefield oil pools.
    pub standing_oil_skill: i32,
    /// Default per-unit technology research limit.
    pub default_research_limit: usize,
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

/// Complete compiled static catalog for one game build.
pub struct CompiledCatalog {
    pub build: String,
    pub units: BTreeMap<String, UnitCatalogEntry>,
    units_by_id: BTreeMap<i32, String>,
    pub constructions: BTreeMap<String, ConstructionCatalogEntry>,
    constructions_by_id: BTreeMap<i32, String>,
    pub contraptions: BTreeMap<String, ContraptionCatalogEntry>,
    contraptions_by_id: BTreeMap<i32, String>,
    battle_skills: BTreeMap<String, BattleSkillSpec>,
    battle_skills_by_id: BTreeMap<i32, String>,
    pub towers: TowerCatalog,
    pub bindings: SemanticBindings,
    pub(crate) names: Names,
    pub(crate) loadout: TechLoadoutCatalog,
    pub economy: Economy,
    pub(crate) opening: OpeningSetup,
    pub(crate) reinforcement: ReinforcementConfig,
    pub(crate) territory: MapDefaults,
    pub(crate) experience: BTreeMap<String, Vec<i32>>,
    pub(crate) reactor_damage: ReactorDamageTable,
    pub(crate) skill_effects: SkillEffectsTable,
    pub(crate) equipment_targets: Vec<EquipmentRow>,
    pub(crate) unit_categories: BTreeMap<String, UnitRow>,
    pub tower_cards: TowerCardCatalog,
    pub skill_presentations: BTreeMap<String, SkillPresentation>,
    pub exit_time_rates: BTreeMap<i32, (String, f64)>,
}

impl CompiledCatalog {
    /// Returns the single embedded build's compiled catalog, initializing it once.
    ///
    /// # Errors
    ///
    /// Returns an error if any embedded configuration table fails to parse or validate.
    pub fn embedded() -> Result<&'static Arc<Self>, String> {
        static EMBEDDED: OnceLock<Result<Arc<CompiledCatalog>, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| Self::load_embedded().map(Arc::new))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Returns the currently scoped catalog on this thread, or the embedded default.
    ///
    /// # Panics
    ///
    /// Panics if no scope is active and the embedded catalog fails to load.
    #[must_use]
    pub fn current() -> Arc<Self> {
        SCOPED_CATALOGS.with(|stack| {
            if let Some(active) = stack.borrow().last() {
                return Arc::clone(active);
            }
            Arc::clone(
                Self::embedded()
                    .unwrap_or_else(|error| panic!("embedded compiled catalog failed: {error}")),
            )
        })
    }

    /// Runs `f` with a shared reference to the currently active catalog on this thread.
    ///
    /// # Panics
    ///
    /// Panics if no scope is active and the embedded catalog fails to load.
    pub fn with_current<R>(f: impl FnOnce(&Self) -> R) -> R {
        SCOPED_CATALOGS.with(|stack| {
            let active = stack.borrow().last().cloned();
            if let Some(catalog) = active {
                f(&catalog)
            } else {
                let catalog = Self::embedded()
                    .unwrap_or_else(|error| panic!("embedded compiled catalog failed: {error}"));
                f(catalog)
            }
        })
    }

    /// Fallible variant of [`Self::with_current`].
    ///
    /// # Errors
    ///
    /// Returns an error if the embedded catalog fails to load or if `f` returns an error.
    pub fn try_with_current<R>(f: impl FnOnce(&Self) -> Result<R, String>) -> Result<R, String> {
        SCOPED_CATALOGS.with(|stack| {
            let active = stack.borrow().last().cloned();
            if let Some(catalog) = active {
                f(&catalog)
            } else {
                let catalog = Self::embedded()?;
                f(catalog)
            }
        })
    }

    /// Installs `self` as the active catalog on the current thread for the duration of `f`.
    ///
    /// Nested scopes are supported and restored automatically even if `f` unwinds.
    pub fn scope<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        SCOPED_CATALOGS.with(|stack| {
            stack.borrow_mut().push(Arc::clone(self));
        });
        let _guard = ScopeGuard;
        f()
    }

    /// Builds a fresh [`CompiledCatalog`] from the build's embedded YAML sources.
    ///
    /// # Errors
    ///
    /// Returns an error if any configuration table fails to parse or fails cross-table validation.
    #[allow(clippy::too_many_lines)]
    pub fn load_embedded() -> Result<Self, String> {
        #[derive(Deserialize)]
        struct UnitHeader {
            type_name: String,
            unit_type_id: i32,
            formation: UnitFormationHeader,
            #[serde(default)]
            underground: Option<UnitUndergroundHeader>,
        }
        #[derive(Deserialize)]
        struct UnitFormationHeader {
            members: u32,
        }
        #[derive(Deserialize)]
        struct UnitUndergroundHeader {
            enter: f64,
            exit: f64,
            exit_keep: f64,
            attack_range: f64,
        }
        #[derive(Deserialize)]
        struct ConstructionFile {
            constructions: Vec<ConstructionHeader>,
        }
        #[derive(Deserialize)]
        struct ConstructionHeader {
            #[serde(default)]
            layout_name: Option<String>,
            count: u32,
        }
        #[derive(Deserialize)]
        struct EconomyTowerCardFile {
            energy_tower_skills: Vec<TowerCardRow>,
            blueprints: Vec<TowerCardRow>,
        }
        #[derive(Deserialize)]
        struct TowerCardRow {
            id: i32,
            name: String,
            supply: i32,
            #[serde(default)]
            granted: i32,
        }
        #[derive(Deserialize)]
        #[allow(
            clippy::struct_field_names,
            reason = "fields mirror config/commander_skill_effects.yaml"
        )]
        struct SkillEffectsPresentationFile {
            terrain_skills: Vec<SkillPresentationRow>,
            damage_skills: Vec<DamagePresentationRow>,
            support_skills: Vec<PointPresentationRow>,
            buff_skills: Vec<PointPresentationRow>,
            shield_skills: Vec<PointPresentationRow>,
            waypoint_skills: Vec<WaypointPresentationRow>,
        }
        #[derive(Deserialize)]
        struct SkillPresentationRow {
            id: i32,
            start_time: i64,
            sub_effect_interval_time: i64,
            sub_effect_count: u32,
            sub_effect_range: i64,
        }
        #[derive(Deserialize)]
        struct DamagePresentationRow {
            effect_range: i64,
            #[serde(flatten)]
            skill: SkillPresentationRow,
        }
        #[derive(Deserialize)]
        struct PointPresentationRow {
            id: i32,
            start_time: i64,
            effect_range: i64,
        }
        #[derive(Deserialize)]
        struct WaypointPresentationRow {
            id: i32,
            sub_effect_range: i64,
        }
        #[derive(Deserialize)]
        struct TechnologyEffectsFile {
            technologies: Vec<TechnologyExitRateRow>,
        }
        #[derive(Deserialize)]
        struct TechnologyExitRateRow {
            id: i32,
            unit: String,
            #[serde(default)]
            exit_time_rate: Option<i64>,
        }

        type DeployableSpec = (i32, Option<(i64, i64)>);

        let build = crate::economy::game_build().to_owned();

        // 1. Units (deployable + spawned-only) from bootstrap specs + embedded unit YAMLs.
        let deployable_specs: BTreeMap<&str, DeployableSpec> = bootstrap_unit_entries()
            .into_iter()
            .map(|(name, spec)| {
                let NativeFormation::Unit(id) = spec.native else {
                    unreachable!("unit bootstrap entry must be NativeFormation::Unit");
                };
                (name, (id, spec.footprint))
            })
            .collect();

        let mut units = BTreeMap::new();
        let mut units_by_id = BTreeMap::new();
        for text in UNIT_CONFIGS {
            let header: UnitHeader = serde_yaml::from_str(text)
                .map_err(|error| format!("embedded unit YAML must be valid: {error}"))?;
            let (deployable, footprint) = match deployable_specs.get(header.type_name.as_str()) {
                Some(&(expected_id, fp)) => {
                    if expected_id != header.unit_type_id {
                        return Err(format!(
                            "unit {} has id {} in YAML vs {} in bootstrap catalog",
                            header.type_name, header.unit_type_id, expected_id
                        ));
                    }
                    (true, fp)
                }
                None => (false, None),
            };
            let research_limit = if matches!(header.unit_type_id, 17 | 29 | 2002) {
                6
            } else {
                4
            };
            let underground = header.underground.map(|u| UnitUndergroundTiming {
                enter: u.enter,
                exit: u.exit,
                exit_keep: u.exit_keep,
                attack_range: u.attack_range,
            });
            units_by_id.insert(header.unit_type_id, header.type_name.clone());
            units.insert(
                header.type_name.clone(),
                UnitCatalogEntry {
                    id: header.unit_type_id,
                    name: header.type_name,
                    deployable,
                    footprint,
                    members: header.formation.members,
                    research_limit,
                    underground,
                },
            );
        }

        // 2. Constructions.
        let construction_file: ConstructionFile = serde_yaml::from_str(CONSTRUCTIONS_YAML)
            .map_err(|error| format!("config/constructions.yaml: {error}"))?;
        let mut construction_counts = BTreeMap::new();
        for row in construction_file.constructions {
            if let Some(name) = row.layout_name {
                construction_counts.insert(name, row.count);
            }
        }
        let mut constructions = BTreeMap::new();
        let mut constructions_by_id = BTreeMap::new();
        for (name, spec, offsets) in bootstrap_construction_entries() {
            let NativeFormation::Construction(id) = spec.native else {
                unreachable!("construction bootstrap entry must be NativeFormation::Construction");
            };
            let count = construction_counts.get(name).copied().unwrap_or(1);
            constructions_by_id.insert(id, name.to_owned());
            constructions.insert(
                name.to_owned(),
                ConstructionCatalogEntry {
                    id,
                    name: name.to_owned(),
                    footprint: spec.footprint,
                    count,
                    segment_offsets: offsets.to_vec(),
                },
            );
        }

        // 3. Contraptions.
        let mut contraptions = BTreeMap::new();
        let mut contraptions_by_id = BTreeMap::new();
        for (name, spec) in bootstrap_contraption_entries() {
            let NativeFormation::Contraption(id) = spec.native else {
                unreachable!("contraption bootstrap entry must be NativeFormation::Contraption");
            };
            contraptions_by_id.insert(id, name.to_owned());
            contraptions.insert(
                name.to_owned(),
                ContraptionCatalogEntry {
                    id,
                    name: name.to_owned(),
                    footprint: spec.footprint,
                },
            );
        }

        // 4. Battle skills.
        let mut battle_skills = BTreeMap::new();
        let mut battle_skills_by_id = BTreeMap::new();
        for (name, spec) in bootstrap_battle_skill_entries() {
            battle_skills_by_id.insert(spec.commander_skill_id, name.to_owned());
            battle_skills.insert(name.to_owned(), spec);
        }

        // 5. Towers.
        let towers = TowerCatalog {
            footprint: (TOWER_FOOTPRINT, TOWER_FOOTPRINT),
            local_positions: vec![
                TowerLocalPosition {
                    name: TOWER_NAMES[0].to_owned(),
                    index: 0,
                    position: Position { x: -140, y: -170 },
                },
                TowerLocalPosition {
                    name: TOWER_NAMES[1].to_owned(),
                    index: 1,
                    position: Position { x: 140, y: -170 },
                },
            ],
            count: TOWER_COUNT,
            max_strengthen_level: MAX_TOWER_STRENGTHEN_LEVEL,
        };

        // 6. Semantic bindings (all previously hardcoded build IDs).
        let bindings = SemanticBindings {
            chain_blueprints: vec![(4, 20_310), (401, 20_311), (5, 20_300), (501, 20_301)],
            mobility_equipments: vec![13_040_001],
            mobility_techs: vec![
                (1606, "wasp".to_owned()),
                (1611, "overlord".to_owned()),
                (1616, "phoenix".to_owned()),
            ],
            redeploy_skills: vec![1_000_001],
            recovery_skills: vec![900_001, 900_002, 900_003, 900_004],
            training_skills: vec![1_100_001],
            mass_recruit_skills: vec![3],
            extra_deployment_officers: vec![10_004],
            fight_visible_energy_tower_skills: vec![5, 6],
            standing_shield_skill: 800_001,
            standing_oil_skill: 400_002,
            default_research_limit: 4,
        };

        // 7. Sub-tables previously cached in per-module OnceLocks.
        let economy = Economy::load_embedded()?;
        let deployable_unit_ids: BTreeMap<String, i32> = units
            .values()
            .filter(|entry| entry.deployable)
            .map(|entry| (entry.name.clone(), entry.id))
            .collect();
        let deployable_units_by_id: BTreeMap<i32, String> = units
            .values()
            .filter(|entry| entry.deployable)
            .map(|entry| (entry.id, entry.name.clone()))
            .collect();
        let names = Names::load_embedded(&deployable_unit_ids, &deployable_units_by_id)?;
        let loadout = TechLoadoutCatalog::from_economy(&economy)?;
        let opening = OpeningSetup::load_embedded()?;
        let reinforcement = ReinforcementConfig::load_embedded()?;
        let territory = MapDefaults::load_embedded()?;
        let experience = crate::experience::load_embedded()?;
        let reactor_damage = ReactorDamageTable::load_embedded()?;
        let skill_effects = SkillEffectsTable::load_embedded()?;
        let equipment_targets = crate::compile::load_equipment_rows()?;
        let unit_categories = crate::targets::load_unit_rows()?
            .into_iter()
            .map(|row| (row.type_name.clone(), row))
            .collect();

        // 8. Player presentation tables.
        let tower_card_file: EconomyTowerCardFile = serde_yaml::from_str(ECONOMY_YAML)
            .map_err(|error| format!("config/economy.yaml: {error}"))?;
        let tower_cards = TowerCardCatalog {
            energy_tower_skills: tower_card_file
                .energy_tower_skills
                .into_iter()
                .map(|row| TowerCardChoiceEntry {
                    id: row.id,
                    name: row.name,
                    supply: row.supply,
                    granted: row.granted,
                })
                .collect(),
            blueprints: tower_card_file
                .blueprints
                .into_iter()
                .map(|row| TowerCardChoiceEntry {
                    id: row.id,
                    name: row.name,
                    supply: row.supply,
                    granted: row.granted,
                })
                .collect(),
        };

        let effects_file: SkillEffectsPresentationFile =
            serde_yaml::from_str(COMMANDER_SKILL_EFFECTS_YAML)
                .map_err(|error| format!("config/commander_skill_effects.yaml: {error}"))?;
        let mut skill_presentations = BTreeMap::new();
        let mut insert_presentation =
            |id: i32, radius_q32: i64, start_time_q32: i64, interval_time_q32: i64, count: u32| {
                if let Some(name) = battle_skills_by_id.get(&id)
                    && let Some(spec) = battle_skills.get(name)
                {
                    let geometry = match spec.shape {
                        BattleSkillShape::Line { .. } => SkillPresentationGeometry::Line,
                        BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                            SkillPresentationGeometry::Circle
                        }
                        BattleSkillShape::Path { .. } => SkillPresentationGeometry::Path,
                    };
                    skill_presentations.insert(
                        name.clone(),
                        SkillPresentation {
                            id,
                            geometry,
                            radius_q32,
                            start_time_q32,
                            interval_time_q32,
                            count,
                        },
                    );
                }
            };
        for row in &effects_file.terrain_skills {
            insert_presentation(
                row.id,
                row.sub_effect_range,
                row.start_time,
                row.sub_effect_interval_time,
                row.sub_effect_count,
            );
        }
        for row in &effects_file.damage_skills {
            let radius = battle_skills_by_id
                .get(&row.skill.id)
                .and_then(|name| battle_skills.get(name))
                .map_or(row.effect_range, |spec| match spec.shape {
                    BattleSkillShape::Line { .. } | BattleSkillShape::Path { .. } => {
                        row.skill.sub_effect_range
                    }
                    BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                        row.effect_range
                    }
                });
            insert_presentation(
                row.skill.id,
                radius,
                row.skill.start_time,
                row.skill.sub_effect_interval_time,
                row.skill.sub_effect_count,
            );
        }
        // CS_SupportUnit.GetCountDownEffectLifeTime adds APPEAR_DURATION (1s = 1 << 32).
        for row in &effects_file.support_skills {
            insert_presentation(
                row.id,
                row.effect_range,
                row.start_time + (1_i64 << 32),
                0,
                1,
            );
        }
        for row in &effects_file.buff_skills {
            insert_presentation(row.id, row.effect_range, row.start_time, 0, 1);
        }
        for row in &effects_file.shield_skills {
            insert_presentation(row.id, row.effect_range, row.start_time, 0, 1);
        }
        for row in &effects_file.waypoint_skills {
            insert_presentation(row.id, row.sub_effect_range, 0, 0, 1);
        }

        let tech_file: TechnologyEffectsFile = serde_yaml::from_str(TECHNOLOGY_EFFECTS_YAML)
            .map_err(|error| format!("config/technology_effects.yaml: {error}"))?;
        #[allow(
            clippy::cast_precision_loss,
            reason = "Q32.32 rate values fit cleanly within f64 mantissa"
        )]
        let exit_time_rates = tech_file
            .technologies
            .into_iter()
            .filter_map(|row| {
                Some((
                    row.id,
                    (row.unit, (row.exit_time_rate? as f64) / 4_294_967_296.0),
                ))
            })
            .collect();

        Ok(Self {
            build,
            units,
            units_by_id,
            constructions,
            constructions_by_id,
            contraptions,
            contraptions_by_id,
            battle_skills,
            battle_skills_by_id,
            towers,
            bindings,
            names,
            loadout,
            economy,
            opening,
            reinforcement,
            territory,
            experience,
            reactor_damage,
            skill_effects,
            equipment_targets,
            unit_categories,
            tower_cards,
            skill_presentations,
            exit_time_rates,
        })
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

    /// Returns burrowing timing metadata for an underground unit type, if applicable.
    #[must_use]
    pub fn unit_underground(&self, type_name: &str) -> Option<UnitUndergroundTiming> {
        self.units.get(type_name)?.underground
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

    /// Static unrotated deployment footprint `(width, depth)` for a construction type.
    #[must_use]
    pub fn construction_footprint(&self, type_name: &str) -> Option<(i64, i64)> {
        self.constructions.get(type_name)?.footprint
    }

    /// Static segment count per placement for a construction type.
    #[must_use]
    pub fn construction_segment_count(&self, type_name: &str) -> Option<u32> {
        Some(self.constructions.get(type_name)?.count)
    }

    /// World-x segment offsets relative to construction center.
    #[must_use]
    pub fn construction_segment_offsets(&self, type_name: &str) -> Option<&[i64]> {
        Some(
            self.constructions
                .get(type_name)?
                .segment_offsets
                .as_slice(),
        )
    }

    /// Resolves a native contraption type ID to its canonical name.
    #[must_use]
    pub fn contraption_type_from_id(&self, id: i32) -> Option<&str> {
        self.contraptions_by_id.get(&id).map(String::as_str)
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

    /// Static unrotated deployment footprint `(width, depth)` for a contraption type, if any.
    #[must_use]
    pub fn contraption_footprint(&self, type_name: &str) -> Option<(i64, i64)> {
        self.contraptions.get(type_name)?.footprint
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

    /// Whether a technology ID grants persistent mobility to its owner unit.
    #[must_use]
    pub fn is_mobility_tech(&self, tech_id: i32) -> bool {
        self.bindings
            .mobility_techs
            .iter()
            .any(|(id, _)| *id == tech_id)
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

    /// Whether an officer grants a persistent extra unit buy each round.
    #[must_use]
    pub fn is_extra_deployment_officer(&self, officer_id: i32) -> bool {
        self.bindings
            .extra_deployment_officers
            .contains(&officer_id)
    }

    /// Whether an energy tower skill has combat-visible effects.
    #[must_use]
    pub fn is_fight_visible_energy_tower_skill(&self, skill_id: i32) -> bool {
        self.bindings
            .fight_visible_energy_tower_skills
            .contains(&skill_id)
    }

    // ---- Sub-table accessors ----

    /// Standard 1v1 territory geometry.
    #[must_use]
    pub const fn territory(&self) -> &Territory {
        &self.territory.territory
    }

    /// Unit target category used by `IsEffectTarget` checks.
    #[must_use]
    pub fn unit_category(&self, type_name: &str) -> Option<Category<'_>> {
        self.unit_categories
            .get(type_name)
            .map(UnitRow::as_category)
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

    /// Lv1..Lv9 per-member reactor damage scores for a unit type ID.
    #[must_use]
    pub fn reactor_scores(&self, unit_id: u32) -> Option<&[i32]> {
        self.reactor_damage.scores(unit_id)
    }

    /// Raw Q32.32 reactor damage multipliers for `(support, rebirth, team_changed)`.
    #[must_use]
    pub const fn reactor_score_rates(&self) -> (i64, i64, i64) {
        self.reactor_damage.score_rates()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_overrides_current_catalog_and_restores_on_exit_and_panic() {
        let embedded_build = CompiledCatalog::with_current(|c| c.build.clone());
        let mut custom = CompiledCatalog::load_embedded().unwrap();
        custom.build = "9.9.9.9.test".to_owned();
        custom.bindings.default_research_limit = 7;
        let custom = Arc::new(custom);

        custom.scope(|| {
            assert_eq!(
                CompiledCatalog::with_current(|c| c.build.clone()),
                "9.9.9.9.test"
            );
            assert_eq!(
                CompiledCatalog::with_current(|c| c.bindings.default_research_limit),
                7
            );
            // Sibling thread stays isolated on the embedded default.
            let sibling_build =
                std::thread::spawn(|| CompiledCatalog::with_current(|c| c.build.clone()))
                    .join()
                    .unwrap();
            assert_eq!(sibling_build, embedded_build);
        });

        assert_eq!(
            CompiledCatalog::with_current(|c| c.build.clone()),
            embedded_build
        );

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            custom.scope(|| {
                assert_eq!(
                    CompiledCatalog::with_current(|c| c.build.clone()),
                    "9.9.9.9.test"
                );
                panic!("simulated unwind inside catalog scope");
            });
        }));
        assert!(panicked.is_err());
        assert_eq!(
            CompiledCatalog::with_current(|c| c.build.clone()),
            embedded_build
        );
    }

    #[test]
    fn compiled_catalog_covers_all_player_presentation_and_semantic_bindings() {
        let catalog = CompiledCatalog::embedded().unwrap();
        assert_eq!(catalog.units.len(), 35);
        assert_eq!(catalog.constructions.len(), 3);
        assert_eq!(catalog.contraptions.len(), 3);
        assert_eq!(catalog.skill_presentations.len(), 22);
        assert!(!catalog.tower_cards.energy_tower_skills.is_empty());
        assert!(!catalog.tower_cards.blueprints.is_empty());
        assert!(catalog.unit_underground("sandworm").is_some());
        assert!(catalog.unit_underground("larva").is_some());
        assert!(!catalog.exit_time_rates.is_empty());
        assert_eq!(catalog.research_limit(17), 6);
        assert_eq!(catalog.research_limit(29), 6);
        assert_eq!(catalog.research_limit(2002), 6);
        assert_eq!(catalog.research_limit(2), 4);
    }
}
