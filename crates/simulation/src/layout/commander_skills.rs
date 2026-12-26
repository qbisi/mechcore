//! Battle skill effects compiled from a layout and the active [`BuildCatalog`].
//!
//! Translates each side's released battle skills and standing terrain/shield
//! placements into scheduled sub-effects, terrains, summons, shields, and
//! waypoint paths.

pub(crate) use mechcore_document::build_catalog::TerrainKind;
use mechcore_document::build_catalog::{
    BuildCatalog, CommanderSkillEffectSpec, GroundFireConstants as GroundFire,
    SkillBuffRow as BuffRow,
};
use mechcore_document::fixed::{LOGIC_DELTA_RAW, q32_mul};
use mechcore_document::skill_effects::{skill_lands_on, skill_schedule_landings, skill_ticks};
use mechcore_document::{BattleSkill, OilArea};

use super::contraptions::{ShieldKind, ShieldPlacement};
use crate::{
    Error, Result,
    rules::{BuffSpec, SPACE_UNITS_PER_METER_SCALE as SPACE, UnitConfig, UnitConfigs},
};

/// A terrain skill's row: a line of sub-effects, each leaving a terrain
/// of its kind where it lands.
#[derive(Debug, Clone)]
pub(crate) struct TerrainSkillRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) layout_name: String,
    pub(crate) kind: TerrainKind,
    pub(crate) effect_range_type: i32,
    pub(crate) effect_type: i32,
    pub(crate) sub_effect_count: u32,
    /// The rounds it stands.
    pub(crate) effect_duration: i32,
    pub(crate) start_time: i64,
    pub(crate) sub_effect_range: i64,
    pub(crate) sub_effect_move_speed: i64,
    pub(crate) sub_effect_move_time: i64,
    pub(crate) sub_effect_default_height: i64,
    pub(crate) sub_effect_interval_time: i64,
    pub(crate) life_time: i64,
    pub(crate) fire_life_time: i64,
    pub(crate) attack_range_change_rate: i64,
    pub(crate) cross_advanced_shield: bool,
    pub(crate) buff: Option<BuffRow>,
}

/// Effect applied by a terrain area to units standing within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerrainEffect {
    /// Fog terrain: applies an attack-range rate to every ranged skill.
    Fog { attack_range_rate: i64 },
    /// Direct sand-fog terrain: applies an attack-range rate to every ranged
    /// skill and a remote-damage impairment rate to units inside.
    FogSand {
        attack_range_rate: i64,
        remote_damage_rate: i64,
    },
    /// Buff-backed sand-fog terrain: periodically applies its buff to units
    /// inside while applying a remote-damage rate in the unit overlay.
    FogSandBuff {
        buff: SkillBuff,
        period_ticks: i32,
        remote_damage_rate: i64,
    },
    /// Ground fire terrain: deals `damage` on entry and every `period_ticks`
    /// ticks thereafter.
    Fire { damage: i64, period_ticks: i32 },
    /// Buff terrain (oil or acid): applies `buff` on entry and refreshes it
    /// every `period_ticks` ticks while the unit stays inside.
    Buff { buff: SkillBuff, period_ticks: i32 },
}

/// Terrain spawned where a sub-effect lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TerrainSpec {
    pub(crate) kind: TerrainKind,
    /// Terrain radius in Q32.32 metres.
    pub(crate) radius_q32: i64,
    /// Lifetime in ticks, or `None` when the terrain does not expire by timer
    /// during the round.
    pub(crate) life_ticks: Option<i32>,
    /// Round persistence duration (ignored by fire terrain).
    pub(crate) rounds: i32,
    pub(crate) effect: TerrainEffect,
    /// Ignition parameters when a fire touches this terrain (oil only).
    pub(crate) burns: Option<Burning>,
}

/// Fire parameters produced when an oil terrain ignites: inherits the oil's
/// radius and round duration, burns for `life_ticks`, and deals standard
/// ground-fire `damage` every `period_ticks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Burning {
    pub(crate) life_ticks: i32,
    pub(crate) damage: i64,
    pub(crate) period_ticks: i32,
}

impl TerrainSpec {
    /// The fire this terrain turns to, when it is an oil.
    pub(crate) const fn burning(&self) -> Option<Self> {
        let Some(burning) = self.burns else {
            return None;
        };
        Some(Self {
            kind: TerrainKind::Fire,
            radius_q32: self.radius_q32,
            life_ticks: Some(burning.life_ticks),
            rounds: self.rounds,
            effect: TerrainEffect::Fire {
                damage: burning.damage,
                period_ticks: burning.period_ticks,
            },
            burns: None,
        })
    }
}

/// Unsupported battle skill entry retained so compilation fails closed with
/// its catalog kind name.
#[derive(Debug, Clone)]
struct OtherSkillRow {
    id: i32,
    name: String,
    kind: String,
}

/// Waypoint battle skill row specifying the path selection width.
#[derive(Debug, Clone)]
pub(crate) struct WaypointSkillRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) sub_effect_range: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct DamageSkillRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) effect_range_type: i32,
    pub(crate) effect_type: i32,
    pub(crate) sub_effect_damage: i64,
    pub(crate) sub_effect_buff_id: u32,
    pub(crate) start_time: i64,
    pub(crate) effect_range: i64,
    pub(crate) sub_effect_move_speed: i64,
    pub(crate) sub_effect_move_time: i64,
    pub(crate) sub_effect_default_height: i64,
    pub(crate) sub_effect_count: u32,
    pub(crate) sub_effect_range: i64,
    pub(crate) sub_effect_interval_time: i64,
    pub(crate) cross_advanced_shield: bool,
    pub(crate) direct_hit: bool,
    /// Optional buff definition referenced by `sub_effect_buff_id`.
    pub(crate) buff: Option<BuffRow>,
}

#[derive(Debug, Clone)]
pub(crate) struct ShieldSkillRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) effect_range_type: i32,
    pub(crate) effect_type: i32,
    pub(crate) energy: i64,
    pub(crate) start_time: i64,
    pub(crate) effect_range: i64,
    pub(crate) sub_effect_move_speed: i64,
    pub(crate) sub_effect_move_time: i64,
}

/// Standing oil terrain persisting from an earlier round: the line along which
/// it was deployed and which expanded segments remain active.
#[derive(Debug, Clone)]
pub(crate) struct StandingOil {
    pub(crate) layout_ordinal: u32,
    pub(crate) team: u32,
    pub(crate) name: String,
    pub(crate) spec: TerrainSpec,
    /// Control points of the deployment line, in Q32.32 world metres.
    pub(crate) from_q32: (i64, i64),
    pub(crate) to_q32: (i64, i64),
    /// Total number of sub-effect points expanded along the line.
    pub(crate) count: usize,
    /// Indices of remaining active points in order, each paired with remaining
    /// grid cell bitmasks in world orientation when clipped by a shield.
    pub(crate) points: Vec<(u32, Option<Vec<u32>>)>,
}

#[derive(Debug, Clone)]
pub(crate) struct SupportSkillRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) effect_range_type: i32,
    pub(crate) effect_type: i32,
    pub(crate) unit_type_id: u32,
    pub(crate) max_count: u32,
    pub(crate) create_count_per_time: u32,
    pub(crate) max_batch: u32,
    pub(crate) appear_type: i32,
    pub(crate) start_time: i64,
    pub(crate) effect_range: i64,
    pub(crate) sub_effect_move_speed: i64,
    pub(crate) sub_effect_move_time: i64,
    pub(crate) create_interval: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct BuffSkillRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) effect_range_type: i32,
    pub(crate) effect_type: i32,
    pub(crate) sub_effect_damage: i32,
    pub(crate) energy_shield_damage: i64,
    pub(crate) start_time: i64,
    pub(crate) effect_range: i64,
    pub(crate) sub_effect_move_speed: i64,
    pub(crate) sub_effect_move_time: i64,
    pub(crate) cross_advanced_shield: bool,
    pub(crate) buff: BuffRow,
}

/// One battle skill release scheduled for combat execution.
#[derive(Debug, Clone)]
pub(crate) struct SkillRelease {
    pub(crate) skill_id: u64,
    pub(crate) team: u32,
    /// Skill name used in diagnostic messages.
    pub(crate) name: String,
    /// Target position in space units (millimetres).
    pub(crate) x: i64,
    pub(crate) z: i64,
    /// Logic tick on which the final sub-effect lands (first tick is 1).
    pub(crate) lands_on: u64,
    /// Effect payload executed upon landing.
    pub(crate) effect: SkillEffect,
}

/// Effect executed when a battle skill sub-effect lands.
#[derive(Debug, Clone)]
pub(crate) enum SkillEffect {
    /// Spawns reinforcement units via a summon creator.
    Summon(Box<Summon>),
    /// Area strike applying damage and/or a buff over each sub-effect circle.
    Strike {
        /// Sub-effect circle radius in Q32.32 metres.
        range_q32: i64,
        damage: i64,
        /// When `true`, falling and landing sub-effects bypass energy shields.
        crosses_shields: bool,
        /// When `true`, deducts life directly instead of running normal hit
        /// mitigation.
        direct_hit: bool,
        /// Optional explicit shield damage override for buff-based strike
        /// skills. When `Some`, the sub-effect triggers shield-hit resolution
        /// even if `damage == 0`, adding positive values to shield damage.
        shield_damage: Option<i64>,
        /// When `true`, affects units of either side; when `false`, applies
        /// only its buff to friendly units.
        harmful: bool,
        /// Optional buff applied to reached units after damage resolution.
        buff: Option<SkillBuff>,
        /// Spatial distribution of sub-effects relative to the release point.
        scatter: Scatter,
        /// Scheduled sub-effects in activation order.
        sub_effects: Vec<SubEffect>,
    },
    /// Spawns a terrain area where each sub-effect lands.
    Terrain {
        spec: TerrainSpec,
        /// Whether a falling sub-effect passes through energy shields.
        crosses_shields: bool,
        scatter: Scatter,
        /// Scheduled sub-effects in activation order.
        sub_effects: Vec<SubEffect>,
    },
    /// Places a team energy shield where the release lands.
    Shield {
        /// Shield radius in Q32.32 metres.
        radius_q32: i64,
        energy: i64,
    },
    /// Waypoint path assigned at combat start to nearby friendly units.
    Path {
        /// Path control points in world space units (millimetres).
        points: Vec<(i64, i64)>,
        /// Selection radius around the first point and corridor width, in
        /// Q32.32 metres.
        width_q32: i64,
    },
}

/// Spatial placement rule for a battle skill's sub-effects around its release
/// position.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Scatter {
    /// Single sub-effect centred on the release point.
    Point,
    /// Sub-effects sampled uniformly within `radius_q32` (outer effect radius
    /// minus sub-effect radius) from the side's RNG stream at combat start.
    RandomCircle { radius_q32: i64 },
    /// Sub-effects spaced evenly from the release point to `to_q32` in Q32.32
    /// world metres.
    Line { to_q32: (i64, i64) },
}

/// One scheduled sub-effect: world impact coordinates (Q32.32 metres), landing
/// tick, and vertical descent parameters.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SubEffect {
    pub(crate) sub_index: u32,
    pub(crate) x_q32: i64,
    pub(crate) z_q32: i64,
    pub(crate) lands_on: u64,
    pub(crate) fall: Fall,
}

/// Vertical descent trajectory of a falling sub-effect: starting the tick
/// after activation it drops by `step_q32` per tick from `start_q32` down to
/// `floor_q32`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fall {
    /// First tick on which the sub-effect moves downward.
    pub(crate) first_move_on: u64,
    /// Starting and landing heights in Q32.32 metres.
    pub(crate) start_q32: i64,
    pub(crate) floor_q32: i64,
    /// Vertical descent per logic tick in Q32.32 metres.
    pub(crate) step_q32: i64,
    /// Whether the sub-effect has non-zero fall speed; stationary sub-effects
    /// complete in place without descending or intersecting shields mid-air.
    pub(crate) moves: bool,
}

impl Fall {
    /// Height above ground on `tick` in Q32.32 metres, or `None` before
    /// descent begins or for stationary sub-effects.
    pub(crate) fn height_on(&self, tick: u64) -> Option<i64> {
        if !self.moves {
            return None;
        }
        let moves = i64::try_from(tick.checked_sub(self.first_move_on)? + 1).ok()?;
        Some(
            self.start_q32
                .saturating_sub(self.step_q32.saturating_mul(moves))
                .max(self.floor_q32),
        )
    }
}

/// Unit-summoning payload for a support battle skill.
#[derive(Debug, Clone)]
pub(crate) struct Summon {
    /// Unit specification for summoned units.
    pub(crate) rules: UnitConfig,
    /// Total number of units summoned.
    pub(crate) count: u32,
    /// Number of units spawned per creation tick.
    pub(crate) per_time: u32,
    /// Ticks between successive creations.
    pub(crate) interval_ticks: u32,
    /// Support skill effect radius, or scatter radius when summoning multiple
    /// units (a single summoned unit never scatters).
    pub(crate) range_q32: i64,
    /// Whether landing units deal their life as area drop damage (`appear_type == 2`).
    pub(crate) drop_damage: bool,
    /// Creator expiration time (`start_time + lifetime`) in Q32.32 seconds, or
    /// `None` for a continuous creator.
    pub(crate) finish_time_q32: Option<i64>,
    /// Side-level loadout effects (officers, technologies, Energy Tower skills,
    /// without equipment) populated during layout compilation.
    pub(crate) effects: crate::layout::UnitEffects,
    /// Production lines run by each summoned unit upon joining combat.
    pub(crate) productions: Vec<crate::layout::Production>,
}

/// Tick-resolved buff applied by a battle skill, terrain, weapon, or contraption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SkillBuff {
    pub(crate) spec: BuffSpec,
    pub(crate) ticks: u32,
    pub(crate) step_ticks: u32,
}

impl SkillBuff {
    /// Resolves a [`BuffSpec`]'s Q32.32 duration and step interval into ticks.
    ///
    /// # Errors
    ///
    /// Returns an error when duration or step interval exceeds fight tick bounds.
    pub(crate) fn from_spec(named: &str, spec: BuffSpec) -> Result<Self> {
        let duration_ticks = u32::try_from(ticks(spec.duration_q32)?)
            .map_err(|_| Error::new(format!("{named}'s buff outlasts a fight")))?;
        let step_ticks = u32::try_from(ticks(spec.step_q32)?)
            .map_err(|_| Error::new(format!("{named}'s buff steps beyond a fight")))?;
        Ok(Self {
            spec,
            ticks: duration_ticks,
            step_ticks,
        })
    }

    /// Whether any represented stat/life modifier on this buff is negative.
    /// Harmful buffs affect units of either side; beneficial buffs affect only
    /// the releasing side.
    pub(crate) const fn harmful(&self) -> bool {
        self.spec.harmful()
    }
}

/// Every battle skill the fight releases, by its commander skill id.
#[derive(Debug, Clone)]
pub(crate) struct CommanderSkillEffects {
    buffs: Vec<BuffSkillRow>,
    summons: Vec<SupportSkillRow>,
    shields: Vec<ShieldSkillRow>,
    strikes: Vec<DamageSkillRow>,
    waypoints: Vec<WaypointSkillRow>,
    terrains: Vec<TerrainSkillRow>,
    ground_fire: GroundFire,
    others: Vec<OtherSkillRow>,
    standing_shield_skill: i32,
    standing_oil_skill: i32,
}

impl CommanderSkillEffects {
    /// Loads commander skill effects from [`BuildCatalog`].
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_build_catalog(raw: &BuildCatalog) -> Self {
        let mut buffs = Vec::new();
        let mut summons = Vec::new();
        let mut shields = Vec::new();
        let mut strikes = Vec::new();
        let mut waypoints = Vec::new();
        let mut terrains = Vec::new();
        let mut others = Vec::new();
        for (layout_name, skill) in &raw.commander_skills {
            match &skill.effect {
                CommanderSkillEffectSpec::Buff {
                    effect_range_type,
                    effect_type,
                    sub_effect_damage,
                    energy_shield_damage,
                    start_time,
                    effect_range,
                    sub_effect_move_speed,
                    sub_effect_move_time,
                    cross_advanced_shield,
                    buff,
                } => buffs.push(BuffSkillRow {
                    id: skill.id,
                    name: skill.name.clone(),
                    effect_range_type: *effect_range_type,
                    effect_type: *effect_type,
                    sub_effect_damage: *sub_effect_damage,
                    energy_shield_damage: *energy_shield_damage,
                    start_time: *start_time,
                    effect_range: *effect_range,
                    sub_effect_move_speed: *sub_effect_move_speed,
                    sub_effect_move_time: *sub_effect_move_time,
                    cross_advanced_shield: *cross_advanced_shield,
                    buff: buff.clone(),
                }),
                CommanderSkillEffectSpec::Support {
                    effect_range_type,
                    effect_type,
                    unit_type_id,
                    max_count,
                    create_count_per_time,
                    max_batch,
                    appear_type,
                    start_time,
                    effect_range,
                    sub_effect_move_speed,
                    sub_effect_move_time,
                    create_interval,
                } => summons.push(SupportSkillRow {
                    id: skill.id,
                    name: skill.name.clone(),
                    effect_range_type: *effect_range_type,
                    effect_type: *effect_type,
                    unit_type_id: *unit_type_id,
                    max_count: *max_count,
                    create_count_per_time: *create_count_per_time,
                    max_batch: *max_batch,
                    appear_type: *appear_type,
                    start_time: *start_time,
                    effect_range: *effect_range,
                    sub_effect_move_speed: *sub_effect_move_speed,
                    sub_effect_move_time: *sub_effect_move_time,
                    create_interval: *create_interval,
                }),
                CommanderSkillEffectSpec::Shield {
                    effect_range_type,
                    effect_type,
                    energy,
                    start_time,
                    effect_range,
                    sub_effect_move_speed,
                    sub_effect_move_time,
                } => shields.push(ShieldSkillRow {
                    id: skill.id,
                    name: skill.name.clone(),
                    effect_range_type: *effect_range_type,
                    effect_type: *effect_type,
                    energy: *energy,
                    start_time: *start_time,
                    effect_range: *effect_range,
                    sub_effect_move_speed: *sub_effect_move_speed,
                    sub_effect_move_time: *sub_effect_move_time,
                }),
                CommanderSkillEffectSpec::Damage {
                    effect_range_type,
                    effect_type,
                    sub_effect_damage,
                    sub_effect_buff_id,
                    start_time,
                    effect_range,
                    sub_effect_move_speed,
                    sub_effect_move_time,
                    sub_effect_default_height,
                    sub_effect_count,
                    sub_effect_range,
                    sub_effect_interval_time,
                    cross_advanced_shield,
                    direct_hit,
                    buff,
                } => strikes.push(DamageSkillRow {
                    id: skill.id,
                    name: skill.name.clone(),
                    effect_range_type: *effect_range_type,
                    effect_type: *effect_type,
                    sub_effect_damage: *sub_effect_damage,
                    sub_effect_buff_id: *sub_effect_buff_id,
                    start_time: *start_time,
                    effect_range: *effect_range,
                    sub_effect_move_speed: *sub_effect_move_speed,
                    sub_effect_move_time: *sub_effect_move_time,
                    sub_effect_default_height: *sub_effect_default_height,
                    sub_effect_count: *sub_effect_count,
                    sub_effect_range: *sub_effect_range,
                    sub_effect_interval_time: *sub_effect_interval_time,
                    cross_advanced_shield: *cross_advanced_shield,
                    direct_hit: *direct_hit,
                    buff: buff.clone(),
                }),
                CommanderSkillEffectSpec::Waypoint { sub_effect_range } => {
                    waypoints.push(WaypointSkillRow {
                        id: skill.id,
                        name: skill.name.clone(),
                        sub_effect_range: *sub_effect_range,
                    });
                }
                CommanderSkillEffectSpec::Terrain {
                    kind,
                    effect_range_type,
                    effect_type,
                    sub_effect_count,
                    effect_duration,
                    start_time,
                    sub_effect_range,
                    sub_effect_move_speed,
                    sub_effect_move_time,
                    sub_effect_default_height,
                    sub_effect_interval_time,
                    life_time,
                    fire_life_time,
                    attack_range_change_rate,
                    cross_advanced_shield,
                    buff,
                } => terrains.push(TerrainSkillRow {
                    id: skill.id,
                    name: skill.name.clone(),
                    layout_name: layout_name.clone(),
                    kind: *kind,
                    effect_range_type: *effect_range_type,
                    effect_type: *effect_type,
                    sub_effect_count: *sub_effect_count,
                    effect_duration: *effect_duration,
                    start_time: *start_time,
                    sub_effect_range: *sub_effect_range,
                    sub_effect_move_speed: *sub_effect_move_speed,
                    sub_effect_move_time: *sub_effect_move_time,
                    sub_effect_default_height: *sub_effect_default_height,
                    sub_effect_interval_time: *sub_effect_interval_time,
                    life_time: *life_time,
                    fire_life_time: *fire_life_time,
                    attack_range_change_rate: *attack_range_change_rate,
                    cross_advanced_shield: *cross_advanced_shield,
                    buff: buff.clone(),
                }),
                CommanderSkillEffectSpec::Other { kind } => others.push(OtherSkillRow {
                    id: skill.id,
                    name: skill.name.clone(),
                    kind: kind.clone(),
                }),
            }
        }
        buffs.sort_by_key(|row| row.id);
        summons.sort_by_key(|row| row.id);
        shields.sort_by_key(|row| row.id);
        strikes.sort_by_key(|row| row.id);
        waypoints.sort_by_key(|row| row.id);
        terrains.sort_by_key(|row| row.id);
        others.sort_by_key(|row| row.id);
        Self {
            buffs,
            summons,
            shields,
            strikes,
            waypoints,
            terrains,
            ground_fire: raw.constants.ground_fire,
            others,
            standing_shield_skill: raw.bindings.standing_shield_skill,
            standing_oil_skill: raw.bindings.standing_oil_skill,
        }
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Ok(Self::from_build_catalog(&doc.raw))
    }

    /// Builds a ground-fire [`TerrainSpec`] for a unit's weapon or technology
    /// using the catalog's shared ground-fire damage and tick interval.
    ///
    /// # Errors
    ///
    /// Returns an error when a duration exceeds fight tick bounds.
    pub(crate) fn unit_fire(&self, radius_q32: i64, life_seconds_raw: i64) -> Result<TerrainSpec> {
        let period_ticks = i32::try_from(ticks(self.ground_fire.interval)?)
            .map_err(|_| Error::new("a fire's interval outlasts a fight"))?;
        let life_ticks = i32::try_from(ticks(life_seconds_raw)?)
            .map_err(|_| Error::new("a unit's fire outlasts a fight"))?;
        Ok(TerrainSpec {
            kind: TerrainKind::Fire,
            radius_q32,
            life_ticks: Some(life_ticks),
            rounds: 0,
            effect: TerrainEffect::Fire {
                damage: self.ground_fire.damage,
                period_ticks,
            },
            burns: None,
        })
    }

    /// Builds an ignitable oil [`TerrainSpec`] for a unit's extra weapon:
    /// radius matches `radius_q32`, persists for one round with no fixed combat
    /// timer, applies `buff` to units standing in it, and burns for
    /// `fire_life_seconds_raw` once ignited.
    ///
    /// # Errors
    ///
    /// Returns an error when a duration is non-positive or exceeds fight tick
    /// bounds.
    pub(crate) fn unit_oil(
        &self,
        named: &str,
        radius_q32: i64,
        buff: SkillBuff,
        fire_life_seconds_raw: i64,
    ) -> Result<TerrainSpec> {
        let period_ticks = i32::try_from(ticks(self.ground_fire.interval)?)
            .map_err(|_| Error::new("a fire's interval outlasts a fight"))?;
        let life_ticks = i32::try_from(ticks(fire_life_seconds_raw)?)
            .map_err(|_| Error::new(format!("{named}'s oil burns past a fight")))?;
        if life_ticks <= 0 {
            return Err(Error::new(format!("{named}'s oil burns for no time")));
        }
        Ok(TerrainSpec {
            kind: TerrainKind::Oil,
            radius_q32,
            life_ticks: None,
            rounds: 1,
            effect: buff_terrain(named, buff)?,
            burns: Some(Burning {
                life_ticks,
                damage: self.ground_fire.damage,
                period_ticks,
            }),
        })
    }

    /// Builds a standing skill shield carried over from an earlier round,
    /// starting at full energy.
    ///
    /// # Errors
    ///
    /// Returns an error when the standing shield skill is absent from the
    /// catalog.
    pub(crate) fn standing_shield(
        &self,
        team: u32,
        position: mechcore_document::Position,
    ) -> Result<ShieldPlacement> {
        let row = self
            .shields
            .iter()
            .find(|row| row.id == self.standing_shield_skill)
            .ok_or_else(|| Error::new("the Shield Airdrop is not in the table"))?;
        let (local_x, local_z) = (i64::from(position.x), i64::from(position.y));
        let (x, z) = if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        };
        Ok(ShieldPlacement {
            deployment_index: None,
            team,
            x: x * SPACE,
            z: z * SPACE,
            radius_q32: row.effect_range,
            energy: row.energy,
            kind: ShieldKind::CommanderSkill,
        })
    }

    /// Builds standing oil terrain carried over from an earlier round; red's
    /// local grid masks are rotated 180 degrees into world orientation.
    ///
    /// # Errors
    ///
    /// Returns an error when the standing oil skill is absent from the catalog
    /// or `area` does not have exactly two control points.
    pub(crate) fn standing_oil(&self, team: u32, area: &OilArea) -> Result<StandingOil> {
        let row = self
            .terrains
            .iter()
            .find(|row| row.id == self.standing_oil_skill)
            .ok_or_else(|| Error::new("the standing oil skill is not in the table"))?;
        let name = row.layout_name.as_str();
        let SkillEffect::Terrain {
            spec, sub_effects, ..
        } = terrain_effect(name, row, self.ground_fire)?
        else {
            unreachable!("a terrain row leaves a terrain");
        };
        let world = |position: &mechcore_document::Position| {
            let (x, z) = (i64::from(position.x), i64::from(position.y));
            if team == 0 {
                (x << 32, z << 32)
            } else {
                (-x << 32, -z << 32)
            }
        };
        let [from, to] = area.control_points.as_slice() else {
            return Err(Error::new(format!(
                "standing {name} has {} control points, not two",
                area.control_points.len()
            )));
        };
        let points = if area.grid_rows.is_empty() {
            (0..u32::try_from(sub_effects.len()).unwrap_or(u32::MAX))
                .map(|point| (point, None))
                .collect()
        } else {
            area.grid_rows
                .iter()
                .map(|(&point, rows)| {
                    let rows = (!rows.is_empty()).then(|| {
                        if team == 0 {
                            rows.clone()
                        } else {
                            mechcore_document::rotate_oil_grid_rows(rows)
                        }
                    });
                    (point, rows)
                })
                .collect()
        };
        Ok(StandingOil {
            layout_ordinal: 0,
            team,
            name: name.to_owned(),
            spec,
            from_q32: world(from),
            to_q32: world(to),
            count: sub_effects.len(),
            points,
        })
    }

    /// Compiles a released battle skill into a scheduled [`SkillRelease`] on
    /// its side's half of the board.
    ///
    /// Circle skills (`effect_range_type == 0`) emit one sub-effect of radius
    /// `effect_range`. Line and random-circle skills scatter `sub_effect_count`
    /// sub-effects spaced by `sub_effect_interval_time`.
    ///
    /// # Errors
    ///
    /// Returns an error naming the skill when it is absent from the catalog or
    /// uses an unsupported effect configuration.
    pub(crate) fn release(
        &self,
        team: u32,
        skill: &BattleSkill,
        units: &UnitConfigs,
    ) -> Result<SkillRelease> {
        let named = format!(
            "battle skill {} ({})",
            skill.type_name, skill.commander_skill_id
        );
        let id = skill.commander_skill_id;
        if let Some(row) = self.waypoints.iter().find(|row| row.id == id) {
            return path_release(&format!("{named}, {}", row.name), team, skill, row);
        }
        let (row_name, common, effect) =
            if let Some(row) = self.buffs.iter().find(|row| row.id == id) {
                let named = format!("{named}, {}", row.name);
                (
                    row.name.as_str(),
                    Common::of_buff(row),
                    buff_effect(&named, row)?,
                )
            } else if let Some(row) = self.summons.iter().find(|row| row.id == id) {
                let named = format!("{named}, {}", row.name);
                (
                    row.name.as_str(),
                    Common::of_support(row),
                    SkillEffect::Summon(Box::new(summon(&named, row, units)?)),
                )
            } else if let Some(row) = self.shields.iter().find(|row| row.id == id) {
                (
                    row.name.as_str(),
                    Common::of_shield(row),
                    SkillEffect::Shield {
                        radius_q32: row.effect_range,
                        energy: row.energy,
                    },
                )
            } else if let Some(row) = self.strikes.iter().find(|row| row.id == id) {
                let named = format!("{named}, {}", row.name);
                (
                    row.name.as_str(),
                    Common::of_strike(row),
                    strike_effect(&named, row)?,
                )
            } else if let Some(row) = self.terrains.iter().find(|row| row.id == id) {
                let named = format!("{named}, {}", row.name);
                (
                    row.name.as_str(),
                    Common::of_terrain(row),
                    terrain_effect(&named, row, self.ground_fire)?,
                )
            } else {
                return Err(Error::new(
                    match self.others.iter().find(|row| row.id == id) {
                        Some(row) => format!(
                            "{named}, {}, comes from CommanderSkillGroupData's {} list, \
                             which this build does not release",
                            row.name, row.kind
                        ),
                        None => format!("{named} is not in the commander skill table"),
                    },
                ));
            };
        released(
            team,
            skill,
            &format!("{named}, {row_name}"),
            &common,
            effect,
        )
    }
}

/// A release at its positions, on its side's half: a strike's sub-effects
/// stand on its first until the fight places them, and a line's second is
/// where it runs to.
fn released(
    team: u32,
    skill: &BattleSkill,
    named: &str,
    common: &Common,
    mut effect: SkillEffect,
) -> Result<SkillRelease> {
    // `scope` is when the card may be used, which nothing in the fight
    // reads. A strike's range type is its scatter; every other kind is a
    // circle.
    let strike = matches!(
        effect,
        SkillEffect::Strike { .. } | SkillEffect::Terrain { .. }
    );
    let range_type = if strike { 0 } else { common.effect_range_type };
    if (common.effect_type, range_type) != (0, 0) {
        return Err(Error::new(format!(
            "{named} has effect type {} over range type {}, which this build does not read",
            common.effect_type, common.effect_range_type
        )));
    }
    // A support skill with non-zero fall speed would need mid-air shield
    // interception; all supported support skills are stationary on release.
    if matches!(effect, SkillEffect::Summon(_)) && common.move_speed != 0 {
        return Err(Error::new(format!(
            "{named}'s sub-effect falls, which no support skill's does"
        )));
    }
    let line = matches!(
        effect,
        SkillEffect::Strike {
            scatter: Scatter::Line { .. },
            ..
        } | SkillEffect::Terrain {
            scatter: Scatter::Line { .. },
            ..
        }
    );
    let wanted = if line { 2 } else { 1 };
    if skill.positions.len() != wanted {
        return Err(Error::new(format!(
            "{named} is released at {} positions, not {wanted}",
            skill.positions.len()
        )));
    }
    let world = |position: &mechcore_document::Position| {
        let (local_x, local_z) = (i64::from(position.x), i64::from(position.y));
        if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        }
    };
    let (x, z) = world(&skill.positions[0]);
    let mut lands = lands_on(common.start_time, common.move_time, common.move_speed)?;
    if let SkillEffect::Strike {
        scatter,
        sub_effects,
        ..
    }
    | SkillEffect::Terrain {
        scatter,
        sub_effects,
        ..
    } = &mut effect
    {
        if let Scatter::Line { to_q32 } = scatter {
            let (to_x, to_z) = world(&skill.positions[1]);
            *to_q32 = (to_x << 32, to_z << 32);
        }
        for sub_effect in sub_effects.iter_mut() {
            (sub_effect.x_q32, sub_effect.z_q32) = (x << 32, z << 32);
        }
        lands = sub_effects.last().map_or(lands, |last| last.lands_on);
    }
    Ok(SkillRelease {
        skill_id: 0,
        team,
        name: skill.type_name.clone(),
        x: x * SPACE,
        z: z * SPACE,
        lands_on: lands,
        effect,
    })
}

/// A terrain skill's sub-effects: a line of them, each leaving its terrain.
fn terrain_effect(named: &str, row: &TerrainSkillRow, fire: GroundFire) -> Result<SkillEffect> {
    if row.effect_range_type != 1 {
        return Err(Error::new(format!(
            "{named} has range type {}, which this build does not read",
            row.effect_range_type
        )));
    }
    let fire_period = i32::try_from(ticks(fire.interval)?)
        .map_err(|_| Error::new("a fire's interval outlasts a fight"))?;
    let effect = match row.kind {
        TerrainKind::Fog => {
            if let Some(buff) = &row.buff {
                buff_terrain(named, skill_buff(named, buff)?)?
            } else {
                TerrainEffect::Fog {
                    attack_range_rate: row.attack_range_change_rate,
                }
            }
        }
        TerrainKind::Oil | TerrainKind::Acid => {
            let Some(buff) = &row.buff else {
                return Err(Error::new(format!(
                    "{named} leaves a terrain that writes no buff"
                )));
            };
            buff_terrain(named, skill_buff(named, buff)?)?
        }
        TerrainKind::Fire => TerrainEffect::Fire {
            damage: fire.damage,
            period_ticks: fire_period,
        },
        TerrainKind::FogSand => {
            return Err(Error::new(format!(
                "{named} leaves a sand fog, which only a move ability's technology does"
            )));
        }
    };
    let lifetime = |life: i64| -> Result<Option<i32>> {
        match life {
            0 => Ok(None),
            life => i32::try_from(ticks(life)?)
                .map(Some)
                .map_err(|_| Error::new(format!("{named}'s terrain outlasts a fight"))),
        }
    };
    let life_ticks = lifetime(row.life_time)?;
    let burns = match (row.kind, lifetime(row.fire_life_time)?) {
        (TerrainKind::Oil, Some(life_ticks)) => Some(Burning {
            life_ticks,
            damage: fire.damage,
            period_ticks: fire_period,
        }),
        (TerrainKind::Oil, None) => {
            return Err(Error::new(format!("{named}'s oil burns for no time")));
        }
        _ => None,
    };
    Ok(SkillEffect::Terrain {
        spec: TerrainSpec {
            kind: row.kind,
            radius_q32: row.sub_effect_range,
            life_ticks,
            rounds: row.effect_duration,
            effect,
            burns,
        },
        crosses_shields: row.cross_advanced_shield,
        scatter: Scatter::Line { to_q32: (0, 0) },
        sub_effects: schedule(&Timing::of_terrain(row))?
            .into_iter()
            .map(|(lands_on, fall)| SubEffect {
                sub_index: 0,
                x_q32: 0,
                z_q32: 0,
                lands_on,
                fall,
            })
            .collect(),
    })
}

/// Compiles a damage skill row into a strike effect with scheduled sub-effects
/// scattered according to `effect_range_type`.
fn strike_effect(named: &str, row: &DamageSkillRow) -> Result<SkillEffect> {
    let buff = match (&row.buff, row.sub_effect_buff_id) {
        (None, 0) => None,
        (Some(buff), id) if buff.id == id => Some(skill_buff(named, buff)?),
        (_, id) => {
            return Err(Error::new(format!(
                "{named} writes buff {id}, which the table does not carry"
            )));
        }
    };
    let scatter = match row.effect_range_type {
        0 => Scatter::Point,
        1 => Scatter::Line { to_q32: (0, 0) },
        2 => Scatter::RandomCircle {
            radius_q32: row.effect_range.saturating_sub(row.sub_effect_range),
        },
        other => {
            return Err(Error::new(format!(
                "{named} has range type {other}, which this build does not read"
            )));
        }
    };
    Ok(SkillEffect::Strike {
        range_q32: row.sub_effect_range,
        damage: row.sub_effect_damage,
        crosses_shields: row.cross_advanced_shield,
        direct_hit: row.direct_hit,
        shield_damage: None,
        harmful: true,
        buff,
        scatter,
        sub_effects: schedule(&Timing::of_strike(row))?
            .into_iter()
            .map(|(lands_on, fall)| SubEffect {
                sub_index: 0,
                x_q32: 0,
                z_q32: 0,
                lands_on,
                fall,
            })
            .collect(),
    })
}

/// What every kind of skill row holds that places and times its release.
struct Common {
    effect_type: i32,
    effect_range_type: i32,
    start_time: i64,
    move_time: i64,
    move_speed: i64,
}

impl Common {
    const fn of_buff(row: &BuffSkillRow) -> Self {
        Self {
            effect_type: row.effect_type,
            effect_range_type: row.effect_range_type,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
        }
    }

    const fn of_strike(row: &DamageSkillRow) -> Self {
        Self {
            effect_type: row.effect_type,
            effect_range_type: row.effect_range_type,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
        }
    }

    const fn of_terrain(row: &TerrainSkillRow) -> Self {
        Self {
            effect_type: row.effect_type,
            effect_range_type: row.effect_range_type,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
        }
    }

    const fn of_shield(row: &ShieldSkillRow) -> Self {
        Self {
            effect_type: row.effect_type,
            effect_range_type: row.effect_range_type,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
        }
    }

    const fn of_support(row: &SupportSkillRow) -> Self {
        Self {
            effect_type: row.effect_type,
            effect_range_type: row.effect_range_type,
            start_time: row.start_time,
            move_time: row.sub_effect_move_time,
            move_speed: row.sub_effect_move_speed,
        }
    }
}

/// Compiles a buff skill row into a single-circle strike effect applying its
/// buff and optional shield damage over `effect_range`.
fn buff_effect(named: &str, row: &BuffSkillRow) -> Result<SkillEffect> {
    if row.sub_effect_damage != 0 {
        return Err(Error::new(format!(
            "{named} deals damage this build does not read"
        )));
    }
    if row.effect_range_type != 0 {
        return Err(Error::new(format!(
            "{named} has range type {}, which this build does not read",
            row.effect_range_type
        )));
    }
    let buff = skill_buff(named, &row.buff)?;
    Ok(SkillEffect::Strike {
        range_q32: row.effect_range,
        damage: 0,
        crosses_shields: row.cross_advanced_shield,
        direct_hit: false,
        shield_damage: Some(row.energy_shield_damage),
        harmful: buff.harmful(),
        buff: Some(buff),
        scatter: Scatter::Point,
        sub_effects: schedule(&Timing::of_buff(row))?
            .into_iter()
            .map(|(lands_on, fall)| SubEffect {
                sub_index: 0,
                x_q32: 0,
                z_q32: 0,
                lands_on,
                fall,
            })
            .collect(),
    })
}

/// Builds a buff-applying [`TerrainEffect`] that refreshes `buff` every
/// `duration_ticks - 1` ticks (floored at 1) while a unit stays inside.
pub(crate) fn buff_terrain(named: &str, buff: SkillBuff) -> Result<TerrainEffect> {
    Ok(TerrainEffect::Buff {
        buff,
        // Refresh one tick before expiration, floored at 1 tick.
        period_ticks: i32::try_from(buff.ticks)
            .map_err(|_| Error::new(format!("{named}'s buff outlasts a fight")))?
            .saturating_sub(1)
            .max(1),
    })
}

/// A buff source's terrain item as the acid terrain it leaves.
///
/// # Errors
///
/// Returns an error when the terrain or its buff outlasts a fight.
pub(crate) fn buff_item_terrain(
    named: &str,
    (range, life, rounds): (i64, i64, i32),
    skill_buff: SkillBuff,
) -> Result<TerrainSpec> {
    let life_ticks = match life {
        0 => None,
        life => Some(
            i32::try_from(
                u32::try_from(ticks(life)?)
                    .map_err(|_| Error::new(format!("{named}'s terrain outlasts a fight")))?,
            )
            .map_err(|_| Error::new(format!("{named}'s terrain outlasts a fight")))?,
        ),
    };
    Ok(TerrainSpec {
        kind: TerrainKind::Acid,
        radius_q32: range << 32,
        life_ticks,
        rounds,
        effect: buff_terrain(named, skill_buff)?,
        burns: None,
    })
}

/// Converts a technology skill's [`BuffSpec`] into a tick-resolved [`SkillBuff`].
///
/// # Errors
///
/// Returns an error naming the buff when it adds a flat move speed value,
/// which a skill buff does not apply, or outlasts a fight.
pub(crate) fn technology_buff(named: &str, buff: &BuffSpec) -> Result<SkillBuff> {
    if buff.move_speed_value != 0 {
        return Err(Error::new(format!(
            "{named}'s buff {} adds a move speed value, which a skill's buff here does not write",
            buff.id
        )));
    }
    SkillBuff::from_spec(named, *buff)
}

fn skill_buff(named: &str, buff: &BuffRow) -> Result<SkillBuff> {
    if buff.life_change_rate > 0 {
        return Err(Error::new(format!(
            "{named}'s buff {} ({}) heals, and a buff's healing is not measured",
            buff.id, buff.name
        )));
    }
    if buff.can_affect_construction || buff.can_affect_tower {
        return Err(Error::new(format!(
            "{named}'s buff {} ({}) reaches a building, which is not measured",
            buff.id, buff.name
        )));
    }
    SkillBuff::from_spec(named, BuffSpec::from_skill_buff_row(buff))
}

/// Builds a [`Summon`] creator from a support skill row.
///
/// Creator finish time equals `start_time + ceil(max_count / per_time) *
/// create_interval`; multiple summoned units scatter within `effect_range`.
fn summon(named: &str, row: &SupportSkillRow, units: &UnitConfigs) -> Result<Summon> {
    if row.max_batch != 0 {
        return Err(Error::new(format!(
            "{named} summons in {} batches, which this build does not read",
            row.max_batch
        )));
    }
    if row.max_count == 0 || row.create_count_per_time == 0 {
        return Err(Error::new(format!("{named} summons nothing")));
    }
    let config = units.by_type_id(row.unit_type_id).ok_or_else(|| {
        Error::new(format!(
            "{named} summons unit {}, which has no unit configuration",
            row.unit_type_id
        ))
    })?;
    let creations = i64::from(row.max_count.div_ceil(row.create_count_per_time));
    let life = row
        .start_time
        .saturating_add(creations.saturating_mul(row.create_interval));
    Ok(Summon {
        rules: config.clone(),
        count: row.max_count,
        per_time: row.create_count_per_time,
        interval_ticks: u32::try_from(ticks(row.create_interval)?)
            .map_err(|_| Error::new(format!("{named} creates too seldom")))?,
        range_q32: row.effect_range,
        drop_damage: row.appear_type == 2,
        finish_time_q32: Some(life),
        effects: crate::layout::UnitEffects::default(),
        productions: Vec::new(),
    })
}

/// Computes the tick on which a released skill's first sub-effect lands.
///
/// Preparation runs for `max(1, ticks(start) - ticks(move_time))` ticks, then
/// activates the sub-effect on the next tick so descent begins the tick after.
/// Descent drops from `speed * min(start, move_time)` above the floor by
/// `speed * LOGIC_DELTA_RAW` per tick.
fn lands_on(start_raw: i64, move_time_raw: i64, speed_raw: i64) -> Result<u64> {
    skill_lands_on(start_raw, move_time_raw, speed_raw).map_err(Error::new)
}

/// When each of a strike's sub-effects lands, and how it falls.
fn schedule(row: &Timing) -> Result<Vec<(u64, Fall)>> {
    let first_fall = fall(
        row.start_time,
        row.sub_effect_move_time,
        row.sub_effect_move_speed,
        row.sub_effect_default_height,
    )?;
    let landings = skill_schedule_landings(
        row.start_time,
        row.sub_effect_move_time,
        row.sub_effect_move_speed,
        row.sub_effect_interval_time,
        row.sub_effect_count,
    )
    .map_err(Error::new)?;
    Ok(landings
        .into_iter()
        .map(|(lands_on, later)| {
            (
                lands_on,
                Fall {
                    first_move_on: first_fall.first_move_on + later,
                    ..first_fall
                },
            )
        })
        .collect())
}

/// What times a row's sub-effects: when its release lands, how they fall,
/// and how many there are how far apart.
struct Timing {
    start_time: i64,
    sub_effect_move_time: i64,
    sub_effect_move_speed: i64,
    sub_effect_default_height: i64,
    sub_effect_interval_time: i64,
    sub_effect_count: u32,
}

impl Timing {
    /// A buff skill's circle: one sub-effect, falling to the ground.
    const fn of_buff(row: &BuffSkillRow) -> Self {
        Self {
            start_time: row.start_time,
            sub_effect_move_time: row.sub_effect_move_time,
            sub_effect_move_speed: row.sub_effect_move_speed,
            sub_effect_default_height: 0,
            sub_effect_interval_time: 0,
            sub_effect_count: 1,
        }
    }

    const fn of_strike(row: &DamageSkillRow) -> Self {
        Self {
            start_time: row.start_time,
            sub_effect_move_time: row.sub_effect_move_time,
            sub_effect_move_speed: row.sub_effect_move_speed,
            sub_effect_default_height: row.sub_effect_default_height,
            sub_effect_interval_time: row.sub_effect_interval_time,
            sub_effect_count: row.sub_effect_count,
        }
    }

    const fn of_terrain(row: &TerrainSkillRow) -> Self {
        Self {
            start_time: row.start_time,
            sub_effect_move_time: row.sub_effect_move_time,
            sub_effect_move_speed: row.sub_effect_move_speed,
            sub_effect_default_height: row.sub_effect_default_height,
            sub_effect_interval_time: row.sub_effect_interval_time,
            sub_effect_count: row.sub_effect_count,
        }
    }
}

/// Builds the descent parameters for a sub-effect: activation occurs the tick
/// after preparation finishes, and downward movement begins on the tick after
/// that from `speed * min(start_raw, move_time_raw)` above `floor_raw`.
fn fall(start_raw: i64, move_time_raw: i64, speed_raw: i64, floor_raw: i64) -> Result<Fall> {
    let prepare = (ticks(start_raw)? - ticks(move_time_raw)?).max(1);
    Ok(Fall {
        first_move_on: u64::try_from(prepare + 2)
            .map_err(|_| Error::new("a battle skill falls before the fight begins"))?,
        start_q32: floor_raw.saturating_add(q32_mul(speed_raw, start_raw.min(move_time_raw))),
        floor_q32: floor_raw,
        step_q32: q32_mul(speed_raw, LOGIC_DELTA_RAW),
        moves: speed_raw != 0,
    })
}

/// Compiles a timed fog with an optional periodic buff.
pub(crate) fn timed_fog_terrain(
    who: &str,
    source: &mechcore_document::behaviors::TimedFogBlock,
) -> Result<TerrainSpec> {
    let buff = source
        .buff
        .as_ref()
        .map(|b| crate::modifier::terrain_skill_buff(who, b))
        .transpose()
        .map_err(Error::new)?;
    let life_ticks = i32::try_from(ticks(source.range_item_life_time)?)
        .map_err(|_| Error::new("a sand fog outlasts a fight"))?;
    let effect = if let Some(buff) = buff {
        let period_ticks = i32::try_from(buff.ticks)
            .map_err(|_| Error::new("a sand fog's buff outlasts a fight"))?
            .saturating_sub(1)
            .max(1);
        TerrainEffect::FogSandBuff {
            buff,
            period_ticks,
            remote_damage_rate: source.reduce_damage_from_remote,
        }
    } else {
        TerrainEffect::FogSand {
            attack_range_rate: source.fog_attack_range_rate,
            remote_damage_rate: source.reduce_damage_from_remote,
        }
    };
    Ok(TerrainSpec {
        kind: TerrainKind::FogSand,
        radius_q32: source.range_item_range,
        life_ticks: Some(life_ticks),
        rounds: 1,
        effect,
        burns: None,
    })
}

/// Converts a Q32.32 duration in seconds to whole logic ticks using Q32.32
/// fixed-point division by `LOGIC_DELTA_RAW` (truncating toward negative
/// infinity after nearest-raw magnitude rounding, e.g. -1.5 s -> -31 ticks).
pub(crate) fn ticks(seconds_raw: i64) -> Result<i64> {
    skill_ticks(seconds_raw).map_err(Error::new)
}

/// Compiles a waypoint battle skill release: no sub-effect lands; instead the
/// path is assigned to nearby friendly units at combat start.
fn path_release(
    named: &str,
    team: u32,
    skill: &BattleSkill,
    row: &WaypointSkillRow,
) -> Result<SkillRelease> {
    if skill.positions.len() < 2 {
        return Err(Error::new(format!(
            "{named} is released at {} positions, which make no path",
            skill.positions.len()
        )));
    }
    let points = skill
        .positions
        .iter()
        .map(|position| {
            let (local_x, local_z) = (i64::from(position.x), i64::from(position.y));
            if team == 0 {
                (local_x * SPACE, local_z * SPACE)
            } else {
                (-local_x * SPACE, -local_z * SPACE)
            }
        })
        .collect::<Vec<_>>();
    Ok(SkillRelease {
        skill_id: 0,
        team,
        name: skill.type_name.clone(),
        x: points[0].0,
        z: points[0].1,
        lands_on: 0,
        effect: SkillEffect::Path {
            points,
            width_q32: row.sub_effect_range,
        },
    })
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    const fn seconds(tenths: i64) -> i64 {
        (tenths << 32) / 10
    }

    /// The three landings the game recorded: the Electromagnetic Impact on 57,
    /// a Missile Strike on 63 and an Orbital Javelin on 62. The speed cancels;
    /// what separates them is whether the fall is shorter than the wait.
    #[test]
    fn a_sub_effect_lands_as_the_recordings_have_it() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let emp = CommanderSkillEffects::load().unwrap().buffs[0].clone();
        let rhino = CommanderSkillEffects::load().unwrap().summons[1].clone();
        assert_eq!(rhino.id, 1_200_002);
        // A Rhino Assault lands, and its creator makes the Rhino, on 28.
        assert_eq!(
            lands_on(
                rhino.start_time,
                rhino.sub_effect_move_time,
                rhino.sub_effect_move_speed
            )
            .unwrap(),
            28
        );
        assert_eq!(emp.id, 200_001);
        assert_eq!(
            lands_on(
                emp.start_time,
                emp.sub_effect_move_time,
                emp.sub_effect_move_speed
            )
            .unwrap(),
            57
        );
        // Missile Strike: 3 s against a 4.5 s fall at 650 m/s.
        assert_eq!(lands_on(seconds(30), seconds(45), 650 << 32).unwrap(), 63);
        // Orbital Javelin: 3 s against a 2 s fall at 1000 m/s.
        assert_eq!(lands_on(seconds(30), seconds(20), 1000 << 32).unwrap(), 62);
    }

    /// A scattered strike's sub-effects land as the recordings have them:
    /// Orbital Bombardment's every 20 ticks from 63, Ion Blast's on 62, 67
    /// and every six after (`tests/battle_skill/`).
    #[test]
    fn a_scattered_strikes_sub_effects_land_their_interval_apart() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = CommanderSkillEffects::load().unwrap();
        let landings = |id: i32| {
            let row = table.strikes.iter().find(|row| row.id == id).unwrap();
            schedule(&Timing::of_strike(row))
                .unwrap()
                .into_iter()
                .map(|(lands_on, _)| lands_on)
                .collect::<Vec<_>>()
        };
        let orbital = landings(300_003);
        assert_eq!(orbital.len(), 15);
        assert_eq!(&orbital[..3], [63, 83, 103]);
        assert_eq!(orbital[14], 343);
        let ion = landings(300_006);
        assert_eq!(ion.len(), 60);
        assert_eq!(&ion[..4], [62, 67, 73, 79]);
    }

    /// A Smoke Bomb's seven fogs land every four ticks from 63, as
    /// `tests/terrain/smoke.yaml` has them.
    #[test]
    fn a_smoke_bombs_fogs_land_every_four_ticks() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = CommanderSkillEffects::load().unwrap();
        let row = table.terrains.iter().find(|row| row.id == 600_002).unwrap();
        let landings = schedule(&Timing::of_terrain(row))
            .unwrap()
            .into_iter()
            .map(|(lands_on, _)| lands_on)
            .collect::<Vec<_>>();
        assert_eq!(landings, [63, 67, 71, 75, 79, 83, 87]);
    }

    #[test]
    fn an_acid_blasts_buff_takes_life_every_ten_ticks() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = CommanderSkillEffects::load().unwrap();
        let row = table.terrains.iter().find(|row| row.id == 500_002).unwrap();
        let Ok(SkillEffect::Terrain {
            spec:
                TerrainSpec {
                    effect: TerrainEffect::Buff { buff, period_ticks },
                    ..
                },
            ..
        }) = terrain_effect("acid_blast", row, table.ground_fire)
        else {
            panic!("an acid writes a buff");
        };
        assert_eq!((buff.spec.id, buff.ticks, period_ticks), (500_001, 20, 19));
        assert_eq!(
            (buff.step_ticks, buff.spec.life_change_rate),
            (10, -64_424_509)
        );
        assert!(buff.harmful());
    }
}
