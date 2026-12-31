//! Internal scene and catalog-role helpers shared by [`crate::outcome`],
//! [`crate::outcome_stats`], and [`crate::validation`].

use std::collections::BTreeMap;

use mechcore_document::{
    BattleSkillEntry, CompiledRules, Layout, Standing, TowerName, UnitPlacement,
};
use mechcore_modpack::ContraptionKind;

use crate::{Error, Identities, Recording, Result, WorldSnapshot};

/// The first tick a recording holds (`S(0)`), which is the combat-entry scene.
pub(crate) const FIRST_TICK: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Side {
    Blue,
    Red,
}

impl Side {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Red => "red",
        }
    }

    pub(crate) const fn seat(self) -> usize {
        match self {
            Self::Blue => 0,
            Self::Red => 1,
        }
    }
}

/// Typed contraption role resolved from the active pack's [`ContraptionKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContraptionRole {
    Shield,
    Interceptor,
    Missile,
}

pub(crate) fn contraption_role(
    catalog: &CompiledRules,
    type_name: &str,
) -> Option<ContraptionRole> {
    match catalog.contraption_kind(type_name)? {
        ContraptionKind::Shield => Some(ContraptionRole::Shield),
        ContraptionKind::Interceptor => Some(ContraptionRole::Interceptor),
        ContraptionKind::Missile => Some(ContraptionRole::Missile),
    }
}

pub(crate) fn tower_name_on_map(
    map: &mechcore_document::territory::Standard1v1Map,
    red: bool,
    world_x: i64,
    world_y: i64,
) -> Option<TowerName> {
    match map.doc_tower_index_at_world(red, world_x, world_y)? {
        0 => Some(TowerName::EnergyTower),
        1 => Some(TowerName::ResearchCenter),
        _ => None,
    }
}

pub(crate) fn is_standing_shield_skill(catalog: &CompiledRules, type_name: &str) -> bool {
    catalog.is_standing_shield_skill_name(type_name)
}

pub(crate) fn is_standing_oil_skill(catalog: &CompiledRules, type_name: &str) -> bool {
    catalog.is_standing_oil_skill_name(type_name)
}

pub(crate) fn is_waypoint_skill(catalog: &CompiledRules, type_name: &str) -> bool {
    catalog.is_waypoint_skill_name(type_name)
}

pub(crate) fn is_shield_battle_skill_entry(
    catalog: &CompiledRules,
    entry: &BattleSkillEntry,
) -> bool {
    match entry {
        BattleSkillEntry::Standing(s) => matches!(s.standing, Standing::Shield { .. }),
        BattleSkillEntry::Release(release) => is_standing_shield_skill(catalog, &release.type_name),
    }
}

pub(crate) fn is_oil_release_entry(catalog: &CompiledRules, entry: &BattleSkillEntry) -> bool {
    matches!(
        entry,
        BattleSkillEntry::Release(release) if is_standing_oil_skill(catalog, &release.type_name)
    )
}

pub(crate) fn battle_skill_label(entry: &BattleSkillEntry) -> &str {
    match entry {
        BattleSkillEntry::Release(release) => &release.type_name,
        BattleSkillEntry::Standing(standing) => &standing.type_name,
    }
}

pub(crate) fn snapshot(reader: &dyn Recording, tick: u32) -> Result<WorldSnapshot> {
    reader
        .state(tick)
        .map(std::borrow::Cow::into_owned)
        .map_err(|error| Error::invalid(format!("recording has no tick {tick}: {error}")))
}

pub(crate) fn side_of(layout: &Layout, side: Side) -> Result<&mechcore_document::Side> {
    match side {
        Side::Blue => layout.blue().map_err(Error::invalid),
        Side::Red => layout.red().map_err(Error::invalid),
    }
}

#[allow(dead_code)]
pub(crate) fn units_of(layout: &Layout, side: Side) -> Result<&[UnitPlacement]> {
    Ok(&side_of(layout, side)?.units)
}

pub(crate) fn formations(ids: &Identities) -> BTreeMap<u64, (Side, i32)> {
    ids.formations
        .iter()
        .map(|f| {
            (
                f.formation_id,
                (
                    if f.team_id == 0 {
                        Side::Blue
                    } else {
                        Side::Red
                    },
                    f.placement_index,
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use mechcore_document::BattleSkillRelease;

    fn reference_catalog() -> Arc<CompiledRules> {
        mechcore_modpack::testing::sandbox_pack()
            .try_compiled_rules()
            .expect("sandbox pack should compile")
    }

    #[test]
    fn roles_resolve_from_reference_pack_and_renamed_catalogs() {
        let catalog = reference_catalog();
        assert_eq!(
            contraption_role(&catalog, "shield"),
            Some(ContraptionRole::Shield)
        );
        assert_eq!(
            contraption_role(&catalog, "interceptor"),
            Some(ContraptionRole::Interceptor)
        );
        assert_eq!(
            contraption_role(&catalog, "missile"),
            Some(ContraptionRole::Missile)
        );
        let map = mechcore_document::territory::resolve_1v1_physical(&catalog, None, None).unwrap();
        assert_eq!(
            tower_name_on_map(&map, false, -140, -170),
            Some(TowerName::EnergyTower)
        );
        assert_eq!(
            tower_name_on_map(&map, false, 140, -170),
            Some(TowerName::ResearchCenter)
        );
        assert_eq!(
            tower_name_on_map(&map, true, 140, 170),
            Some(TowerName::EnergyTower)
        );
        assert_eq!(
            tower_name_on_map(&map, true, -140, 170),
            Some(TowerName::ResearchCenter)
        );
        assert!(catalog.is_tower_structure("energy_tower"));
        assert!(catalog.is_tower_structure("research_center"));
        assert!(is_standing_shield_skill(&catalog, "shield_drop"));
        assert!(is_standing_oil_skill(&catalog, "oil_drop"));
        assert!(!is_waypoint_skill(&catalog, "oil_drop"));

        // Clone and rename every slug to verify zero hardcoded string matching.
        let mut rules = (*catalog.rules).clone();
        let shield_spec = rules.contraptions.remove("shield").unwrap();
        rules.contraptions.insert("aegis_dome".into(), shield_spec);
        let shield_skill = rules.tactics.remove("shield_drop").unwrap();
        rules.tactics.insert("orbital_barrier".into(), shield_skill);
        let oil_skill = rules.tactics.remove("oil_drop").unwrap();
        rules.tactics.insert("tar_field".into(), oil_skill);
        let t0 = rules.structures.remove("energy_tower").unwrap();
        rules.structures.insert("left_spire".into(), t0);
        let t1 = rules.structures.remove("research_center").unwrap();
        rules.structures.insert("right_spire".into(), t1);
        for map in rules.maps.values_mut() {
            for placed in map.structures.values_mut() {
                if placed.structure_type == "energy_tower" {
                    placed.structure_type = "left_spire".into();
                } else if placed.structure_type == "research_center" {
                    placed.structure_type = "right_spire".into();
                }
            }
        }

        let renamed = CompiledRules::from_rules(Arc::new(rules), None)
            .expect("renamed catalog should compile");
        assert_eq!(
            contraption_role(&renamed, "aegis_dome"),
            Some(ContraptionRole::Shield)
        );
        assert_eq!(contraption_role(&renamed, "shield"), None);
        assert!(renamed.is_tower_structure("left_spire"));
        assert!(renamed.is_tower_structure("right_spire"));
        assert!(!renamed.is_tower_structure("energy_tower"));
        let renamed_map =
            mechcore_document::territory::resolve_1v1_physical(&renamed, None, None).unwrap();
        assert_eq!(
            tower_name_on_map(&renamed_map, false, -140, -170),
            Some(TowerName::EnergyTower)
        );
        assert_eq!(
            tower_name_on_map(&renamed_map, false, 140, -170),
            Some(TowerName::ResearchCenter)
        );
        assert!(is_standing_shield_skill(&renamed, "orbital_barrier"));
        assert!(is_standing_oil_skill(&renamed, "tar_field"));
        let oil_release = BattleSkillEntry::Release(BattleSkillRelease {
            type_name: "tar_field".into(),
            positions: Vec::new(),
        });
        assert!(is_oil_release_entry(&renamed, &oil_release));
        assert_eq!(
            battle_skill_label(&BattleSkillEntry::Standing(
                mechcore_document::StandingBattleSkill {
                    type_name: "orbital_barrier".to_owned(),
                    standing: Standing::Shield {
                        position: mechcore_document::Position { x: 0, y: 0 },
                    },
                },
            )),
            "orbital_barrier"
        );
    }
}
