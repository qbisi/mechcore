//! Native skill and equipment artwork embedded into standalone/live HTML pages.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mechcore_engine::timeline::Arsenal;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(crate) struct Catalog {
    skills: BTreeMap<i32, Asset>,
    equipment: BTreeMap<i32, Asset>,
    images: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Asset {
    kind: String,
    name: String,
    effect: String,
    icon: String,
}

fn catalog() -> Result<&'static Catalog, serde_json::Error> {
    static CATALOG: OnceLock<Result<Catalog, String>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            serde_json::from_str(include_str!("../web/arsenal.json"))
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(<serde_json::Error as serde::de::Error>::custom)
}

pub(crate) fn assets<'a>(
    panels: impl Iterator<Item = &'a Arsenal>,
    extra_skill_ids: impl IntoIterator<Item = i32>,
) -> Result<Catalog, serde_json::Error> {
    let embedded = catalog()?;
    let mut skill_ids: BTreeSet<i32> = extra_skill_ids.into_iter().collect();
    let mut equipment_ids = BTreeSet::new();
    for panel in panels {
        skill_ids.extend(panel.skills.iter().map(|slot| slot.id));
        equipment_ids.extend(panel.equipment.iter().map(|item| item.id));
    }
    let skills: BTreeMap<i32, Asset> = skill_ids
        .into_iter()
        .filter_map(|id| embedded.skills.get(&id).map(|asset| (id, asset.clone())))
        .collect();
    let equipment: BTreeMap<i32, Asset> = equipment_ids
        .into_iter()
        .filter_map(|id| embedded.equipment.get(&id).map(|asset| (id, asset.clone())))
        .collect();
    let image_names: BTreeSet<&str> = skills
        .values()
        .chain(equipment.values())
        .map(|asset| asset.icon.as_str())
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
        skills,
        equipment,
        images,
    })
}
