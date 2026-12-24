//! Internal scene and catalog-role helpers shared by [`crate::outcome`],
//! [`crate::outcome_stats`], and [`crate::validation`].

use std::collections::BTreeMap;

use mechcore_document::{
    BattleSkillEntry, CompiledCatalog, Layout, Standing, TowerName, UnitPlacement,
    build_catalog::{CommanderSkillEffectSpec, ContraptionSpec, TerrainKind},
};

use crate::{Error, Identities, Recording, Result, WorldSnapshot};

/// The first tick a recording holds, which is the scene the fight starts from.
pub(crate) const FIRST_TICK: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Side {
    Blue,
    Red,
}

impl Side {
    pub(crate) const BOTH: [Self; 2] = [Self::Blue, Self::Red];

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

/// Typed contraption role resolved from the active pack's [`ContraptionSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContraptionRole {
    Shield,
    Interceptor,
    Missile,
}

pub(crate) fn contraption_role(
    catalog: &CompiledCatalog,
    type_name: &str,
) -> Option<ContraptionRole> {
    match catalog.raw.contraptions.get(type_name)? {
        ContraptionSpec::Shield { .. } => Some(ContraptionRole::Shield),
        ContraptionSpec::Interceptor { .. } => Some(ContraptionRole::Interceptor),
        ContraptionSpec::Missile { .. } => Some(ContraptionRole::Missile),
    }
}

pub(crate) fn tower_name(catalog: &CompiledCatalog, name: &str) -> Option<TowerName> {
    let entry = catalog
        .raw
        .tower
        .local_positions
        .iter()
        .find(|pos| pos.name == name)?;
    match entry.index {
        0 => Some(TowerName::EnergyTower),
        1 => Some(TowerName::ResearchCenter),
        _ => None,
    }
}

pub(crate) fn is_standing_shield_skill(catalog: &CompiledCatalog, type_name: &str) -> bool {
    catalog.battle_skill_id(type_name) == Some(catalog.bindings.standing_shield_skill)
        || matches!(
            catalog
                .raw
                .commander_skills
                .get(type_name)
                .map(|skill| &skill.effect),
            Some(CommanderSkillEffectSpec::Shield { .. })
        )
}

pub(crate) fn is_standing_oil_skill(catalog: &CompiledCatalog, type_name: &str) -> bool {
    catalog.battle_skill_id(type_name) == Some(catalog.bindings.standing_oil_skill)
        || matches!(
            catalog
                .raw
                .commander_skills
                .get(type_name)
                .map(|skill| &skill.effect),
            Some(CommanderSkillEffectSpec::Terrain {
                kind: TerrainKind::Oil,
                ..
            })
        )
}

pub(crate) fn is_waypoint_skill(catalog: &CompiledCatalog, type_name: &str) -> bool {
    matches!(
        catalog
            .raw
            .commander_skills
            .get(type_name)
            .map(|skill| &skill.effect),
        Some(CommanderSkillEffectSpec::Waypoint { .. })
    )
}

pub(crate) fn is_shield_battle_skill_entry(
    catalog: &CompiledCatalog,
    entry: &BattleSkillEntry,
) -> bool {
    match entry {
        BattleSkillEntry::Standing(Standing::Shield { .. }) => true,
        BattleSkillEntry::Release(release) => is_standing_shield_skill(catalog, &release.type_name),
        BattleSkillEntry::Standing(Standing::Oil(_)) => false,
    }
}

pub(crate) fn is_oil_release_entry(catalog: &CompiledCatalog, entry: &BattleSkillEntry) -> bool {
    matches!(
        entry,
        BattleSkillEntry::Release(release) if is_standing_oil_skill(catalog, &release.type_name)
    )
}

pub(crate) fn battle_skill_label<'a>(
    catalog: &'a CompiledCatalog,
    entry: &'a BattleSkillEntry,
) -> &'a str {
    match entry {
        BattleSkillEntry::Release(release) => &release.type_name,
        BattleSkillEntry::Standing(Standing::Shield { .. }) => catalog
            .battle_skill_type_from_id(catalog.bindings.standing_shield_skill)
            .unwrap_or("standing_shield"),
        BattleSkillEntry::Standing(Standing::Oil(_)) => catalog
            .battle_skill_type_from_id(catalog.bindings.standing_oil_skill)
            .unwrap_or("standing_oil"),
    }
}

pub(crate) fn snapshot(reader: &dyn Recording, tick: u32) -> Result<WorldSnapshot> {
    reader
        .state(tick)
        .map(std::borrow::Cow::into_owned)
        .map_err(|error| Error::invalid(format!("recording has no tick {tick}: {error}")))
}

pub(crate) const fn side_of(layout: &Layout, side: Side) -> &mechcore_document::Side {
    match side {
        Side::Blue => &layout.blue,
        Side::Red => &layout.red,
    }
}

pub(crate) fn units_of(layout: &Layout, side: Side) -> &[UnitPlacement] {
    &side_of(layout, side).units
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
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use mechcore_document::BattleSkillRelease;

    fn reference_catalog() -> CompiledCatalog {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        CompiledCatalog::load_pack(pack_dir).expect("reference pack should load")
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
        assert_eq!(
            tower_name(&catalog, "energy_tower"),
            Some(TowerName::EnergyTower)
        );
        assert_eq!(
            tower_name(&catalog, "research_center"),
            Some(TowerName::ResearchCenter)
        );
        assert!(is_standing_shield_skill(&catalog, "shield_drop"));
        assert!(is_standing_oil_skill(&catalog, "oil_drop"));
        assert!(!is_waypoint_skill(&catalog, "oil_drop"));

        // Clone and rename every slug to verify zero hardcoded string matching.
        let mut raw = (*catalog.raw).clone();
        let shield_spec = raw.contraptions.remove("shield").unwrap();
        raw.contraptions.insert("aegis_dome".into(), shield_spec);
        let shield_skill = raw.commander_skills.remove("shield_drop").unwrap();
        raw.commander_skills
            .insert("orbital_barrier".into(), shield_skill);
        let oil_skill = raw.commander_skills.remove("oil_drop").unwrap();
        raw.commander_skills.insert("tar_field".into(), oil_skill);
        raw.tower.local_positions[0].name = "left_spire".into();
        raw.tower.local_positions[1].name = "right_spire".into();

        let renamed = CompiledCatalog::from_build_catalog(Arc::new(raw))
            .expect("renamed catalog should compile");
        assert_eq!(
            contraption_role(&renamed, "aegis_dome"),
            Some(ContraptionRole::Shield)
        );
        assert_eq!(contraption_role(&renamed, "shield"), None);
        assert_eq!(
            tower_name(&renamed, "left_spire"),
            Some(TowerName::EnergyTower)
        );
        assert_eq!(
            tower_name(&renamed, "right_spire"),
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
            battle_skill_label(
                &renamed,
                &BattleSkillEntry::Standing(Standing::Shield {
                    position: mechcore_document::Position { x: 0, y: 0 },
                }),
            ),
            "orbital_barrier"
        );
    }
}
