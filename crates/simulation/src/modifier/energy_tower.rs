//! What an Energy Tower skill writes onto the units of the side that activated
//! it.
//!
//! The active catalog supplies the
//! optional `effect` on each `energy_tower_skills` entry in [`BuildCatalog`].
//! `docs/rules/energy_tower_skills.md` states what each field means.
//! `EnergyTowerSkill` answers the interfaces a technology answers and writes
//! through the same writers, `MechDataModifer.TryAddCommonData` and
//! `SkillDataModifier.AddData`, so a row becomes the corrections
//! [`super::effects`] makes of an officer's, in the same channels.
//!
//! A skill reaches a fight only when `EnergyTowerSkill.IsCommonEffect` holds,
//! which reads its speed value and its attack range value and nothing else, so
//! the table holds those skills and those two fields alone. A skill with no row
//! writes nothing onto a unit.

use std::collections::BTreeMap;
use std::ops::Deref;

use mechcore_document::build_catalog::{BuildCatalog, EnergyTowerSkillEffectRow};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index},
    rules::UnitConfig,
};

use super::effects::{self, Fields};
use mechcore_document::targets::Targets;

/// The module that tags every entry a skill writes.
pub(crate) const SOURCE: &str = "Modifier";

/// Every Energy Tower skill's combat effect, by the id a layout compiles to.
#[derive(Debug, Clone)]
pub(crate) struct EnergyTowerSkillEffects {
    skills: BTreeMap<i32, Skill>,
}

#[derive(Debug, Clone)]
pub(crate) struct Skill {
    /// Which units the row reaches.
    pub(crate) targets: Targets,
    /// What it writes.
    pub(crate) effect: Vec<(Channel, Index, Correction)>,
}

struct Row<'a> {
    id: i32,
    name: &'a str,
    effect: &'a EnergyTowerSkillEffectRow,
}

impl Deref for Row<'_> {
    type Target = EnergyTowerSkillEffectRow;

    fn deref(&self) -> &Self::Target {
        self.effect
    }
}

impl EnergyTowerSkillEffects {
    /// Loads energy tower skill effects from [`BuildCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if duplicate skill IDs are present.
    pub(crate) fn from_build_catalog(raw: &BuildCatalog) -> Result<Self> {
        let mut skills = BTreeMap::new();
        for spec in raw.energy_tower_skills.values() {
            let Some(effect) = &spec.effect else {
                continue;
            };
            let row = Row {
                id: spec.id,
                name: &spec.name,
                effect,
            };
            if skills.insert(spec.id, Skill::of(&row)).is_some() {
                return Err(Error::new(format!(
                    "energy tower skill effect table holds skill {} twice",
                    spec.id
                )));
            }
        }
        Ok(Self { skills })
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Self::from_build_catalog(&doc.raw)
    }

    /// What the skills a side activated write onto one of its units.
    ///
    /// # Errors
    ///
    /// Returns an error naming the skill when its targeting is one this build
    /// does not resolve.
    pub(crate) fn corrections(
        &self,
        activated: &[i32],
        unit: &UnitConfig,
    ) -> Result<Vec<(Channel, Entry)>> {
        let mut written = Vec::new();
        for id in activated {
            let Some(skill) = self.skills.get(id) else {
                continue;
            };
            if !skill
                .targets
                .reaches(&unit.category())
                .map_err(Error::new)?
            {
                continue;
            }
            written.extend(skill.effect.iter().map(|(channel, index, correction)| {
                (
                    *channel,
                    Entry {
                        index: *index,
                        source: SOURCE,
                        correction: *correction,
                    },
                )
            }));
        }
        Ok(written)
    }
}

impl Skill {
    fn of(row: &Row<'_>) -> Self {
        let who = format!("energy tower skill {} ({})", row.id, row.name);
        let targets = match (row.mech_type.as_slice(), row.units.is_empty()) {
            (&[mech_type], true) => Targets::of(mech_type, &[], &who),
            _ => Targets::Refused(format!(
                "{who} targets mech_type {:?} and units {:?}, which this build \
                 does not read",
                row.mech_type, row.units
            )),
        };
        Self {
            targets,
            effect: effects::corrections(&Fields {
                attack_range_value: row.attack_range_value,
                speed_value: row.speed_value,
                ..Fields::default()
            }),
        }
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::EnergyTowerSkillEffects;
    use crate::{
        data::Stats,
        rules::{UnitConfig, UnitConfigs, UnitDomain},
    };

    const ENHANCED_RANGE: i32 = 5;
    const HIGH_MOBILITY: i32 = 6;

    fn unit(name: &str) -> UnitConfig {
        UnitConfigs::load().unwrap().get(name).unwrap().clone()
    }

    /// `tests/modifier/` recorded a Marksman at 155 of range and 11 of
    /// speed under both skills, and a Rhino at its own range and 11 of speed.
    #[test]
    fn range_reaches_a_ranged_unit_and_speed_every_unit() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let skills = EnergyTowerSkillEffects::load().unwrap();
        let both = [ENHANCED_RANGE, HIGH_MOBILITY];
        let marksman = unit("marksman");
        let corrected =
            Stats::corrected(&marksman, 1, &skills.corrections(&both, &marksman).unwrap()).unwrap();
        assert_eq!(corrected.attack_range_against(UnitDomain::Ground), 155_000);
        assert_eq!(corrected.move_speed_q32(), 11 << 32);
        let rhino = unit("rhino");
        let corrected =
            Stats::corrected(&rhino, 1, &skills.corrections(&both, &rhino).unwrap()).unwrap();
        let plain = Stats::corrected(&rhino, 1, &[]).unwrap();
        assert_eq!(
            corrected.attack_range_against(UnitDomain::Ground),
            plain.attack_range_against(UnitDomain::Ground)
        );
        assert_eq!(
            corrected.move_speed_q32(),
            plain.move_speed_q32() + (3 << 32)
        );
    }
}
