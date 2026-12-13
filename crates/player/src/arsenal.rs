//! Read-only skill slots and unequipped items held at deployment.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mechcore_document::{layout, r#match::SideState};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Arsenal {
    pub skills: Vec<SkillSlot>,
    pub equipment: Vec<HeldItem>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkillSlot {
    pub id: i32,
    pub cooldown: i32,
    pub used: bool,
    pub released: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeldItem {
    pub id: i32,
}

/// The match's completed deployment retains unused inventory and skill slots.
#[must_use]
pub fn arsenal(state: &SideState) -> Arsenal {
    let mut slots: Vec<_> = state.battle_skills.iter().collect();
    slots.sort_by_key(|slot| slot.index);
    Arsenal {
        skills: slots
            .into_iter()
            .map(|slot| SkillSlot {
                id: slot.id,
                cooldown: slot.cooldown,
                used: slot
                    .release
                    .as_ref()
                    .is_some_and(|release| release.order.is_none()),
                released: slot.release.is_some(),
            })
            .collect(),
        equipment: state.equipments.iter().map(|&id| HeldItem { id }).collect(),
    }
}

/// A standalone fight knows releases, not the account's unused skill slots.
///
/// # Errors
///
/// Returns an error when the embedded arsenal catalog cannot be read.
pub fn released(side: &layout::Side) -> Result<Arsenal, serde_json::Error> {
    let catalog = catalog()?;
    let skills = side
        .battle_skills
        .iter()
        .filter_map(|entry| {
            let layout::BattleSkillEntry::Release(release) = entry else {
                return None;
            };
            let (&id, _) = catalog
                .skills
                .iter()
                .find(|(_, asset)| asset.kind == release.type_name)?;
            Some(SkillSlot {
                id,
                cooldown: 0,
                used: false,
                released: true,
            })
        })
        .collect();
    Ok(Arsenal {
        skills,
        equipment: Vec::new(),
    })
}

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
) -> Result<Catalog, serde_json::Error> {
    let embedded = catalog()?;
    let mut skill_ids = BTreeSet::new();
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
