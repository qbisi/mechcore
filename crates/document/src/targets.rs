//! Which units a catalog row reaches by target filter.
//!
//! Officers, equipment, energy-tower skills, and unit reinforcements all share
//! this single target-filter classification so a category means the same thing
//! across simulation and layout validation alike.

use serde::{Deserialize, Serialize};

/// Unit size class matched by small, medium, or huge target filters.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnitSize {
    Small,
    Medium,
    Huge,
}

/// Unit attributes read by target-filter evaluation.
#[derive(Debug, Clone, Copy)]
pub struct Category<'a> {
    pub type_name: &'a str,
    /// Whether the unit's main attack is melee.
    pub melee: bool,
    /// Whether the unit is currently in the ground domain.
    pub ground: bool,
    pub size: UnitSize,
}

/// Target filter category resolved from a catalog row's `mech_type`.
#[derive(Debug, Clone)]
pub enum Targets {
    /// `All` (0): every unit.
    Every,
    /// `Custom` (10): the units the row lists.
    Listed(Vec<String>),
    /// `Air` (1): a unit that flies. Listed names on an air row are ignored.
    Air,
    /// `Melee` (3): a unit whose main attack is melee.
    Melee,
    /// `Ranged` (4): a unit whose main attack is not melee.
    Ranged,
    /// `Ground` (2): a unit that does not fly.
    Ground,
    /// `Small`, `Medium` and `Huge` (5 to 7): a unit of that [`UnitSize`].
    Size(UnitSize),
    /// A row naming several categories: reaches the unit only if every one does.
    AllOf(Vec<Targets>),
    /// A category this build does not resolve, carrying what to say about it.
    Refused(String),
}

impl Targets {
    /// The category `mech_type` names, for a row `who` describes.
    #[must_use]
    pub fn of(mech_type: i32, units: &[String], who: &str) -> Self {
        match mech_type {
            0 => Self::Every,
            1 => Self::Air,
            10 => Self::Listed(units.to_vec()),
            2 => Self::Ground,
            3 => Self::Melee,
            4 => Self::Ranged,
            5 => Self::Size(UnitSize::Small),
            6 => Self::Size(UnitSize::Medium),
            7 => Self::Size(UnitSize::Huge),
            // Type 11 corrects a tower, a shield or a mine. Its rows carry no
            // unit number at all, so a refusal names the field first; this is
            // here so a future type-11 row with one is not silently applied
            // to every unit.
            11 => Self::Refused(format!(
                "{who} corrects a tower, a shield or a mine rather than a unit"
            )),
            other => Self::Refused(format!(
                "{who} targets mech_type {other}, which this build does not read"
            )),
        }
    }

    /// The categories a row's `mech_type` list names, every one of which a
    /// unit has to be in.
    #[must_use]
    pub fn of_list(mech_types: &[i32], units: &[String], who: &str) -> Self {
        match mech_types {
            [mech_type] => Self::of(*mech_type, units, who),
            _ => Self::AllOf(
                mech_types
                    .iter()
                    .map(|&mech_type| Self::of(mech_type, units, who))
                    .collect(),
            ),
        }
    }

    /// Whether the category filters a unit by its air/ground domain, which a
    /// domain-switching technology changes in the fight.
    #[must_use]
    pub fn by_domain(&self) -> bool {
        match self {
            Self::Air | Self::Ground => true,
            Self::AllOf(every) => every.iter().any(Self::by_domain),
            Self::Every
            | Self::Listed(_)
            | Self::Melee
            | Self::Ranged
            | Self::Size(_)
            | Self::Refused(_) => false,
        }
    }

    /// Whether the row writes onto this unit.
    ///
    /// Melee and Ranged are read from the unit's main attack `melee` flag.
    ///
    /// # Errors
    ///
    /// Returns the refusal of a category this build does not resolve.
    pub fn reaches(&self, unit: &Category<'_>) -> Result<bool, String> {
        match self {
            Self::Every => Ok(true),
            Self::Listed(units) => Ok(units.iter().any(|name| name == unit.type_name)),
            Self::Melee => Ok(unit.melee),
            Self::Ranged => Ok(!unit.melee),
            Self::Air => Ok(!unit.ground),
            Self::Ground => Ok(unit.ground),
            Self::Size(size) => Ok(unit.size == *size),
            Self::AllOf(every) => {
                for targets in every {
                    if !targets.reaches(unit)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Self::Refused(reason) => Err(reason.clone()),
        }
    }
}

pub(crate) struct UnitRow {
    pub(crate) type_name: String,
    ground: bool,
    size: UnitSize,
    melee: bool,
}

impl UnitRow {
    pub(crate) fn as_category(&self) -> Category<'_> {
        Category {
            type_name: &self.type_name,
            melee: self.melee,
            ground: self.ground,
            size: self.size,
        }
    }
}

pub(crate) fn unit_rows_from_catalog(raw: &crate::build_catalog::BuildCatalog) -> Vec<UnitRow> {
    raw.units
        .iter()
        .map(|(name, spec)| {
            let melee = spec
                .skill_slots
                .values()
                .find(|slot| slot.role == crate::skills::SkillSlotRole::Main)
                .and_then(|slot| raw.skills.get(&slot.skill))
                .is_some_and(|skill| skill.targeting.melee);
            UnitRow {
                type_name: name.clone(),
                ground: spec.domain == crate::build_catalog::UnitDomain::Ground,
                size: spec.size,
                melee,
            }
        })
        .collect()
}
