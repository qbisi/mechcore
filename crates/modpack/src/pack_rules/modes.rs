//! Game mode economy, opening, and reinforcement pool schemas (`modes/*/*.yaml`).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, de};

use crate::types::{Position, RoundSupply};

use super::{is_false, is_zero_i32};

/// Deserializes a `BTreeMap<i32, V>` while rejecting non-canonical decimal keys
/// (such as `"02"`, `"+2"`, `"-0"`, whitespace-padded strings, or out-of-range
/// integers) and duplicate parsed keys (L1-C 3).
fn deserialize_canonical_i32_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<i32, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct CanonicalI32MapVisitor<V>(std::marker::PhantomData<V>);

    impl<'de, V: Deserialize<'de>> de::Visitor<'de> for CanonicalI32MapVisitor<V> {
        type Value = BTreeMap<i32, V>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map keyed by canonical base-10 i32 integers")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: de::MapAccess<'de>,
        {
            let mut out = BTreeMap::new();
            while let Some((raw_key, value)) = map.next_entry::<String, V>()? {
                let parsed = raw_key.parse::<i32>().map_err(|_| {
                    de::Error::custom(format!("invalid or overflowing i32 map key {raw_key:?}"))
                })?;
                if parsed.to_string() != raw_key {
                    return Err(de::Error::custom(format!(
                        "non-canonical integer map key {raw_key:?} (expected {:?})",
                        parsed.to_string()
                    )));
                }
                if out.insert(parsed, value).is_some() {
                    return Err(de::Error::custom(format!(
                        "duplicate integer map key {raw_key:?}"
                    )));
                }
            }
            Ok(out)
        }
    }

    deserializer.deserialize_map(CanonicalI32MapVisitor(std::marker::PhantomData))
}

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

/// Explicit mode whitelist entry for an opening specialist perk.
///
/// Leaving `core_hp_delta` omitted inherits the perk entity's default
/// `core_hp_delta`; setting it overrides the mode's opening core HP delta.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningSpecialistSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_hp_delta: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningModeSpec {
    pub default_scenario: String,
    pub starters: BTreeMap<String, StarterSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub specialists: BTreeMap<String, OpeningSpecialistSpec>,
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

/// Optional per-card dynamic reinforcement policy overrides kept until
/// Starlark ordinary pool policy takes over.
///
/// Card membership and derived tier (`1..=4`) are auto-discovered from static
/// entity definitions (`supply` / `card.supply`); cards with default
/// repeatability and no round window or dynamic condition need no entry here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementCardSpec {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub earliest: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub latest: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeated: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent_units: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_share: Option<SupplyShareSpec>,
}

impl ReinforcementCardSpec {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.earliest == 0
            && self.latest == 0
            && self.repeated.is_none()
            && self.absent_units.is_empty()
            && self.supply_share.is_none()
    }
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cards: BTreeMap<String, ReinforcementCardSpec>,
    pub unit_cards: Vec<UnitCardSpec>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_canonical_i32_map"
    )]
    pub unit_decline_supply: BTreeMap<i32, i32>,
    pub pools: BTreeMap<String, UnitPoolSpec>,
    #[serde(deserialize_with = "deserialize_canonical_i32_map")]
    pub weights: BTreeMap<i32, [i32; 4]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prevented: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_cost_overrides: BTreeMap<String, UnitCostSpec>,
}
