//! Per-unit survivor reactor-core scoring compiled from [`PackRules`].
//!
//! Each unit alive when a fight ends scores its row's value at its level,
//! scaled by a rate for each way it did not come from its own side's
//! formations, and every side that scores takes its score off every other
//! side's core.

use std::collections::BTreeMap;

use crate::pack_rules::{PackRules, ResolvedIds, ScalarOrByLevel, decimal_to_q32_trunc};

/// Q32.32 unit value (`1.0`).
const ONE: i64 = 1 << 32;

/// Compiled survivor reactor-damage scoring table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactorDamageTable {
    support: i64,
    rebirth: i64,
    team_changed: i64,
    scores: BTreeMap<u32, Vec<i32>>,
}

impl ReactorDamageTable {
    /// Compiles the scoring table from `rules` and resolved unit IDs.
    ///
    /// # Errors
    ///
    /// Returns an error if a unit lacks a resolved ID or any rate fails Q32.32 conversion.
    pub fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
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

    /// Q32.32 rate multiplier applied to summoned/produced/support survivors.
    #[must_use]
    pub const fn support_rate(&self) -> i64 {
        self.support
    }

    /// Q32.32 rate multiplier applied to reborn survivors.
    #[must_use]
    pub const fn rebirth_rate(&self) -> i64 {
        self.rebirth
    }

    /// Q32.32 rate multiplier applied to side-switched survivors.
    #[must_use]
    pub const fn team_changed_rate(&self) -> i64 {
        self.team_changed
    }

    /// Per-level reactor score row for `unit_id`.
    #[must_use]
    pub fn scores(&self, unit_id: u32) -> Option<&[i32]> {
        self.scores.get(&unit_id).map(Vec::as_slice)
    }

    /// Evaluates one surviving unit's reactor score: its level row multiplied
    /// by each non-standard provenance rate, floored.
    ///
    /// # Errors
    ///
    /// Returns an error if the unit type has no score row, or if the row varies
    /// by level and `unit.level` is `None`.
    pub fn score(&self, unit: Survivor) -> Result<i64, String> {
        let row = self
            .scores
            .get(&unit.unit_type)
            .ok_or_else(|| format!("unit type {} has no score", unit.unit_type))?;
        let value = match unit.level {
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

    /// Sums survivor scores for one side.
    ///
    /// # Errors
    ///
    /// Returns the first survivor scoring error.
    pub fn side_score(&self, survivors: impl IntoIterator<Item = Survivor>) -> Result<i64, String> {
        survivors.into_iter().map(|s| self.score(s)).sum()
    }
}

/// One unit alive at a fight's end, as far as its score depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Survivor {
    /// The unit's numeric type ID.
    pub unit_type: u32,
    /// Its level, when known. A unit whose row scores every level alike needs none.
    pub level: Option<i32>,
    /// Whether it was not deployed from its side's own formations (summoned,
    /// produced, or spawned rather than originally deployed).
    pub support: bool,
    /// Whether it has been reborn in this fight.
    pub reborn: bool,
    /// Whether it fights for a side other than the one it started on.
    pub team_changed: bool,
}

/// Q32.32 fixed-point multiplication.
fn multiply(left: i64, right: i64) -> i64 {
    i64::try_from((i128::from(left) * i128::from(right)) >> 32).unwrap_or(i64::MAX)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_with_survivors_damage_each_other() {
        assert_eq!(damage(354, 17), (17, 354));
        assert_eq!(damage(0, 0), (0, 0));
    }
}
