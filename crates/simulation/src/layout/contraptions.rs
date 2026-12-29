//! Compilation and fail-closed validation of battlefield contraptions
//! (shield domes, sentry missiles, and missile interceptors).
//!
//! Reads [`mechcore_modpack::pack_rules::ContraptionSpec`] declarations from
//! `ModPack` v2 `CompiledCatalog` by canonical slug.

use std::collections::BTreeMap;

use mechcore_document::{CompiledCatalog, NativeFormation, Placement};
use mechcore_modpack::{
    fixed::{LOGIC_DELTA_RAW, Q32_ONE},
    pack_rules::{self as pr, BuffDuration, decimal_to_q32_trunc},
};

use crate::{
    Error, Result,
    data::{Correction, Entry, Index},
    modifier::CompiledInterceptConfig,
    rules::{CONSTRUCTION_BUILDING_TYPE, SPACE_UNITS_PER_METER_SCALE, quantize_space},
};

const BUFF_SOURCE: &str = "BuffSystem";

/// Pre-compiled timed stat-overlay buff applied on a sentry missile impact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledContraptionBuff {
    pub(crate) buff_id: u32,
    pub(crate) ticks: u32,
    pub(crate) debuff: bool,
    pub(crate) entries: Vec<Entry>,
}

/// One deployed sentry missile contraption compiled into world coordinates with
/// side-wide `mine_damage_rate` scaling already applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledMissileContraption {
    pub(crate) team: u32,
    pub(crate) contraption_index: i32,
    pub(crate) name: String,
    pub(crate) x: i64,
    pub(crate) z: i64,
    pub(crate) x_q32: i64,
    pub(crate) z_q32: i64,
    pub(crate) damage: i64,
    pub(crate) max_life: i64,
    pub(crate) trigger_range_q32: i64,
    pub(crate) splash_radius: i64,
    pub(crate) speed: i64,
    pub(crate) interceptible: bool,
    pub(crate) buff: Option<CompiledContraptionBuff>,
}

/// One deployed missile interceptor contraption compiled into world-space
/// building coordinates and Q32.32 interception parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledInterceptorContraption {
    pub(crate) team: u32,
    pub(crate) contraption_index: i32,
    pub(crate) name: String,
    pub(crate) building_type_id: u32,
    pub(crate) x: i64,
    pub(crate) z: i64,
    pub(crate) radius: i64,
    pub(crate) life: i64,
    pub(crate) exp: i64,
    pub(crate) collider_priority: i32,
    pub(crate) intercept: CompiledInterceptConfig,
}

/// One deployed battlefield shield contraption compiled into world coordinates
/// with side-wide `shield_energy_rate` scaling already applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompiledShieldContraption {
    pub(crate) team: u32,
    pub(crate) contraption_index: i32,
    pub(crate) x_q32: i64,
    pub(crate) z_q32: i64,
    pub(crate) energy: i64,
    pub(crate) radius_q32: i64,
}

/// Result of compiling one layout contraption placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledContraption {
    Shield(CompiledShieldContraption),
    Missile(CompiledMissileContraption),
    Interceptor(CompiledInterceptorContraption),
}

#[derive(Debug, Clone)]
enum CompiledContraptionSpec {
    Shield {
        energy: i64,
        radius_q32: i64,
    },
    Missile {
        damage: i64,
        max_life: i64,
        trigger_range_q32: i64,
        splash_radius: i64,
        speed: i64,
        interceptible: bool,
        buff: Option<CompiledContraptionBuff>,
    },
    Interceptor {
        max_life: i64,
        exp: i64,
        radius: i64,
        collider_priority: i32,
        intercept: CompiledInterceptConfig,
    },
}

/// Compiled contraption specifications keyed by canonical slug.
#[derive(Debug, Clone)]
pub(crate) struct ContraptionConfigs {
    specs: BTreeMap<String, CompiledContraptionSpec>,
}

impl ContraptionConfigs {
    /// Compiles every [`pr::ContraptionSpec`] entry declared in
    /// `doc.rules.contraptions`.
    ///
    /// # Errors
    ///
    /// Fails closed if any supported contraption field violates numeric or
    /// quantization invariants.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let mut specs = BTreeMap::new();
        for (slug, spec) in &doc.rules.contraptions {
            let compiled = match spec {
                pr::ContraptionSpec::Shield { energy, radius, .. } => {
                    if *energy <= 0 || i32::try_from(*energy).is_err() {
                        return Err(Error::new(format!(
                            "shield contraption {slug:?} energy {energy} must be in 1..=i32::MAX"
                        )));
                    }
                    let radius_q32 = decimal_to_q32_trunc(*radius).map_err(|e| {
                        Error::new(format!("shield contraption {slug:?}.radius: {e}"))
                    })?;
                    if radius_q32 <= 0 {
                        return Err(Error::new(format!(
                            "shield contraption {slug:?}.radius must quantize to > 0"
                        )));
                    }
                    CompiledContraptionSpec::Shield {
                        energy: *energy,
                        radius_q32,
                    }
                }
                pr::ContraptionSpec::Missile {
                    damage,
                    max_life,
                    trigger_range,
                    splash_radius,
                    speed,
                    interceptible,
                    buff,
                    ..
                } => {
                    if *damage <= 0 {
                        return Err(Error::new(format!(
                            "missile contraption {slug:?} damage must be positive"
                        )));
                    }
                    if *max_life <= 0 {
                        return Err(Error::new(format!(
                            "missile contraption {slug:?} max_life must be positive"
                        )));
                    }
                    let trigger_range_q32 = decimal_to_q32_trunc(*trigger_range)
                        .map_err(|e| Error::new(format!("missile {slug:?} trigger_range: {e}")))?;
                    if trigger_range_q32 <= 0 {
                        return Err(Error::new(format!(
                            "missile contraption {slug:?} trigger_range must be positive"
                        )));
                    }
                    let splash_radius =
                        quantize_space(*splash_radius, "missile.splash_radius", true)?;
                    let speed = quantize_space(*speed, "missile.speed", false)?;
                    let compiled_buff = buff
                        .as_ref()
                        .map(|b| compile_contraption_buff(doc, slug, b))
                        .transpose()?;
                    CompiledContraptionSpec::Missile {
                        damage: *damage,
                        max_life: *max_life,
                        trigger_range_q32,
                        splash_radius,
                        speed,
                        interceptible: *interceptible,
                        buff: compiled_buff,
                    }
                }
                pr::ContraptionSpec::Interceptor {
                    max_life,
                    exp,
                    path_radius,
                    collider_priority,
                    intercept,
                    ..
                } => {
                    if *max_life <= 0 {
                        return Err(Error::new(format!(
                            "interceptor contraption {slug:?} max_life must be positive"
                        )));
                    }
                    if *exp < 0 {
                        return Err(Error::new(format!(
                            "interceptor contraption {slug:?} exp must be non-negative"
                        )));
                    }
                    if !(1..=16).contains(collider_priority) {
                        return Err(Error::new(format!(
                            "interceptor contraption {slug:?} collider_priority {collider_priority} is outside 1..=16"
                        )));
                    }
                    let radius = quantize_space(*path_radius, "interceptor.path_radius", false)?;
                    let compiled_intercept = CompiledInterceptConfig::compile(intercept)
                        .map_err(|e| Error::new(format!("interceptor {slug:?}: {e}")))?;
                    CompiledContraptionSpec::Interceptor {
                        max_life: *max_life,
                        exp: *exp,
                        radius,
                        collider_priority: *collider_priority,
                        intercept: compiled_intercept,
                    }
                }
            };
            specs.insert(slug.clone(), compiled);
        }
        Ok(Self { specs })
    }

    /// Compiles one validated layout contraption placement into world-space
    /// coordinates, applying `mine_damage_rate` (Q32.32) to missile contraptions
    /// and `shield_energy_rate` (Q32.32) to shield contraptions.
    ///
    /// # Errors
    ///
    /// Fails closed if the placement is not a contraption, names an unknown
    /// slug, lacks a placement index, or scales outside `1..=i32::MAX`.
    pub(crate) fn compile_contraption(
        &self,
        team: u32,
        placement: &Placement,
        mine_damage_rate: i64,
        shield_energy_rate: i64,
    ) -> Result<CompiledContraption> {
        if !matches!(placement.native, NativeFormation::Contraption(_)) {
            return Err(Error::new(format!(
                "placement {:?} is not a battlefield contraption",
                placement.type_name
            )));
        }
        let spec = self.specs.get(&placement.type_name).ok_or_else(|| {
            Error::new(format!(
                "contraption {:?} is not in rules.contraptions",
                placement.type_name
            ))
        })?;
        let contraption_index = placement.index.ok_or_else(|| {
            Error::new(format!(
                "contraption {:?} placement is missing its required index",
                placement.type_name
            ))
        })?;
        let (local_x, local_z) = (
            i64::from(placement.position.x),
            i64::from(placement.position.y),
        );
        let (world_x, world_z) = if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        };
        let x = world_x.saturating_mul(SPACE_UNITS_PER_METER_SCALE);
        let z = world_z.saturating_mul(SPACE_UNITS_PER_METER_SCALE);
        let x_q32 = world_x.saturating_mul(Q32_ONE);
        let z_q32 = world_z.saturating_mul(Q32_ONE);

        match spec {
            CompiledContraptionSpec::Missile {
                damage,
                max_life,
                trigger_range_q32,
                splash_radius,
                speed,
                interceptible,
                buff,
            } => {
                let scaled_damage =
                    scale_missile_damage(&placement.type_name, *damage, mine_damage_rate)?;
                Ok(CompiledContraption::Missile(CompiledMissileContraption {
                    team,
                    contraption_index,
                    name: placement.type_name.clone(),
                    x,
                    z,
                    x_q32,
                    z_q32,
                    damage: scaled_damage,
                    max_life: *max_life,
                    trigger_range_q32: *trigger_range_q32,
                    splash_radius: *splash_radius,
                    speed: *speed,
                    interceptible: *interceptible,
                    buff: buff.clone(),
                }))
            }
            CompiledContraptionSpec::Interceptor {
                max_life,
                exp,
                radius,
                collider_priority,
                intercept,
            } => Ok(CompiledContraption::Interceptor(
                CompiledInterceptorContraption {
                    team,
                    contraption_index,
                    name: placement.type_name.clone(),
                    building_type_id: CONSTRUCTION_BUILDING_TYPE,
                    x,
                    z,
                    radius: *radius,
                    life: *max_life,
                    exp: *exp,
                    collider_priority: *collider_priority,
                    intercept: *intercept,
                },
            )),
            CompiledContraptionSpec::Shield { energy, radius_q32 } => {
                let scaled_energy = scale_contraption_stat(
                    "shield",
                    &placement.type_name,
                    "energy",
                    *energy,
                    shield_energy_rate,
                )?;
                Ok(CompiledContraption::Shield(CompiledShieldContraption {
                    team,
                    contraption_index,
                    x_q32,
                    z_q32,
                    energy: scaled_energy,
                    radius_q32: *radius_q32,
                }))
            }
        }
    }
}

fn scale_missile_damage(name: &str, damage: i64, mine_damage_rate: i64) -> Result<i64> {
    scale_contraption_stat("missile", name, "damage", damage, mine_damage_rate)
}

fn scale_contraption_stat(
    kind: &str,
    name: &str,
    field: &str,
    base: i64,
    rate: i64,
) -> Result<i64> {
    let scaled = if rate == 0 {
        base
    } else {
        let factor_q32 = i128::from(Q32_ONE) + i128::from(rate);
        if factor_q32 <= 0 {
            return Err(Error::new(format!(
                "{kind} contraption {name:?} scaled {field} must be positive"
            )));
        }
        let product = i128::from(base).checked_mul(factor_q32).ok_or_else(|| {
            Error::new(format!(
                "{kind} contraption {name:?} scaled {field} overflows"
            ))
        })?;
        i64::try_from(product >> 32).map_err(|_| {
            Error::new(format!(
                "{kind} contraption {name:?} scaled {field} overflows i64"
            ))
        })?
    };
    if scaled <= 0 || scaled > i64::from(i32::MAX) {
        return Err(Error::new(format!(
            "{kind} contraption {name:?} scaled {field} {scaled} is outside 1..={}",
            i32::MAX
        )));
    }
    Ok(scaled)
}

fn compile_contraption_buff(
    doc: &CompiledCatalog,
    contraption_slug: &str,
    buff: &pr::BuffSpec,
) -> Result<CompiledContraptionBuff> {
    let buff_id = doc.buff_id(&buff.slug).ok_or_else(|| {
        Error::new(format!(
            "contraption {contraption_slug:?} buff {:?} has no resolved buff id",
            buff.slug
        ))
    })?;
    let BuffDuration::Seconds(secs) = buff.duration else {
        return Err(Error::new(format!(
            "contraption {contraption_slug:?} buff {:?} permanent duration is not enabled in this simulator stage",
            buff.slug
        )));
    };
    if !secs.is_finite() || secs <= 0.0 {
        return Err(Error::new(format!(
            "contraption {contraption_slug:?} buff {:?} duration must be positive",
            buff.slug
        )));
    }
    if buff.step_time != 0.0
        || buff.invincible
        || buff.disable_technology
        || buff.disable_recover
        || buff.clear_on_emp
        || !buff.exclude_units.is_empty()
        || buff.life_change_rate != 0.0
        || buff.current_life_rate != 0.0
        || buff.extra_attack_range_rate != 0.0
        || buff.stacking.is_some()
        || buff.on_death_summon.is_some()
    {
        return Err(Error::new(format!(
            "contraption {contraption_slug:?} buff {:?} uses buff features not enabled in this simulator stage",
            buff.slug
        )));
    }
    let duration_q32 = decimal_to_q32_trunc(secs).map_err(|e| {
        Error::new(format!(
            "contraption {contraption_slug:?} buff duration: {e}"
        ))
    })?;
    // Match kernel step conversion: integer division by LOGIC_DELTA_RAW (0.05s).
    let steps = (i128::from(duration_q32) / i128::from(LOGIC_DELTA_RAW)).max(1);
    let ticks = u32::try_from(steps).map_err(|_| {
        Error::new(format!(
            "contraption {contraption_slug:?} buff {:?} duration exceeds u32 ticks",
            buff.slug
        ))
    })?;

    let entries = compile_contraption_buff_entries(buff)?;

    Ok(CompiledContraptionBuff {
        buff_id,
        ticks,
        debuff: buff.debuff,
        entries,
    })
}

fn compile_contraption_buff_entries(buff: &pr::BuffSpec) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (index, val) in [
        (Index::MoveSpeed, buff.move_speed_rate),
        (Index::AttackDamage, buff.damage_rate),
        (Index::AmplifyDamage, buff.amplify_damage_rate),
        (Index::MaxLife, buff.max_life_rate),
        (Index::AttackRange, buff.attack_range_rate),
    ] {
        if val != 0.0 {
            let raw = decimal_to_q32_trunc(val).map_err(Error::new)?;
            if raw != 0 {
                let correction = if raw >= 0 {
                    Correction::Rate {
                        add: raw,
                        reduce: 0,
                    }
                } else {
                    Correction::Rate {
                        add: 0,
                        reduce: -raw,
                    }
                };
                entries.push(Entry {
                    index,
                    source: BUFF_SOURCE.into(),
                    correction,
                });
            }
        }
    }
    for (index, val) in [
        (Index::MoveSpeed, buff.move_speed_value),
        (Index::AttackRange, buff.attack_range_value),
    ] {
        if val != 0.0 {
            let raw = decimal_to_q32_trunc(val).map_err(Error::new)?;
            let mm = i64::try_from(
                i128::from(raw) * i128::from(SPACE_UNITS_PER_METER_SCALE) / i128::from(Q32_ONE),
            )
            .unwrap_or(i64::MAX);
            if mm != 0 {
                entries.push(Entry {
                    index,
                    source: BUFF_SOURCE.into(),
                    correction: Correction::Value(mm),
                });
            }
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modifier::CompiledInterceptConfig;

    #[test]
    fn scale_missile_damage_computes_in_i128_and_fails_closed_on_overflow() {
        assert_eq!(scale_missile_damage("missile", 5_000, 0).unwrap(), 5_000);
        assert_eq!(
            scale_missile_damage("missile", 5_000, 2 * Q32_ONE).unwrap(),
            15_000
        );
        assert_eq!(
            scale_missile_damage("missile", 5_000, Q32_ONE / 2).unwrap(),
            7_500
        );
        // Would silently wrap in 64-bit Q32.32 `q32_raw_mul` / `checked_shl(32)`.
        assert!(scale_missile_damage("missile", 1_500_000_000, 2 * Q32_ONE).is_err());
        assert!(scale_missile_damage("missile", 3_000_000_000, 0).is_err());
        assert!(scale_missile_damage("missile", 5_000, -Q32_ONE).is_err());

        let shield_rate = pr::decimal_to_q32_trunc(0.4).unwrap();
        assert_eq!(
            scale_contraption_stat("shield", "shield", "energy", 40_000, shield_rate).unwrap(),
            55_999
        );
        assert!(
            scale_contraption_stat("shield", "shield", "energy", 1_500_000_000, 2 * Q32_ONE)
                .is_err()
        );
    }

    #[test]
    fn compiled_intercept_config_fails_closed_on_attack_q32_overflow() {
        let mut spec = pr::InterceptSpec {
            attack: 3_000_000_000,
            range_min: 25.0,
            range_max: 150.0,
            prepare_time: 0.1,
            interval: 0.1,
            cooling_time: 0.0,
            rise_interval: 0.1,
            decline: 0.05,
            lower_limit: 0.3,
            rise: 0.001,
            probability: 1.0,
        };
        assert!(CompiledInterceptConfig::compile(&spec).is_err());
        spec.attack = i64::from(i32::MAX);
        let compiled = CompiledInterceptConfig::compile(&spec).unwrap();
        assert_eq!(compiled.attack, i64::from(i32::MAX));
        assert!(compiled.decline_step > 0);
        assert!(compiled.lower_limit_attack >= 1);
    }
}
