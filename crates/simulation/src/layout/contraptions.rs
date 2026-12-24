//! Compiles layout contraptions (interceptors, missiles, and shields) from the
//! active [`BuildCatalog`].

use mechcore_document::build_catalog::{BuildCatalog, ContraptionSpec, MissileBuffRow};
use mechcore_document::fixed::Q32_ONE;
use mechcore_document::{NativeFormation, Placement};

use crate::{
    Error, Result,
    layout::SkillBuff,
    modifier::{ContraptionRates, fixed_to_space},
    rules::{BuffSpec, SPACE_UNITS_PER_METER_SCALE as SPACE},
};

/// Typed contraption role resolved from the active pack's contraption table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContraptionKind {
    Interceptor,
    Missile,
    Shield,
}

#[derive(Debug, Clone)]
pub(crate) struct ShieldRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) layout_name: String,
    pub(crate) energy: i64,
    pub(crate) effect_type: i32,
    pub(crate) effect_range_type: i32,
    pub(crate) radius: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct MissileRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) layout_name: String,
    pub(crate) count: i32,
    pub(crate) damage: i32,
    pub(crate) max_life: i32,
    pub(crate) effect_type: i32,
    pub(crate) effect_range_type: i32,
    pub(crate) trigger_range: i64,
    pub(crate) splash_radius: i64,
    pub(crate) speed: i64,
    pub(crate) interceptible: bool,
    pub(crate) can_attack_construction: bool,
    pub(crate) buff: MissileBuffRow,
}

#[derive(Debug, Clone)]
pub(crate) struct InterceptorRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    pub(crate) layout_name: String,
    pub(crate) max_life: i32,
    pub(crate) exp: i32,
    pub(crate) slot_size: i32,
    pub(crate) path_radius: i32,
    pub(crate) collider_priority: i32,
    pub(crate) attack: i32,
    pub(crate) effect_type: i32,
    pub(crate) effect_range_type: i32,
    pub(crate) range_max: i64,
    pub(crate) range_min: i64,
    pub(crate) prepare_time: i64,
    pub(crate) interval: i64,
    pub(crate) cooling_time: i64,
    pub(crate) rise_interval: i64,
    pub(crate) decline: i64,
    pub(crate) lower_limit: i64,
    pub(crate) rise: i64,
    pub(crate) judgment_probability: i64,
}

/// Compiled interception parameters: tick durations, whole attack points, and
/// Q32.32 reach bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Interception {
    /// Initial interception attack power subtracted per hit at full strength.
    pub(crate) attack: i64,
    /// Attack power lost per interception hit (`attack * decline`, truncated).
    pub(crate) decline: i64,
    /// Minimum interception attack power floor (`attack * lower_limit`, truncated).
    pub(crate) lower: i64,
    /// Attack power restored per recovery tick (`attack * rise`, truncated).
    pub(crate) rise: i64,
    /// Projectile reach interval `[range_min_q32, range_max_q32)` in Q32.32
    /// metres.
    pub(crate) range_min_q32: i64,
    pub(crate) range_max_q32: i64,
    pub(crate) prepare_ticks: u32,
    pub(crate) interval_ticks: u32,
    pub(crate) cooling_ticks: u32,
    pub(crate) rise_ticks: u32,
    /// Hit probability in thousandths (0..=1000) compared against a `[0, 1000)`
    /// random draw.
    pub(crate) probability: i32,
}

/// One interceptor contraption placed on the board as a team building.
#[derive(Debug, Clone)]
pub(crate) struct InterceptorBuilding {
    pub(crate) deployment_index: i32,
    pub(crate) type_name: String,
    pub(crate) team: u32,
    /// Centre coordinates in space units (millimetres).
    pub(crate) x: i64,
    pub(crate) z: i64,
    /// Collision radius in space units derived from `path_radius`.
    pub(crate) radius: i64,
    pub(crate) life: i32,
    pub(crate) exp: i32,
    pub(crate) collider_priority: i32,
    pub(crate) interception: Interception,
}

/// One missile contraption standing on the board until it fires.
#[derive(Debug, Clone)]
pub(crate) struct MissileMine {
    pub(crate) deployment_index: i32,
    pub(crate) type_name: String,
    pub(crate) team: u32,
    /// Where it stands, in space units, a thousand to the metre.
    pub(crate) x: i64,
    pub(crate) z: i64,
    /// An enemy's edge nearer than this, Q32.32 metres, sets it off.
    pub(crate) trigger_range_q32: i64,
    /// What it fires.
    pub(crate) shot: MissileShot,
}

/// The projectile a missile fires and what its hit does, read off its row.
#[derive(Debug, Clone)]
pub(crate) struct MissileShot {
    pub(crate) damage: i64,
    /// In space units.
    pub(crate) splash_radius: i64,
    /// Space units a second.
    pub(crate) speed: i64,
    pub(crate) life: i64,
    pub(crate) interceptible: bool,
    /// The buff its hit writes on every unit it strikes.
    pub(crate) buff: SkillBuff,
}

/// One energy shield sphere placed on the battlefield for a side.
#[derive(Debug, Clone)]
pub(crate) struct ShieldPlacement {
    pub(crate) deployment_index: Option<i32>,
    pub(crate) team: u32,
    /// Centre coordinates in space units (millimetres).
    pub(crate) x: i64,
    pub(crate) z: i64,
    /// Shield radius in Q32.32 metres.
    pub(crate) radius_q32: i64,
    /// Maximum initial shield energy.
    pub(crate) energy: i64,
    pub(crate) kind: ShieldKind,
}

/// Origin category of a battlefield energy shield.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShieldKind {
    /// Deployed as a shield contraption.
    Contraption,
    /// Placed by a commander battle skill.
    CommanderSkill,
}

/// Every interceptor, missile and shield the build holds, by the id a layout
/// compiles to.
#[derive(Debug, Clone)]
pub(crate) struct Contraptions {
    interceptors: Vec<InterceptorRow>,
    missiles: Vec<MissileRow>,
    shields: Vec<ShieldRow>,
}

impl Contraptions {
    /// Loads contraption rows from [`BuildCatalog`].
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_build_catalog(raw: &BuildCatalog) -> Self {
        let mut interceptors = Vec::new();
        let mut missiles = Vec::new();
        let mut shields = Vec::new();
        for (layout_name, spec) in &raw.contraptions {
            match spec {
                ContraptionSpec::Shield {
                    id,
                    name,
                    energy,
                    effect_type,
                    effect_range_type,
                    radius,
                    ..
                } => shields.push(ShieldRow {
                    id: *id,
                    name: name.clone(),
                    layout_name: layout_name.clone(),
                    energy: *energy,
                    effect_type: *effect_type,
                    effect_range_type: *effect_range_type,
                    radius: *radius,
                }),
                ContraptionSpec::Missile {
                    id,
                    name,
                    count,
                    damage,
                    max_life,
                    effect_type,
                    effect_range_type,
                    trigger_range,
                    splash_radius,
                    speed,
                    interceptible,
                    can_attack_construction,
                    buff,
                    ..
                } => missiles.push(MissileRow {
                    id: *id,
                    name: name.clone(),
                    layout_name: layout_name.clone(),
                    count: *count,
                    damage: *damage,
                    max_life: *max_life,
                    effect_type: *effect_type,
                    effect_range_type: *effect_range_type,
                    trigger_range: *trigger_range,
                    splash_radius: *splash_radius,
                    speed: *speed,
                    interceptible: *interceptible,
                    can_attack_construction: *can_attack_construction,
                    buff: buff.clone(),
                }),
                ContraptionSpec::Interceptor {
                    id,
                    name,
                    max_life,
                    exp,
                    slot_size,
                    path_radius,
                    collider_priority,
                    attack,
                    effect_type,
                    effect_range_type,
                    range_max,
                    range_min,
                    prepare_time,
                    interval,
                    cooling_time,
                    rise_interval,
                    decline,
                    lower_limit,
                    rise,
                    judgment_probability,
                    ..
                } => interceptors.push(InterceptorRow {
                    id: *id,
                    name: name.clone(),
                    layout_name: layout_name.clone(),
                    max_life: *max_life,
                    exp: *exp,
                    slot_size: *slot_size,
                    path_radius: *path_radius,
                    collider_priority: *collider_priority,
                    attack: *attack,
                    effect_type: *effect_type,
                    effect_range_type: *effect_range_type,
                    range_max: *range_max,
                    range_min: *range_min,
                    prepare_time: *prepare_time,
                    interval: *interval,
                    cooling_time: *cooling_time,
                    rise_interval: *rise_interval,
                    decline: *decline,
                    lower_limit: *lower_limit,
                    rise: *rise,
                    judgment_probability: *judgment_probability,
                }),
            }
        }
        Self {
            interceptors,
            missiles,
            shields,
        }
    }

    /// Resolves the typed role of a contraption by its pack layout slug.
    pub(crate) fn kind(&self, layout_name: &str) -> Option<ContraptionKind> {
        if self
            .interceptors
            .iter()
            .any(|row| row.layout_name == layout_name)
        {
            Some(ContraptionKind::Interceptor)
        } else if self
            .missiles
            .iter()
            .any(|row| row.layout_name == layout_name)
        {
            Some(ContraptionKind::Missile)
        } else if self
            .shields
            .iter()
            .any(|row| row.layout_name == layout_name)
        {
            Some(ContraptionKind::Shield)
        } else {
            None
        }
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Ok(Self::from_build_catalog(&doc.raw))
    }

    /// Compiles a shield contraption placement on its side's half, scaling
    /// its base energy by `rates.shield_energy`.
    ///
    /// # Errors
    ///
    /// Returns an error naming the shield when its catalog row specifies an
    /// unsupported effect configuration.
    pub(crate) fn shield(
        &self,
        team: u32,
        placement: &Placement,
        rates: ContraptionRates,
    ) -> Result<ShieldPlacement> {
        let NativeFormation::Contraption(id) = placement.native else {
            return Err(Error::new(format!(
                "placement {:?} is not a contraption",
                placement.type_name
            )));
        };
        let row = self
            .shields
            .iter()
            .find(|row| row.id == id && row.layout_name == placement.type_name)
            .ok_or_else(|| {
                Error::new(format!(
                    "contraption {id} ({:?}) is not a shield of the table",
                    placement.type_name
                ))
            })?;
        if (row.effect_type, row.effect_range_type) != (7, 0) || row.radius <= 0 || row.energy <= 0
        {
            return Err(Error::new(format!(
                "shield {id} ({}) has effect type {} over range type {}, which this build does \
                 not read",
                row.name, row.effect_type, row.effect_range_type
            )));
        }
        let (local_x, local_z) = (
            i64::from(placement.position.x),
            i64::from(placement.position.y),
        );
        let (x, z) = if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        };
        Ok(ShieldPlacement {
            deployment_index: Some(
                placement
                    .index
                    .ok_or_else(|| Error::new("contraption has no deployment index"))?,
            ),
            team,
            x: x * SPACE,
            z: z * SPACE,
            radius_q32: row.radius,
            energy: raised(row.energy, rates.shield_energy),
            kind: ShieldKind::Contraption,
        })
    }

    /// Compiles a missile contraption placement on its side's half, scaling
    /// its base damage by `rates.missile_damage`.
    ///
    /// # Errors
    ///
    /// Returns an error naming the missile when its catalog row uses an
    /// unsupported effect or buff configuration.
    pub(crate) fn missile(
        &self,
        team: u32,
        placement: &Placement,
        rates: ContraptionRates,
    ) -> Result<MissileMine> {
        let NativeFormation::Contraption(id) = placement.native else {
            return Err(Error::new(format!(
                "placement {:?} is not a contraption",
                placement.type_name
            )));
        };
        let row = self
            .missiles
            .iter()
            .find(|row| row.id == id && row.layout_name == placement.type_name)
            .ok_or_else(|| {
                Error::new(format!(
                    "contraption {id} ({:?}) is not a missile of the table",
                    placement.type_name
                ))
            })?;
        let named = format!("missile {id} ({})", row.name);
        if row.count != 1 || (row.effect_type, row.effect_range_type) != (7, 0) {
            return Err(Error::new(format!(
                "{named} fires {} with effect type {} over range type {}, which this build does \
                 not read",
                row.count, row.effect_type, row.effect_range_type
            )));
        }
        if !row.can_attack_construction {
            return Err(Error::new(format!(
                "{named} cannot strike a construction, which this build does not read"
            )));
        }
        if row.buff.can_affect_construction {
            return Err(Error::new(format!(
                "{named}'s buff {} ({}) reaches a construction, which is not measured",
                row.buff.id, row.buff.name
            )));
        }
        let (local_x, local_z) = (
            i64::from(placement.position.x),
            i64::from(placement.position.y),
        );
        let (x, z) = if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        };
        Ok(MissileMine {
            deployment_index: placement
                .index
                .ok_or_else(|| Error::new("contraption has no deployment index"))?,
            type_name: row.layout_name.clone(),
            team,
            x: x * SPACE,
            z: z * SPACE,
            trigger_range_q32: row.trigger_range,
            shot: MissileShot {
                damage: raised(i64::from(row.damage), rates.missile_damage),
                splash_radius: fixed_to_space(row.splash_radius),
                speed: fixed_to_space(row.speed),
                life: i64::from(row.max_life),
                interceptible: row.interceptible,
                buff: SkillBuff {
                    spec: BuffSpec::from_missile_buff_row(&row.buff),
                    ticks: ticks(row.buff.duration)?,
                    step_ticks: 0,
                },
            },
        })
    }

    /// Compiles an interceptor contraption placement on its side's half.
    ///
    /// # Errors
    ///
    /// Returns an error naming the interceptor when its row specifies
    /// sub-100% hit probability or an unsupported effect configuration.
    pub(crate) fn interceptor(
        &self,
        team: u32,
        placement: &Placement,
    ) -> Result<InterceptorBuilding> {
        let NativeFormation::Contraption(id) = placement.native else {
            return Err(Error::new(format!(
                "placement {:?} is not a contraption",
                placement.type_name
            )));
        };
        let row = self
            .interceptors
            .iter()
            .find(|row| row.id == id && row.layout_name == placement.type_name)
            .ok_or_else(|| {
                Error::new(format!(
                    "contraption {id} ({:?}) is not an interceptor of the table",
                    placement.type_name
                ))
            })?;
        let named = format!("interceptor {id} ({})", row.name);
        if (row.effect_type, row.effect_range_type) != (7, 0) {
            return Err(Error::new(format!(
                "{named} has effect type {} over range type {}, which this build does not read",
                row.effect_type, row.effect_range_type
            )));
        }
        if row.slot_size <= 0 || row.max_life <= 0 {
            return Err(Error::new(format!(
                "{named} has slot size {} and life {}",
                row.slot_size, row.max_life
            )));
        }
        let (local_x, local_z) = (
            i64::from(placement.position.x),
            i64::from(placement.position.y),
        );
        let (x, z) = if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        };
        let interception = InterceptNumbers {
            attack: row.attack,
            range_max: row.range_max,
            range_min: row.range_min,
            prepare_time: row.prepare_time,
            interval: row.interval,
            cooling_time: row.cooling_time,
            rise_interval: row.rise_interval,
            decline: row.decline,
            lower_limit: row.lower_limit,
            rise: row.rise,
            judgment_probability: row.judgment_probability,
        }
        .interception(&named)?;
        Ok(InterceptorBuilding {
            deployment_index: placement
                .index
                .ok_or_else(|| Error::new("contraption has no deployment index"))?,
            type_name: row.layout_name.clone(),
            team,
            x: x * SPACE,
            z: z * SPACE,
            radius: i64::from(row.path_radius) * SPACE,
            life: row.max_life,
            exp: row.exp,
            collider_priority: row.collider_priority,
            interception,
        })
    }
}

/// Raw interception parameters shared by interceptor contraptions and unit
/// interception technologies: integer attack power plus Q32.32 seconds, metres,
/// and rates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct InterceptNumbers {
    pub(crate) attack: i32,
    pub(crate) range_max: i64,
    pub(crate) range_min: i64,
    pub(crate) prepare_time: i64,
    pub(crate) interval: i64,
    pub(crate) cooling_time: i64,
    pub(crate) rise_interval: i64,
    pub(crate) decline: i64,
    pub(crate) lower_limit: i64,
    pub(crate) rise: i64,
    pub(crate) judgment_probability: i64,
}

impl InterceptNumbers {
    /// Converts raw interception parameters into tick counts and truncated
    /// attack-point deltas.
    ///
    /// # Errors
    ///
    /// Returns an error naming the source when hit probability is below 1.0
    /// (`Q32_ONE`) or a duration cannot be represented as a tick count.
    pub(crate) fn interception(&self, named: &str) -> Result<Interception> {
        if self.judgment_probability != Q32_ONE {
            return Err(Error::new(format!(
                "{named} hits with probability {}, and a hit that can miss is not measured",
                self.judgment_probability
            )));
        }
        let attack = i64::from(self.attack);
        Ok(Interception {
            attack,
            decline: scaled(attack, self.decline),
            lower: scaled(attack, self.lower_limit),
            rise: scaled(attack, self.rise),
            range_min_q32: self.range_min,
            range_max_q32: self.range_max,
            prepare_ticks: ticks(self.prepare_time)?,
            interval_ticks: ticks(self.interval)?,
            cooling_ticks: ticks(self.cooling_time)?,
            rise_ticks: ticks(self.rise_interval)?,
            probability: 1_000,
        })
    }
}

/// Multiplies whole points by a Q32.32 rate and truncates toward negative
/// infinity (`>> 32`), preserving exact fixed-point rounding of rates slightly
/// below their decimal representations.
fn scaled(points: i64, rate_raw: i64) -> i64 {
    let product = i128::from(points) * i128::from(rate_raw);
    i64::try_from(product >> 32).unwrap_or(i64::MAX)
}

/// Scales a contraption's base energy or damage by `(1 + rate_raw)` in Q32.32
/// and truncates back to an integer.
fn raised(points: i64, rate_raw: i64) -> i64 {
    scaled(points, Q32_ONE.saturating_add(rate_raw))
}

/// Converts a Q32.32 duration in seconds to whole logic ticks (e.g. 0.1 s = 2
/// ticks at 20 Hz).
fn ticks(seconds_raw: i64) -> Result<u32> {
    let whole = super::commander_skills::ticks(seconds_raw).map_err(|_| {
        Error::new(format!(
            "an interceptor time of {seconds_raw} is not a tick count"
        ))
    })?;
    u32::try_from(whole).map_err(|_| {
        Error::new(format!(
            "an interceptor time of {seconds_raw} is not a tick count"
        ))
    })
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    /// The numbers the build derives from the one interceptor row, each
    /// truncated as it truncates them.
    #[test]
    fn the_interceptor_row_reads_as_the_build_reads_it() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let layout = mechcore_document::parse_yaml(
            b"kind: layout\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\n  contraptions: [{name: interceptor, index: 0, position: {x: 5, y: -85}}]\nred:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\n",
        )
        .unwrap();
        let plan = mechcore_document::compile_layout(layout).unwrap();
        let blue = Contraptions::load()
            .unwrap()
            .interceptor(0, &plan.blue.contraptions[0])
            .unwrap();
        assert_eq!((blue.x, blue.z, blue.radius), (5_000, -85_000, 3_000));
        let red = Contraptions::load()
            .unwrap()
            .interceptor(1, &plan.blue.contraptions[0])
            .unwrap();
        assert_eq!((red.x, red.z), (-5_000, 85_000));
        let interception = blue.interception;
        assert_eq!(
            (
                interception.attack,
                interception.decline,
                interception.lower,
                interception.rise
            ),
            (60_500, 1_512, 18_149, 60)
        );
        assert_eq!(
            (
                interception.prepare_ticks,
                interception.interval_ticks,
                interception.cooling_ticks,
                interception.rise_ticks
            ),
            (2, 2, 0, 2)
        );
    }
}
