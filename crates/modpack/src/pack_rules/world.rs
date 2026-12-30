//! World constants and battlefield map specifications (`rules/world.json`, `rules/maps/*.json`).

use std::collections::BTreeMap;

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

// ============================================================================
// Maps (rules/maps/<map>.json)
// ============================================================================

/// Role of a named deployment region on a physical map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapRegionType {
    Main,
    Flank,
}

/// An axis-aligned deployment rectangle in world horizontal `(x, y)` metres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRegionSpec {
    #[serde(rename = "type")]
    pub kind: MapRegionType,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// Cardinal forward direction of a map slot in world `(x, y)` coordinates
/// (`+y` = north, `+x` = east).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotFacing {
    North,
    South,
    East,
    West,
}

impl SlotFacing {
    /// Converts a slot-local `(x, y)` point (`+y` forward, `+x` right) to world `(x, y)`
    /// with exact integer arithmetic.
    #[must_use]
    pub const fn local_to_world(self, x: i64, y: i64) -> (i64, i64) {
        match self {
            Self::North => (x, y),
            Self::South => (-x, -y),
            Self::East => (y, -x),
            Self::West => (-y, x),
        }
    }

    /// Converts a world `(x, y)` point into this slot's local `(x, y)` frame
    /// (`+y` forward, `+x` right) with exact integer arithmetic.
    #[must_use]
    pub const fn world_to_local(self, x: i64, y: i64) -> (i64, i64) {
        match self {
            Self::North => (x, y),
            Self::South => (-x, -y),
            Self::East => (-y, x),
            Self::West => (y, -x),
        }
    }

    /// Returns the world heading in millidegrees (`0` = north/`+z`, `90_000` = east/`+x`).
    #[must_use]
    pub const fn millidegrees(self) -> i64 {
        match self {
            Self::North => 0,
            Self::East => 90_000,
            Self::South => 180_000,
            Self::West => 270_000,
        }
    }

    /// Returns the opposite cardinal facing.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::South => Self::North,
            Self::East => Self::West,
            Self::West => Self::East,
        }
    }
}

/// A named map slot declaring its facing and referenced deployment regions.
///
/// Slots are player- and team-agnostic; game modes bind seats and teams to
/// slots. Multiple slots may reference shared region slugs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSlotSpec {
    pub facing: SlotFacing,
    pub regions: Vec<String>,
}

/// A unique map-owned structure instance (e.g. fixed tower) in world `(x, y)` metres.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapStructureSpec {
    #[serde(rename = "type")]
    pub structure_type: String,
    pub slot: String,
    pub x: i64,
    pub y: i64,
}

/// A destructible neutral crystal placed in world `(x, y)` whole metres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapCrystalSpec {
    pub x: i64,
    pub y: i64,
    pub radius: i64,
    pub collider_priority: i32,
    pub life: i64,
    pub strength: i32,
}

/// Physical battlefield map definition (`rules/maps/<map>.json`), after
/// optional single-layer template expansion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSpec {
    pub regions: BTreeMap<String, MapRegionSpec>,
    pub slots: BTreeMap<String, MapSlotSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub structures: BTreeMap<String, MapStructureSpec>,
    /// Explicit map-wide structure registration order (exact permutation of
    /// `structures` keys when present). Ensures native/combat ordering never
    /// depends on JSON key ordering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structure_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crystals: Vec<MapCrystalSpec>,
}

impl MapSpec {
    /// Returns map structure instances in deterministic registration order,
    /// using explicit `structure_order` when provided and otherwise falling
    /// back to `(slot.facing, x, y)` spatial order (never JSON key order).
    #[must_use]
    pub fn ordered_structures(&self) -> Vec<(&str, &MapStructureSpec)> {
        if !self.structure_order.is_empty() {
            return self
                .structure_order
                .iter()
                .filter_map(|id| {
                    self.structures
                        .get_key_value(id)
                        .map(|(k, v)| (k.as_str(), v))
                })
                .collect();
        }
        let mut entries: Vec<(&str, &MapStructureSpec)> = self
            .structures
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        entries.sort_by_key(|(_, placed)| {
            let facing = self
                .slots
                .get(&placed.slot)
                .map_or(SlotFacing::North, |s| s.facing);
            (facing, placed.x, placed.y)
        });
        entries
    }
}
