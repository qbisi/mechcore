//! Compilation and fail-closed validation of L1 battlefield powers
//! (`battle_skills`), standing airdrop shields, and standing oil fields.
//!
//! Reads [`mechcore_modpack::pack_rules::PowerSpec`] declarations from
//! `ModPack` v2 `CompiledCatalog` by canonical slug without hardcoding any
//! commercial power names or IDs. Non-combat power categories
//! (`deployment_action`) fail closed when referenced in a layout.

use std::collections::BTreeMap;

use mechcore_document::{BattleSkill, CompiledCatalog, OilArea, Position};
use mechcore_frame::QVec3;
use mechcore_modpack::{
    fixed::Q32_ONE,
    pack_rules::{
        self as pr, BattleSkillShapeSpec, PowerEffectSpec, TerrainKind, decimal_to_q32_trunc,
    },
};

use crate::{Error, Result, modifier::CompiledBuff, rules::SPACE_UNITS_PER_METER_SCALE};

/// Compiled spatial shape of a battlefield power's sub-effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompiledPowerShape {
    /// Single-point or repeated circular area (`radius` in Q32.32 and space units).
    Circle { radius_q32: i64, radius_space: i64 },
    /// Randomly scattered circular sub-effects inside `outer_radius - radius`.
    RandomCircle {
        outer_radius_q32: i64,
        sub_radius_q32: i64,
        sub_radius_space: i64,
    },
    /// Evenly spaced circular sub-effects along a two-point line segment.
    Line {
        sub_radius_q32: i64,
        sub_radius_space: i64,
    },
    /// Multi-segment waypoint path with corridor width and maximum control points.
    Path {
        width_q32: i64,
        width_space: i64,
        max_positions: usize,
    },
}

impl CompiledPowerShape {
    #[inline]
    pub(crate) const fn sub_radius_q32(self) -> i64 {
        match self {
            Self::Circle { radius_q32, .. }
            | Self::RandomCircle {
                sub_radius_q32: radius_q32,
                ..
            }
            | Self::Line {
                sub_radius_q32: radius_q32,
                ..
            }
            | Self::Path {
                width_q32: radius_q32,
                ..
            } => radius_q32,
        }
    }

    #[inline]
    pub(crate) const fn sub_radius_space(self) -> i64 {
        match self {
            Self::Circle { radius_space, .. }
            | Self::RandomCircle {
                sub_radius_space: radius_space,
                ..
            }
            | Self::Line {
                sub_radius_space: radius_space,
                ..
            }
            | Self::Path {
                width_space: radius_space,
                ..
            } => radius_space,
        }
    }
}

/// Compiled runtime effect payload for one supported battlefield power.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledPowerEffect {
    Damage {
        damage: i64,
        count: u32,
        start_time_q32: i64,
        move_speed_q32: i64,
        move_time_q32: i64,
        interval_q32: i64,
        crosses_shields: bool,
        direct_hit: bool,
        buff: Option<CompiledBuff>,
    },
    Buff {
        shield_damage: i64,
        start_time_q32: i64,
        move_speed_q32: i64,
        move_time_q32: i64,
        buff: CompiledBuff,
    },
    Shield {
        energy: i64,
        start_time_q32: i64,
        move_speed_q32: i64,
        move_time_q32: i64,
    },
    Terrain {
        kind: TerrainKind,
        count: u32,
        rounds: u32,
        start_time_q32: i64,
        move_speed_q32: i64,
        move_time_q32: i64,
        interval_q32: i64,
        life_time_q32: Option<i64>,
        fire_life_time_q32: Option<i64>,
        buff: Option<CompiledBuff>,
    },
    Support {
        unit_slug: String,
        unit_type_id: u32,
        max_count: u32,
        per_time: u32,
        drop_damage: bool,
        start_time_q32: i64,
        create_interval_q32: i64,
        finish_time_q32: i64,
    },
    Waypoint,
}

#[derive(Debug, Clone)]
enum CatalogPowerEntry {
    Supported {
        shape: CompiledPowerShape,
        effect: Box<CompiledPowerEffect>,
    },
    Unsupported {
        category: &'static str,
    },
}

/// One released battlefield power compiled into world-space Q32.32 coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledBattleSkill {
    pub(crate) team: u32,
    pub(crate) layout_ordinal: u32,
    pub(crate) name: String,
    pub(crate) skill_type_id: u32,
    pub(crate) positions: Vec<QVec3>,
    pub(crate) shape: CompiledPowerShape,
    pub(crate) effect: CompiledPowerEffect,
}

/// One prior-round standing battlefield power shield compiled into world space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompiledStandingShield {
    pub(crate) team: u32,
    pub(crate) layout_ordinal: u32,
    pub(crate) x_q32: i64,
    pub(crate) z_q32: i64,
    pub(crate) energy: i64,
    pub(crate) radius_q32: i64,
}

/// One prior-round standing battlefield oil field compiled into world space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledStandingOil {
    pub(crate) team: u32,
    pub(crate) layout_ordinal: u32,
    pub(crate) control_points: [QVec3; 2],
    /// World-oriented surviving point indices and optional shield-cut grid rows
    /// (empty map means all `count` points survive uncut).
    pub(crate) grid_rows: BTreeMap<u32, Vec<u32>>,
    pub(crate) count: u32,
    pub(crate) rounds: u32,
    pub(crate) radius_q32: i64,
    pub(crate) fire_life_time_q32: Option<i64>,
    pub(crate) buff: Option<CompiledBuff>,
}

#[derive(Debug, Clone, Copy)]
struct StandingShieldTemplate {
    energy: i64,
    radius_q32: i64,
}

#[derive(Debug, Clone)]
struct StandingOilTemplate {
    count: u32,
    rounds: u32,
    radius_q32: i64,
    fire_life_time_q32: Option<i64>,
    buff: Option<CompiledBuff>,
}

/// Compiled catalog of battlefield powers keyed by canonical slug.
#[derive(Debug, Clone)]
pub(crate) struct PowerConfigs {
    specs: BTreeMap<String, CatalogPowerEntry>,
    standing_shield: Option<StandingShieldTemplate>,
    standing_oil: Option<StandingOilTemplate>,
}

impl PowerConfigs {
    /// Compiles every [`pr::PowerSpec`] declared in `doc.rules.powers`.
    ///
    /// Supported categories (`damage`, `buff`, `shield`, `terrain`) are
    /// quantized and validated eagerly; unsupported categories (`support`,
    /// `waypoint`, `deployment_action`) are recorded so layouts referencing
    /// them fail closed by name and category.
    ///
    /// # Errors
    ///
    /// Fails closed if any supported power violates numeric, shape, or buff
    /// compilation invariants.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let mut specs = BTreeMap::new();
        let mut standing_shield = None;
        let mut standing_oil = None;
        let standing_shield_slug = doc.standing_shield_skill_name();
        let standing_oil_slug = doc.standing_oil_skill_name();

        for (slug, spec) in &doc.rules.powers {
            let entry = match &spec.effect {
                PowerEffectSpec::Damage {
                    damage,
                    count,
                    start_time,
                    move_speed,
                    move_time,
                    interval,
                    crosses_shields,
                    direct_hit,
                    buff,
                } => {
                    let shape = compile_shape(slug, spec.deployment)?;
                    if *damage <= 0 || i32::try_from(*damage).is_err() {
                        return Err(Error::new(format!(
                            "power {slug:?} damage {damage} must be in 1..=i32::MAX"
                        )));
                    }
                    if *count == 0 || *count > pr::MAX_POWER_SUB_EFFECT_COUNT {
                        return Err(Error::new(format!(
                            "power {slug:?} count {count} must be in 1..={}",
                            pr::MAX_POWER_SUB_EFFECT_COUNT
                        )));
                    }
                    let start_time_q32 = quantize_nonneg(slug, "start_time", *start_time)?;
                    let move_speed_q32 = quantize_nonneg(slug, "move_speed", *move_speed)?;
                    let move_time_q32 = quantize_nonneg(slug, "move_time", *move_time)?;
                    let interval_q32 = quantize_nonneg(slug, "interval", *interval)?;
                    let compiled_buff = buff
                        .as_ref()
                        .map(|b| {
                            CompiledBuff::compile(b, doc)
                                .map_err(|e| Error::new(format!("power {slug:?}: {e}")))
                        })
                        .transpose()?;
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Damage {
                            damage: *damage,
                            count: *count,
                            start_time_q32,
                            move_speed_q32,
                            move_time_q32,
                            interval_q32,
                            crosses_shields: *crosses_shields,
                            direct_hit: *direct_hit,
                            buff: compiled_buff,
                        }),
                    }
                }
                PowerEffectSpec::Buff {
                    shield_damage,
                    start_time,
                    move_speed,
                    move_time,
                    buff,
                } => {
                    let shape = compile_shape(slug, spec.deployment)?;
                    if *shield_damage < 0 || i32::try_from(*shield_damage).is_err() {
                        return Err(Error::new(format!(
                            "power {slug:?} shield_damage {shield_damage} must be in 0..=i32::MAX"
                        )));
                    }
                    let start_time_q32 = quantize_nonneg(slug, "start_time", *start_time)?;
                    let move_speed_q32 = quantize_nonneg(slug, "move_speed", *move_speed)?;
                    let move_time_q32 = quantize_nonneg(slug, "move_time", *move_time)?;
                    let compiled_buff = CompiledBuff::compile(buff, doc)
                        .map_err(|e| Error::new(format!("power {slug:?}: {e}")))?;
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Buff {
                            shield_damage: *shield_damage,
                            start_time_q32,
                            move_speed_q32,
                            move_time_q32,
                            buff: compiled_buff,
                        }),
                    }
                }
                PowerEffectSpec::Shield {
                    energy,
                    start_time,
                    move_speed,
                    move_time,
                } => {
                    let shape = compile_shape(slug, spec.deployment)?;
                    if *energy <= 0 || i32::try_from(*energy).is_err() {
                        return Err(Error::new(format!(
                            "power {slug:?} shield energy {energy} must be in 1..=i32::MAX"
                        )));
                    }
                    let start_time_q32 = quantize_nonneg(slug, "start_time", *start_time)?;
                    let move_speed_q32 = quantize_nonneg(slug, "move_speed", *move_speed)?;
                    let move_time_q32 = quantize_nonneg(slug, "move_time", *move_time)?;
                    if *slug == standing_shield_slug || standing_shield.is_none() {
                        standing_shield = Some(StandingShieldTemplate {
                            energy: *energy,
                            radius_q32: shape.sub_radius_q32(),
                        });
                    }
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Shield {
                            energy: *energy,
                            start_time_q32,
                            move_speed_q32,
                            move_time_q32,
                        }),
                    }
                }
                PowerEffectSpec::Terrain {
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
                    let shape = compile_shape(slug, spec.deployment)?;
                    if *count == 0 || *count > pr::MAX_POWER_SUB_EFFECT_COUNT {
                        return Err(Error::new(format!(
                            "power {slug:?} terrain count {count} must be in 1..={}",
                            pr::MAX_POWER_SUB_EFFECT_COUNT
                        )));
                    }
                    if *rounds == 0 {
                        return Err(Error::new(format!(
                            "power {slug:?} terrain rounds must be >= 1"
                        )));
                    }
                    let start_time_q32 = quantize_nonneg(slug, "start_time", *start_time)?;
                    let move_speed_q32 = quantize_nonneg(slug, "move_speed", *move_speed)?;
                    let move_time_q32 = quantize_nonneg(slug, "move_time", *move_time)?;
                    let interval_q32 = quantize_nonneg(slug, "interval", *interval)?;
                    let life_time_q32 = if *life_time > 0.0 {
                        Some(quantize_nonneg(slug, "life_time", *life_time)?)
                    } else {
                        None
                    };
                    let fire_life_time_q32 = if *fire_life_time > 0.0 {
                        Some(quantize_nonneg(slug, "fire_life_time", *fire_life_time)?)
                    } else {
                        None
                    };
                    let compiled_buff = buff
                        .as_ref()
                        .map(|b| {
                            CompiledBuff::compile(b, doc)
                                .map_err(|e| Error::new(format!("power {slug:?}: {e}")))
                        })
                        .transpose()?;
                    if *kind == TerrainKind::Oil
                        && (*slug == standing_oil_slug || standing_oil.is_none())
                    {
                        standing_oil = Some(StandingOilTemplate {
                            count: *count,
                            rounds: *rounds,
                            radius_q32: shape.sub_radius_q32(),
                            fire_life_time_q32,
                            buff: compiled_buff.clone(),
                        });
                    }
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Terrain {
                            kind: *kind,
                            count: *count,
                            rounds: *rounds,
                            start_time_q32,
                            move_speed_q32,
                            move_time_q32,
                            interval_q32,
                            life_time_q32,
                            fire_life_time_q32,
                            buff: compiled_buff,
                        }),
                    }
                }
                PowerEffectSpec::Support {
                    unit,
                    max_count,
                    per_time,
                    appear,
                    start_time,
                    move_speed,
                    move_time,
                    create_interval,
                } => {
                    let shape = compile_shape(slug, spec.deployment)?;
                    let unit_type_id = doc.ids.units.get(unit).copied().ok_or_else(|| {
                        Error::new(format!("power {slug:?} references unknown unit {unit:?}"))
                    })?;
                    if *max_count == 0 || *per_time == 0 {
                        return Err(Error::new(format!(
                            "power {slug:?} support requires max_count > 0 and per_time > 0"
                        )));
                    }
                    if *move_speed != 0.0 || *move_time != 0.0 {
                        return Err(Error::new(format!(
                            "power {slug:?} support with nonzero move_speed/move_time is not supported"
                        )));
                    }
                    let drop_damage = match appear.as_str() {
                        "airdrop" => true,
                        "transition" | "underground_strike" => false,
                        other => {
                            return Err(Error::new(format!(
                                "power {slug:?} support has unsupported appear kind {other:?}"
                            )));
                        }
                    };
                    let start_time_q32 = quantize_nonneg(slug, "start_time", *start_time)?;
                    let create_interval_q32 =
                        quantize_nonneg(slug, "create_interval", *create_interval)?;
                    let creations = i64::from(max_count.div_ceil(*per_time));
                    let finish_time_q32 = start_time_q32
                        .saturating_add(creations.saturating_mul(create_interval_q32));
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Support {
                            unit_slug: unit.clone(),
                            unit_type_id,
                            max_count: *max_count,
                            per_time: *per_time,
                            drop_damage,
                            start_time_q32,
                            create_interval_q32,
                            finish_time_q32,
                        }),
                    }
                }
                PowerEffectSpec::Waypoint => {
                    let shape = compile_path_shape(slug, spec.deployment)?;
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Waypoint),
                    }
                }
                PowerEffectSpec::DeploymentAction { .. } => CatalogPowerEntry::Unsupported {
                    category: "deployment_action",
                },
            };
            specs.insert(slug.clone(), entry);
        }

        Ok(Self {
            specs,
            standing_shield,
            standing_oil,
        })
    }

    /// Compiles one validated [`BattleSkill`] release into world coordinates.
    ///
    /// # Errors
    ///
    /// Fails closed if the power slug is unknown, belongs to an unsupported
    /// category, has an invalid position count for its shape, or carries a
    /// non-positive `commander_skill_id`.
    pub(crate) fn compile_battle_skill(
        &self,
        team: u32,
        layout_ordinal: usize,
        skill: &BattleSkill,
    ) -> Result<CompiledBattleSkill> {
        let entry = self.specs.get(&skill.type_name).ok_or_else(|| {
            Error::new(format!(
                "battle skill {:?} is not in rules.powers",
                skill.type_name
            ))
        })?;
        let (shape, effect) = match entry {
            CatalogPowerEntry::Supported { shape, effect } => (*shape, (**effect).clone()),
            CatalogPowerEntry::Unsupported { category } => {
                return Err(Error::new(format!(
                    "battle skill {:?} ({category} power) is not enabled in this simulator stage",
                    skill.type_name
                )));
            }
        };
        match shape {
            CompiledPowerShape::Circle { .. } | CompiledPowerShape::RandomCircle { .. } => {
                if skill.positions.len() != 1 {
                    return Err(Error::new(format!(
                        "battle skill {:?} expects 1 position(s), got {}",
                        skill.type_name,
                        skill.positions.len()
                    )));
                }
            }
            CompiledPowerShape::Line { .. } => {
                if skill.positions.len() != 2 {
                    return Err(Error::new(format!(
                        "battle skill {:?} expects 2 position(s), got {}",
                        skill.type_name,
                        skill.positions.len()
                    )));
                }
            }
            CompiledPowerShape::Path { max_positions, .. } => {
                if skill.positions.len() < 2 || skill.positions.len() > max_positions {
                    return Err(Error::new(format!(
                        "battle skill {:?} expects 2..={max_positions} positions, got {}",
                        skill.type_name,
                        skill.positions.len()
                    )));
                }
            }
        }
        let skill_type_id = u32::try_from(skill.commander_skill_id).map_err(|_| {
            Error::new(format!(
                "battle skill {:?} has invalid skill_type_id {}",
                skill.type_name, skill.commander_skill_id
            ))
        })?;
        let layout_ordinal = u32::try_from(layout_ordinal)
            .map_err(|_| Error::new("battle skill layout ordinal exceeds u32"))?;
        let positions = skill
            .positions
            .iter()
            .map(|&pos| world_position_qvec3(pos, team))
            .collect();
        Ok(CompiledBattleSkill {
            team,
            layout_ordinal,
            name: skill.type_name.clone(),
            skill_type_id,
            positions,
            shape,
            effect,
        })
    }

    /// Compiles one standing battlefield shield (`SidePlan.standing_shields`)
    /// into world coordinates using the catalog's shield power specification.
    ///
    /// # Errors
    ///
    /// Fails closed if the active pack declares no shield power.
    pub(crate) fn compile_standing_shield(
        &self,
        team: u32,
        layout_ordinal: usize,
        position: Position,
    ) -> Result<CompiledStandingShield> {
        let template = self.standing_shield.ok_or_else(|| {
            Error::new("standing shield cannot compile: pack declares no shield power")
        })?;
        let layout_ordinal = u32::try_from(layout_ordinal)
            .map_err(|_| Error::new("standing shield layout ordinal exceeds u32"))?;
        let pos = world_position_qvec3(position, team);
        Ok(CompiledStandingShield {
            team,
            layout_ordinal,
            x_q32: pos.x,
            z_q32: pos.z,
            energy: template.energy,
            radius_q32: template.radius_q32,
        })
    }
    /// Compiles one standing battlefield oil field (`SidePlan.standing_oil`)
    /// into world coordinates (rotating red-side cut masks half a turn).
    ///
    /// # Errors
    ///
    /// Fails closed if the active pack declares no oil terrain power or if the
    /// standing oil area does not carry exactly two control points.
    pub(crate) fn compile_standing_oil(
        &self,
        team: u32,
        layout_ordinal: usize,
        area: &OilArea,
    ) -> Result<CompiledStandingOil> {
        let template = self.standing_oil.as_ref().ok_or_else(|| {
            Error::new("standing oil cannot compile: pack declares no oil terrain power")
        })?;
        if area.control_points.len() != 2 {
            return Err(Error::new(format!(
                "standing oil expects 2 control points, got {}",
                area.control_points.len()
            )));
        }
        let layout_ordinal = u32::try_from(layout_ordinal)
            .map_err(|_| Error::new("standing oil layout ordinal exceeds u32"))?;
        let p0 = world_position_qvec3(area.control_points[0], team);
        let p1 = world_position_qvec3(area.control_points[1], team);
        let mut grid_rows = BTreeMap::new();
        for (&sub_index, rows) in &area.grid_rows {
            let world_rows = if team == 1 && !rows.is_empty() {
                mechcore_document::rotate_oil_grid_rows(rows)
            } else {
                rows.clone()
            };
            grid_rows.insert(sub_index, world_rows);
        }
        Ok(CompiledStandingOil {
            team,
            layout_ordinal,
            control_points: [p0, p1],
            grid_rows,
            count: template.count,
            rounds: template.rounds,
            radius_q32: template.radius_q32,
            fire_life_time_q32: template.fire_life_time_q32,
            buff: template.buff.clone(),
        })
    }
}

fn world_position_qvec3(position: Position, team: u32) -> QVec3 {
    let (local_x, local_z) = (i64::from(position.x), i64::from(position.y));
    let (world_x, world_z) = if team == 0 {
        (local_x, local_z)
    } else {
        (-local_x, -local_z)
    };
    QVec3 {
        x: world_x.saturating_mul(Q32_ONE),
        y: 0,
        z: world_z.saturating_mul(Q32_ONE),
    }
}

fn quantize_nonneg(slug: &str, field: &str, value: f64) -> Result<i64> {
    if !value.is_finite() || value < 0.0 {
        return Err(Error::new(format!(
            "power {slug:?}.{field} must be finite and >= 0"
        )));
    }
    decimal_to_q32_trunc(value).map_err(|e| Error::new(format!("power {slug:?}.{field}: {e}")))
}

fn compile_shape(
    slug: &str,
    deployment: Option<pr::BattleSkillDeploymentSpec>,
) -> Result<CompiledPowerShape> {
    let dep = deployment
        .ok_or_else(|| Error::new(format!("power {slug:?} is missing deployment shape")))?;
    match dep.shape {
        BattleSkillShapeSpec::Circle { radius } => {
            if radius <= 0 {
                return Err(Error::new(format!(
                    "power {slug:?} circle radius must be positive"
                )));
            }
            Ok(CompiledPowerShape::Circle {
                radius_q32: radius.saturating_mul(Q32_ONE),
                radius_space: radius.saturating_mul(SPACE_UNITS_PER_METER_SCALE),
            })
        }
        BattleSkillShapeSpec::RandomCircle {
            outer_radius,
            radius,
        } => {
            if radius <= 0 || outer_radius <= radius {
                return Err(Error::new(format!(
                    "power {slug:?} random_circle requires 0 < radius < outer_radius"
                )));
            }
            Ok(CompiledPowerShape::RandomCircle {
                outer_radius_q32: outer_radius.saturating_mul(Q32_ONE),
                sub_radius_q32: radius.saturating_mul(Q32_ONE),
                sub_radius_space: radius.saturating_mul(SPACE_UNITS_PER_METER_SCALE),
            })
        }
        BattleSkillShapeSpec::Line { width, length } => {
            if width <= 0 || length <= 0 {
                return Err(Error::new(format!(
                    "power {slug:?} line width and length must be positive"
                )));
            }
            Ok(CompiledPowerShape::Line {
                sub_radius_q32: width.saturating_mul(Q32_ONE),
                sub_radius_space: width.saturating_mul(SPACE_UNITS_PER_METER_SCALE),
            })
        }
        BattleSkillShapeSpec::Path { .. } => Err(Error::new(format!(
            "power {slug:?} path shape is only valid for waypoint powers"
        ))),
    }
}

fn compile_path_shape(
    slug: &str,
    deployment: Option<pr::BattleSkillDeploymentSpec>,
) -> Result<CompiledPowerShape> {
    let dep = deployment
        .ok_or_else(|| Error::new(format!("power {slug:?} is missing deployment shape")))?;
    if dep.positions < 2 {
        return Err(Error::new(format!(
            "waypoint power {slug:?} requires deployment.positions >= 2"
        )));
    }
    match dep.shape {
        BattleSkillShapeSpec::Path { width, max_segment } => {
            if width <= 0 || max_segment <= 0 {
                return Err(Error::new(format!(
                    "power {slug:?} path width and max_segment must be positive"
                )));
            }
            Ok(CompiledPowerShape::Path {
                width_q32: width.saturating_mul(Q32_ONE),
                width_space: width.saturating_mul(SPACE_UNITS_PER_METER_SCALE),
                max_positions: dep.positions,
            })
        }
        _ => Err(Error::new(format!(
            "waypoint power {slug:?} requires a path deployment shape"
        ))),
    }
}
