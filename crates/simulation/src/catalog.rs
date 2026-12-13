//! Lossless build-pinned catalog exported via `mechcore rpc catalog`.
//!
//! `mechcore rpc catalog` returns the build's [`mechcore_document::BuildCatalog`]
//! directly without lossy re-projection or a `mechcore` revision field.

use crate::{Error, Result, SimulationCatalog};

/// Returns the cached lossless [`mechcore_document::BuildCatalog`] JSON for the
/// embedded `GAME_VERSION`.
///
/// # Errors
///
/// Returns an error if the embedded catalog fails validation or serialization.
pub fn combat_catalog() -> Result<serde_json::Value> {
    combat_catalog_for(None)
}

/// Returns the cached lossless [`mechcore_document::BuildCatalog`] JSON for the
/// requested `build` (defaulting to `GAME_VERSION` when `None`).
///
/// # Errors
///
/// Fails closed if `build` is unsupported or if serialization fails.
pub fn combat_catalog_for(build: Option<&str>) -> Result<serde_json::Value> {
    mechcore_document::economy::require_current_build(build).map_err(Error::new)?;
    let catalog = SimulationCatalog::embedded()?;
    combat_catalog_with(catalog)
}

/// Returns the cached lossless [`mechcore_document::BuildCatalog`] JSON for an
/// explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns an error if the catalog fails serialization.
pub fn combat_catalog_with(catalog: &SimulationCatalog) -> Result<serde_json::Value> {
    if let Some(cached) = catalog.combat_catalog_cache.get() {
        return Ok(cached.clone());
    }
    let value = serde_json::to_value(catalog.document.raw.as_ref())
        .map_err(|error| Error::new(format!("cannot serialize build catalog: {error}")))?;
    let _ = catalog.combat_catalog_cache.set(value.clone());
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::combat_catalog;
    use mechcore_document::build_catalog::{BuildCatalog, SCHEMA_VERSION};

    #[test]
    fn rpc_catalog_matches_build_catalog_without_rev() {
        let value = combat_catalog().expect("catalog builds cleanly");
        let obj = value.as_object().expect("catalog is a JSON object");

        // No mechcore git revision / version field.
        assert!(!obj.contains_key("version"));
        assert_eq!(value["schema_version"], SCHEMA_VERSION);
        assert_eq!(value["build"], mechcore_document::game_build());
        assert_eq!(value["constants"]["tick_rate"], 20);
        assert_eq!(value["constants"]["max_fight_ticks"], 2360);

        // Lossless round-trip back to BuildCatalog.
        let parsed: BuildCatalog =
            serde_json::from_value(value.clone()).expect("RPC catalog parses as BuildCatalog");
        assert_eq!(parsed.units.len(), 35);
        assert_eq!(parsed.constructions.len(), 3);
        assert_eq!(parsed.contraptions.len(), 3);
        assert_eq!(parsed.commander_skills.len(), 25);
        assert_eq!(parsed.equipments.len(), 26);
        assert_eq!(parsed.officers.len(), 104);
        assert_eq!(parsed.blueprints.len(), 7);
        assert_eq!(parsed.energy_tower_skills.len(), 5);
        assert_eq!(parsed.advance_teams.len(), 29);
        assert_eq!(
            parsed
                .unit_reinforcements
                .iter()
                .filter(|card| !card.retired)
                .count(),
            497
        );
        assert_eq!(parsed.unit_reinforcements.len(), 537);
    }
}
