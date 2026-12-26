//! Deterministic `CompiledCatalog` ID-to-semantic-key resolution helpers for
//! `Timeline` v2 (`docs/spec/engine/timeline.md`).

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use mechcore_document::CompiledCatalog;
use mechcore_document::build_catalog::{BuildCatalog, CommanderSkillEffectSpec, ContraptionSpec};
use mechcore_mcfr::{BuffDataKind, BuffDataRef};

/// Resolves an officer ID to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn officer_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .raw
        .officers
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
        .unwrap_or_else(|| format!("officer_{id}"))
}

/// Resolves a commander skill ID (area or deployment-phase) to its canonical
/// `ModPack` semantic key.
#[must_use]
pub(crate) fn commander_skill_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .raw
        .commander_skills
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
        .unwrap_or_else(|| format!("skill_{id}"))
}

/// Resolves an equipment ID to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn equipment_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .raw
        .equipments
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
        .unwrap_or_else(|| format!("equipment_{id}"))
}

/// Resolves a technology ID to its canonical `ModPack` semantic key, preferring
/// `unit_kind`'s technology table when provided.
#[must_use]
pub(crate) fn technology_key<'a>(
    catalog: &'a CompiledCatalog,
    unit_kind: Option<&str>,
    id: i32,
) -> Option<&'a str> {
    technology_key_from_raw(&catalog.raw, unit_kind, id)
}

/// Resolves an Energy Tower skill ID to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn energy_tower_skill_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .raw
        .energy_tower_skills
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
        .unwrap_or_else(|| format!("energy_tower_skill_{id}"))
}

/// Resolves a Research Center blueprint ID to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn blueprint_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .raw
        .blueprints
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
        .unwrap_or_else(|| format!("blueprint_{id}"))
}

/// Resolves a reinforcement card ID (officer, commander skill, equipment, or
/// unit reinforcement card) to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn reinforce_card_key(catalog: &CompiledCatalog, id: i32) -> String {
    if let Some(key) = catalog
        .raw
        .officers
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
    {
        return key;
    }
    if let Some(key) = catalog
        .raw
        .commander_skills
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
    {
        return key;
    }
    if let Some(key) = catalog
        .raw
        .equipments
        .iter()
        .find_map(|(key, spec)| (spec.id == id).then(|| key.clone()))
    {
        return key;
    }
    if let Some(card) = catalog
        .raw
        .unit_reinforcements
        .iter()
        .find(|card| card.id == id)
        && let Some((unit, _)) = catalog.unit_type_from_id(card.unit)
    {
        return format!("{unit}_{}x_lv{}", card.squads, card.level);
    }
    format!("card_{id}")
}

/// Resolves a unit production line `source_id` (technology or equipment ID) to
/// its canonical semantic key.
#[must_use]
pub(crate) fn production_source_key(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    source_id: i32,
) -> String {
    if let Some(key) = technology_key(catalog, Some(unit_kind), source_id) {
        return key.to_owned();
    }
    if let Some(key) = catalog
        .raw
        .equipments
        .iter()
        .find_map(|(key, spec)| (spec.id == source_id).then(|| key.clone()))
    {
        return key;
    }
    format!("source_{source_id}")
}

/// Inserts `(id -> key)` into a disambiguated ID map: repeating the same key
/// is idempotent, while inserting a different key for an already-seen ID marks
/// that ID ambiguous (`None`) so callers omit `key`/`buff_key` rather than
/// guessing.
fn insert_unique_key(map: &mut HashMap<u32, Option<String>>, id: u32, key: &str) {
    match map.entry(id) {
        Entry::Vacant(slot) => {
            slot.insert(Some(key.to_owned()));
        }
        Entry::Occupied(mut slot) => {
            if slot.get().as_deref() != Some(key) {
                *slot.get_mut() = None;
            }
        }
    }
}

fn technology_key_from_raw<'a>(
    raw: &'a BuildCatalog,
    unit_kind: Option<&str>,
    tech_id: i32,
) -> Option<&'a str> {
    if let Some(unit) = unit_kind
        && let Some(techs) = raw.technologies.get(unit)
        && let Some(key) = techs
            .iter()
            .find_map(|(key, spec)| (spec.id == tech_id).then_some(key.as_str()))
    {
        return Some(key);
    }
    raw.technologies.values().find_map(|techs| {
        techs
            .iter()
            .find_map(|(key, spec)| (spec.id == tech_id).then_some(key.as_str()))
    })
}

/// Pre-indexed lookup table mapping MCFR `BuffDataRef` and event `buff_id`
/// values to deterministic `ModPack` semantic keys.
///
/// IDs shared by multiple distinct semantic keys are marked ambiguous (`None`)
/// and omitted rather than stamped with an arbitrary first-seen slug.
pub(crate) struct BuffKeyTable {
    by_buff_id: HashMap<u32, Option<String>>,
    by_tech_id: HashMap<u32, Option<String>>,
}

impl BuffKeyTable {
    #[must_use]
    pub(crate) fn from_catalog(catalog: &CompiledCatalog) -> Self {
        let mut table = Self::from_raw(&catalog.raw);
        for machine in &catalog.behaviors.machines {
            if let mechcore_document::BehaviorBind::Slot { unit, slot } = &machine.bind {
                let semantic_key = unit
                    .as_deref()
                    .and_then(|u| catalog.raw.units.get(u))
                    .and_then(|u| u.skill_slots.get(slot))
                    .and_then(|s| s.unlock.tech_slug())
                    .unwrap_or(slot.as_str());
                for buff in &machine.self_buffs {
                    insert_unique_key(&mut table.by_buff_id, buff.id, semantic_key);
                }
            }
        }
        table
    }

    #[must_use]
    pub(crate) fn from_raw(raw: &BuildCatalog) -> Self {
        let mut by_buff_id = HashMap::new();
        let mut by_tech_id = HashMap::new();

        for level in &raw.tower.levels {
            if level.buff != 0 {
                insert_unique_key(&mut by_buff_id, level.buff, "tower_destroyed");
            }
        }

        for (slug, skill) in &raw.commander_skills {
            match &skill.effect {
                CommanderSkillEffectSpec::Buff { buff, .. }
                | CommanderSkillEffectSpec::Damage {
                    buff: Some(buff), ..
                }
                | CommanderSkillEffectSpec::Terrain {
                    buff: Some(buff), ..
                } => {
                    insert_unique_key(&mut by_buff_id, buff.id, slug);
                }
                _ => {}
            }
        }

        for (slug, eq) in &raw.equipments {
            if let Some(buff) = &eq.effect.buff {
                insert_unique_key(&mut by_buff_id, buff.id, slug);
            }
            if let Some(ri) = &eq.effect.buff_range_item {
                insert_unique_key(&mut by_buff_id, ri.buff.id, slug);
            }
        }

        for tech_map in raw.technologies.values() {
            for (slug, tech) in tech_map {
                if let Ok(tid) = u32::try_from(tech.id) {
                    insert_unique_key(&mut by_tech_id, tid, slug);
                }
                if let Some(buff) = &tech.effect.buff {
                    insert_unique_key(&mut by_buff_id, buff.id, slug);
                }
                if let Some(ri) = &tech.effect.buff_range_item {
                    insert_unique_key(&mut by_buff_id, ri.buff.id, slug);
                }
                if let Some(acid) = &tech.effect.dead_acid {
                    insert_unique_key(&mut by_buff_id, acid.buff.id, slug);
                }
            }
        }

        for unit in raw.units.values() {
            for (slot_id, slot) in &unit.skill_slots {
                let Some(skill) = raw.skills.get(&slot.skill) else {
                    continue;
                };
                let semantic_key = slot.unlock.tech_slug().unwrap_or(slot_id.as_str());
                for buff in skill.all_buffs() {
                    insert_unique_key(&mut by_buff_id, buff.id, semantic_key);
                }
            }
        }

        for (slug, contraption) in &raw.contraptions {
            if let ContraptionSpec::Missile { buff, .. } = contraption
                && buff.id != 0
            {
                insert_unique_key(&mut by_buff_id, buff.id, slug);
            }
        }

        Self {
            by_buff_id,
            by_tech_id,
        }
    }

    #[must_use]
    pub(crate) fn resolve_ref(&self, data: BuffDataRef) -> Option<String> {
        match data.kind {
            BuffDataKind::Buff => self.by_buff_id.get(&data.id).and_then(Clone::clone),
            BuffDataKind::Technology => self.by_tech_id.get(&data.id).and_then(Clone::clone),
        }
    }

    #[must_use]
    pub(crate) fn resolve_event_id(&self, buff_id: u32) -> Option<String> {
        match (self.by_buff_id.get(&buff_id), self.by_tech_id.get(&buff_id)) {
            (Some(buff_key), None) => buff_key.clone(),
            (None, Some(tech_key)) => tech_key.clone(),
            (Some(Some(buff_key)), Some(Some(tech_key))) if buff_key == tech_key => {
                Some(buff_key.clone())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn buff_key_table_resolves_unique_and_omits_ambiguous_ids() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let catalog = CompiledCatalog::load_pack(dir).expect("packs/reference loads");
        let mut raw = (*catalog.raw).clone();

        let template = raw
            .commander_skills
            .get("oil_drop")
            .expect("reference pack has oil_drop")
            .clone();

        // Two distinct skills sharing one buff ID -> ambiguous (must resolve to None).
        let mut alpha = template.clone();
        alpha.id = 990_001;
        if let CommanderSkillEffectSpec::Terrain {
            buff: Some(buff), ..
        } = &mut alpha.effect
        {
            buff.id = 999_001;
        }
        let mut beta = alpha.clone();
        beta.id = 990_002;

        // One skill whose buff ID collides with a technology ID (`long_barrel` = 2011)
        // under a different slug -> distinct namespaces keep their own BuffDataRef keys,
        // while namespace-less event resolution returns None.
        let mut tech_collision = template;
        tech_collision.id = 990_003;
        if let CommanderSkillEffectSpec::Terrain {
            buff: Some(buff), ..
        } = &mut tech_collision.effect
        {
            buff.id = 2011;
        }

        raw.commander_skills
            .insert("shared_effect_alpha".to_owned(), alpha);
        raw.commander_skills
            .insert("shared_effect_beta".to_owned(), beta);
        raw.commander_skills
            .insert("conflicting_buff_skill".to_owned(), tech_collision);

        let table = BuffKeyTable::from_raw(&raw);

        // Unique buff ID resolves cleanly.
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Buff,
                id: 400_002,
            }),
            Some("oil_drop".to_owned())
        );
        assert_eq!(table.resolve_event_id(400_002), Some("oil_drop".to_owned()));

        // Same slug repeated across tower levels stays unambiguous.
        let tower_buff_id = raw.tower.levels[0].buff;
        assert_ne!(tower_buff_id, 0);
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Buff,
                id: tower_buff_id,
            }),
            Some("tower_destroyed".to_owned())
        );

        // Ambiguous buff ID shared by two distinct slugs resolves to None.
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Buff,
                id: 999_001,
            }),
            None
        );
        assert_eq!(table.resolve_event_id(999_001), None);

        // BuffDataKind::Technology never falls back into by_buff_id (unique or ambiguous).
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Technology,
                id: 400_002,
            }),
            None
        );
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Technology,
                id: 999_001,
            }),
            None
        );

        // Unique technology ID resolves under Technology and event lookup.
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Technology,
                id: 2012,
            }),
            Some("rapid_fire".to_owned())
        );
        assert_eq!(table.resolve_event_id(2012), Some("rapid_fire".to_owned()));

        // Cross-namespace numeric collision keeps each BuffDataKind accurate
        // and omits the namespace-less event buff_key.
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Technology,
                id: 2011,
            }),
            Some("long_barrel".to_owned())
        );
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Buff,
                id: 2011,
            }),
            Some("conflicting_buff_skill".to_owned())
        );
        assert_eq!(table.resolve_event_id(2011), None);
    }
}
