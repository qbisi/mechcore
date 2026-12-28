//! Shared pure value types referenced across `ModPack` rules, documents,
//! and combat simulation.

use serde::{Deserialize, Serialize};

/// 2D integer-metre coordinate in side-local or map-local layout space.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

/// The income a round hands out, shared across versus maps in a game mode.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoundSupply {
    pub first: i32,
    pub increase: i32,
    pub max: i32,
}

/// Unit size class matched by small, medium, or huge target filters.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnitSize {
    Small,
    Medium,
    Huge,
}

/// Unit attributes read by target-filter evaluation.
#[derive(Debug, Clone, Copy)]
pub struct Category<'a> {
    pub type_name: &'a str,
    /// Whether the unit's main attack is melee.
    pub melee: bool,
    /// Whether the unit is currently in the ground domain.
    pub ground: bool,
    pub size: UnitSize,
}
