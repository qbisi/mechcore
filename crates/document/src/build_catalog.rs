//! Lossless single-version build catalog schema assembled from `catalogs/`.
//!
//! A [`BuildCatalog`] is the single static source of truth for `GAME_VERSION`:
//! it carries all combat, economy, deployment, reinforcement, opening, map,
//! tower, naming, and localization tables with native IDs inlined on every
//! entity, merged with `catalogs/retired.json` (cards removed from the active
//! 1v1 pool whose mechanics remain supported), and is served by `mechcore rpc`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::economy::{Cooldown, Officer as OfficerEconomy, ReinforceLevel, RoundSupply};
use crate::layout::Position;
use crate::targets::UnitSize;

/// Schema version of the `catalogs/` format.
pub const SCHEMA_VERSION: u32 = 1;

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_weapon_mount(value: &WeaponMount) -> bool {
    *value == WeaponMount::Default
}

fn is_default_cycle(value: &CycleBlock) -> bool {
    *value == CycleBlock::default()
}

/// Complete static catalog for the active game build (`GAME_VERSION`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildCatalog {
    pub schema_version: u32,
    pub build: String,
    pub constants: BuildConstants,
    pub bindings: SemanticBindings,
    pub units: BTreeMap<String, UnitSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_reactor_scores: BTreeMap<u32, Vec<i32>>,
    pub tower: TowerSpec,
    pub maps: MapsSpec,
    pub constructions: BTreeMap<String, ConstructionSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_constructions: Vec<ConstructionRow>,
    pub contraptions: BTreeMap<String, ContraptionSpec>,
    pub commander_skills: BTreeMap<String, CommanderSkillSpec>,
    pub technologies: BTreeMap<String, BTreeMap<String, TechnologySpec>>,
    pub equipments: BTreeMap<String, EquipmentSpec>,
    pub officers: BTreeMap<String, OfficerSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supply_reinforcement_officers: Vec<SupplyReinforcementOfficer>,
    pub blueprints: BTreeMap<String, BlueprintSpec>,
    pub energy_tower_skills: BTreeMap<String, EnergyTowerSkillSpec>,
    pub advance_teams: BTreeMap<String, AdvanceTeamSpec>,
    pub unit_reinforcements: Vec<UnitReinforcementSpec>,
    pub opening: OpeningSpec,
    pub reinforcements: ReinforcementSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MetaShard {
    schema_version: u32,
    build: String,
    constants: BuildConstants,
    bindings: SemanticBindings,
    #[serde(default)]
    extra_reactor_scores: BTreeMap<u32, Vec<i32>>,
    tower: TowerSpec,
    constructions: BTreeMap<String, ConstructionSpec>,
    #[serde(default)]
    extra_constructions: Vec<ConstructionRow>,
    contraptions: BTreeMap<String, ContraptionSpec>,
    blueprints: BTreeMap<String, BlueprintSpec>,
    energy_tower_skills: BTreeMap<String, EnergyTowerSkillSpec>,
    advance_teams: BTreeMap<String, AdvanceTeamSpec>,
    opening: OpeningSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitsShard {
    units: BTreeMap<String, UnitSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TechnologiesShard {
    technologies: BTreeMap<String, BTreeMap<String, TechnologySpec>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MapsShard {
    maps: MapsSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommanderSkillsShard {
    commander_skills: BTreeMap<String, CommanderSkillSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EquipmentsShard {
    equipments: BTreeMap<String, EquipmentSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfficersShard {
    officers: BTreeMap<String, OfficerSpec>,
    #[serde(default)]
    supply_reinforcement_officers: Vec<SupplyReinforcementOfficer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReinforcementsShard {
    unit_reinforcements: Vec<UnitReinforcementSpec>,
    reinforcements: ReinforcementSpec,
}

/// Historical entity slug renames used by `mechcore migrate` and old-build projections.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasesCatalog {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub units: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub technologies: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub equipments: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub officers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commander_skills: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constructions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contraptions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blueprints: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub energy_tower_skills: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub advance_teams: BTreeMap<String, String>,
}

impl AliasesCatalog {
    /// Parses the embedded `catalogs/aliases.json`.
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON does not match [`AliasesCatalog`].
    pub fn embedded() -> Result<Self, String> {
        serde_json::from_str(include_str!(
            "../../../packs/mechabellum/compat/aliases.json"
        ))
        .map_err(|error| format!("invalid packs/mechabellum/compat/aliases.json: {error}"))
    }

    fn resolve_map<'a>(map: &'a BTreeMap<String, String>, name: &'a str) -> &'a str {
        let mut current = name;
        for _ in 0..8 {
            let Some(next) = map.get(current) else {
                break;
            };
            current = next.as_str();
        }
        current
    }

    #[must_use]
    pub fn unit<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.units, name)
    }

    #[must_use]
    pub fn technology<'a>(&'a self, unit: &str, name: &'a str) -> &'a str {
        self.technologies
            .get(unit)
            .map_or(name, |map| Self::resolve_map(map, name))
    }

    #[must_use]
    pub fn equipment<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.equipments, name)
    }

    #[must_use]
    pub fn officer<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.officers, name)
    }

    #[must_use]
    pub fn commander_skill<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.commander_skills, name)
    }

    #[must_use]
    pub fn construction<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.constructions, name)
    }

    #[must_use]
    pub fn contraption<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.contraptions, name)
    }

    #[must_use]
    pub fn blueprint<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.blueprints, name)
    }

    #[must_use]
    pub fn energy_tower_skill<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.energy_tower_skills, name)
    }

    #[must_use]
    pub fn advance_team<'a>(&'a self, name: &'a str) -> &'a str {
        Self::resolve_map(&self.advance_teams, name)
    }

    /// Resolves an ordinary reinforcement card name (officer, equipment, or commander skill).
    #[must_use]
    pub fn ordinary_card<'a>(&'a self, name: &'a str) -> &'a str {
        let mapped = self.officer(name);
        if mapped != name {
            return mapped;
        }
        let mapped = self.equipment(name);
        if mapped != name {
            return mapped;
        }
        self.commander_skill(name)
    }
}

/// Reinforcement cards removed from the active 1v1 dealing pool whose mechanics remain supported.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetiredCatalog {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_reinforcements: Vec<UnitReinforcementSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub equipments: BTreeMap<String, EquipmentSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub officers: BTreeMap<String, OfficerSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commander_skills: BTreeMap<String, CommanderSkillSpec>,
}

impl RetiredCatalog {
    /// Parses the embedded `catalogs/retired.json`.
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON does not match [`RetiredCatalog`].
    pub fn embedded() -> Result<Self, String> {
        serde_json::from_str(include_str!(
            "../../../packs/mechabellum/compat/retired.json"
        ))
        .map_err(|error| format!("invalid packs/mechabellum/compat/retired.json: {error}"))
    }
}

impl BuildCatalog {
    /// Parses and assembles the single active embedded build catalog from the eight
    /// shards under `catalogs/`, merging retired cards from `catalogs/retired.json`
    /// without adding them to the active 1v1 dealing pools.
    ///
    /// # Errors
    ///
    /// Returns an error if any shard or retired manifest fails schema validation
    /// or `meta.json` does not match `GAME_VERSION`.
    pub fn embedded() -> Result<Self, String> {
        let meta: MetaShard =
            serde_json::from_str(include_str!("../../../packs/mechabellum/data/meta.json"))
                .map_err(|error| format!("invalid packs/mechabellum/data/meta.json: {error}"))?;
        if meta.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "unsupported build catalog schema_version {}, expected {SCHEMA_VERSION}",
                meta.schema_version
            ));
        }
        let expected = crate::economy::game_build();
        if meta.build != expected {
            return Err(format!(
                "embedded build catalog targets {}, expected GAME_VERSION {expected}",
                meta.build
            ));
        }
        let units: UnitsShard =
            serde_json::from_str(include_str!("../../../packs/mechabellum/data/units.json"))
                .map_err(|error| format!("invalid packs/mechabellum/data/units.json: {error}"))?;
        let technologies: TechnologiesShard = serde_json::from_str(include_str!(
            "../../../packs/mechabellum/data/technologies.json"
        ))
        .map_err(|error| format!("invalid packs/mechabellum/data/technologies.json: {error}"))?;
        let maps: MapsShard =
            serde_json::from_str(include_str!("../../../packs/mechabellum/data/maps.json"))
                .map_err(|error| format!("invalid packs/mechabellum/data/maps.json: {error}"))?;
        let commander_skills: CommanderSkillsShard = serde_json::from_str(include_str!(
            "../../../packs/mechabellum/data/commander_skills.json"
        ))
        .map_err(|error| {
            format!("invalid packs/mechabellum/data/commander_skills.json: {error}")
        })?;
        let equipments: EquipmentsShard = serde_json::from_str(include_str!(
            "../../../packs/mechabellum/data/equipments.json"
        ))
        .map_err(|error| format!("invalid packs/mechabellum/data/equipments.json: {error}"))?;
        let officers: OfficersShard = serde_json::from_str(include_str!(
            "../../../packs/mechabellum/data/officers.json"
        ))
        .map_err(|error| format!("invalid packs/mechabellum/data/officers.json: {error}"))?;
        let reinforcements: ReinforcementsShard = serde_json::from_str(include_str!(
            "../../../packs/mechabellum/data/reinforcements.json"
        ))
        .map_err(|error| format!("invalid packs/mechabellum/data/reinforcements.json: {error}"))?;

        let mut catalog = Self {
            schema_version: meta.schema_version,
            build: meta.build,
            constants: meta.constants,
            bindings: meta.bindings,
            units: units.units,
            extra_reactor_scores: meta.extra_reactor_scores,
            tower: meta.tower,
            maps: maps.maps,
            constructions: meta.constructions,
            extra_constructions: meta.extra_constructions,
            contraptions: meta.contraptions,
            commander_skills: commander_skills.commander_skills,
            technologies: technologies.technologies,
            equipments: equipments.equipments,
            officers: officers.officers,
            supply_reinforcement_officers: officers.supply_reinforcement_officers,
            blueprints: meta.blueprints,
            energy_tower_skills: meta.energy_tower_skills,
            advance_teams: meta.advance_teams,
            unit_reinforcements: reinforcements.unit_reinforcements,
            opening: meta.opening,
            reinforcements: reinforcements.reinforcements,
        };

        let retired = RetiredCatalog::embedded()?;
        catalog.merge_retired(retired)?;
        Ok(catalog)
    }

    pub(crate) fn merge_retired(&mut self, retired: RetiredCatalog) -> Result<(), String> {
        let mut unit_ids: std::collections::BTreeSet<i32> =
            self.unit_reinforcements.iter().map(|row| row.id).collect();
        for mut row in retired.unit_reinforcements {
            if !unit_ids.insert(row.id) {
                return Err(format!(
                    "retired unit_reinforcement id {} duplicates an active entry",
                    row.id
                ));
            }
            row.retired = true;
            self.unit_reinforcements.push(row);
        }
        self.unit_reinforcements.sort_by_key(|row| row.id);

        for (name, mut spec) in retired.equipments {
            if self.equipments.contains_key(&name) {
                return Err(format!(
                    "retired equipment {name:?} duplicates an active entry"
                ));
            }
            spec.retired = true;
            self.equipments.insert(name, spec);
        }
        for (name, mut spec) in retired.officers {
            if self.officers.contains_key(&name) {
                return Err(format!(
                    "retired officer {name:?} duplicates an active entry"
                ));
            }
            spec.retired = true;
            self.officers.insert(name, spec);
        }
        for (name, mut spec) in retired.commander_skills {
            if self.commander_skills.contains_key(&name) {
                return Err(format!(
                    "retired commander_skill {name:?} duplicates an active entry"
                ));
            }
            spec.retired = true;
            self.commander_skills.insert(name, spec);
        }
        Ok(())
    }

    /// Parses and validates a [`BuildCatalog`] from JSON text.
    ///
    /// # Errors
    ///
    /// Returns an error if the JSON does not conform to the catalog schema or
    /// declares an unsupported `schema_version`.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let catalog: Self = serde_json::from_str(text)
            .map_err(|error| format!("invalid build catalog: {error}"))?;
        if catalog.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "unsupported build catalog schema_version {}, expected {SCHEMA_VERSION}",
                catalog.schema_version
            ));
        }
        Ok(catalog)
    }
}

/// Match-wide and fight-wide static constants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildConstants {
    pub tick_rate: u32,
    pub max_fight_ticks: u64,
    pub super_deployment: SuperDeploymentConstants,
    pub reactor_score_rates: ReactorScoreRates,
    pub ground_fire: GroundFireConstants,
    pub experience: ExperienceConstants,
    pub economy: EconomyConstants,
}

/// Travelling ambush arrival parameters (`SuperDeploymentSystem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuperDeploymentConstants {
    /// Whole seconds (`superDeploymentTravelTime`).
    pub travel_time: i64,
    /// Q32.32 initial life rate (`superDeploymentLifeRate`).
    pub life_rate: i64,
}

/// Q32.32 survivor reactor-score multipliers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReactorScoreRates {
    pub support: i64,
    pub rebirth: i64,
    pub team_changed: i64,
}

/// Ground fire damage and interval (`Config.groundFireDamage`, `fireAttackInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundFireConstants {
    pub damage: i64,
    /// Q32.32 seconds.
    pub interval: i64,
}

/// Formation assist experience parameters (`ExpSystem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperienceConstants {
    /// Q32.32 rate (`assistKillExpRate`).
    pub assist_kill_exp_rate: i64,
    /// Whole metres (`assistExpRange`).
    pub assist_exp_range: i64,
}

/// Economy pricing and income rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EconomyConstants {
    pub technology_repeat_step: i32,
    pub reinforce_decline: i32,
    pub round_supply: RoundSupply,
    pub reinforce_levels: Vec<ReinforceLevel>,
    pub default_research_limit: usize,
}

/// Data-driven semantic ID bindings that replace hardcoded build constants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    /// Energy tower skill IDs whose combat effects are visible to fights.
    pub fight_visible_energy_tower_skills: Vec<i32>,
    /// Commander skill ID for standing battlefield shield airdrops.
    pub standing_shield_skill: i32,
    /// Commander skill ID for standing battlefield oil pools.
    pub standing_oil_skill: i32,
    /// Default per-unit technology research limit.
    pub default_research_limit: usize,
}

/// Unrotated deployment footprint `(width, depth)` in metres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Footprint {
    pub width: i64,
    pub depth: i64,
}

/// Official English and Simplified Chinese display names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalizedName {
    pub en: String,
    pub zh: String,
}

// ============================================================================
// Units
// ============================================================================

/// Complete combat, economy, experience, reactor-score, and naming spec for one unit type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "unit flags are independent attributes from MechData"
)]
pub struct UnitSpec {
    pub id: u32,
    pub deployable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footprint: Option<Footprint>,
    pub research_limit: usize,
    pub main_skill: i32,
    pub formation: FormationConfig,
    pub domain: UnitDomain,
    pub size: UnitSize,
    pub max_life: i64,
    pub collision_radius: f64,
    pub move_speed: f64,
    pub rotate_speed: f64,
    pub has_body: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub free_move: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub independent_aim: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mech_search: bool,
    pub rvo: RvoConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underground: Option<UndergroundConfig>,
    pub attack: AttackConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_weapons: Vec<ExtraWeaponConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explosion: Option<ExplosionConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<UnitPriceSpec>,
    pub experience: UnitExperienceSpec,
    pub reactor_score: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub localization: Option<LocalizedName>,
}

/// Unit shop/upgrade pricing and equipment eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitPriceSpec {
    pub supply: i32,
    pub upgrade_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(default = "default_true")]
    pub wears_equipment: bool,
}

const fn default_true() -> bool {
    true
}

/// Unit level-up experience bars (`Lv1->2`..`Lv8->9`) and kill loot (`Lv1`..`Lv9`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitExperienceSpec {
    pub upgrade_exp: Vec<i64>,
    pub loot_exp: Vec<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationConfig {
    pub members: u32,
    pub slot_size: f64,
    pub footprint: FormationFootprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationFootprint {
    pub width: f64,
    pub depth: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum UnitDomain {
    Ground,
    Air,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvoConfig {
    pub outer_radius: f64,
    pub inner_radius: f64,
    pub size: RvoSize,
    pub collider_priority: i32,
    pub priority: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RvoSize {
    Xs,
    S,
    M,
    L,
    Xl,
    Xxl,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UndergroundConfig {
    pub enter: f64,
    pub exit: f64,
    pub exit_keep: f64,
    pub attack_range: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the skill row's flags are independent fields"
)]
pub struct AttackConfig {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub projectile_strength: i32,
    pub base_damage: i64,
    pub min_range: f64,
    pub range: f64,
    pub attack_half_angle: f64,
    pub targets: AttackTargets,
    pub lock_target: bool,
    pub quick_switch_target: bool,
    pub timing: AttackTiming,
    pub splash_radius: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fire_damage: bool,
    pub weapons: WeaponTopology,
    pub melee: bool,
    pub crosses_shields: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub extra_shield_range: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub default_rotation_search: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub self_splash: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffusion: Option<Diffusion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_arm: Option<SideArm>,
    pub path: AttackPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magazine: Option<Magazine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diffusion {
    pub interval: f64,
    pub speed: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SideArm {
    pub search_range: f64,
    pub fire_delay: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Magazine {
    pub capacity: u32,
    pub reload: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackTargets {
    pub ground: bool,
    pub air: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackTiming {
    pub interval: f64,
    pub interval_offset: f64,
    pub initial_cooldown: f64,
    pub prepare: f64,
    pub attack_point: f64,
    pub backswing: f64,
    pub cooling: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WeaponMode {
    Normal,
    Group,
    Standalone,
    /// `WeaponMode.SideArm`: an extra skill that fires in turn with its unit's
    /// main skill, at what stands about the main skill's lock. It is one skill
    /// of its weapons, as a normal row's is (`FightSkillFactory.Create` groups
    /// only `Group`).
    SideArm,
}

impl WeaponMode {
    /// Whether an extra weapon row with this mode joins a unit's main skill
    /// group (`FightSkillFactory.PrepareGroupedSkill`).
    #[must_use]
    pub const fn joins_main_group(self, main_mode: Self) -> bool {
        matches!((self, main_mode), (Self::Group, Self::Group))
    }
}

/// One resolved slot in `FightMech.GetSkills()`, shared by both the simulator
/// and the engine's timeline projection (`SkillManager.SortSkills` +
/// `FightSkillFactory.PrepareGroupedSkill`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSkillSlot<'a> {
    pub slot: u16,
    pub skill_id: i32,
    pub tech_id: Option<i32>,
    pub is_main: bool,
    pub joins_main_group: bool,
    pub attack: &'a AttackConfig,
    pub weapon_indices: Vec<i32>,
}

impl WeaponTopology {
    /// Expands this weapon topology into the ordered weapon-index slices owned
    /// by each runtime skill slot it produces.
    #[must_use]
    pub fn slot_weapon_chunks(&self) -> Vec<Vec<i32>> {
        match self.mode {
            WeaponMode::Normal | WeaponMode::SideArm => vec![self.indices.clone()],
            WeaponMode::Group | WeaponMode::Standalone => {
                if self.indices.is_empty() {
                    vec![Vec::new()]
                } else {
                    let per_skill = usize::try_from(self.per_skill).unwrap_or(1).max(1);
                    self.indices
                        .chunks(per_skill)
                        .map(<[i32]>::to_vec)
                        .collect()
                }
            }
        }
    }
}

impl UnitSpec {
    /// Resolves the deterministic `FightMech.GetSkills()` slot table for this
    /// unit under the researched technology set `techs`, mirroring
    /// `SkillManager.SortSkills` and `FightSkillFactory.PrepareGroupedSkill`.
    #[must_use]
    pub fn resolve_skill_slots(
        &self,
        techs: &std::collections::HashSet<i32>,
    ) -> Vec<ResolvedSkillSlot<'_>> {
        let mut slots = Vec::new();
        push_resolved_slots(&mut slots, self.main_skill, None, true, false, &self.attack);

        let main_mode = self.attack.weapons.mode;
        let mut researched: Vec<&ExtraWeaponConfig> = self
            .extra_weapons
            .iter()
            .filter(|weapon| techs.contains(&weapon.technology))
            .collect();
        researched.sort_by_key(|weapon| weapon.skill);

        for weapon in researched
            .iter()
            .copied()
            .filter(|weapon| weapon.attack.weapons.mode.joins_main_group(main_mode))
        {
            push_resolved_slots(
                &mut slots,
                weapon.skill,
                Some(weapon.technology),
                false,
                true,
                &weapon.attack,
            );
        }

        for weapon in researched
            .into_iter()
            .filter(|weapon| !weapon.attack.weapons.mode.joins_main_group(main_mode))
        {
            push_resolved_slots(
                &mut slots,
                weapon.skill,
                Some(weapon.technology),
                false,
                false,
                &weapon.attack,
            );
        }

        slots
    }
}

fn push_resolved_slots<'a>(
    out: &mut Vec<ResolvedSkillSlot<'a>>,
    skill_id: i32,
    tech_id: Option<i32>,
    is_main: bool,
    joins_main_group: bool,
    attack: &'a AttackConfig,
) {
    for weapon_indices in attack.weapons.slot_weapon_chunks() {
        let slot = u16::try_from(out.len()).unwrap_or(u16::MAX);
        out.push(ResolvedSkillSlot {
            slot,
            skill_id,
            tech_id,
            is_main,
            joins_main_group,
            attack,
            weapon_indices,
        });
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponTopology {
    pub mode: WeaponMode,
    pub indices: Vec<i32>,
    pub per_skill: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fusillade: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_same_target: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fixed_to_body: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arcs: Option<Vec<WeaponArc>>,
    #[serde(default, skip_serializing_if = "is_default_weapon_mount")]
    pub mount: WeaponMount,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponMount {
    #[default]
    Default,
    Mech,
    MechBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponArc {
    pub default: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AttackPath {
    Projectile {
        count: u32,
        release_interval: f64,
        speed: f64,
        target_offset_radius: f64,
        evenly_allocate_targets: bool,
        extra_search_range: f64,
        pre_flight_height: f64,
        simulated_motion: bool,
        interceptible: bool,
        max_life: i64,
    },
    Direct,
    Suicide,
    Support,
    Around {
        select_radius: f64,
        target_count: u32,
    },
    Laser {
        damage_multipliers: Vec<f64>,
    },
    ControlBeam {
        warmup_attack_count: u32,
        warmup_damage_multiplier: f64,
        keeps_buffs: Vec<u32>,
    },
    Sweep {
        perpendicular: bool,
        length: u32,
        width: u32,
        sweeps: u32,
        damage_times: u32,
        damage_interval: f64,
        damage_delay: f64,
        hit_caps: Vec<SweepHitCap>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepHitCap {
    pub radius: f64,
    pub hits: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraWeaponConfig {
    pub technology: i32,
    pub skill: i32,
    pub use_main_skill_range: bool,
    pub damage_by_level: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub damage_rate: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_equipment: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub loading_type: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_damage: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire: Option<ExtraWeaponFire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oil: Option<ExtraWeaponOil>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fog: Option<ExtraWeaponFog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<BuffConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production: Option<TechnologyProduction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preemptive: Option<PermanentPreemptive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rocket_punch: Option<RocketPunch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explosion: Option<ExplosionConfig>,
    pub attack: AttackConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechnologyProduction {
    pub unit_type_id: u32,
    pub level: ProductionLevel,
    pub max_batch: u32,
    pub max_alive: u32,
    pub per_time: u32,
    pub interval: f64,
    pub appear: f64,
    pub frame: ProductionFrame,
    pub offsets: Vec<ProductionOffset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionLevel {
    Parent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionFrame {
    Parent,
    ParentBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionOffset {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermanentPreemptive {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_below: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<BuffConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ammo_empty: Option<AmmoEmpty>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmmoEmpty {
    pub transition: f64,
    pub incompatible: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the buff row's flags are independent fields"
)]
pub struct BuffConfig {
    pub id: u32,
    pub duration: f64,
    pub step_time: f64,
    pub divide: i32,
    pub additive: bool,
    pub debuff: bool,
    pub invincible: bool,
    pub move_speed_value: i64,
    pub move_speed_rate: i64,
    pub amplify_damage_rate: i64,
    pub attack_range_value: i64,
    pub current_life_rate: i64,
    pub disable_technology: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub attack_range_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub extra_attack_range_rate: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplosionConfig {
    pub damage: ExplosionDamage,
    pub damage_multiplier: f64,
    pub friendly_fire: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_fire: Option<DeadFire>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplosionDamage {
    Attack,
    MaxLife,
    CurrentLife,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeadFire {
    pub life_time: f64,
    pub radius: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraWeaponFire {
    pub life_time: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraWeaponOil {
    pub fire_life_time: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RocketPunch {
    pub life_conditions: Vec<f64>,
    pub trigger_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraWeaponFog {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_range_rate: f64,
}

// ============================================================================
// Towers & Maps
// ============================================================================

/// Fixed side towers, strengthening levels, and tower-destroyed debuff.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerSpec {
    pub footprint: Footprint,
    pub local_positions: Vec<TowerLocalPositionSpec>,
    pub buildings: Vec<BuildingConfig>,
    pub destroyed_buff: DestroyedBuff,
    pub levels: Vec<TowerLevel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerLocalPositionSpec {
    pub name: String,
    pub index: i32,
    pub position: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildingConfig {
    pub team_id: u32,
    pub building_type_id: u32,
    pub position: BuildingPosition,
    pub life: i64,
    pub exp: i64,
    pub radius: f64,
    pub collision_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildingPosition {
    pub x: f64,
    pub z: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the buff row's flags are independent fields"
)]
pub struct DestroyedBuff {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub buff_divide: i32,
    pub additive: bool,
    pub debuff: bool,
    pub max_additive_stack: i32,
    pub can_affect_construction: bool,
    pub clear_when_technologies_disabled: bool,
    pub move_speed_rate: i64,
    pub damage_rate: i64,
    pub amplify_damage_rate: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_affect_tower: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerLevel {
    pub level: u8,
    pub life: i64,
    pub buff: u32,
    pub duration: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
}

/// Standard 1v1 maps, layouts, territories, neutral crystals, and localization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapsSpec {
    pub maps: BTreeMap<i32, String>,
    pub layouts: BTreeMap<String, String>,
    pub map_layouts: BTreeMap<String, Vec<PlayerTerritorySpec>>,
    pub map_data: BTreeMap<String, Vec<MapBuilding>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub localization: BTreeMap<i32, LocalizedName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerTerritorySpec {
    pub main_region: i32,
    pub regions: Vec<MapRegionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRegionSpec {
    pub id: i32,
    pub x_min: i64,
    pub y_min: i64,
    pub width: i64,
    pub height: i64,
    pub facing: String,
    pub active_round: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MapBuilding {
    Tower {
        team_id: u32,
        building_type_id: u32,
        x: i64,
        z: i64,
    },
    Crystal {
        x: i64,
        z: i64,
        radius: i64,
        collider_priority: i32,
        life: i64,
        strength: i32,
    },
}

// ============================================================================
// Constructions & Contraptions
// ============================================================================

/// Layout-placeable construction specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstructionSpec {
    pub footprint: Footprint,
    pub segment_offsets: Vec<i64>,
    pub recovers: i32,
    #[serde(flatten)]
    pub row: ConstructionRow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<ConstructionSkillRow>,
}

/// Raw `ConstructionData` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the construction row's flags are independent fields"
)]
pub struct ConstructionRow {
    pub id: i32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_name: Option<String>,
    pub count: i32,
    pub max_life: i32,
    pub damage: i32,
    pub durability: i32,
    pub block_width: i32,
    pub space: i32,
    pub grid_column_count: i32,
    pub grid_row_count: i32,
    pub real_row_count: i32,
    pub rotate_speed: i32,
    pub skill_id: i32,
    pub exp: i32,
    pub sell_supply: i32,
    pub pathfinding_collider_priority: i32,
    pub default_actor_visibility: i32,
    pub radius: i64,
    pub path_radius: i64,
    pub attack_angle: i64,
    pub special_damage_reduce_rate: i64,
    pub has_durability: bool,
    pub can_be_bought: bool,
    pub can_be_sold: bool,
    pub can_be_effected_by_tower_buff: bool,
    pub enable_search_target: bool,
    pub quick_search_target: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstructionSkillRow {
    pub id: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub attack: AttackConfig,
}

/// Complete specification of a deployable contraption, tagged by `category`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContraptionSpec {
    Shield {
        id: i32,
        name: String,
        supply: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
        energy: i64,
        effect_type: i32,
        effect_range_type: i32,
        radius: i64,
    },
    Missile {
        id: i32,
        name: String,
        supply: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
        count: i32,
        damage: i32,
        max_life: i32,
        effect_type: i32,
        effect_range_type: i32,
        trigger_range: i64,
        splash_radius: i64,
        speed: i64,
        interceptible: bool,
        can_attack_construction: bool,
        buff: MissileBuffRow,
    },
    Interceptor {
        id: i32,
        name: String,
        supply: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
        max_life: i32,
        exp: i32,
        slot_size: i32,
        path_radius: i32,
        collider_priority: i32,
        attack: i32,
        effect_type: i32,
        effect_range_type: i32,
        range_max: i64,
        range_min: i64,
        prepare_time: i64,
        interval: i64,
        cooling_time: i64,
        rise_interval: i64,
        decline: i64,
        lower_limit: i64,
        rise: i64,
        judgment_probability: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MissileBuffRow {
    pub id: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub divide: i32,
    pub additive: bool,
    pub debuff: bool,
    pub duration: i64,
    pub can_affect_construction: bool,
    pub move_speed_rate: i64,
}

// ============================================================================
// Commander Skills
// ============================================================================

/// Complete specification of a commander skill (battle or deployment phase).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommanderSkillSpec {
    pub id: i32,
    pub name: String,
    pub localization: LocalizedName,
    pub cooldown: Cooldown,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment: Option<BattleSkillDeploymentSpec>,
    pub effect: CommanderSkillEffectSpec,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retired: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardEconomy {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BattleSkillDeploymentSpec {
    pub positions: usize,
    pub shape: BattleSkillShapeSpec,
    pub map_rule: BattleSkillMapRuleSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tower_exclusion_radius: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BattleSkillShapeSpec {
    Circle { radius: i64 },
    RandomCircle { outer_radius: i64, radius: i64 },
    Line { width: i64 },
    Path { width: i64, max_segment: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BattleSkillMapRuleSpec {
    Overlap,
    Center,
    Contained,
}

/// `RangeItemType` for battlefield terrains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainKind {
    Fire,
    Oil,
    Fog,
    FogSand,
    Acid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommanderSkillEffectSpec {
    Buff {
        effect_range_type: i32,
        effect_type: i32,
        sub_effect_damage: i32,
        energy_shield_damage: i64,
        start_time: i64,
        effect_range: i64,
        sub_effect_move_speed: i64,
        sub_effect_move_time: i64,
        cross_advanced_shield: bool,
        buff: SkillBuffRow,
    },
    Support {
        effect_range_type: i32,
        effect_type: i32,
        unit_type_id: u32,
        max_count: u32,
        create_count_per_time: u32,
        max_batch: u32,
        appear_type: i32,
        start_time: i64,
        effect_range: i64,
        sub_effect_move_speed: i64,
        sub_effect_move_time: i64,
        create_interval: i64,
    },
    Shield {
        effect_range_type: i32,
        effect_type: i32,
        energy: i64,
        start_time: i64,
        effect_range: i64,
        sub_effect_move_speed: i64,
        sub_effect_move_time: i64,
    },
    Damage {
        effect_range_type: i32,
        effect_type: i32,
        sub_effect_damage: i64,
        sub_effect_buff_id: u32,
        start_time: i64,
        effect_range: i64,
        sub_effect_move_speed: i64,
        sub_effect_move_time: i64,
        sub_effect_default_height: i64,
        sub_effect_count: u32,
        sub_effect_range: i64,
        sub_effect_interval_time: i64,
        cross_advanced_shield: bool,
        direct_hit: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<SkillBuffRow>,
    },
    Waypoint {
        sub_effect_range: i64,
    },
    Terrain {
        kind: TerrainKind,
        effect_range_type: i32,
        effect_type: i32,
        sub_effect_count: u32,
        effect_duration: i32,
        start_time: i64,
        sub_effect_range: i64,
        sub_effect_move_speed: i64,
        sub_effect_move_time: i64,
        sub_effect_default_height: i64,
        sub_effect_interval_time: i64,
        life_time: i64,
        fire_life_time: i64,
        attack_range_change_rate: i64,
        cross_advanced_shield: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<SkillBuffRow>,
    },
    Other {
        kind: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the buff row's flags are independent fields"
)]
pub struct SkillBuffRow {
    pub id: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub divide: i32,
    pub duration: i64,
    pub additive: bool,
    pub debuff: bool,
    pub disable_technology: bool,
    pub invincible: bool,
    pub can_affect_construction: bool,
    pub can_affect_tower: bool,
    pub move_speed_rate: i64,
    pub amplify_damage_rate: i64,
    pub life_change_rate: i64,
    pub step_time: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub attack_range_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub extra_attack_range_rate: i64,
}

// ============================================================================
// Shared Buff Source Blocks (Technologies & Equipment)
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CycleBlock {
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub range: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub interval: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub delay: i64,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub fly_type: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub distance_type: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub update_model: i32,
    #[serde(skip_serializing_if = "is_false")]
    pub target_radius: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub self_radius: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the buff row's flags are independent fields"
)]
pub struct BuffBlock {
    pub id: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub duration: i64,
    pub divide: i32,
    pub additive: bool,
    pub debuff: bool,
    pub invincible: bool,
    pub disable_technology: bool,
    pub amplify_damage_rate: i64,
    pub damage_rate: i64,
    pub speed_rate: i64,
    pub attack_range_value: i64,
    pub attack_range_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub extra_attack_range_rate: i64,
    pub max_life_rate: i64,
    pub step_time: i64,
    pub additive_effect: bool,
    pub additive_condition: i32,
    pub additive_condition_param: i64,
    pub max_additive_stack: u32,
    pub clear_when_technologies_disabled: bool,
    pub summon_unit: i32,
    pub summon_level_inherit: bool,
    pub life_change_rate: i64,
    pub disable_recover: bool,
    pub additive_reset_condition: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_mechs: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub special: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RangeItemBlock {
    pub kind: i32,
    pub range: i64,
    pub life: i64,
    pub rounds: i32,
    pub buff: BuffBlock,
}

// ============================================================================
// Technologies
// ============================================================================

/// Complete specification of one unit technology.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechnologySpec {
    pub id: i32,
    pub name: String,
    pub supply: i32,
    pub localization: LocalizedName,
    pub effect: TechnologyEffectRow,
}

/// Lossless `TechnologyData` combat effect fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent column of the build's row"
)]
pub struct TechnologyEffectRow {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub special: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub life_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub damage_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speed_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub min_attack_range_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attack_range_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attack_range_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attack_interval_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attack_interval_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splash_range_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projectile_speed_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projectile_life_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exp_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifesteal_multiplier: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub start_time: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub auto_recovery_state_type: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_duration: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_life_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reduce_damage_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub air_target_score_offset: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub ground_target_score_offset: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub air_damage_change_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ground_damage_change_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub extra_skill_effect: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub secondary_damage: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub secondary_splash_range: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secondary_hits_main_target: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secondary_buffed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secondary_disables_technology: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub secondary_buff_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff_trigger: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buff_targets: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<i64>,
    #[serde(default, skip_serializing_if = "is_default_cycle")]
    pub buff_cycle: CycleBlock,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buff_special: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<BuffBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff_range_item: Option<RangeItemBlock>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub all_weapon_reduce_damage_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub sweep_skill_id: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub sweep_width_value: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub sweep_length_value: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sweep_perpendicular: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sweep_reverse: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sweep_fixed_direction: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splash_range: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse_lock_target: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_electric_effect: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projectile_count_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projectile_duration_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projectile_random_range_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intercept: Option<InterceptBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stealth: Option<StealthBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siege_mode: Option<SiegeModeBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wreckage: Option<WreckageBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebirth: Option<RebirthBlock>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub rvo_move_radius: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub rvo_near_target_threshold: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub clear_radius: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear_range_item_types: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repair_life: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub repair_max_life_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub repair_interval: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub repair_range: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub repair_enemy: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub repair_only_mech: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub repair_air: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kill_explosion_damage: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub kill_explosion_range: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub kill_explosion_chains: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub kill_explosion_hits_allies: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub kill_explosion_buffed: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub fly_landing_duration: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignores_buff_effect: bool,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub ignored_buff_effect: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub search_target_type: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub dead_explosion_damage: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dead_explosion_multiplier: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dead_explosion_range: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dead_explosion_hits_allies: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub additional_damage_rate: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub control_recovery_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub melee_ammo: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub melee_extra_ammo: u32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub melee_skill: i32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub melee_life_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub melee_damage_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub melee_speed_value: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub melee_recovers_life: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub melee_recovery_ignores_disable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawn_shield_radius: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawn_shield_energy: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub spawn_shield_attacks: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub spawn_shield_attacks_increment: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub spawn_shield_max: u32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub cloak_delay: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub cloak_exit_delay: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub chain_select_range: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub chain_preferred_range: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub chain_delay: i64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub chain_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub chain_damage_rate: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub burrow_amplify_damage_rate: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub burrow_relieve_distance: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub burrow_enters_underground: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_acid: Option<DeadAcidBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dead_line_value: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dead_line_ignores_shield: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub share_distance: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub group_purpose: i32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub group_damage_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub group_max_count: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub main_skill_effect: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub barrier_energy: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub barrier_radius: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub reactive_armor_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub reactive_armor_count: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fire_range: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fire_life_time: Vec<i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub exit_time_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub strike_trigger_count: i32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub strike_damage_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub strike_splash_range: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub strike_attack_point: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub range_item_time: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub range_item_move_type: i32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub range_item_range: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub range_item_life_time: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub fog_attack_range_rate: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub reduce_damage_from_remote: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production: Option<SupportBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_summon: Option<DeadSummonBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_summon: Option<MoveSummonBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportBlock {
    pub support_unit_id: u32,
    pub unit_level: i32,
    pub max_batch: u32,
    pub max_alive: u32,
    pub create_count_per_time: u32,
    pub start_time: i64,
    pub appear_type: i32,
    pub product_time: i64,
    pub max_create_count: u32,
    pub create_duration: i64,
    pub position_space: i32,
    pub unit_life_rate: i64,
    pub unit_damage_rate: i64,
    pub unit_attack_range_value: i32,
    pub intensify_mode: bool,
    pub inherit_technology: bool,
    pub positions: Vec<SupportOffset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveSummonBlock {
    pub summon_time: i32,
    pub support_unit_id: u32,
    pub unit_level: i32,
    pub max_batch: u32,
    pub max_alive: u32,
    pub create_count_per_time: u32,
    pub start_time: i64,
    pub appear_type: i32,
    pub product_time: i64,
    pub create_duration: i64,
    pub positions: Vec<SupportOffset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportOffset {
    pub x: i64,
    pub z: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeadSummonBlock {
    pub unit_id: u32,
    pub unit_count: Vec<u32>,
    pub unit_level: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StealthBlock {
    pub trigger_life_rate: i64,
    pub duration: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WreckageBlock {
    pub time: i64,
    pub distance: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeadAcidBlock {
    pub range: i64,
    pub rounds: i32,
    pub buff: BuffBlock,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebirthBlock {
    pub cost_time: i64,
    pub count: i64,
    pub rebirthing_time: f64,
    pub unit_id: u32,
    pub unit_count: i64,
    pub follow_others: bool,
    pub interval_x: i64,
    pub interval_z: i64,
    pub interval_from_mech_center_z: i64,
    pub random_offset_range: [i64; 3],
    pub follow_start_offset_range: [i64; 3],
    pub transfer_distance_min: i64,
    pub speed_in_transfer: i64,
    pub per_r: i64,
    pub follow_rate: i64,
    pub follow_rotate_rate: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_field_names,
    reason = "the fields match the build's siege mode row names"
)]
pub struct SiegeModeBlock {
    pub life_rate: i64,
    pub attack_interval_rate: i64,
    pub attack_interval_value: i64,
    pub damage_rate: i64,
    pub attack_range_value: i64,
    pub attack_range_rate: i64,
    pub splash_range_value: i64,
    pub projectile_speed_value: i64,
    pub duration: i64,
    pub animation_delay: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptBlock {
    pub attack: i32,
    pub range_max: i64,
    pub range_min: i64,
    pub prepare_time: i64,
    pub interval: i64,
    pub cooling_time: i64,
    pub rise_interval: i64,
    pub decline: i64,
    pub lower_limit: i64,
    pub rise: i64,
    pub judgment_probability: i64,
    pub weapon_count: u32,
    pub preemptive: bool,
}

// ============================================================================
// Equipments
// ============================================================================

/// Complete specification of one equipment item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentSpec {
    pub id: i32,
    pub name: String,
    pub localization: LocalizedName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    pub effect: EquipmentEffectRow,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retired: bool,
}

/// Lossless `EquipmentData` combat effect fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "EquipmentData's serialized flags are independent fields"
)]
pub struct EquipmentEffectRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i32>,
    pub kind: String,
    pub mech_type: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<i32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub main_skill_effect: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub extra_skill_effect: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub permanent_effect: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub important_unit: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse_air_attack: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_air_attack: bool,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub active_condition: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_condition_param: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_officer: Option<RelatedOfficerRow>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_duration: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_life_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_speed_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade_upper_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifesteal_multiplier: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_duration: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_life_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff_trigger: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buff_targets: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<i64>,
    #[serde(default, skip_serializing_if = "is_default_cycle")]
    pub buff_cycle: CycleBlock,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buff_special: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<BuffBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff_range_item: Option<RangeItemBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_buffs: Vec<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignores_buff_effect: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignored_buff_effect: Option<i32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_controller_beam: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_buff_duration: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_life_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_radius: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_energy: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_recover_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_energy_change: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_radius_change: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barrier_energy_per_second: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_shield_attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production: Option<EquipmentProductionRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub composite_effects: Vec<EquipmentEffectRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelatedOfficerRow {
    pub id: i32,
    pub effect_type: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_values: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentProductionRow {
    pub support_unit_id: u32,
    pub unit_level: i32,
    pub max_batch: u32,
    pub max_alive: u32,
    pub create_count_per_time: u32,
    pub start_time: i32,
    pub appear_type: i32,
    pub max_create_count: u32,
    pub create_duration: i64,
    pub unit_life_rate: i64,
    pub positions: Vec<SupportOffset>,
}

// ============================================================================
// Officers, Blueprints, Energy Tower Skills
// ============================================================================

/// Complete specification of one named officer/specialist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficerSpec {
    pub id: i32,
    pub name: String,
    pub localization: LocalizedName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    /// Present when this officer is an opening specialist (round 0); value is reactor core adjustment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_reactor_core: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<OfficerEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<OfficerEffectRow>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retired: bool,
}

/// Late-round supply reinforcement card (`Supply Reinforcements`, IDs 50008..50013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupplyReinforcementOfficer {
    pub id: i32,
    pub name: String,
    pub granted_supply: i32,
}

/// Lossless `OfficerData` combat effect fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficerEffectRow {
    pub mech_type: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate_by_kill_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_shield_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub land_mine_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub super_deployment_time_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp_rate: Option<i64>,
}

/// Complete specification of a Research Center blueprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlueprintSpec {
    pub id: i32,
    pub name: String,
    pub localization: LocalizedName,
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants_skill: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants_officer: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub officer_effect: Option<OfficerEffectRow>,
}

/// Complete specification of an Energy Tower skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyTowerSkillSpec {
    pub id: i32,
    pub name: String,
    pub localization: LocalizedName,
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub granted: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub owed: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<EnergyTowerSkillEffectRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyTowerSkillEffectRow {
    pub mech_type: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_value: Option<i64>,
}

// ============================================================================
// Openings, Advance Teams, Unit Reinforcements, Reinforcement Deals
// ============================================================================

/// Round-0 advance team (unit combination).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvanceTeamSpec {
    pub id: i32,
    pub units: Vec<i32>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub reactor_core: i32,
}

/// Unit reinforcement card entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitReinforcementSpec {
    pub id: i32,
    pub supply: i32,
    pub unit: i32,
    pub squads: i32,
    pub level: i32,
    pub from_round: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retired: bool,
}

/// Match opening initialization tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningSpec {
    pub officer_groups: BTreeMap<i32, Vec<i32>>,
    pub unit_round_pools: Vec<i32>,
    pub maps: BTreeMap<i32, OpeningMapSpec>,
    pub constructions: BTreeMap<i32, Vec<OpeningConstructionSpec>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningMapSpec {
    pub groups: Vec<i32>,
    pub centers: [Position; 2],
    pub reactor_cores: Vec<i32>,
    pub max_round: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningConstructionSpec {
    pub unit: i32,
    pub position: Position,
}

/// Stateful reinforcement prediction tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementSpec {
    pub ordinary_count: usize,
    pub unit_count: usize,
    pub level_four_skills: Vec<i32>,
    pub cards: BTreeMap<i32, ReinforcementCardSpec>,
    pub units: BTreeMap<i32, ReinforcementUnitCardSpec>,
    pub pools: BTreeMap<i32, ReinforcementUnitPoolSpec>,
    pub weights: BTreeMap<i32, Vec<usize>>,
    pub prevented: BTreeMap<i32, Vec<i32>>,
    pub unit_costs: BTreeMap<i32, ReinforcementUnitCostSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementCardSpec {
    pub level: i32,
    pub group: i32,
    pub earliest: i32,
    pub latest: i32,
    pub repeated: bool,
    pub absent_units: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_share: Option<SupplyShareSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupplyShareSpec {
    pub low: i64,
    pub high: i64,
    pub units: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementUnitCardSpec {
    pub unit: i32,
    pub round: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementUnitPoolSpec {
    pub rounds: Vec<i32>,
    pub decline_supply: Vec<i32>,
    pub supply_round: i32,
    pub supplies: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementUnitCostSpec {
    pub supply: i32,
    pub unlock: i32,
    pub upgrade: i32,
    pub tech_step: i32,
    pub tech_cap: i32,
}

#[cfg(test)]
mod tests {
    use super::{AliasesCatalog, BuildCatalog, RetiredCatalog};

    #[test]
    fn embedded_build_catalog_parses_and_roundtrips() {
        let catalog = BuildCatalog::embedded().expect("embedded catalog parses strictly");
        assert_eq!(catalog.build, crate::economy::game_build());
        assert_eq!(catalog.units.len(), 35);
        assert_eq!(catalog.constructions.len(), 3);
        assert_eq!(catalog.contraptions.len(), 3);
        assert_eq!(catalog.commander_skills.len(), 25);
        assert_eq!(catalog.equipments.len(), 28);
        assert_eq!(catalog.officers.len(), 105);
        assert_eq!(catalog.blueprints.len(), 7);
        assert_eq!(catalog.energy_tower_skills.len(), 5);
        assert_eq!(catalog.advance_teams.len(), 29);

        let retired = RetiredCatalog::embedded().expect("retired catalog parses");
        assert_eq!(
            catalog
                .unit_reinforcements
                .iter()
                .filter(|row| row.retired)
                .count(),
            retired.unit_reinforcements.len()
        );
        // Active 1v1 dealing table never includes retired unit reinforcement cards.
        for row in &retired.unit_reinforcements {
            assert!(!catalog.reinforcements.units.contains_key(&row.id));
        }

        let aliases = AliasesCatalog::embedded().expect("aliases catalog parses");
        assert_eq!(
            aliases.equipment("secondary_heavy_armor"),
            "basic_heavy_armor"
        );
        assert_eq!(
            aliases.officer("secondary_equipment_expert"),
            "basic_equipment_specialist"
        );

        let serialized = serde_json::to_string(&catalog).expect("catalog serializes");
        let reparsed = BuildCatalog::from_json(&serialized).expect("round-tripped catalog parses");
        assert_eq!(catalog, reparsed);
    }

    #[test]
    fn resolve_skill_slots_matches_grouped_standalone_and_extra_ordering() {
        use std::collections::HashSet;

        let catalog = BuildCatalog::embedded().expect("embedded catalog parses");

        let mp = catalog.units["melting_point"].resolve_skill_slots(&HashSet::from([1_106, 1_107]));
        let mp_summary: Vec<_> = mp
            .iter()
            .map(|s| {
                (
                    s.slot,
                    s.skill_id,
                    s.tech_id,
                    s.is_main,
                    s.weapon_indices.as_slice(),
                )
            })
            .collect();
        assert_eq!(
            mp_summary,
            vec![
                (0, 4_001, None, true, &[0][..]),
                (1, 4_003, Some(1_106), false, &[5, 6][..]),
                (2, 4_004, Some(1_107), false, &[1][..]),
                (3, 4_004, Some(1_107), false, &[2][..]),
                (4, 4_004, Some(1_107), false, &[3][..]),
                (5, 4_004, Some(1_107), false, &[4][..]),
            ]
        );

        let wraith = catalog.units["wraith"].resolve_skill_slots(&HashSet::from([110_181]));
        assert_eq!(wraith.len(), 8);
        assert!(wraith[..4].iter().all(|s| s.is_main && !s.joins_main_group));
        assert!(wraith[4..].iter().all(|s| !s.is_main && s.joins_main_group));
        assert_eq!(
            wraith
                .iter()
                .map(|s| (s.slot, s.weapon_indices[0]))
                .collect::<Vec<_>>(),
            (0..8_i32)
                .map(|i| (u16::try_from(i).unwrap(), i))
                .collect::<Vec<_>>()
        );

        let mountain =
            catalog.units["mountain"].resolve_skill_slots(&HashSet::from([11_020_021, 11_020_022]));
        let mountain_summary: Vec<_> = mountain
            .iter()
            .map(|s| (s.slot, s.skill_id, s.weapon_indices.as_slice()))
            .collect();
        assert_eq!(
            mountain_summary,
            vec![
                (0, 2_002_001, &[3][..]),
                (1, 2_002_001, &[4][..]),
                (2, 2_002_001, &[5][..]),
                (3, 2_002_001, &[6][..]),
                (4, 2_002_002, &[0, 1][..]),
                (5, 2_002_003, &[2][..]),
            ]
        );
    }
}
