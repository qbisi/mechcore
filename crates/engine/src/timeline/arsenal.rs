//! Read-only skill slots and unequipped items held at deployment.

use mechcore_document::{CompiledCatalog, layout, r#match::SideState};
use serde::{Deserialize, Serialize};

use super::keys::{commander_skill_key, equipment_key};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Arsenal {
    pub skills: Vec<SkillSlot>,
    pub equipment: Vec<HeldItem>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkillSlot {
    pub key: String,
    pub cooldown: i32,
    pub used: bool,
    pub released: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeldItem {
    pub key: String,
}

/// The match's completed deployment retains unused inventory and skill slots.
#[must_use]
pub fn arsenal(catalog: &CompiledCatalog, state: &SideState) -> Arsenal {
    let mut slots: Vec<_> = state.battle_skills.iter().collect();
    slots.sort_by_key(|slot| slot.index);
    Arsenal {
        skills: slots
            .into_iter()
            .map(|slot| SkillSlot {
                key: commander_skill_key(catalog, slot.id),
                cooldown: slot.cooldown,
                used: slot
                    .release
                    .as_ref()
                    .is_some_and(|release| release.order.is_none()),
                released: slot.release.is_some(),
            })
            .collect(),
        equipment: state
            .equipments
            .iter()
            .map(|&id| HeldItem {
                key: equipment_key(catalog, id),
            })
            .collect(),
    }
}

/// A standalone fight knows releases, resolved against `catalog`.
#[must_use]
pub fn released_with(catalog: &CompiledCatalog, side: &layout::Side) -> Arsenal {
    let skills = side
        .battle_skills
        .iter()
        .filter_map(|entry| {
            let layout::BattleSkillEntry::Release(release) = entry else {
                return None;
            };
            catalog.battle_skill_id(&release.type_name)?;
            Some(SkillSlot {
                key: release.type_name.clone(),
                cooldown: 0,
                used: false,
                released: true,
            })
        })
        .collect();
    Arsenal {
        skills,
        equipment: Vec::new(),
    }
}
