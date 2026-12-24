//! Deployment activation states for Energy Tower skills and Research Center
//! blueprints, keyed by `ModPack` semantic keys.

use mechcore_document::CompiledCatalog;
use serde::Serialize;

use super::keys::{blueprint_key, energy_tower_skill_key};

#[derive(Debug, Default, Serialize)]
pub struct TowerCards {
    pub energy: Vec<TowerChoice>,
    pub blueprints: Vec<TowerChoice>,
}

#[derive(Debug, Serialize)]
pub struct TowerChoice {
    pub key: String,
    pub active: bool,
    /// True when activated during this match round (omitted when false or unknown).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activated_this_round: bool,
    /// Activation cost, or the supply granted by supply-granting skills.
    pub supply: i32,
}

/// Builds tower card choices against an explicit [`CompiledCatalog`].
#[must_use]
pub fn tower_cards_with(
    catalog: &CompiledCatalog,
    energy: &[i32],
    blueprints: &[i32],
) -> TowerCards {
    tower_cards_with_opening(catalog, energy, blueprints, None, None)
}

/// Builds tower card choices against an explicit [`CompiledCatalog`], marking
/// choices newly activated during this round relative to `opening_energy` /
/// `opening_blueprints`.
#[must_use]
pub fn tower_cards_with_opening(
    catalog: &CompiledCatalog,
    energy: &[i32],
    blueprints: &[i32],
    opening_energy: Option<&[i32]>,
    opening_blueprints: Option<&[i32]>,
) -> TowerCards {
    let choices = |rows: &[mechcore_document::compiled_catalog::TowerCardChoiceEntry],
                   held: &[i32],
                   before: Option<&[i32]>,
                   resolve_key: fn(&CompiledCatalog, i32) -> String| {
        rows.iter()
            .map(|row| {
                let active = held.contains(&row.id);
                let activated_this_round =
                    active && before.is_some_and(|prior| !prior.contains(&row.id));
                TowerChoice {
                    key: resolve_key(catalog, row.id),
                    active,
                    activated_this_round,
                    supply: if row.granted == 0 {
                        row.supply
                    } else {
                        row.granted
                    },
                }
            })
            .collect()
    };
    TowerCards {
        energy: choices(
            &catalog.tower_cards.energy_tower_skills,
            energy,
            opening_energy,
            energy_tower_skill_key,
        ),
        blueprints: choices(
            &catalog.tower_cards.blueprints,
            blueprints,
            opening_blueprints,
            blueprint_key,
        ),
    }
}
