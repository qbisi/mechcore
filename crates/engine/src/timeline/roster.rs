//! Deployment formations and technology activation state for side panels.

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::layout::Side;
use serde::{Deserialize, Serialize};

use super::keys::technology_key;

/// One unit type at deployment, independent of combat losses and summons.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RosterEntry {
    pub kind: String,
    pub count: usize,
    /// Held formations at the start of this deployment, when history is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count_before: Option<usize>,
    /// Known held formation values plus historical technology purchase costs.
    pub investment_supply: i64,
    pub techs: Vec<RosterTechnology>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RosterTechnology {
    pub key: String,
    pub active: bool,
    /// Researched during this round's deployment, when match history is known.
    pub activated_this_round: bool,
    /// Whether this technology ignores EMP (`ignore_electric_effect` in catalog).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub emp_immune: bool,
    /// Actual historical cost when active, current quote otherwise.
    /// Absent when the input does not carry enough deployment history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purchase_supply: Option<i32>,
}

/// Includes known unlocks and researched types even when no formation is held,
/// reading unit names and technology keys from an explicit
/// [`mechcore_document::CompiledCatalog`].
#[must_use]
pub fn unit_roster_with(
    catalog: &mechcore_document::CompiledCatalog,
    side: &Side,
    unlocked: &[i32],
    loadout: Option<&BTreeMap<i32, Vec<i32>>>,
) -> Vec<RosterEntry> {
    let mut kinds = BTreeSet::<String>::new();
    for unit in &side.units {
        kinds.insert(unit.type_name.clone());
    }
    for id in unlocked.iter().copied().chain(
        side.techs
            .iter()
            .filter_map(|id| catalog.economy.technology_owner(*id)),
    ) {
        if let Some((name, _)) = catalog.unit_type_from_id(id) {
            kinds.insert(name.to_owned());
        }
    }
    kinds
        .into_iter()
        .map(|kind| {
            let selected = loadout.and_then(|rows| {
                rows.iter().find_map(|(id, techs)| {
                    catalog
                        .unit_type_from_id(*id)
                        .filter(|(name, _)| *name == kind)
                        .map(|_| techs)
                })
            });
            let techs = selected
                .unwrap_or(&side.techs)
                .iter()
                .copied()
                .filter(|id| {
                    catalog
                        .economy
                        .technology_owner(*id)
                        .and_then(|owner| catalog.unit_type_from_id(owner))
                        .is_some_and(|(name, _)| name == kind)
                })
                .map(|id| {
                    let emp_immune = catalog
                        .raw
                        .technologies
                        .get(&kind)
                        .and_then(|map| map.values().find(|t| t.id == id))
                        .is_some_and(|t| t.effect.ignore_electric_effect);
                    RosterTechnology {
                        key: technology_key(catalog, Some(&kind), id)
                            .map_or_else(|| format!("tech_{id}"), ToOwned::to_owned),
                        active: side.techs.contains(&id),
                        activated_this_round: false,
                        emp_immune,
                        purchase_supply: None,
                    }
                })
                .collect();
            let count = side
                .units
                .iter()
                .filter(|unit| unit.type_name == kind)
                .count();
            RosterEntry {
                kind,
                count,
                count_before: None,
                investment_supply: 0,
                techs,
            }
        })
        .collect()
}
