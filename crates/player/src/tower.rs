//! Deployment activation states and build-configured names for top HUD cards.

use mechcore_document::CompiledCatalog;
use serde::Serialize;

#[derive(Debug, Default, Serialize)]
pub struct TowerCards {
    pub energy: Vec<TowerChoice>,
    pub blueprints: Vec<TowerChoice>,
}

#[derive(Debug, Serialize)]
pub struct TowerChoice {
    pub id: i32,
    pub name: String,
    pub active: bool,
    /// Activation cost, or the supply granted by Rapid Resupply.
    pub supply: i32,
}

/// Builds tower card choices against an explicit [`CompiledCatalog`].
#[must_use]
pub fn tower_cards_with(
    catalog: &CompiledCatalog,
    energy: &[i32],
    blueprints: &[i32],
) -> TowerCards {
    let choices = |rows: &[mechcore_document::compiled_catalog::TowerCardChoiceEntry],
                   held: &[i32]| {
        rows.iter()
            .map(|row| TowerChoice {
                id: row.id,
                active: held.contains(&row.id),
                name: row.name.clone(),
                supply: if row.granted == 0 {
                    row.supply
                } else {
                    row.granted
                },
            })
            .collect()
    };
    TowerCards {
        energy: choices(&catalog.tower_cards.energy_tower_skills, energy),
        blueprints: choices(&catalog.tower_cards.blueprints, blueprints),
    }
}

/// Missing activations, including layout-omitted economic skills, default off.
///
/// # Errors
/// Returns malformed embedded catalog configuration.
pub fn tower_cards(energy: &[i32], blueprints: &[i32]) -> Result<TowerCards, String> {
    CompiledCatalog::try_with_current(|catalog| Ok(tower_cards_with(catalog, energy, blueprints)))
}
