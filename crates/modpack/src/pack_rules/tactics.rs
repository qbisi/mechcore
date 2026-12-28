//! Tactical cards, equipments, specialists, battlefield powers, and facility rules (`rules/tactics/*.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    BuffSpec, Effect, TerrainKind, UnitFilter, UnitSpec, decimal_to_q32_trunc, default_one_u32,
    is_false, is_one_u32, is_zero_f64, is_zero_i32, validate_finite_f64,
};

// ============================================================================
// Tactics (rules/tactics/*.json)
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardEconomy {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialistOpeningUnitSpec {
    pub unit: String,
    pub level: i32,
    pub unlock_round: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialistEconomySpec {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub first_round_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_buy_count: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub equipment_slots: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unit_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub technology_supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub random_equipment: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_round: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub powers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_unit: Option<SpecialistOpeningUnitSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialistSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_core_hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<SpecialistEconomySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerCooldownSpec {
    pub initial: i32,
    pub spent: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentActionKind {
    Recovery,
    Redeploy,
    Training,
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
    Line { width: i64, length: i64 },
    Path { width: i64, max_segment: i64 },
}

impl BattleSkillShapeSpec {
    /// Primary outer radius or line length in whole metres.
    #[must_use]
    pub const fn outer_span_metres(self) -> i64 {
        match self {
            Self::Circle { radius } => radius,
            Self::RandomCircle { outer_radius, .. } => outer_radius,
            Self::Line { length, .. } => length,
            Self::Path { width, .. } => width,
        }
    }

    /// Individual sub-effect radius (or line/path half-width) in whole metres.
    #[must_use]
    pub const fn sub_radius_metres(self) -> i64 {
        match self {
            Self::Circle { radius } | Self::RandomCircle { radius, .. } => radius,
            Self::Line { width, .. } | Self::Path { width, .. } => width,
        }
    }

    /// Whether this shape scatters sub-effects randomly inside an outer circle.
    #[must_use]
    pub const fn is_random_circle(self) -> bool {
        matches!(self, Self::RandomCircle { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BattleSkillMapRuleSpec {
    Overlap,
    Center,
    Contained,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case", deny_unknown_fields)]
pub enum PowerEffectSpec {
    Damage {
        damage: i64,
        count: u32,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        interval: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        crosses_shields: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        direct_hit: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    Terrain {
        kind: TerrainKind,
        count: u32,
        #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
        rounds: u32,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        interval: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        life_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        fire_life_time: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    Support {
        unit: String,
        max_count: u32,
        per_time: u32,
        appear: String,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        create_interval: f64,
    },
    Buff {
        #[serde(default, skip_serializing_if = "is_zero_i64")]
        shield_damage: i64,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        buff: BuffSpec,
    },
    Shield {
        energy: i64,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
    },
    Waypoint,
    DeploymentAction {
        action: DeploymentActionKind,
    },
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

/// Maximum number of sub-effects allowed for a single battlefield power.
pub const MAX_POWER_SUB_EFFECT_COUNT: u32 = 1024;

impl BattleSkillDeploymentSpec {
    pub(super) fn validate(&self, who: &str) -> Result<(), String> {
        if self.positions == 0 {
            return Err(format!("{who}: deployment.positions must be > 0"));
        }
        match self.shape {
            BattleSkillShapeSpec::Circle { radius } => {
                if radius <= 0 {
                    return Err(format!("{who}: deployment circle radius must be > 0"));
                }
            }
            BattleSkillShapeSpec::RandomCircle {
                outer_radius,
                radius,
            } => {
                if radius <= 0 || outer_radius <= radius {
                    return Err(format!(
                        "{who}: deployment random_circle requires 0 < radius < outer_radius"
                    ));
                }
            }
            BattleSkillShapeSpec::Line { width, length } => {
                if width <= 0 || length <= 0 {
                    return Err(format!(
                        "{who}: deployment line width and length must be > 0"
                    ));
                }
            }
            BattleSkillShapeSpec::Path { width, max_segment } => {
                if width <= 0 || max_segment <= 0 {
                    return Err(format!(
                        "{who}: deployment path width and max_segment must be > 0"
                    ));
                }
            }
        }
        if let Some(radius) = self.tower_exclusion_radius
            && radius < 0
        {
            return Err(format!(
                "{who}: deployment.tower_exclusion_radius must be >= 0"
            ));
        }
        Ok(())
    }
}

fn validate_power_clock(who: &str, field: &str, v: f64) -> Result<(), String> {
    validate_finite_f64(field, v).map_err(|e| format!("{who}: {e}"))?;
    if v < 0.0 {
        return Err(format!("{who}: {field} must be >= 0"));
    }
    decimal_to_q32_trunc(v).map_err(|e| format!("{who}.{field}: {e}"))?;
    Ok(())
}

impl PowerEffectSpec {
    pub(super) fn validate(
        &self,
        units: &BTreeMap<String, UnitSpec>,
        who: &str,
    ) -> Result<(), String> {
        match self {
            Self::Damage {
                damage,
                count,
                start_time,
                move_speed,
                move_time,
                interval,
                buff,
                ..
            } => {
                if *damage <= 0 || i32::try_from(*damage).is_err() {
                    return Err(format!("{who}: damage must be in 1..=i32::MAX"));
                }
                if *count == 0 || *count > MAX_POWER_SUB_EFFECT_COUNT {
                    return Err(format!(
                        "{who}: count must be in 1..={MAX_POWER_SUB_EFFECT_COUNT}"
                    ));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
                validate_power_clock(who, "interval", *interval)?;
                if let Some(b) = buff {
                    b.validate(who)?;
                }
            }
            Self::Buff {
                shield_damage,
                start_time,
                move_speed,
                move_time,
                buff,
            } => {
                if *shield_damage < 0 || i32::try_from(*shield_damage).is_err() {
                    return Err(format!("{who}: shield_damage must be in 0..=i32::MAX"));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
                buff.validate(who)?;
            }
            Self::Shield {
                energy,
                start_time,
                move_speed,
                move_time,
            } => {
                if *energy <= 0 || i32::try_from(*energy).is_err() {
                    return Err(format!("{who}: shield energy must be in 1..=i32::MAX"));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
            }
            Self::Terrain {
                kind,
                count,
                rounds,
                start_time,
                move_speed,
                move_time,
                interval,
                life_time,
                fire_life_time,
                buff,
            } => {
                if *count == 0 || *count > MAX_POWER_SUB_EFFECT_COUNT {
                    return Err(format!(
                        "{who}: terrain count must be in 1..={MAX_POWER_SUB_EFFECT_COUNT}"
                    ));
                }
                if *rounds == 0 {
                    return Err(format!("{who}: terrain rounds must be >= 1"));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
                validate_power_clock(who, "interval", *interval)?;
                validate_power_clock(who, "life_time", *life_time)?;
                validate_power_clock(who, "fire_life_time", *fire_life_time)?;
                if *kind == TerrainKind::Oil && decimal_to_q32_trunc(*fire_life_time)? == 0 {
                    return Err(format!("{who}: oil fire_life_time must quantize to > 0"));
                }
                if let Some(b) = buff {
                    b.validate(who)?;
                }
            }
            Self::Support { unit, .. } if !units.contains_key(unit) => {
                return Err(format!(
                    "{who}: support power references unknown unit {unit:?}"
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerSpec {
    pub cooldown: PowerCooldownSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment: Option<BattleSkillDeploymentSpec>,
    pub effect: PowerEffectSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityActionSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fight_visible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mass_recruit: bool,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub granted: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub owed: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityUpgradeSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants_power: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl FacilityUpgradeSpec {
    /// Whether this upgrade is a chain upgrade granting an implicit officer.
    #[must_use]
    pub fn grants_chain_officer(&self) -> bool {
        self.grants_power.is_none() && !self.effects.is_empty()
    }
}
