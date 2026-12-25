//! Officer combat modifiers and target-category resolution.
//!
//! The active catalog supplies the optional `effect` on each officer in
//! [`BuildCatalog`]. This module turns each effect into overlay corrections
//! resolved by [`crate::data`], experience rates, travel-time rates, and
//! contraption scaling rates.
//!
//! Officers whose targeting category is unsupported fail closed by name rather
//! than being partially applied.

use std::collections::BTreeMap;
use std::ops::Deref;

use mechcore_document::build_catalog::{BuildCatalog, OfficerEffectRow};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, ExperienceRate, Index},
    rules::{UnitConfig, UnitDomain},
};

use super::effects::{self, Fields};
use mechcore_document::targets::{Category, Targets};

/// The module that tags every entry an officer writes, so that taking the
/// officer away takes its corrections with it.
pub(crate) const SOURCE: &str = "Modifier";

/// Every officer's combat effect, by the id a layout compiles to.
#[derive(Debug, Clone)]
pub(crate) struct OfficerEffects {
    officers: BTreeMap<i32, Officer>,
}

/// Side-wide Q32.32 bonus rates officers add to shield energy and missile
/// contraption damage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ContraptionRates {
    pub(crate) shield_energy: i64,
    pub(crate) missile_damage: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct Officer {
    /// Targeting category filter for this officer.
    pub(crate) targets: Targets,
    /// Side-wide ambush/travel arrival time rate in Q32.32.
    pub(crate) super_deployment_time_rate: i64,
    /// Formation-level experience gain rate in Q32.32 applied to matching
    /// formations (distinct from unit-level technology experience rates).
    pub(crate) exp_rate: i64,
    /// Side-wide bonus rates applied to shield and missile contraptions.
    pub(crate) contraption_rates: ContraptionRates,
    /// Attribute overlay corrections written onto matching units.
    pub(crate) effect: Vec<(Channel, Index, Correction)>,
}

struct Row<'a> {
    id: i32,
    name: &'a str,
    effect: &'a OfficerEffectRow,
}

impl Deref for Row<'_> {
    type Target = OfficerEffectRow;

    fn deref(&self) -> &Self::Target {
        self.effect
    }
}

impl OfficerEffects {
    /// Loads officer and chain-blueprint combat effects from [`BuildCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if duplicate officer IDs or multiple super-deployment
    /// time-rate setters are present.
    pub(crate) fn from_build_catalog(raw: &BuildCatalog) -> Result<Self> {
        let mut officers = BTreeMap::new();
        for spec in raw.officers.values() {
            let Some(effect) = &spec.effect else {
                continue;
            };
            let row = Row {
                id: spec.id,
                name: &spec.name,
                effect,
            };
            if officers.insert(spec.id, Officer::of(&row)).is_some() {
                return Err(Error::new(format!(
                    "officer effect table holds officer {} twice",
                    spec.id
                )));
            }
        }
        for bp in raw.blueprints.values() {
            let (Some(officer_id), Some(effect)) = (bp.grants_officer, &bp.officer_effect) else {
                continue;
            };
            let row = Row {
                id: officer_id,
                name: &bp.name,
                effect,
            };
            if officers.insert(officer_id, Officer::of(&row)).is_some() {
                return Err(Error::new(format!(
                    "officer effect table holds officer {officer_id} twice"
                )));
            }
        }
        let setters = officers
            .values()
            .filter(|officer| officer.super_deployment_time_rate != 0)
            .count();
        if setters > 1 {
            return Err(Error::new(format!(
                "officer effect table holds {setters} officers that set the travel time rate"
            )));
        }
        Ok(Self { officers })
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Self::from_build_catalog(&doc.raw)
    }

    /// Side-wide travel-time arrival rate in Q32.32 set by the held officer
    /// that configures it (at most one exists in the catalog).
    pub(crate) fn super_deployment_time_rate(&self, held: &[i32]) -> i64 {
        held.iter()
            .filter_map(|id| self.officers.get(id))
            .map(|officer| officer.super_deployment_time_rate)
            .find(|rate| *rate != 0)
            .unwrap_or(0)
    }

    /// Sums shield-energy and missile-damage contraption rates contributed by
    /// all held officers on a side.
    pub(crate) fn contraption_rates(&self, held: &[i32]) -> ContraptionRates {
        held.iter().filter_map(|id| self.officers.get(id)).fold(
            ContraptionRates::default(),
            |sum, officer| ContraptionRates {
                shield_energy: sum
                    .shield_energy
                    .saturating_add(officer.contraption_rates.shield_energy),
                missile_damage: sum
                    .missile_damage
                    .saturating_add(officer.contraption_rates.missile_damage),
            },
        )
    }

    /// Every correction this side's officers write onto one unit.
    ///
    /// An id the table does not hold writes nothing: the table carries the
    /// officers that correct a unit's numbers, and an officer that only
    /// discounts a price or hands out a squad has an `economy` entry instead.
    /// The ids reaching here come from a compiled layout, whose officer names
    /// are validated against the catalogue, so an id is a real officer.
    ///
    /// # Errors
    ///
    /// Returns an error naming the officer when the side holds one this build
    /// cannot apply, rather than applying the part of it that it understands.
    pub(crate) fn corrections(
        &self,
        held: &[i32],
        unit: &UnitConfig,
    ) -> Result<Vec<(Channel, Entry)>> {
        let mut written = Vec::new();
        for id in held {
            let Some(officer) = self.officers.get(id) else {
                continue;
            };
            if officer.effect.is_empty() || !officer.reaches(unit)? {
                continue;
            }
            for (channel, index, correction) in &officer.effect {
                written.push((
                    *channel,
                    Entry {
                        index: *index,
                        source: SOURCE.into(),
                        correction: *correction,
                    },
                ));
            }
        }
        Ok(written)
    }

    /// Returns domain-conditional officer corrections for `unit`, pairing each
    /// entry with the [`UnitDomain`] in which that officer applies. Used when a
    /// flight/landing technology switches a unit's domain mid-combat and
    /// domain-scoped officers must be added or removed accordingly. Officers
    /// that match in both domains or neither are omitted.
    ///
    /// # Errors
    ///
    /// Returns an error if an officer uses an unsupported targeting category.
    pub(crate) fn by_domain(
        &self,
        held: &[i32],
        unit: &UnitConfig,
    ) -> Result<Vec<(UnitDomain, Channel, Entry)>> {
        let mut written = Vec::new();
        for id in held {
            let Some(officer) = self.officers.get(id) else {
                continue;
            };
            if officer.effect.is_empty() || !officer.targets.by_domain() {
                continue;
            }
            let reaches = |ground: bool| {
                let category = Category {
                    ground,
                    ..unit.category()
                };
                officer.targets.reaches(&category).map_err(Error::new)
            };
            let domain = match (reaches(true)?, reaches(false)?) {
                (true, false) => UnitDomain::Ground,
                (false, true) => UnitDomain::Air,
                _ => continue,
            };
            for &(channel, index, correction) in &officer.effect {
                written.push((
                    domain,
                    channel,
                    Entry {
                        index,
                        source: SOURCE.into(),
                        correction,
                    },
                ));
            }
        }
        Ok(written)
    }

    /// Aggregated formation experience multiplier rate contributed by all held
    /// officers reaching `unit`.
    ///
    /// # Errors
    ///
    /// Returns an error if an officer carrying an experience rate uses an
    /// unsupported targeting category.
    pub(crate) fn experience_rate(
        &self,
        held: &[i32],
        unit: &UnitConfig,
    ) -> Result<ExperienceRate> {
        let mut rate = ExperienceRate::default();
        for id in held {
            let Some(officer) = self.officers.get(id) else {
                continue;
            };
            if officer.exp_rate != 0 && officer.reaches(unit)? {
                rate = rate.with(officer.exp_rate);
            }
        }
        Ok(rate)
    }
}

impl Officer {
    fn of(row: &Row<'_>) -> Self {
        let who = format!("officer {} ({})", row.id, row.name);
        let targets = Targets::of(row.mech_type, &row.units, &who);
        Self {
            targets,
            super_deployment_time_rate: row.super_deployment_time_rate.unwrap_or(0),
            exp_rate: row.exp_rate.unwrap_or(0),
            contraption_rates: ContraptionRates {
                shield_energy: row.energy_shield_rate.unwrap_or(0),
                missile_damage: row.land_mine_rate.unwrap_or(0),
            },
            effect: corrections_of(row),
        }
    }

    /// Whether this officer writes onto the given unit.
    ///
    /// A refused targeting category is only an error for an officer that
    /// writes something: a device officer, type 11, rates its side's
    /// contraptions and reaches no unit either way, and refusing the fight
    /// over it would refuse a side for carrying an officer whose effect is
    /// not a unit's at all.
    fn reaches(&self, unit: &UnitConfig) -> Result<bool> {
        self.targets.reaches(&unit.category()).map_err(Error::new)
    }
}

/// What a row writes: the fields an officer shares with every other source
/// of corrections, [`super::effects`]'s.
fn corrections_of(row: &Row) -> Vec<(Channel, Index, Correction)> {
    effects::corrections(&Fields {
        life_rate: row.life_rate,
        damage_rate: row.damage_rate,
        damage_rate_by_kill_count: row.damage_rate_by_kill_count,
        attack_range_rate: row.attack_range_rate,
        attack_interval_rate: row.attack_interval_rate,
        attack_range_value: row.attack_range_value,
        attack_interval_value: row.attack_interval_value,
        splash_range_value: row.splash_range_value,
        speed_value: row.speed_value,
        damage_reduce_rate_base: None,
        projectile_speed_value: None,
        projectile_life_rate: None,
        projectile_count_value: None,
        projectile_duration_value: None,
        projectile_random_range_value: None,
        inverse_lock_target: false,
        min_attack_range_value: None,
    })
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::{Channel, Index, OfficerEffects};
    use crate::{
        data::{Correction, ExperienceRate},
        rules::{UnitConfig, UnitConfigs},
    };

    fn unit(name: &str) -> UnitConfig {
        UnitConfigs::load().unwrap().get(name).unwrap().clone()
    }

    /// Advanced Offensive Tactics, the officer the capture measured.
    const ADVANCED_OFFENSIVE_TACTICS: i32 = 20002;
    /// Advanced Defensive Tactics, the same shape on life instead.
    const ADVANCED_DEFENSIVE_TACTICS: i32 = 20001;
    /// Advanced Targeting System, whose `+10` of range reaches ranged units.
    const ADVANCED_TARGETING_SYSTEM: i32 = 20006;
    /// Advanced Power System, whose `+3` of movement is a plain integer.
    const ADVANCED_POWER_SYSTEM: i32 = 20004;
    /// Aerial Specialist, which lists the units it reaches.
    const AERIAL_SPECIALIST: i32 = 20021;
    const THIRTY_PERCENT: i64 = 1_288_490_188;

    /// A plain integer is a value in the unit's own channel, in the units the
    /// description is quantized with: `+3` of movement is three metres a
    /// second.
    #[test]
    fn a_plain_integer_is_a_value_in_the_unit_channel() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        let speed = table
            .corrections(&[ADVANCED_POWER_SYSTEM], &unit("marksman"))
            .unwrap();
        assert_eq!(speed.len(), 1);
        assert_eq!(speed[0].0, Channel::Unit);
        assert_eq!(speed[0].1.index, Index::MoveSpeed);
        assert_eq!(speed[0].1.correction, Correction::Value(3_000));
    }

    #[test]
    fn a_rate_lands_in_the_channel_its_recording_keeps_it_in() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        let damage = table
            .corrections(&[ADVANCED_OFFENSIVE_TACTICS], &unit("marksman"))
            .unwrap();
        assert_eq!(damage.len(), 1);
        assert_eq!(damage[0].0, Channel::Skill);
        assert_eq!(damage[0].1.index, Index::AttackDamage);
        assert_eq!(
            damage[0].1.correction,
            Correction::Rate {
                add: THIRTY_PERCENT,
                reduce: 0
            }
        );

        let life = table
            .corrections(&[ADVANCED_DEFENSIVE_TACTICS], &unit("rhino"))
            .unwrap();
        assert_eq!(life.len(), 1);
        assert_eq!(life[0].0, Channel::Unit, "life is a unit's number");
        assert_eq!(life[0].1.index, Index::MaxLife);
    }

    /// Two of one officer are two entries, which the data layer then sums.
    #[test]
    fn holding_one_officer_twice_writes_it_twice() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        let held = [ADVANCED_OFFENSIVE_TACTICS, ADVANCED_OFFENSIVE_TACTICS];
        assert_eq!(
            table.corrections(&held, &unit("marksman")).unwrap().len(),
            2
        );
    }

    #[test]
    fn an_officer_reaches_only_the_units_its_row_lists() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        assert_eq!(
            table
                .corrections(&[AERIAL_SPECIALIST], &unit("wasp"))
                .unwrap()
                .len(),
            2,
            "an air unit takes both of its rates"
        );
        assert!(
            table
                .corrections(&[AERIAL_SPECIALIST], &unit("marksman"))
                .unwrap()
                .is_empty(),
            "a ground unit takes neither"
        );
    }

    /// A Ranged row reaches every unit whose main skill is not a melee
    /// attack, whatever its attack path, and no melee unit:
    /// `tests/modifier/targeting-ranged.yaml` pins Advanced Targeting System
    /// on all six of these.
    #[test]
    fn a_ranged_officer_reaches_every_unit_that_is_not_melee() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        for ranged in ["marksman", "arclight", "fang", "steel_ball"] {
            let written = table
                .corrections(&[ADVANCED_TARGETING_SYSTEM], &unit(ranged))
                .unwrap();
            assert_eq!(written.len(), 1, "{ranged}");
            assert_eq!(written[0].1.index, Index::AttackRange);
            assert_eq!(written[0].1.correction, Correction::Value(10_000));
        }
        for melee in ["rhino", "crawler"] {
            assert!(
                table
                    .corrections(&[ADVANCED_TARGETING_SYSTEM], &unit(melee))
                    .unwrap()
                    .is_empty(),
                "{melee}"
            );
        }
    }

    /// Smart Marksman's `exp_rate` is its formation's, not a correction on
    /// the unit, and reaches only the unit its row lists:
    /// `tests/modifier/officer-exp-rate-marksman.yaml`.
    #[test]
    fn an_experience_rate_is_the_formations_and_reaches_its_listed_unit() {
        const SMART_MARKSMAN: i32 = 30202;
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        let marksman = unit("marksman");
        assert_eq!(
            table
                .corrections(&[SMART_MARKSMAN], &marksman)
                .unwrap()
                .as_slice(),
            []
        );
        assert_eq!(
            table.experience_rate(&[SMART_MARKSMAN], &marksman).unwrap(),
            ExperienceRate {
                add: 3_221_225_472,
                remaining: 1 << 32,
            }
        );
        assert_eq!(
            table
                .experience_rate(&[SMART_MARKSMAN], &unit("arclight"))
                .unwrap(),
            ExperienceRate::default()
        );
    }

    /// Advanced Shield Device and Advanced Missile Device write nothing onto
    /// a unit and add their rates onto the side's contraptions, which sum:
    /// `tests/shield/advanced-shield-device.yaml`,
    /// `tests/missile/advanced-missile-device.yaml`.
    #[test]
    fn a_device_officer_rates_its_sides_contraptions() {
        use super::ContraptionRates;
        const SHIELD_DEVICE: i32 = 10007;
        const MISSILE_DEVICE: i32 = 10008;
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        for id in [SHIELD_DEVICE, MISSILE_DEVICE] {
            assert_eq!(
                table
                    .corrections(&[id], &unit("marksman"))
                    .unwrap()
                    .as_slice(),
                []
            );
        }
        assert_eq!(
            table.contraption_rates(&[SHIELD_DEVICE, MISSILE_DEVICE, MISSILE_DEVICE]),
            ContraptionRates {
                shield_energy: 1_717_986_918,
                missile_damage: 2 * (2_i64 << 32),
            }
        );
    }

    /// An officer that only touches a ledger is not in this table, and writes
    /// nothing onto a unit rather than refusing the fight.
    #[test]
    fn an_officer_with_no_combat_effect_writes_nothing() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = OfficerEffects::load().unwrap();
        assert_eq!(
            table
                .corrections(&[10001], &unit("marksman"))
                .unwrap()
                .as_slice(),
            []
        );
    }
}
