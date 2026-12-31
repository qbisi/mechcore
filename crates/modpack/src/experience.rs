//! Experience bar thresholds per unit and level compiled from [`PackRules`].

use std::collections::BTreeMap;

use crate::PackRules;

/// Default maximum level constant for standard formations.
pub const MAX_LEVEL: i32 = 9;

/// Static per-unit experience level tables derived from `PackRules`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExperienceTable {
    levels: BTreeMap<String, Vec<i32>>,
}

impl ExperienceTable {
    /// Compiles the per-unit `upgrade_exp` tables from `rules`.
    ///
    /// # Errors
    ///
    /// Returns an error if any threshold overflows `i32`.
    pub fn from_pack_rules(rules: &PackRules) -> Result<Self, String> {
        let mut levels = BTreeMap::new();
        for (name, unit) in &rules.units {
            let row = unit
                .experience
                .upgrade_exp
                .iter()
                .map(|&value| {
                    i32::try_from(value)
                        .map_err(|_| format!("unit {name} upgrade_exp {value} overflows i32"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            levels.insert(name.clone(), row);
        }
        Ok(Self { levels })
    }

    /// Raw map of unit slug -> `upgrade_exp` thresholds.
    #[must_use]
    pub const fn as_map(&self) -> &BTreeMap<String, Vec<i32>> {
        &self.levels
    }

    /// Full experience bar threshold for `(type_name, level)` bounded by `max_level`.
    ///
    /// Reading past the last explicit threshold clamps to the tail entry, so a
    /// formation at `max_level` fills at its previous threshold.
    #[must_use]
    pub fn full(&self, type_name: &str, level: i32, max_level: i32) -> Option<i32> {
        if !(1..=max_level).contains(&level) {
            return None;
        }
        let row = self.levels.get(type_name)?;
        let at = usize::try_from(level - 1)
            .ok()?
            .min(row.len().checked_sub(1)?);
        row.get(at).copied()
    }
}
