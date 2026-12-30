//! Game mode economy, opening, and reinforcement pool schemas (`modes/*/*.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::types::{Position, RoundSupply};

use super::{is_false, is_zero_i32};

// ============================================================================
// Modes (modes/<mode>/{economy,opening,reinforcements}.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeEntry {
    pub driver: ModeDriver,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeDriver {
    Standard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeRulesSpec {
    pub mode: ModeEntry,
    pub economy: EconomyModeSpec,
    pub opening: OpeningModeSpec,
    pub reinforcements: ReinforcementModeSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EconomyModeSpec {
    pub technology_repeat_step: i32,
    pub reinforce_decline: i32,
    pub round_supply: RoundSupply,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StarterSpec {
    pub units: Vec<String>,
    pub core_hp_delta: i32,
}

/// Shared default values inherited by [`ScenarioSpec`] entries that omit them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioDefaultsSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<[String; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structure_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centers: Option<[Position; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub core_hp: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_round: Option<i32>,
}

impl ScenarioDefaultsSpec {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_none()
            && self.structure_groups.is_empty()
            && self.centers.is_none()
            && self.core_hp.is_empty()
            && self.max_round.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSpec {
    pub map: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<[String; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_groups: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centers: Option<[Position; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_hp: Option<Vec<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_round: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningStructureSpec {
    pub structure: String,
    pub position: Position,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningModeSpec {
    pub default_scenario: String,
    pub starters: BTreeMap<String, StarterSpec>,
    pub specialist_groups: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "ScenarioDefaultsSpec::is_empty")]
    pub scenario_defaults: ScenarioDefaultsSpec,
    pub scenarios: BTreeMap<String, ScenarioSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub opening_structures: BTreeMap<String, Vec<OpeningStructureSpec>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupplyShareSpec {
    pub low: i32,
    pub high: i32,
    pub units: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementCardSpec {
    pub level: i32,
    pub earliest: i32,
    pub latest: i32,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent_units: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_share: Option<SupplyShareSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitCardSpec {
    pub slug: String,
    pub unit: String,
    pub squads: i32,
    pub level: i32,
    pub from_round: i32,
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitPoolSpec {
    pub rounds: Vec<i32>,
    /// Optional per-pool decline supply overrides aligned with `rounds`;
    /// when omitted, looked up from `ReinforcementModeSpec::unit_decline_supply`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decline_supply: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitCostSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock: i32,
    pub upgrade: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub tech_step: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub tech_cap: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementModeSpec {
    pub ordinary_count: usize,
    pub unit_count: usize,
    pub cards: BTreeMap<String, ReinforcementCardSpec>,
    pub unit_cards: Vec<UnitCardSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_decline_supply: BTreeMap<i32, i32>,
    pub pools: BTreeMap<String, UnitPoolSpec>,
    pub weights: BTreeMap<i32, [i32; 4]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prevented: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_cost_overrides: BTreeMap<String, UnitCostSpec>,
}
