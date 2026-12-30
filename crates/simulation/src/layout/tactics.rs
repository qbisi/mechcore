//! Compilation and fail-closed validation of L1 battlefield tactics
//! (`battle_skills`), standing airdrop shields, and standing oil fields.
//!
//! Reads [`mechcore_modpack::pack_rules::TacticSpec`] declarations from
//! `ModPack` v2 `CompiledCatalog` by canonical slug without hardcoding any
//! commercial power names or IDs. Non-combat power categories
//! (`deployment_action`) fail closed when referenced in a layout.

use std::collections::BTreeMap;

use mechcore_document::{BattleSkill, CompiledCatalog, Position, StandingOil, StandingShield};
use mechcore_frame::QVec3;
use mechcore_modpack::{
    fixed::Q32_ONE,
    pack_rules::{
        self as pr, BattleSkillShapeSpec, TacticEffectSpec, TerrainKind, decimal_to_q32_trunc,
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

/// Compiled catalog of battlefield tactics keyed by canonical slug.
#[derive(Debug, Clone)]
pub(crate) struct PowerConfigs {
    specs: BTreeMap<String, CatalogPowerEntry>,
}

impl PowerConfigs {
    /// Compiles every [`pr::TacticSpec`] declared in `doc.rules.tactics`.
    ///
    /// Supported categories (`damage`, `buff`, `shield`, `terrain`) are
    /// quantized and validated eagerly; unsupported categories
    /// (`deployment_action`) are recorded so layouts referencing them fail
    /// closed by name and category.
    ///
    /// # Errors
    ///
    /// Fails closed if any supported power violates numeric, shape, or buff
    /// compilation invariants.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let mut specs = BTreeMap::new();

        for (slug, spec) in &doc.rules.tactics {
            let entry = match &spec.effect {
                TacticEffectSpec::Damage {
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
                TacticEffectSpec::Buff {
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
                TacticEffectSpec::Shield {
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
                TacticEffectSpec::Terrain {
                    count,
                    start_time,
                    move_speed,
                    move_time,
                    interval,
                    ..
                } => {
                    let shape = compile_shape(slug, spec.deployment)?;
                    if *count == 0 || *count > pr::MAX_POWER_SUB_EFFECT_COUNT {
                        return Err(Error::new(format!(
                            "power {slug:?} terrain count {count} must be in 1..={}",
                            pr::MAX_POWER_SUB_EFFECT_COUNT
                        )));
                    }
                    let terrain = spec
                        .terrain_spec(&format!("power {slug:?}"))
                        .map_err(Error::new)?
                        .ok_or_else(|| {
                            Error::new(format!("power {slug:?} missing terrain specification"))
                        })?;
                    let start_time_q32 = quantize_nonneg(slug, "start_time", *start_time)?;
                    let move_speed_q32 = quantize_nonneg(slug, "move_speed", *move_speed)?;
                    let move_time_q32 = quantize_nonneg(slug, "move_time", *move_time)?;
                    let interval_q32 = quantize_nonneg(slug, "interval", *interval)?;
                    let compiled_buff = terrain
                        .buff
                        .as_ref()
                        .map(|b| {
                            CompiledBuff::compile(b, doc)
                                .map_err(|e| Error::new(format!("power {slug:?}: {e}")))
                        })
                        .transpose()?;
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Terrain {
                            kind: terrain.kind,
                            count: *count,
                            rounds: terrain.rounds,
                            start_time_q32,
                            move_speed_q32,
                            move_time_q32,
                            interval_q32,
                            life_time_q32: terrain.life_time_q32,
                            fire_life_time_q32: terrain.fire_life_time_q32,
                            buff: compiled_buff,
                        }),
                    }
                }
                TacticEffectSpec::Support {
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
                TacticEffectSpec::Waypoint => {
                    let shape = compile_path_shape(slug, spec.deployment)?;
                    CatalogPowerEntry::Supported {
                        shape,
                        effect: Box::new(CompiledPowerEffect::Waypoint),
                    }
                }
                TacticEffectSpec::DeploymentAction { .. } => CatalogPowerEntry::Unsupported {
                    category: "deployment_action",
                },
            };
            specs.insert(slug.clone(), entry);
        }

        Ok(Self { specs })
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
                "battle skill {:?} is not in rules.tactics",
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
    /// into world coordinates using its own originating shield power spec.
    ///
    /// # Errors
    ///
    /// Fails closed if the standing shield's power slug is unknown or not a
    /// shield power.
    pub(crate) fn compile_standing_shield(
        &self,
        team: u32,
        shield: &StandingShield,
    ) -> Result<CompiledStandingShield> {
        let (shape, energy) = match self.specs.get(&shield.type_name) {
            Some(CatalogPowerEntry::Supported { shape, effect }) => match effect.as_ref() {
                CompiledPowerEffect::Shield { energy, .. } => (*shape, *energy),
                _ => {
                    return Err(Error::new(format!(
                        "standing shield {:?} is not a shield power",
                        shield.type_name
                    )));
                }
            },
            _ => {
                return Err(Error::new(format!(
                    "standing shield {:?} is not a supported shield power",
                    shield.type_name
                )));
            }
        };
        let layout_ordinal = u32::try_from(shield.layout_ordinal)
            .map_err(|_| Error::new("standing shield layout ordinal exceeds u32"))?;
        let pos = world_position_qvec3(shield.position, team);
        Ok(CompiledStandingShield {
            team,
            layout_ordinal,
            x_q32: pos.x,
            z_q32: pos.z,
            energy,
            radius_q32: shape.sub_radius_q32(),
        })
    }

    /// Compiles one standing battlefield oil field (`SidePlan.standing_oil`)
    /// into world coordinates using its own originating line-oil power spec
    /// (rotating red-side cut masks by the source radius's template size).
    ///
    /// # Errors
    ///
    /// Fails closed if the standing oil's power slug is not a recoverable
    /// 2-round line-oil terrain power or if the area does not carry two control
    /// points.
    pub(crate) fn compile_standing_oil(
        &self,
        team: u32,
        oil: &StandingOil,
    ) -> Result<CompiledStandingOil> {
        let (radius_q32, count, rounds, fire_life_time_q32, buff) =
            match self.specs.get(&oil.type_name) {
                Some(CatalogPowerEntry::Supported {
                    shape: CompiledPowerShape::Line { sub_radius_q32, .. },
                    effect,
                }) => match effect.as_ref() {
                    CompiledPowerEffect::Terrain {
                        kind: TerrainKind::Oil,
                        count,
                        rounds: 2,
                        fire_life_time_q32,
                        buff,
                        ..
                    } => (
                        *sub_radius_q32,
                        *count,
                        2_u32,
                        *fire_life_time_q32,
                        buff.clone(),
                    ),
                    _ => {
                        return Err(Error::new(format!(
                            "standing oil {:?} is not a recoverable 2-round line oil power",
                            oil.type_name
                        )));
                    }
                },
                _ => {
                    return Err(Error::new(format!(
                        "standing oil {:?} is not a recoverable line oil power",
                        oil.type_name
                    )));
                }
            };
        if oil.area.control_points.len() != 2 {
            return Err(Error::new(format!(
                "standing oil {:?} expects 2 control points, got {}",
                oil.type_name,
                oil.area.control_points.len()
            )));
        }
        let tpl = mechcore_document::skill_effects::circle_grid_template(radius_q32)
            .map_err(Error::new)?;
        let layout_ordinal = u32::try_from(oil.layout_ordinal)
            .map_err(|_| Error::new("standing oil layout ordinal exceeds u32"))?;
        let p0 = world_position_qvec3(oil.area.control_points[0], team);
        let p1 = world_position_qvec3(oil.area.control_points[1], team);
        let mut grid_rows = BTreeMap::new();
        for (&sub_index, rows) in &oil.area.grid_rows {
            let world_rows = if team == 1 && !rows.is_empty() {
                mechcore_document::rotate_oil_grid_rows_sized(rows, tpl.size.1)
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
            count,
            rounds,
            radius_q32,
            fire_life_time_q32,
            buff,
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
            "power {slug:?} path shape is only valid for waypoint tactics"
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mechcore_document::CompiledCatalog;

    use crate::{SimulationCatalog, layout::prepare};

    #[test]
    fn multi_source_standing_powers_preserve_specs_ordinals_and_sized_red_rotation() {
        let base = mechcore_modpack::testing::sandbox_pack();
        let mut rules = (*base.rules).clone();
        rules.tactics.insert(
            "aa_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":60},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":4,"rounds":2,"start_time":0,"fire_life_time":8}}"#,
            )
            .unwrap(),
        );
        rules.tactics.insert(
            "zz_shield".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":40},"map_rule":"overlap"},"effect":{"category":"shield","energy":15000,"start_time":0}}"#,
            )
            .unwrap(),
        );
        let doc = CompiledCatalog::from_rules(Arc::new(rules), None).unwrap();
        let catalog = SimulationCatalog::from_document(Arc::new(doc)).unwrap();
        let layout = catalog
            .document
            .parse_layout_yaml(
                br"kind: layout
round: 2
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
    tactics:
      - {name: zz_shield, standing: {position: {x: 40, y: -100}}}
      - {name: shield_drop, standing: {position: {x: -40, y: -100}}}
      - {name: aa_oil, standing: {control_points: [{x: -30, y: 20}, {x: 30, y: 20}]}}
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
    tactics:
      - {name: aa_oil, standing: {control_points: [{x: -30, y: 20}, {x: 30, y: 20}], grid_rows: {0: [1, 0, 0, 0, 0, 0, 0, 0]}}}
",
            )
            .unwrap();
        let (_, compiled, _) = prepare(layout, &catalog).unwrap();
        // Blue normalized ordinals: 0=aa_oil, 1=shield_drop, 2=zz_shield.
        assert_eq!(compiled.standing_shields.len(), 2);
        assert_eq!(
            (
                compiled.standing_shields[0].layout_ordinal,
                compiled.standing_shields[0].energy,
                compiled.standing_shields[0].radius_q32 >> 32,
            ),
            (1, 40_000, 70)
        );
        assert_eq!(
            (
                compiled.standing_shields[1].layout_ordinal,
                compiled.standing_shields[1].energy,
                compiled.standing_shields[1].radius_q32 >> 32,
            ),
            (2, 15_000, 40)
        );
        assert_eq!(compiled.standing_oil.len(), 2);
        assert_eq!(
            (
                compiled.standing_oil[0].team,
                compiled.standing_oil[0].layout_ordinal,
                compiled.standing_oil[0].count,
                compiled.standing_oil[0].radius_q32 >> 32,
            ),
            (0, 0, 4, 20)
        );
        // Red aa_oil uses 8x8 rotation: row 0 bit 0 -> row 7 bit 7 (1 << 7).
        assert_eq!(
            compiled.standing_oil[1].grid_rows[&0],
            vec![0, 0, 0, 0, 0, 0, 0, 1 << 7]
        );
    }
}
