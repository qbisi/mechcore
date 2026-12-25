//! Equipment combat modifiers and attached effect sources.
//!
//! The active catalog supplies the `effect` on each `equipments` entry in
//! [`BuildCatalog`]. Plain numeric modifiers map through [`super::effects`]
//! into the shared unit and skill overlay channels, while specialized equipment
//! kinds also provide buffs, lifesteal, auto-recovery, shields, production
//! lines, air-attack toggles, barrier recovery, or composite sub-effects.
//!
//! Any unsupported equipment kind, lifetime flag, field, or targeting category
//! fails closed by name rather than being partially applied.

use std::collections::BTreeMap;
use std::ops::Deref;

use mechcore_document::build_catalog::{BuildCatalog, EquipmentEffectRow};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index},
    rules::UnitConfig,
};

use super::{
    EffectProvider, buffs,
    effects::{self, Fields, PROJECTILE, VALUE_ELSEWHERE},
    sources::{
        AutoRecovery, BuffSource, CarriedShield, EnergyShield, EquipmentAirAttack, LifeSteal,
        ProductionLine, RecoveryState,
    },
};
use mechcore_document::targets::Targets;

/// Supported equipment catalog kinds: plain stat items, deployment-mobility
/// items (no extra combat behavior beyond stat corrections), [`LIFESTEAL`],
/// [`AUTO_RECOVERY`], [`SPLASH`], [`BUFF`], [`IGNORE_BUFF`],
/// [`ENERGY_SHIELD`], [`BARRIER`], [`PRODUCTION`], [`AIR_ATTACK`],
/// [`BARRIER_INTENSIFY`], and [`COMPOSITE`].
const APPLIED: [&str; 13] = [
    "equipmentDatas",
    "mobilityIntensifyEquipmentDatas",
    LIFESTEAL,
    AUTO_RECOVERY,
    SPLASH,
    BUFF,
    IGNORE_BUFF,
    ENERGY_SHIELD,
    BARRIER,
    PRODUCTION,
    AIR_ATTACK,
    BARRIER_INTENSIFY,
    COMPOSITE,
];

/// Catalog kind for air-attack toggling equipment.
const AIR_ATTACK: &str = "airAttackEquipmentDatas";

/// Catalog kind for carried-barrier recovery-enhancing equipment.
const BARRIER_INTENSIFY: &str = "advancedEnergyShieldIntensifyEquipmentDatas";

/// Catalog kind for composite equipment combining multiple sub-effects.
const COMPOSITE: &str = "compositeEquipmentDatas";

/// Buff effect type code for move-speed rate modifiers ignored by speed-immune
/// equipment.
const SPEED_CHANGE_RATE: i32 = 0;

/// Logic ticks per second for converting whole-second barrier recovery timers.
const TICKS_PER_SECOND: u32 = 20;

/// Catalog kind for equipment that grants a unit [`ProductionLine`].
const PRODUCTION: &str = "supportUnitEquipmentDatas";

/// Spawn appearance type 5: spawned units appear at fixed offsets from wearer.
const AT_OFFSETS: i32 = 5;

/// Catalog kind for equipment granting a non-recovering [`CarriedShield`].
const BARRIER: &str = "advancedEnergyShieldEquipmentDatas";

/// Catalog kind for equipment granting a personal [`EnergyShield`].
const ENERGY_SHIELD: &str = "energyShieldEquipmentDatas";

/// Catalog kind for buff-immunity equipment; ignored buff IDs and flags apply
/// from combat start for the entire round (duration 0).
const IGNORE_BUFF: &str = "ignoreBuffEquipmentDatas";

/// Catalog kind for equipment granting [`LifeSteal`].
const LIFESTEAL: &str = "lifestealEquipmentDatas";

/// Catalog kind for equipment granting normal-state [`AutoRecovery`].
const AUTO_RECOVERY: &str = "autoRecoveryEquipmentDatas";

/// Catalog kind for equipment granting a triggered [`BuffSource`].
const BUFF: &str = "buffEquipmentDatas";

/// Catalog kind for equipment that writes an additional splash-range delta.
const SPLASH: &str = "splashEquipmentDatas";

/// Single-source provider priority for equipment (outranks technology priority 0).
const PRIORITY: i32 = 1;

/// Overlay source tag for standard equipment entries.
pub(crate) const SOURCE: &str = "Modifier";

/// Side-wide equipment corrections written directly to the main skill.
pub(crate) const RELATED_SOURCE: &str = "RelatedEquipment";
/// Overlay source tag for critical-unit equipment entries (independently removable).
pub(crate) const IMPORTANT_SOURCE: &str = "ImportantUnitData";

/// Every ordinary equipment's combat effect, by the id a layout compiles to.
#[derive(Debug, Clone)]
pub(crate) struct EquipmentEffects {
    equipment: BTreeMap<i32, Equipment>,
}

/// Buff and effect immunities granted by buff-ignoring equipment.
#[derive(Debug, Clone, Default)]
pub(crate) struct IgnoredBuffs {
    /// Buff IDs ignored by the wearing unit.
    pub(crate) ids: Vec<u32>,
    /// When `true`, control beams cannot convert this unit.
    pub(crate) control_beam: bool,
    /// When `true`, buff move-speed rate modifiers do not affect this unit.
    pub(crate) speed_rate: bool,
}

/// Activation condition gating whether a worn item's effects take effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ActiveCondition {
    /// Always active while worn (condition code 0).
    #[default]
    Always,
    /// Active only when the side has at most `max` deployed formations of the
    /// wearer's unit type (condition code 1).
    LessOrEqualUnitCount(usize),
}

/// Side-wide aura modifier triggered while an equipment item is worn, applying
/// to friendly formations not wearing the excluded item.
#[derive(Debug, Clone)]
pub(crate) struct RelatedOfficer {
    /// Formations wearing this equipment ID are excluded (`effect_values = [0, id]`).
    pub(crate) exclude_equipment_id: i32,
    /// Overlay corrections applied to every other friendly formation.
    pub(crate) effect: Vec<(Channel, Index, Correction)>,
}

#[derive(Debug, Clone)]
pub(crate) struct Equipment {
    /// Targeting category filter for this equipment.
    pub(crate) targets: Targets,
    /// Condition gating whether this equipment is active.
    pub(crate) active_condition: ActiveCondition,
    /// Optional side-wide aura triggered while this equipment is worn.
    pub(crate) related_officer: Option<RelatedOfficer>,
    /// Overlay corrections or fail-closed refusal reason.
    pub(crate) effect: std::result::Result<Vec<(Channel, Index, Correction)>, String>,
    /// Lifesteal source, if this item grants one.
    pub(crate) lifesteal: Option<LifeSteal>,
    /// Periodic self-recovery source, if this item grants one.
    pub(crate) auto_recovery: Option<AutoRecovery>,
    /// Triggered buff source, if this item grants one.
    pub(crate) buff_source: Option<BuffSource>,
    /// Buff and effect immunities granted by this item.
    pub(crate) ignored_buffs: IgnoredBuffs,
    /// Personal energy shield source, if this item grants one.
    pub(crate) energy_shield: Option<EnergyShield>,
    /// Carried battlefield barrier source, if this item grants one.
    pub(crate) carried_shield: Option<CarriedShield>,
    /// Production line attached by this item, if any.
    pub(crate) production: Option<ProductionLine>,
    /// Air-attack toggle settings, if this item grants one.
    pub(crate) air_attack: Option<EquipmentAirAttack>,
    /// Carried-barrier recovery interval in logic ticks, if set.
    pub(crate) barrier_recover_ticks: Option<u32>,
    /// Whether this item marks the wearing unit as critical (its death ends
    /// the round for its side).
    pub(crate) important: bool,
    /// Whether this item's skill overlay corrections also reach extra skills.
    pub(crate) reaches_extra_skills: bool,
}

struct Row<'a> {
    id: i32,
    name: &'a str,
    effect: &'a EquipmentEffectRow,
}

impl Deref for Row<'_> {
    type Target = EquipmentEffectRow;

    fn deref(&self) -> &Self::Target {
        self.effect
    }
}

impl EquipmentEffects {
    /// Loads equipment effects from [`BuildCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if duplicate equipment IDs are present.
    pub(crate) fn from_build_catalog(raw: &BuildCatalog) -> Result<Self> {
        let mut equipment = BTreeMap::new();
        for spec in raw.equipments.values() {
            let row = Row {
                id: spec.id,
                name: &spec.name,
                effect: &spec.effect,
            };
            if equipment.insert(spec.id, Equipment::of(&row)).is_some() {
                return Err(Error::new(format!(
                    "equipment effect table holds equipment {} twice",
                    spec.id
                )));
            }
        }
        Ok(Self { equipment })
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Self::from_build_catalog(&doc.raw)
    }

    /// Whether a worn equipment item's activation condition is met given the
    /// number of deployed formations of its wearer's unit type on the same side.
    ///
    /// # Errors
    ///
    /// Returns an error if the equipment ID is unknown or carries an
    /// unimplemented condition.
    pub(crate) fn is_active(&self, id: i32, same_type_count: usize) -> Result<bool> {
        let equipment = self
            .equipment
            .get(&id)
            .ok_or_else(|| Error::new(format!("unknown equipment {id}")))?;
        if let Err(why) = &equipment.effect {
            return Err(Error::new(why.clone()));
        }
        Ok(match equipment.active_condition {
            ActiveCondition::Always => true,
            ActiveCondition::LessOrEqualUnitCount(max) => same_type_count <= max,
        })
    }

    /// Side-wide aura corrections applied to a deployed formation by other
    /// friendly formations' active equipment carrying a `related_officer`.
    ///
    /// # Errors
    ///
    /// Returns an error if any worn equipment on the side is unknown or
    /// carries an unimplemented related-officer configuration.
    pub(crate) fn related_officer_corrections(
        &self,
        side_active_equipment: &[Vec<i32>],
        own_equipment: &[i32],
    ) -> Result<Vec<(Channel, Entry)>> {
        let mut written = Vec::new();
        for worn in side_active_equipment {
            for &id in worn {
                let equipment = self
                    .equipment
                    .get(&id)
                    .ok_or_else(|| Error::new(format!("unknown equipment {id}")))?;
                if let Err(why) = &equipment.effect {
                    return Err(Error::new(why.clone()));
                }
                let Some(related) = &equipment.related_officer else {
                    continue;
                };
                if own_equipment.contains(&related.exclude_equipment_id) {
                    continue;
                }
                for &(channel, index, correction) in &related.effect {
                    written.push((
                        channel,
                        Entry {
                            index,
                            source: RELATED_SOURCE.into(),
                            correction,
                        },
                    ));
                }
            }
        }
        Ok(written)
    }

    /// What one equipment writes onto the unit wearing it.
    ///
    /// # Errors
    ///
    /// Returns an error naming the equipment when this build cannot apply it,
    /// rather than applying the part of it that it understands.
    pub(crate) fn corrections(&self, id: i32, unit: &UnitConfig) -> Result<Vec<(Channel, Entry)>> {
        let Some(equipment) = self.worn(id, unit)? else {
            return Ok(Vec::new());
        };
        Ok(equipment
            .effect
            .iter()
            .flatten()
            .map(|(channel, index, correction)| {
                (
                    *channel,
                    Entry {
                        index: *index,
                        source: if equipment.important {
                            IMPORTANT_SOURCE
                        } else {
                            SOURCE
                        }
                        .into(),
                        correction: *correction,
                    },
                )
            })
            .collect())
    }

    /// Returns the lifesteal source granted by `id` on `unit`, if any.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn lifesteal(&self, id: i32, unit: &UnitConfig) -> Result<Option<LifeSteal>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.lifesteal))
    }

    /// Returns the hit-event provider associated with `id`, used when sorting
    /// hit providers by minimum source ID.
    pub(crate) fn hit_provider(
        &self,
        id: i32,
        unit: &UnitConfig,
    ) -> Result<Option<EffectProvider>> {
        Ok(self.worn(id, unit)?.and_then(|equipment| {
            if equipment.lifesteal.is_some() {
                Some(EffectProvider::LifeSteal)
            } else if equipment.buff_source.is_some() {
                Some(EffectProvider::Buff)
            } else {
                None
            }
        }))
    }

    /// Returns the periodic self-recovery source granted by `id` on `unit`, if any.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn auto_recovery(&self, id: i32, unit: &UnitConfig) -> Result<Option<AutoRecovery>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.auto_recovery))
    }

    /// Returns the triggered buff source granted by `id` on `unit`, if any.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn buff_source(&self, id: i32, unit: &UnitConfig) -> Result<Option<BuffSource>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.buff_source.clone()))
    }

    /// Returns the personal energy shield source granted by `id` on `unit`, if any.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn energy_shield(&self, id: i32, unit: &UnitConfig) -> Result<Option<EnergyShield>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.energy_shield))
    }

    /// Returns the carried battlefield barrier granted by `id` on `unit`, if any.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn carried_shield(
        &self,
        id: i32,
        unit: &UnitConfig,
    ) -> Result<Option<CarriedShield>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.carried_shield))
    }

    /// Returns the production line attached by `id` on `unit`, if any.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn production(&self, id: i32, unit: &UnitConfig) -> Result<Option<ProductionLine>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.production.clone()))
    }

    /// Whether `id` marks `unit` as a critical unit whose death ends the round
    /// for its side.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn important(&self, id: i32, unit: &UnitConfig) -> Result<bool> {
        Ok(self
            .worn(id, unit)?
            .is_some_and(|equipment| equipment.important))
    }

    /// Returns the buff IDs ignored by `unit` when wearing `id`.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn ignored_buffs(&self, id: i32, unit: &UnitConfig) -> Result<Vec<u32>> {
        Ok(self
            .worn(id, unit)?
            .map(|equipment| equipment.ignored_buffs.ids.clone())
            .unwrap_or_default())
    }

    /// Whether the item keeps every control beam from turning its unit.
    ///
    /// # Errors
    ///
    /// See [`Self::ignored_buffs`].
    pub(crate) fn ignores_control_beam(&self, id: i32, unit: &UnitConfig) -> Result<bool> {
        Ok(self
            .worn(id, unit)?
            .is_some_and(|equipment| equipment.ignored_buffs.control_beam))
    }

    /// Whether the item makes its unit ignore speed-rate buff effects.
    ///
    /// # Errors
    ///
    /// See [`Self::ignored_buffs`].
    pub(crate) fn ignores_speed_rate(&self, id: i32, unit: &UnitConfig) -> Result<bool> {
        Ok(self
            .worn(id, unit)?
            .is_some_and(|equipment| equipment.ignored_buffs.speed_rate))
    }

    /// Returns the air-attack toggle effect granted by `id`, if any.
    ///
    /// # Errors
    ///
    /// See [`Self::corrections`].
    pub(crate) fn air_attack(
        &self,
        id: i32,
        unit: &UnitConfig,
    ) -> Result<Option<EquipmentAirAttack>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.air_attack))
    }

    /// The carried-barrier recovery interval in ticks, if any.
    ///
    /// # Errors
    ///
    /// See [`Self::corrections`].
    pub(crate) fn barrier_recover_ticks(&self, id: i32, unit: &UnitConfig) -> Result<Option<u32>> {
        Ok(self
            .worn(id, unit)?
            .and_then(|equipment| equipment.barrier_recover_ticks))
    }

    /// Whether what one equipment writes onto its unit's skills reaches the
    /// unit's extra skills too.
    pub(crate) fn reaches_extra_skills(&self, id: i32) -> bool {
        self.equipment
            .get(&id)
            .is_some_and(|equipment| equipment.reaches_extra_skills)
    }

    /// One equipment's row, once its effect is known to apply, or nothing
    /// when its targeting does not reach the unit.
    fn worn(&self, id: i32, unit: &UnitConfig) -> Result<Option<&Equipment>> {
        let Some(equipment) = self.equipment.get(&id) else {
            return Err(Error::new(format!(
                "equipment {id} is not in the equipment table"
            )));
        };
        equipment
            .effect
            .as_ref()
            .map_err(|why| Error::new(why.clone()))?;
        if !equipment
            .targets
            .reaches(&unit.category())
            .map_err(Error::new)?
        {
            return Ok(None);
        }
        Ok(Some(equipment))
    }
}

struct ParsedRow {
    effect: std::result::Result<Vec<(Channel, Index, Correction)>, String>,
    active_condition: ActiveCondition,
    related_officer: Option<RelatedOfficer>,
    buff_source: Option<BuffSource>,
    production: Option<ProductionLine>,
    ignored_buffs: IgnoredBuffs,
    air_attack: Option<EquipmentAirAttack>,
    barrier_recover_ticks: Option<u32>,
}

fn parse_row(row: &Row<'_>, who: &str) -> ParsedRow {
    let parsed = (|| -> std::result::Result<_, String> {
        let corrections = corrections_of(row, who)?;
        let active_condition = active_condition_of(row, who)?;
        let related_officer = related_officer_of(row, who)?;
        let buff_source = buff_source_of(row, who)?;
        let production = production_of(row, who)?;
        let ignored_buffs = ignored_buffs_of(row, who)?;
        let air_attack = air_attack_of(row, who)?;
        let barrier_recover_ticks = barrier_recover_ticks_of(row, who)?;
        if row.kind == COMPOSITE && row.composite_effects.is_empty() {
            return Err(format!("{who} has no composite_effects"));
        }
        Ok((
            corrections,
            active_condition,
            related_officer,
            buff_source,
            production,
            ignored_buffs,
            air_attack,
            barrier_recover_ticks,
        ))
    })();
    match parsed {
        Ok((
            corrections,
            active_condition,
            related_officer,
            buff_source,
            production,
            ignored_buffs,
            air_attack,
            barrier_recover_ticks,
        )) => ParsedRow {
            effect: Ok(corrections),
            active_condition,
            related_officer,
            buff_source,
            production,
            ignored_buffs,
            air_attack,
            barrier_recover_ticks,
        },
        Err(why) => ParsedRow {
            effect: Err(why),
            active_condition: ActiveCondition::Always,
            related_officer: None,
            buff_source: None,
            production: None,
            ignored_buffs: IgnoredBuffs::default(),
            air_attack: None,
            barrier_recover_ticks: None,
        },
    }
}

impl Equipment {
    fn of(row: &Row<'_>) -> Self {
        let who = format!("equipment {} ({})", row.id, row.name);
        let targets = if row.units.is_empty() && !row.mech_type.is_empty() {
            Targets::of_list(&row.mech_type, &[], &who)
        } else {
            Targets::Refused(format!(
                "{who} targets mech_type {:?} and units {:?}, which this build \
                 does not read",
                row.mech_type, row.units
            ))
        };
        // Equipment lifesteal is non-disableable by EMP and outranks technology
        // lifesteal via `PRIORITY`.
        let lifesteal = (row.kind == LIFESTEAL).then(|| LifeSteal {
            multiplier_q32: row.lifesteal_multiplier.unwrap_or(0),
            priority: PRIORITY,
            can_disable: false,
            main_skill_effect: row.main_skill_effect,
            extra_skill_effect: row.extra_skill_effect,
        });
        // Equipment auto-recovery operates in the normal (any-state) mode.
        let auto_recovery = (row.kind == AUTO_RECOVERY).then(|| AutoRecovery {
            start_time_q32: row.start_time.unwrap_or(0),
            duration_q32: row.recovery_duration.unwrap_or(0),
            life_rate_q32: row.recovery_life_rate.unwrap_or(0),
            state: RecoveryState::Normal,
            priority: PRIORITY,
        });
        let ParsedRow {
            effect,
            active_condition,
            related_officer,
            buff_source,
            production,
            ignored_buffs,
            air_attack,
            barrier_recover_ticks,
        } = parse_row(row, &who);
        let mut equipment = Self {
            targets,
            active_condition,
            related_officer,
            effect,
            lifesteal,
            auto_recovery,
            buff_source,
            ignored_buffs,
            energy_shield: (row.kind == ENERGY_SHIELD).then(|| EnergyShield {
                life_rate_q32: row.shield_life_rate.unwrap_or(0),
                priority: PRIORITY,
                can_disable: false,
            }),
            carried_shield: (row.kind == BARRIER).then(|| CarriedShield {
                radius: row.barrier_radius.unwrap_or(0),
                energy: row.barrier_energy.unwrap_or(0),
                priority: PRIORITY,
                recover_ticks: 0,
            }),
            production,
            air_attack,
            barrier_recover_ticks,
            important: row.important_unit,
            reaches_extra_skills: row.extra_skill_effect,
        };
        if row.kind == COMPOSITE {
            for sub in &row.composite_effects {
                let sub_row = Row {
                    id: sub.id.unwrap_or(row.id),
                    name: row.name,
                    effect: sub,
                };
                equipment.merge(Self::of(&sub_row));
            }
        }
        equipment
    }

    fn merge(&mut self, sub: Self) {
        match (&mut self.effect, sub.effect) {
            (Ok(list), Ok(sub_list)) => list.extend(sub_list),
            (Ok(_), Err(why)) => self.effect = Err(why),
            (Err(_), _) => {}
        }
        self.lifesteal = self.lifesteal.or(sub.lifesteal);
        self.auto_recovery = self.auto_recovery.or(sub.auto_recovery);
        if self.buff_source.is_none() {
            self.buff_source = sub.buff_source;
        }
        self.ignored_buffs.ids.extend(sub.ignored_buffs.ids);
        self.ignored_buffs.control_beam |= sub.ignored_buffs.control_beam;
        self.ignored_buffs.speed_rate |= sub.ignored_buffs.speed_rate;
        self.energy_shield = self.energy_shield.or(sub.energy_shield);
        self.carried_shield = self.carried_shield.or(sub.carried_shield);
        if self.production.is_none() {
            self.production = sub.production;
        }
        self.air_attack = self.air_attack.or(sub.air_attack);
        if let Some(ticks) = sub.barrier_recover_ticks {
            self.barrier_recover_ticks = Some(
                self.barrier_recover_ticks
                    .unwrap_or(0)
                    .saturating_add(ticks),
            );
        }
        self.important |= sub.important;
        self.reaches_extra_skills |= sub.reaches_extra_skills;
        if self.related_officer.is_none() {
            self.related_officer = sub.related_officer;
        }
    }
}

/// Decodes equipment activation condition codes: 0 (always) or 1 (max same-type
/// formation count).
fn active_condition_of(row: &Row<'_>, who: &str) -> std::result::Result<ActiveCondition, String> {
    match row.active_condition {
        0 => Ok(ActiveCondition::Always),
        1 => {
            let Some(&raw_limit) = row.active_condition_param.first() else {
                return Err(format!(
                    "{who} sets LessOrEqualUnitCount with no active_condition_param"
                ));
            };
            let limit = usize::try_from(raw_limit >> 32).map_err(|_| {
                format!("{who} sets negative LessOrEqualUnitCount limit {raw_limit}")
            })?;
            Ok(ActiveCondition::LessOrEqualUnitCount(limit))
        }
        other => Err(format!(
            "{who} sets EquipmentActiveCondition {other}, which this build does not read"
        )),
    }
}

/// Related-officer effect code 33: applies stat modifiers to friendly
/// formations not wearing the equipment ID specified in `effect_values[1]`.
const MECH_PARAMETER_BY_EQUIPMENT: i32 = 33;

fn related_officer_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<Option<RelatedOfficer>, String> {
    let Some(td) = &row.related_officer else {
        return Ok(None);
    };
    if td.effect_type != MECH_PARAMETER_BY_EQUIPMENT {
        return Err(format!(
            "{who} starts tdOfficer {} with effect_type {}, which this build does not read",
            td.id, td.effect_type
        ));
    }
    let [0, exclude_id] = td.effect_values.as_slice() else {
        return Err(format!(
            "{who} starts tdOfficer {} with effect_values {:?}, which this build does not read",
            td.id, td.effect_values
        ));
    };
    if *exclude_id <= 0 {
        return Err(format!(
            "{who} starts tdOfficer {} with non-positive equipment filter {exclude_id}",
            td.id
        ));
    }
    let effect = effects::corrections(&Fields {
        life_rate: td.life_rate,
        damage_rate: td.damage_rate,
        ..Fields::default()
    });
    Ok(Some(RelatedOfficer {
        exclude_equipment_id: *exclude_id,
        effect,
    }))
}

fn ignored_buffs_of(row: &Row<'_>, who: &str) -> std::result::Result<IgnoredBuffs, String> {
    let mut ignored = IgnoredBuffs {
        ids: row.ignored_buffs.clone(),
        control_beam: row.ignore_controller_beam
            || (row.kind == IGNORE_BUFF && !row.ignores_buff_effect),
        speed_rate: false,
    };
    if row.kind == IGNORE_BUFF {
        if row.ignore_buff_duration.is_some_and(|d| d != 0) {
            return Err(format!(
                "{who} sets ignore_buff_duration, which this build does not read"
            ));
        }
        if row.ignores_buff_effect {
            if row.ignored_buff_effect == Some(SPEED_CHANGE_RATE) {
                ignored.speed_rate = true;
            } else {
                return Err(format!(
                    "{who} ignores BuffEffectType {:?}, and only SpeedChangeRate is read",
                    row.ignored_buff_effect
                ));
            }
        }
    }
    Ok(ignored)
}

fn air_attack_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<Option<EquipmentAirAttack>, String> {
    if row.kind != AIR_ATTACK {
        return Ok(None);
    }
    if row.air_attack_range_value.is_some_and(|v| v != 0)
        || row.ground_attack_range_value.is_some_and(|v| v != 0)
    {
        return Err(format!(
            "{who} sets air/ground attack range offset, which this build does not read"
        ));
    }
    Ok(Some(EquipmentAirAttack {
        inverse: row.inverse_air_attack,
        keep: row.keep_air_attack,
        extra_skills: row.extra_skill_effect,
    }))
}

fn barrier_recover_ticks_of(row: &Row<'_>, who: &str) -> std::result::Result<Option<u32>, String> {
    if row.kind != BARRIER_INTENSIFY {
        return Ok(None);
    }
    if row.barrier_energy_change.is_some_and(|v| v != 0)
        || row.barrier_radius_change.is_some_and(|v| v != 0)
        || row.barrier_energy_per_second.is_some_and(|v| v != 0)
        || row.in_shield_attack_range_value.is_some_and(|v| v != 0)
    {
        return Err(format!(
            "{who} sets barrier intensify fields beyond recover_time, which this build does not read"
        ));
    }
    let Some(seconds) = row.barrier_recover_time else {
        return Ok(None);
    };
    u32::try_from(seconds)
        .ok()
        .and_then(|s| s.checked_mul(TICKS_PER_SECOND))
        .map(Some)
        .ok_or_else(|| format!("{who} has invalid barrier_recover_time {seconds}"))
}

/// The buff a buff row adds as the fight starts ([`buffs::buff_source`]).
fn buff_source_of(row: &Row<'_>, who: &str) -> std::result::Result<Option<BuffSource>, String> {
    if row.kind != BUFF {
        return Ok(None);
    }
    buffs::buff_source(
        who,
        (row.buff_trigger, &row.buff_targets, row.probability),
        &row.buff_cycle,
        false,
        &row.buff_special,
        (row.buff.as_ref(), row.buff_range_item.as_ref()),
    )
    .map(|mut source| {
        source.mech_unit_owned = true;
        Some(source)
    })
}

/// The production line a production row runs, or why this build will not
/// apply the row: one that makes its units anywhere but at its offsets, at a
/// level of its own, with a life rate or with a cap on all it makes.
fn production_of(row: &Row<'_>, who: &str) -> std::result::Result<Option<ProductionLine>, String> {
    if row.kind != PRODUCTION {
        return Ok(None);
    }
    let Some(line) = &row.production else {
        return Err(format!("{who} names no production"));
    };
    let unread = [
        (line.appear_type != AT_OFFSETS, "an appearType other than 5"),
        (line.unit_level != 0, "a unitLevel"),
        (line.max_create_count != 0, "a maxCreateCount"),
        (line.unit_life_rate != 0, "a unitLifeChangerate"),
        (line.positions.is_empty(), "no positions"),
    ];
    if let Some((_, what)) = unread.iter().find(|(set, _)| *set) {
        return Err(format!(
            "{who} runs a production line with {what}, which is not read"
        ));
    }
    Ok(Some(ProductionLine {
        unit_type_id: line.support_unit_id,
        source_id: row.id,
        max_batch: line.max_batch,
        max_alive: line.max_alive,
        per_time: line.create_count_per_time,
        interval_q32: line.create_duration,
        offsets: line
            .positions
            .iter()
            .map(|offset| (offset.x, offset.z))
            .collect(),
        // Fixed 1-second appear delay for offset-placed equipment spawns.
        appear_q32: 1 << 32,
        parent_level: false,
        body_frame: false,
        arrival: super::sources::Arrival::InPlace,
        make_corrections: Vec::new(),
        gated: false,
        technology: None,
    }))
}

/// Extracts numeric overlay corrections for an equipment row, failing closed
/// on unsupported kinds, lifetime flags, or fields.
///
/// Main-skill reach is gated by `main_skill_effect`; extra-skill reach is
/// exposed via [`EquipmentEffects::reaches_extra_skills`].
fn corrections_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<Vec<(Channel, Index, Correction)>, String> {
    if !APPLIED.contains(&row.kind.as_str()) {
        return Err(format!(
            "{who} comes from EquipmentGroupData's {} list, which no mechanism here reads",
            row.kind
        ));
    }
    if !row.main_skill_effect {
        return Err(format!(
            "{who} leaves the main skill out, and no other skill is simulated"
        ));
    }
    let lifetimes = [
        (row.round_duration != 0, "round_duration"),
        // A permanent effect is activated during deployment, before the
        // fight: what an anti-interference item does in it does not change.
        (
            row.permanent_effect && row.kind != IGNORE_BUFF,
            "permanent_effect",
        ),
    ];
    for (set, field) in lifetimes {
        if set {
            return Err(format!(
                "{who} sets {field}, whose effect is not established"
            ));
        }
    }
    let unsupported = [
        (
            row.min_attack_range_value,
            "min_attack_range_value",
            VALUE_ELSEWHERE,
        ),
        (
            row.projectile_speed_value,
            "projectile_speed_value",
            PROJECTILE,
        ),
        (row.exp_rate, "exp_rate", VALUE_ELSEWHERE),
        (row.grade_upper_limit, "grade_upper_limit", VALUE_ELSEWHERE),
    ];
    for (value, field, why) in unsupported {
        if value.is_some_and(|value| value != 0) {
            return Err(format!("{who} writes {field}, and {why}"));
        }
    }
    let mut corrections = effects::corrections(&Fields {
        life_rate: row.life_rate,
        damage_rate: row.damage_rate,
        // The table has no such column.
        damage_rate_by_kill_count: None,
        attack_range_rate: row.attack_range_rate,
        attack_interval_rate: row.attack_interval_rate,
        attack_range_value: row.attack_range_value,
        attack_interval_value: row.attack_interval_value,
        splash_range_value: row.splash_range_value,
        speed_value: row.speed_value,
        damage_reduce_rate_base: None,
        projectile_speed_value: None,
        projectile_life_rate: row.projectile_life_rate,
        projectile_count_value: None,
        projectile_duration_value: None,
        projectile_random_range_value: None,
        inverse_lock_target: false,
        min_attack_range_value: None,
    });
    // Splash equipment writes its dedicated splash-range field alongside common
    // numeric modifiers.
    if row.kind == SPLASH {
        corrections.extend(effects::corrections(&Fields {
            splash_range_value: row.splash_range,
            ..Fields::default()
        }));
    }
    Ok(corrections)
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::EquipmentEffects;
    use crate::{
        data::{Channel, Stats},
        modifier::OfficerEffects,
        rules::{UnitConfig, UnitConfigs, UnitDomain},
    };

    const LASER_SIGHTS: i32 = 13_030_001;
    const HEAVY_ARMOR: i32 = 13_030_002;
    const IMPROVED_FIREPOWER: i32 = 13_030_003;
    const DOMINION_CORE: i32 = 13_030_010;
    const DEPLOYMENT_MODULE: i32 = 13_040_001;
    const ABSORPTION_MODULE: i32 = 1_309_001;
    const NANO_REPAIR_KIT: i32 = 13_020_001;
    const PHOTON_COATING: i32 = 1_305_003;
    const ANTI_INTERFERENCE_MODULE: i32 = 1_308_001;
    const PORTABLE_SHIELD: i32 = 13_010_001;
    const BARRIER_ITEM: i32 = 1_307_001;
    const TANK_PRODUCTION_LINE: i32 = 1_306_001;
    const ADVANCED_DEFENSIVE_TACTICS: i32 = 20001;
    const ADVANCED_OFFENSIVE_TACTICS: i32 = 20002;

    fn unit(name: &str) -> UnitConfig {
        UnitConfigs::load().unwrap().get(name).unwrap().clone()
    }

    /// An equipment's rate sums with an officer's in one channel:
    /// `tests/equipment/` recorded 2838 and 3325 of life, 3842 and 4541 of
    /// damage, and 160 m of range.
    #[test]
    fn an_equipment_sums_with_an_officer_in_one_channel() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let marksman = unit("marksman");
        let equipment = EquipmentEffects::load().unwrap();
        let officers = OfficerEffects::load().unwrap();
        let resolve = |corrections: &[_]| Stats::corrected(&marksman, 1, corrections).unwrap();

        let mut life = equipment.corrections(HEAVY_ARMOR, &marksman).unwrap();
        assert_eq!(life[0].0, Channel::Unit);
        assert_eq!(resolve(&life).max_life(), 2838);
        life.extend(
            officers
                .corrections(&[ADVANCED_DEFENSIVE_TACTICS], &marksman)
                .unwrap(),
        );
        assert_eq!(resolve(&life).max_life(), 3325);

        let mut damage = equipment
            .corrections(IMPROVED_FIREPOWER, &marksman)
            .unwrap();
        assert_eq!(damage[0].0, Channel::Skill);
        assert_eq!(
            resolve(&damage).attack_damage_against(UnitDomain::Ground),
            3842
        );
        damage.extend(
            officers
                .corrections(&[ADVANCED_OFFENSIVE_TACTICS], &marksman)
                .unwrap(),
        );
        assert_eq!(
            resolve(&damage).attack_damage_against(UnitDomain::Ground),
            4541
        );

        let range = equipment.corrections(LASER_SIGHTS, &marksman).unwrap();
        assert_eq!(
            resolve(&range).attack_range_against(UnitDomain::Ground),
            160_000
        );
    }

    /// Laser Sights is a Ranged row, and reaches a melee unit as nothing.
    #[test]
    fn a_ranged_equipment_writes_nothing_onto_a_melee_unit() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        assert_eq!(
            equipment
                .corrections(LASER_SIGHTS, &unit("rhino"))
                .unwrap()
                .as_slice(),
            []
        );
        assert_eq!(
            equipment
                .corrections(LASER_SIGHTS, &unit("steel_ball"))
                .unwrap()
                .len(),
            1
        );
    }

    /// The Deployment Module's class does nothing in a fight, and its row
    /// writes no number: it is worn and changes nothing.
    #[test]
    fn a_kind_that_does_nothing_more_is_applied_for_its_numbers() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        assert_eq!(
            equipment
                .corrections(DEPLOYMENT_MODULE, &unit("marksman"))
                .unwrap()
                .as_slice(),
            []
        );
    }

    /// Absorption Module writes its row's life rate, as any class does, and
    /// hands its unit an `ILifeSteal` of 0.9 at an equipment's priority.
    #[test]
    fn a_lifesteal_item_writes_its_numbers_and_hands_a_source() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let marksman = unit("marksman");
        let written = equipment.corrections(ABSORPTION_MODULE, &marksman).unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, Channel::Unit);
        let lifesteal = equipment
            .lifesteal(ABSORPTION_MODULE, &marksman)
            .unwrap()
            .unwrap();
        assert_eq!(lifesteal.multiplier_q32, 3_865_470_566);
        assert_eq!(lifesteal.priority, 1);
        assert!(!lifesteal.can_disable);
        assert_eq!(equipment.lifesteal(HEAVY_ARMOR, &marksman).unwrap(), None);
    }

    /// Nano Repair Kit hands its unit an `IAutoRecovery` of its row's
    /// numbers at an equipment's priority, and writes no number.
    #[test]
    fn a_repair_item_hands_a_source() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let marksman = unit("marksman");
        assert_eq!(
            equipment
                .corrections(NANO_REPAIR_KIT, &marksman)
                .unwrap()
                .as_slice(),
            []
        );
        let repair = equipment
            .auto_recovery(NANO_REPAIR_KIT, &marksman)
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                repair.start_time_q32,
                repair.duration_q32,
                repair.life_rate_q32
            ),
            (0, 429_496_729, 19_327_352)
        );
        assert_eq!(repair.priority, 1);
        assert_eq!(
            equipment
                .auto_recovery(ABSORPTION_MODULE, &marksman)
                .unwrap(),
            None
        );
    }

    /// Photon Coating adds buff 4000 to its unit as the fight starts.
    #[test]
    fn a_buff_item_adds_its_buff_as_the_fight_starts() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let marksman = unit("marksman");
        let buff = equipment
            .buff_source(PHOTON_COATING, &marksman)
            .unwrap()
            .unwrap();
        assert_eq!(buff.spec.id, 4000);
        assert!(buff.spec.invincible && !buff.spec.debuff);
        assert_eq!(buff.spec.amplify_damage_rate, -1_288_490_188);
    }

    /// Anti-Interference Module, a permanent effect, makes its unit ignore
    /// its group's buffs: every tower loss's and the Electromagnetic
    /// Impact's among them.
    #[test]
    fn an_anti_interference_item_names_the_buffs_its_unit_ignores() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let rhino = unit("rhino");
        assert_eq!(
            equipment
                .corrections(ANTI_INTERFERENCE_MODULE, &rhino)
                .unwrap()
                .as_slice(),
            []
        );
        let ignored = equipment
            .ignored_buffs(ANTI_INTERFERENCE_MODULE, &rhino)
            .unwrap();
        for buff in [1, 2, 3, 4, 5, 200_001] {
            assert!(ignored.contains(&buff), "{ignored:?}");
        }
    }

    /// Portable Shield hands its unit a shield of its row's rate, 1, at an
    /// equipment's priority.
    #[test]
    fn a_shield_item_hands_a_source() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let marksman = unit("marksman");
        let shield = equipment
            .energy_shield(PORTABLE_SHIELD, &marksman)
            .unwrap()
            .unwrap();
        assert_eq!(shield.life_rate_q32, 1 << 32);
        assert_eq!(shield.priority, 1);
    }

    /// Barrier reaches huge ground units alone, `[7, 2]` both holding: a
    /// Fortress carries its shield, a Raiden, huge but flying, and a
    /// Marksman, on the ground but medium, carry none.
    #[test]
    fn a_barrier_reaches_huge_ground_units() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let carried = equipment
            .carried_shield(BARRIER_ITEM, &unit("fortress"))
            .unwrap()
            .unwrap();
        assert_eq!((carried.radius, carried.energy), (65, 60_000));
        for other in ["raiden", "marksman"] {
            assert_eq!(
                equipment
                    .carried_shield(BARRIER_ITEM, &unit(other))
                    .unwrap(),
                None
            );
        }
    }

    /// Tank Production Line hands the Fortress a line of two Tanks every 13 s,
    /// seven batches at most and twenty alive, at its two offsets.
    #[test]
    fn a_production_line_hands_its_unit_a_line() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let fortress = unit("fortress");
        let line = equipment
            .production(TANK_PRODUCTION_LINE, &fortress)
            .unwrap()
            .unwrap();
        assert_eq!(line.unit_type_id, 13);
        assert_eq!((line.max_batch, line.max_alive, line.per_time), (7, 20, 2));
        assert_eq!(line.interval_q32, 13 << 32);
        assert_eq!(line.offsets, [(24 << 32, 15 << 32), (-24 << 32, 15 << 32)]);
        assert_eq!(equipment.production(HEAVY_ARMOR, &fortress).unwrap(), None);
    }

    /// Dominion Core makes its unit an important one and writes its life and
    /// damage rates as an ordinary row does.
    #[test]
    fn an_important_item_marks_its_unit_and_writes_its_numbers() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let marksman = unit("marksman");
        assert!(equipment.important(DOMINION_CORE, &marksman).unwrap());
        assert_eq!(
            equipment
                .corrections(DOMINION_CORE, &marksman)
                .unwrap()
                .len(),
            2
        );
        assert!(!equipment.important(HEAVY_ARMOR, &marksman).unwrap());
    }

    #[test]
    fn an_unobtainable_equipment_is_absent() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        let marksman = unit("marksman");
        let refused = equipment
            .corrections(13_030_011, &marksman)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("13030011"), "{refused}");
        assert!(refused.contains("not in the equipment table"), "{refused}");
    }

    #[test]
    fn every_obtainable_equipment_has_its_effects_read() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let equipment = EquipmentEffects::load().unwrap();
        for (id, item) in &equipment.equipment {
            assert!(item.effect.is_ok(), "equipment {id}: {:?}", item.effect);
            for name in ["marksman", "rhino", "fortress", "phoenix"] {
                equipment.corrections(*id, &unit(name)).unwrap();
            }
        }
    }

    #[test]
    fn an_unimplemented_kind_is_refused_even_with_plain_corrections() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        let spec = doc
            .raw
            .equipments
            .values()
            .find(|item| item.id == HEAVY_ARMOR)
            .unwrap();
        let mut effect = spec.effect.clone();
        effect.kind = "unimplementedEquipmentDatas".into();
        let row = super::Row {
            id: spec.id,
            name: &spec.name,
            effect: &effect,
        };
        let refused = super::corrections_of(&row, "test equipment").unwrap_err();
        assert!(refused.contains("unimplementedEquipmentDatas"), "{refused}");
    }
}
