//! Native unit-panel artwork embedded into standalone/live HTML pages.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mechcore_engine::timeline::RosterEntry;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(crate) struct Catalog {
    units: BTreeMap<String, UnitAsset>,
    techs: BTreeMap<i32, TechAsset>,
    images: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct UnitAsset {
    id: i32,
    name: String,
    portrait: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct TechAsset {
    name: String,
    effect: String,
    icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_supply: Option<i32>,
}

fn embedded_catalog() -> Result<&'static Catalog, serde_json::Error> {
    static CATALOG: OnceLock<Result<Catalog, String>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            serde_json::from_str(include_str!("../web/unit-panels.json"))
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(<serde_json::Error as serde::de::Error>::custom)
}

/// A match embeds each used image once, shared by its sides and rounds.
pub(crate) fn assets<'a>(
    entries: impl Iterator<Item = &'a RosterEntry>,
) -> Result<Catalog, serde_json::Error> {
    let embedded = embedded_catalog()?;
    let mut kinds = BTreeSet::new();
    let mut tech_ids = BTreeSet::new();
    for entry in entries {
        kinds.insert(entry.kind.as_str());
        tech_ids.extend(entry.techs.iter().map(|tech| tech.id));
    }
    let units: BTreeMap<String, UnitAsset> = kinds
        .into_iter()
        .filter_map(|kind| {
            embedded
                .units
                .get(kind)
                .map(|unit| (kind.to_owned(), unit.clone()))
        })
        .collect();
    let mut techs: BTreeMap<i32, TechAsset> = tech_ids
        .into_iter()
        .filter_map(|id| embedded.techs.get(&id).map(|tech| (id, tech.clone())))
        .collect();
    mechcore_document::CompiledCatalog::try_with_current(|doc_catalog| {
        for (id, tech) in &mut techs {
            tech.base_supply =
                Some(doc_catalog.economy.technology(*id).ok_or_else(|| {
                    format!("technology {id} has no configured base supply price")
                })?);
        }
        Ok(())
    })
    .map_err(<serde_json::Error as serde::de::Error>::custom)?;
    let image_names: BTreeSet<&str> = units
        .values()
        .map(|u| u.portrait.as_str())
        .chain(techs.values().map(|t| t.icon.as_str()))
        .collect();
    let images: BTreeMap<String, String> = image_names
        .into_iter()
        .filter_map(|name| {
            embedded
                .images
                .get(name)
                .map(|data| (name.to_owned(), data.clone()))
        })
        .collect();
    Ok(Catalog {
        units,
        techs,
        images,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_engine::timeline::RosterTechnology;

    #[test]
    fn technology_assets_include_base_prices_for_active_and_inactive_choices() {
        let entries = [RosterEntry {
            kind: "rhino".into(),
            count: 1,
            count_before: None,
            investment_supply: 0,
            techs: vec![
                RosterTechnology {
                    id: 1109,
                    active: true,
                    activated_this_round: false,
                    purchase_supply: None,
                },
                RosterTechnology {
                    id: 905,
                    active: false,
                    activated_this_round: false,
                    purchase_supply: None,
                },
            ],
        }];
        let catalog = assets(entries.iter()).unwrap();
        let json = serde_json::to_value(catalog).unwrap();
        assert_eq!(json["techs"]["1109"]["base_supply"], 150);
        assert_eq!(json["techs"]["905"]["base_supply"], 200);
        assert_eq!(json["techs"].as_object().unwrap().len(), 2);
    }
}
