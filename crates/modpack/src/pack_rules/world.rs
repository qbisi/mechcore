//! World constants and battlefield map specifications (`rules/world.json`, `rules/maps/*.json`).

use serde::{Deserialize, Serialize};

// ============================================================================
// World Spec (rules/world.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldSpec {
    pub tick_rate: u32,
    pub max_fight_ticks: u32,
    pub default_research_limit: usize,
    pub super_deployment: SuperDeploymentSpec,
    pub core_score_rates: CoreScoreRatesSpec,
    pub ground_fire: GroundFireSpec,
    pub experience: ExperienceSpec,
    pub tower_slots: Vec<String>,
    pub tower_levels: Vec<TowerLevelSpec>,
    pub tower_destroyed_buff: TowerDestroyedBuffSpec,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub territories: Vec<PlayerTerritorySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub towers: Vec<MapTowerPlacement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuperDeploymentSpec {
    pub travel_time: f64,
    pub life_rate: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreScoreRatesSpec {
    pub support: f64,
    pub rebirth: f64,
    pub team_changed: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundFireSpec {
    pub damage: i64,
    pub interval: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperienceSpec {
    pub assist_kill_exp_rate: f64,
    pub assist_exp_range: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerLevelSpec {
    pub life: i64,
    pub loss_buff: String,
    pub duration: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerDestroyedBuffSpec {
    pub divide: i32,
    pub additive: bool,
    pub affects_structures: bool,
    pub move_speed_rate: f64,
    pub damage_rate: f64,
    pub amplify_damage_rate: f64,
}

// ============================================================================
// Maps (rules/maps/<map>.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRegionSpec {
    pub id: i32,
    pub x_min: i64,
    pub y_min: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerTerritorySpec {
    pub main_region: i32,
    pub regions: Vec<MapRegionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapTowerPlacement {
    pub team: u32,
    pub structure: String,
    pub x: i64,
    pub z: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapCrystalSpec {
    pub x: i64,
    pub z: i64,
    pub radius: i64,
    pub collider_priority: i32,
    pub life: i64,
    pub strength: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub territories: Option<Vec<PlayerTerritorySpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub towers: Option<Vec<MapTowerPlacement>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crystals: Vec<MapCrystalSpec>,
}
