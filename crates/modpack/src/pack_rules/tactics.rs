//! Tactical cards, equipments, perks, battlefield tactics, and tower-hosted facility rules (`rules/entities/*/*.yaml`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    BuffSpec, Effect, PackRules, TerrainKind, TerrainSpec, UnitFilter, UnitSpec,
    decimal_to_q32_trunc, default_one_u32, is_false, is_one_u32, is_zero_f64, is_zero_i32,
    validate_finite_f64,
};

// ============================================================================
// Tactics (rules/entities/*/*.yaml and tower-hosted facilities)
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardEconomy {
    pub supply: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentEconomySpec {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<EquipmentEconomySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

/// When a [`GrantSpec`] triggers in match progression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GrantTiming {
    /// Fires when deployment `round` opens (`round >= 1`).
    Round(i32),
    /// Fires at the opening of every deployment round (`round >= 1`).
    EveryRound,
    /// Fires immediately when the owning specialist card or facility upgrade is
    /// acquired.
    OnAcquire,
}

/// What a [`GrantSpec`] awards when its [`GrantTiming`] triggers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GrantPayload {
    Unlock { unit: String },
    Unit { unit: String, level: u32 },
    Equipment { equipment: String, count: u32 },
    RandomEquipment { pool: Vec<String> },
    Tactic { tactic: String },
}

/// Maximum number of equipment copies allowed in a single [`GrantSpec`].
pub const MAX_GRANT_EQUIPMENT_COUNT: u32 = 64;

/// Strongly-typed timed grant shared by perks and facility upgrades.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GrantSpec {
    pub timing: GrantTiming,
    pub payload: GrantPayload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GrantOnEvent {
    Acquire,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantSpecWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    round: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    every_round: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on: Option<GrantOnEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unlock: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    equipment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    random_equipment: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tactic: Option<String>,
}

impl Serialize for GrantSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (round, every_round, on) = match self.timing {
            GrantTiming::Round(r) => (Some(r), None, None),
            GrantTiming::EveryRound => (None, Some(true), None),
            GrantTiming::OnAcquire => (None, None, Some(GrantOnEvent::Acquire)),
        };
        let mut wire = GrantSpecWire {
            round,
            every_round,
            on,
            unlock: None,
            unit: None,
            level: None,
            equipment: None,
            count: None,
            random_equipment: None,
            tactic: None,
        };
        match &self.payload {
            GrantPayload::Unlock { unit } => wire.unlock = Some(unit.clone()),
            GrantPayload::Unit { unit, level } => {
                wire.unit = Some(unit.clone());
                if *level != 1 {
                    wire.level = Some(*level);
                }
            }
            GrantPayload::Equipment { equipment, count } => {
                wire.equipment = Some(equipment.clone());
                if *count != 1 {
                    wire.count = Some(*count);
                }
            }
            GrantPayload::RandomEquipment { pool } => wire.random_equipment = Some(pool.clone()),
            GrantPayload::Tactic { tactic } => wire.tactic = Some(tactic.clone()),
        }
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for GrantSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = GrantSpecWire::deserialize(deserializer)?;
        if wire.every_round == Some(false) {
            return Err(serde::de::Error::custom(
                "grant `every_round` must be `true` when specified",
            ));
        }
        let timing_count = usize::from(wire.round.is_some())
            + usize::from(wire.every_round.is_some())
            + usize::from(wire.on.is_some());
        if timing_count == 0 {
            return Err(serde::de::Error::custom(
                "grant must declare exactly one timing (`round`, `every_round: true`, or `on: \"acquire\"`)",
            ));
        }
        if timing_count > 1 {
            return Err(serde::de::Error::custom(
                "grant declares conflicting timing fields (`round`, `every_round`, `on` are mutually exclusive)",
            ));
        }
        let timing = if let Some(r) = wire.round {
            if r < 1 {
                return Err(serde::de::Error::custom(format!(
                    "grant `round` must be >= 1, got {r}"
                )));
            }
            GrantTiming::Round(r)
        } else if wire.every_round == Some(true) {
            GrantTiming::EveryRound
        } else {
            GrantTiming::OnAcquire
        };

        let payload_count = usize::from(wire.unlock.is_some())
            + usize::from(wire.unit.is_some())
            + usize::from(wire.equipment.is_some())
            + usize::from(wire.random_equipment.is_some())
            + usize::from(wire.tactic.is_some());
        if payload_count == 0 {
            return Err(serde::de::Error::custom(
                "grant must declare exactly one reward (`unlock`, `unit`, `equipment`, `random_equipment`, or `tactic`)",
            ));
        }
        if payload_count > 1 {
            return Err(serde::de::Error::custom(
                "grant declares multiple rewards (`unlock`, `unit`, `equipment`, `random_equipment`, `tactic` are mutually exclusive)",
            ));
        }
        if wire.level.is_some() && wire.unit.is_none() {
            return Err(serde::de::Error::custom(
                "grant field `level` is only valid with `unit`",
            ));
        }
        if wire.count.is_some() && wire.equipment.is_none() {
            return Err(serde::de::Error::custom(
                "grant field `count` is only valid with `equipment`",
            ));
        }

        let payload = if let Some(unit) = wire.unlock {
            GrantPayload::Unlock { unit }
        } else if let Some(unit) = wire.unit {
            let level = wire.level.unwrap_or(1);
            if level == 0 {
                return Err(serde::de::Error::custom("grant `unit` level must be >= 1"));
            }
            GrantPayload::Unit { unit, level }
        } else if let Some(equipment) = wire.equipment {
            let count = wire.count.unwrap_or(1);
            if count == 0 || count > MAX_GRANT_EQUIPMENT_COUNT {
                return Err(serde::de::Error::custom(format!(
                    "grant `equipment` count must be in 1..={MAX_GRANT_EQUIPMENT_COUNT}, got {count}"
                )));
            }
            GrantPayload::Equipment { equipment, count }
        } else if let Some(pool) = wire.random_equipment {
            if pool.is_empty() {
                return Err(serde::de::Error::custom(
                    "grant `random_equipment` pool must not be empty",
                ));
            }
            GrantPayload::RandomEquipment { pool }
        } else if let Some(tactic) = wire.tactic {
            GrantPayload::Tactic { tactic }
        } else {
            unreachable!("payload_count == 1 guaranteed above")
        };

        Ok(Self { timing, payload })
    }
}

impl GrantSpec {
    /// Validates cross-table entity references, numeric bounds, and standard
    /// executor support for this grant.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(
        &self,
        rules: &PackRules,
        who: &str,
        allow_on_acquire: bool,
    ) -> Result<(), String> {
        match self.timing {
            GrantTiming::Round(r) if r < 1 => {
                return Err(format!("{who}: grant round must be >= 1, got {r}"));
            }
            GrantTiming::OnAcquire if !allow_on_acquire => {
                return Err(format!(
                    "{who}: `on: \"acquire\"` grants are not supported on opening specialists (use `round: 1`)"
                ));
            }
            GrantTiming::OnAcquire
                if matches!(self.payload, GrantPayload::RandomEquipment { .. }) =>
            {
                return Err(format!(
                    "{who}: `on: \"acquire\"` with `random_equipment` is not supported by the standard executor"
                ));
            }
            GrantTiming::EveryRound if matches!(self.payload, GrantPayload::Unlock { .. }) => {
                return Err(format!(
                    "{who}: `every_round: true` with `unlock` is not supported by the standard executor"
                ));
            }
            _ => {}
        }

        match &self.payload {
            GrantPayload::Unlock { unit } => {
                let Some(spec) = rules.units.get(unit) else {
                    return Err(format!(
                        "{who}: grant unlock references unknown unit {unit:?}"
                    ));
                };
                if !spec.deployable {
                    return Err(format!(
                        "{who}: grant unlock references non-deployable unit {unit:?}"
                    ));
                }
                if spec.price.is_none() {
                    return Err(format!(
                        "{who}: grant unlock references unpriced unit {unit:?}"
                    ));
                }
            }
            GrantPayload::Unit { unit, level } => {
                let Some(spec) = rules.units.get(unit) else {
                    return Err(format!(
                        "{who}: grant unit references unknown unit {unit:?}"
                    ));
                };
                if !spec.deployable {
                    return Err(format!(
                        "{who}: grant unit references non-deployable unit {unit:?}"
                    ));
                }
                if *level == 0 || *level > spec.max_level {
                    return Err(format!(
                        "{who}: grant unit {unit:?} level {level} is out of 1..={} range",
                        spec.max_level
                    ));
                }
            }
            GrantPayload::Equipment { equipment, count } => {
                if !rules.equipments.contains_key(equipment) {
                    return Err(format!(
                        "{who}: grant equipment references unknown equipment {equipment:?}"
                    ));
                }
                if *count == 0 || *count > MAX_GRANT_EQUIPMENT_COUNT {
                    return Err(format!(
                        "{who}: grant equipment count must be in 1..={MAX_GRANT_EQUIPMENT_COUNT}, got {count}"
                    ));
                }
            }
            GrantPayload::RandomEquipment { pool } => {
                if pool.is_empty() {
                    return Err(format!(
                        "{who}: grant random_equipment pool must not be empty"
                    ));
                }
                for equip in pool {
                    if !rules.equipments.contains_key(equip) {
                        return Err(format!(
                            "{who}: grant random_equipment references unknown equipment {equip:?}"
                        ));
                    }
                }
            }
            GrantPayload::Tactic { tactic } => {
                if !rules.tactics.contains_key(tactic) {
                    return Err(format!(
                        "{who}: grant tactic references unknown tactic {tactic:?}"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Economic modifiers shared by perks and unit variants.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerkEconomySpec {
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
}

/// Global opening specialist or ordinary reinforcement perk (`rules/entities/perks/<id>.yaml`).
///
/// Must declare exactly one of `core_hp_delta` (opening specialist) or `supply`
/// (ordinary reinforcement card); explicit `0` is valid for either field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerkSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_hp_delta: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<PerkEconomySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<GrantSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl PerkSpec {
    /// Whether this perk represents an opening specialist (`core_hp_delta` present).
    #[must_use]
    pub const fn is_opening(&self) -> bool {
        self.core_hp_delta.is_some()
    }

    /// Whether this perk is eligible as an ordinary reinforcement card (`supply` present).
    #[must_use]
    pub const fn is_ordinary_card(&self) -> bool {
        self.supply.is_some()
    }

    /// Whether this perk participates in combat simulation (carries combat
    /// effects or is explicitly deferred).
    #[must_use]
    pub fn has_combat_presence(&self) -> bool {
        self.deferred || self.effects.iter().any(Effect::has_combat_presence)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TacticCooldownSpec {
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
pub enum TacticEffectSpec {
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

fn validate_terrain_power_radius(
    who: &str,
    deployment: Option<&BattleSkillDeploymentSpec>,
) -> Result<f64, String> {
    let Some(dep) = deployment else {
        return Ok(1.0);
    };
    let metres = dep.shape.sub_radius_metres();
    let narrowed = i32::try_from(metres)
        .map_err(|_| format!("{who}: terrain radius {metres} out of i32 range"))?;
    Ok(f64::from(narrowed))
}

#[allow(clippy::too_many_arguments)]
fn validate_terrain_power(
    who: &str,
    deployment: Option<&BattleSkillDeploymentSpec>,
    kind: TerrainKind,
    count: u32,
    rounds: u32,
    start_time: f64,
    move_speed: f64,
    move_time: f64,
    interval: f64,
    life_time: f64,
    fire_life_time: f64,
    buff: Option<&BuffSpec>,
) -> Result<TerrainSpec, String> {
    if count == 0 || count > MAX_POWER_SUB_EFFECT_COUNT {
        return Err(format!(
            "{who}: terrain count must be in 1..={MAX_POWER_SUB_EFFECT_COUNT}"
        ));
    }
    validate_power_clock(who, "start_time", start_time)?;
    validate_power_clock(who, "move_speed", move_speed)?;
    validate_power_clock(who, "move_time", move_time)?;
    validate_power_clock(who, "interval", interval)?;
    validate_power_clock(who, "life_time", life_time)?;
    validate_power_clock(who, "fire_life_time", fire_life_time)?;
    let is_line = matches!(
        deployment.map(|d| d.shape),
        Some(BattleSkillShapeSpec::Line { .. })
    );
    let max_rounds = if kind == TerrainKind::Oil && is_line {
        2
    } else {
        1
    };
    if rounds == 0 {
        return Err(format!("{who}: terrain rounds must be >= 1"));
    }
    if rounds > max_rounds {
        return Err(if kind == TerrainKind::Oil && !is_line {
            format!("{who}: cross-round oil terrain requires line deployment (rounds {rounds} > 1)")
        } else if kind == TerrainKind::Oil {
            format!("{who}: oil terrain rounds must be 1 or 2, got {rounds}")
        } else {
            format!("{who}: terrain kind {kind:?} does not support rounds > 1 (got {rounds})")
        });
    }
    let radius = validate_terrain_power_radius(who, deployment)?;
    let life_time_opt = (life_time > 0.0).then_some(life_time);
    let fire_life_time_opt = if kind == TerrainKind::Oil || fire_life_time > 0.0 {
        Some(fire_life_time)
    } else {
        None
    };
    TerrainSpec::validate_and_compile(
        who,
        kind,
        radius,
        life_time_opt,
        fire_life_time_opt,
        rounds,
        max_rounds,
        0.0,
        buff,
    )
}

impl TacticEffectSpec {
    pub(super) fn validate(
        &self,
        units: &BTreeMap<String, UnitSpec>,
        deployment: Option<&BattleSkillDeploymentSpec>,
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
                let _ = validate_terrain_power(
                    who,
                    deployment,
                    *kind,
                    *count,
                    *rounds,
                    *start_time,
                    *move_speed,
                    *move_time,
                    *interval,
                    *life_time,
                    *fire_life_time,
                    buff.as_ref(),
                )?;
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
pub struct TacticSpec {
    pub cooldown: TacticCooldownSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment: Option<BattleSkillDeploymentSpec>,
    pub effect: TacticEffectSpec,
}

impl TacticSpec {
    /// Whether this power creates a standing battlefield shield that can
    /// persist across rounds.
    #[must_use]
    pub const fn is_standing_shield(&self) -> bool {
        matches!(self.effect, TacticEffectSpec::Shield { .. })
    }

    /// Whether this power creates oil terrain (single-round or cross-round).
    #[must_use]
    pub const fn is_oil_terrain(&self) -> bool {
        matches!(
            self.effect,
            TacticEffectSpec::Terrain {
                kind: TerrainKind::Oil,
                ..
            }
        )
    }

    /// Whether this power creates recoverable cross-round standing oil
    /// (`line` deployment, `oil` terrain, `rounds == 2`).
    #[must_use]
    pub const fn is_recoverable_standing_oil(&self) -> bool {
        matches!(
            (&self.deployment, &self.effect),
            (
                Some(BattleSkillDeploymentSpec {
                    shape: BattleSkillShapeSpec::Line { .. },
                    ..
                }),
                TacticEffectSpec::Terrain {
                    kind: TerrainKind::Oil,
                    rounds: 2,
                    ..
                }
            )
        )
    }

    /// Compiles and validates this power's terrain payload as a shared
    /// [`TerrainSpec`] when `self.effect` is [`TacticEffectSpec::Terrain`].
    ///
    /// # Errors
    ///
    /// Returns an error if the power's deployment or terrain parameters fail
    /// validation.
    pub fn terrain_spec(&self, who: &str) -> Result<Option<TerrainSpec>, String> {
        let TacticEffectSpec::Terrain {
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
        } = &self.effect
        else {
            return Ok(None);
        };
        let dep = self
            .deployment
            .as_ref()
            .ok_or_else(|| format!("{who}: terrain power requires `deployment`"))?;
        dep.validate(who)?;
        validate_terrain_power(
            who,
            Some(dep),
            *kind,
            *count,
            *rounds,
            *start_time,
            *move_speed,
            *move_time,
            *interval,
            *life_time,
            *fire_life_time,
            buff.as_ref(),
        )
        .map(Some)
    }

    /// Validates deployment geometry and effect invariants together.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, units: &BTreeMap<String, UnitSpec>, who: &str) -> Result<(), String> {
        if !matches!(self.effect, TacticEffectSpec::DeploymentAction { .. })
            && self.deployment.is_none()
        {
            return Err(format!(
                "{who}: requires `deployment` for non-deployment_action effect"
            ));
        }
        if let Some(deployment) = &self.deployment {
            deployment.validate(who)?;
        }
        self.effect.validate(units, self.deployment.as_ref(), who)
    }
}

/// Round-scoped economic effects carried by a tower-hosted facility action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityActionEconomySpec {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_buy_count: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub granted: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub owed: i32,
}

impl FacilityActionEconomySpec {
    /// Returns whether every economic delta is zero (redundant empty block).
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.shop_buy_count == 0 && self.shop_unit_level == 0 && self.granted == 0 && self.owed == 0
    }
}

/// Round-scoped action hosted on a tower structure (`structures.<tower>.actions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityActionSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<FacilityActionEconomySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl FacilityActionSpec {
    /// Combat visibility is derived directly from non-empty `effects`.
    #[must_use]
    pub fn is_fight_visible(&self) -> bool {
        !self.effects.is_empty()
    }

    #[must_use]
    pub const fn shop_buy_count(&self) -> i32 {
        match self.economy {
            Some(econ) => econ.shop_buy_count,
            None => 0,
        }
    }

    #[must_use]
    pub const fn shop_unit_level(&self) -> i32 {
        match self.economy {
            Some(econ) => econ.shop_unit_level,
            None => 0,
        }
    }

    #[must_use]
    pub const fn granted(&self) -> i32 {
        match self.economy {
            Some(econ) => econ.granted,
            None => 0,
        }
    }

    #[must_use]
    pub const fn owed(&self) -> i32 {
        match self.economy {
            Some(econ) => econ.owed,
            None => 0,
        }
    }
}

/// Permanent facility upgrade hosted on a tower structure (`structures.<tower>.upgrades`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityUpgradeSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<GrantSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl FacilityUpgradeSpec {
    /// Whether this upgrade grants an implicit combat modifier/officer via `effects`.
    #[must_use]
    pub fn grants_chain_officer(&self) -> bool {
        !self.effects.is_empty()
    }

    /// Iterates every tactic slug awarded on acquire by `grants`.
    pub fn granted_tactics(&self) -> impl Iterator<Item = &str> {
        self.grants.iter().filter_map(|grant| match &grant.payload {
            GrantPayload::Tactic { tactic } if grant.timing == GrantTiming::OnAcquire => {
                Some(tactic.as_str())
            }
            _ => None,
        })
    }
}
