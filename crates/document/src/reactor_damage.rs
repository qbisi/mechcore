//! What a fight's survivors take off the other side's reactor core.
//!
//! [`PackRules`] carries per-unit `core_score` tables and `world.core_score_rates`.
//! Each unit alive when a fight ends scores its row's value at its level,
//! scaled by a rate for each way it did not come from its own side's
//! formations, and every side that scores takes its score off every other
//! side's core.

use std::collections::BTreeMap;

use crate::CompiledCatalog;
use mechcore_modpack::pack_rules::{PackRules, ResolvedIds, ScalarOrByLevel, decimal_to_q32_trunc};

/// Q32.32 unit value (`1.0`).
const ONE: i64 = 1 << 32;

pub(crate) struct Table {
    support: i64,
    rebirth: i64,
    team_changed: i64,
    scores: BTreeMap<u32, Vec<i32>>,
}

impl Table {
    pub(crate) fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        let mut scores = BTreeMap::new();
        for (slug, unit) in &rules.units {
            let unit_id = ids
                .unit_id(slug)
                .ok_or_else(|| format!("missing resolved id for unit {slug:?}"))?;
            let row = match &unit.core_score {
                ScalarOrByLevel::Scalar(v) => vec![*v],
                ScalarOrByLevel::ByLevel(vs) => vs.clone(),
            };
            scores.insert(unit_id, row);
        }
        Ok(Self {
            support: decimal_to_q32_trunc(rules.world.core_score_rates.support)?,
            rebirth: decimal_to_q32_trunc(rules.world.core_score_rates.rebirth)?,
            team_changed: decimal_to_q32_trunc(rules.world.core_score_rates.team_changed)?,
            scores,
        })
    }

    pub(crate) fn scores(&self, unit_id: u32) -> Option<&[i32]> {
        self.scores.get(&unit_id).map(Vec::as_slice)
    }

    pub(crate) fn score(&self, unit: Survivor) -> Result<i64, String> {
        let row = self
            .scores
            .get(&unit.unit_type)
            .ok_or_else(|| format!("unit type {} has no score", unit.unit_type))?;
        let value = match unit.level {
            // Levels past the end of the table clamp to the last entry.
            Some(level) => {
                let at = usize::try_from(level.max(1) - 1).unwrap_or(0);
                row[at.min(row.len() - 1)]
            }
            None if row.iter().all(|value| *value == row[0]) => row[0],
            None => {
                return Err(format!(
                    "unit type {} scores by level, and the unit's level is not known",
                    unit.unit_type
                ));
            }
        };
        let mut rate = ONE;
        if unit.support {
            rate = multiply(rate, self.support);
        }
        if unit.reborn {
            rate = multiply(rate, self.rebirth);
        }
        if unit.team_changed {
            rate = multiply(rate, self.team_changed);
        }
        Ok(multiply(i64::from(value) << 32, rate) >> 32)
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
fn table() -> &'static Table {
    &crate::CompiledCatalog::test_mechabellum().reactor_damage
}

/// The Lv1..Lv9 per-member reactor damage scores for a unit type ID.
#[must_use]
pub fn scores(unit_id: u32) -> Option<Vec<i32>> {
    CompiledCatalog::with_current(|catalog| {
        catalog.reactor_damage.scores(unit_id).map(<[i32]>::to_vec)
    })
}

/// One unit alive at a fight's end, as far as its score depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Survivor {
    /// The unit's type, the build's `mechID`.
    pub unit_type: u32,
    /// Its level, when it is known. A unit whose row scores every level alike
    /// needs none.
    pub level: Option<i32>,
    /// Whether it was not deployed from its side's own formations (summoned,
    /// produced, or spawned rather than originally deployed).
    pub support: bool,
    /// Whether it has been reborn in this fight.
    pub reborn: bool,
    /// Whether it fights for a side other than the one it started on.
    pub team_changed: bool,
}

/// Evaluates one surviving unit's reactor score: its level row multiplied by
/// each non-standard provenance rate, floored.
///
/// # Errors
///
/// Returns why a score cannot be answered: the type has no row, or the row
/// scores levels differently and the unit's level is not known.
pub fn score(unit: Survivor) -> Result<i64, String> {
    CompiledCatalog::with_current(|catalog| catalog.reactor_damage.score(unit))
}

/// Q32.32 fixed-point multiplication.
fn multiply(left: i64, right: i64) -> i64 {
    i64::try_from((i128::from(left) * i128::from(right)) >> 32).unwrap_or(i64::MAX)
}

/// A side's score: the sum of its survivors' scores.
///
/// # Errors
///
/// Returns the first survivor whose score cannot be answered.
pub fn side_score(survivors: impl IntoIterator<Item = Survivor>) -> Result<i64, String> {
    survivors.into_iter().map(score).sum()
}

/// Computes reactor core damage across two sides: each side that scores
/// deals its score to the opposing core. Returns `(blue_damage, red_damage)`.
#[must_use]
pub const fn damage(blue: i64, red: i64) -> (i64, i64) {
    (
        if red > 0 { red } else { 0 },
        if blue > 0 { blue } else { 0 },
    )
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::{Survivor, damage, score, side_score, table};

    const FORTRESS: u32 = 1;
    const WASP: u32 = 6;
    const CRAWLER: u32 = 10;

    fn deployed(unit_type: u32) -> Survivor {
        Survivor {
            unit_type,
            level: Some(1),
            support: false,
            reborn: false,
            team_changed: false,
        }
    }

    /// Every rate this build ships is a quarter, which is what the cases
    /// below are worked in.
    #[test]
    fn every_rate_is_a_quarter() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let table = table();
        for rate in [table.support, table.rebirth, table.team_changed] {
            assert_eq!(rate, 1 << 30);
        }
    }

    #[test]
    fn a_deployed_unit_scores_its_row() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        assert_eq!(score(deployed(FORTRESS)), Ok(350));
        assert_eq!(score(deployed(CRAWLER)), Ok(4));
    }

    /// A summoned Wasp scores a quarter of 17, floored.
    #[test]
    fn a_summoned_unit_scores_a_quarter_floored() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let summoned = Survivor {
            support: true,
            ..deployed(WASP)
        };
        assert_eq!(score(summoned), Ok(4));
        let crawler = Survivor {
            support: true,
            ..deployed(CRAWLER)
        };
        assert_eq!(score(crawler), Ok(1));
    }

    /// A controlled unit is cut once for changing sides, and again for each
    /// other way it did not come from its side's formations.
    #[test]
    fn a_controlled_unit_scores_a_quarter() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let controlled = Survivor {
            team_changed: true,
            ..deployed(FORTRESS)
        };
        assert_eq!(score(controlled), Ok(87));
        let both = Survivor {
            support: true,
            ..controlled
        };
        assert_eq!(score(both), Ok(21));
    }

    /// A unit that died and was brought back scores a quarter, and a summoned
    /// one that was reborn takes both cuts before the one floor.
    #[test]
    fn a_reborn_unit_scores_a_quarter() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let reborn = Survivor {
            reborn: true,
            ..deployed(FORTRESS)
        };
        assert_eq!(score(reborn), Ok(87));
        let summoned = Survivor {
            support: true,
            ..reborn
        };
        assert_eq!(score(summoned), Ok(21));
        // A quarter of a quarter of a Wasp's 17 is a floored 1, not 0 twice.
        let wasp = Survivor {
            support: true,
            reborn: true,
            ..deployed(WASP)
        };
        assert_eq!(score(wasp), Ok(1));
    }

    /// A row that scores every level alike needs no level; one past the last
    /// level reads the last.
    #[test]
    fn a_level_is_read_as_the_table_reads_it() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let unknown = Survivor {
            level: None,
            ..deployed(FORTRESS)
        };
        assert_eq!(score(unknown), Ok(350));
        let past = Survivor {
            level: Some(12),
            ..deployed(FORTRESS)
        };
        assert_eq!(score(past), Ok(350));
        assert!(score(deployed(999_999)).is_err());
    }

    #[test]
    fn one_side_with_survivors_damages_the_other() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let blue = side_score([deployed(FORTRESS), deployed(CRAWLER)]).unwrap();
        assert_eq!(blue, 354);
        assert_eq!(damage(blue, 0), (0, 354));
        assert_eq!(damage(0, 17), (17, 0));
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    /// A fight that runs out of time leaves both sides standing, and each
    /// takes the other's score.
    #[test]
    fn both_sides_with_survivors_damage_each_other() {
        assert_eq!(damage(354, 17), (17, 354));
    }

    #[test]
    fn neither_side_with_survivors_damages_nothing() {
        assert_eq!(side_score([]), Ok(0));
        assert_eq!(damage(0, 0), (0, 0));
    }
}
