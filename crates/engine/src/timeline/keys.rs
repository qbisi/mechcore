//! Deterministic `CompiledCatalog` ID-to-semantic-key resolution helpers for
//! `Timeline` v2 (`docs/spec/engine/timeline.md`).

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use mechcore_document::CompiledCatalog;
use mechcore_mcfr::{BuffDataKind, BuffDataRef};
use mechcore_modpack::behaviors::{BehaviorOwnerKey, CompiledBehaviorAction};
use mechcore_modpack::pack_rules::{
    ContraptionSpec, DamageRuleAction, Effect, PowerEffectSpec, StructureSpec,
};

/// Resolves an officer (specialist) ID to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn officer_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .specialist_key(id)
        .map_or_else(|| format!("officer_{id}"), str::to_owned)
}

/// Resolves a commander skill (power) ID (area or deployment-phase) to its
/// canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn commander_skill_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .power_key(id)
        .map_or_else(|| format!("skill_{id}"), str::to_owned)
}

/// Resolves an equipment ID to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn equipment_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .equipment_key(id)
        .map_or_else(|| format!("equipment_{id}"), str::to_owned)
}

/// Resolves a technology ID to its canonical `ModPack` semantic key, preferring
/// `unit_kind`'s technology table when provided.
#[must_use]
pub(crate) fn technology_key<'a>(
    catalog: &'a CompiledCatalog,
    unit_kind: Option<&str>,
    id: i32,
) -> Option<&'a str> {
    if let Some(unit) = unit_kind
        && let Some(uid) = catalog.unit_id_from_type(unit)
        && let Some(key) = catalog.technology_key(uid, id)
    {
        return Some(key);
    }
    catalog
        .ids
        .technologies_by_id
        .get(&id)
        .map(|(_, tech_slug)| tech_slug.as_str())
}

/// Resolves an Energy Tower skill (facility action) ID to its canonical
/// `ModPack` semantic key.
#[must_use]
pub(crate) fn energy_tower_skill_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .facility_action_key(id)
        .map_or_else(|| format!("energy_tower_skill_{id}"), str::to_owned)
}

/// Resolves a Research Center blueprint (facility upgrade) ID to its canonical
/// `ModPack` semantic key.
#[must_use]
pub(crate) fn blueprint_key(catalog: &CompiledCatalog, id: i32) -> String {
    catalog
        .facility_upgrade_key(id)
        .map_or_else(|| format!("blueprint_{id}"), str::to_owned)
}

/// Resolves a reinforcement card ID (specialist, power, equipment, or unit
/// reinforcement card) to its canonical `ModPack` semantic key.
#[must_use]
pub(crate) fn reinforce_card_key(catalog: &CompiledCatalog, id: i32) -> String {
    if let Some(key) = catalog.specialist_key(id) {
        return key.to_owned();
    }
    if let Some(key) = catalog.power_key(id) {
        return key.to_owned();
    }
    if let Some(key) = catalog.equipment_key(id) {
        return key.to_owned();
    }
    if let Some(key) = catalog.unit_card_key(id) {
        return key.to_owned();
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
    if let Some(key) = catalog.equipment_key(source_id) {
        return key.to_owned();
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

fn register_effect_buffs(
    catalog: &CompiledCatalog,
    by_buff_id: &mut HashMap<u32, Option<String>>,
    effects: &[Effect],
    semantic_key: &str,
    make_key: impl Fn(usize) -> BehaviorOwnerKey,
) {
    for (effect_index, effect) in effects.iter().enumerate() {
        match effect {
            Effect::BuffTrigger(trigger) => {
                if let Some(id) = catalog.buff_id(&trigger.buff.slug) {
                    insert_unique_key(by_buff_id, id, semantic_key);
                }
                if let Some(terrain) = &trigger.spawn_terrain
                    && let Some(id) = catalog.buff_id(&terrain.buff.slug)
                {
                    insert_unique_key(by_buff_id, id, semantic_key);
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                    && let Some(id) = catalog.buff_id(&buff.slug)
                {
                    insert_unique_key(by_buff_id, id, semantic_key);
                }
            }
            Effect::Behavior(_) => {
                if let Some(compiled) = catalog.behaviors.get(&make_key(effect_index)) {
                    let all_actions = compiled
                        .states
                        .iter()
                        .flat_map(|s| s.on_enter.iter())
                        .chain(compiled.transitions.iter().flat_map(|t| t.actions.iter()));
                    for act in all_actions {
                        match act {
                            CompiledBehaviorAction::ApplySelfBuff { buff }
                            | CompiledBehaviorAction::SpawnTerrain {
                                buff: Some(buff), ..
                            } => {
                                if let Some(id) = catalog.buff_id(&buff.slug) {
                                    insert_unique_key(by_buff_id, id, semantic_key);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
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
        let rules = &catalog.rules;
        let mut by_buff_id = HashMap::new();
        let mut by_tech_id = HashMap::new();

        for level in &rules.world.tower_levels {
            if let Some(id) = catalog.buff_id(&level.loss_buff) {
                insert_unique_key(&mut by_buff_id, id, "tower_destroyed");
            }
        }

        for (slug, power) in &rules.powers {
            match &power.effect {
                PowerEffectSpec::Buff { buff, .. }
                | PowerEffectSpec::Damage {
                    buff: Some(buff), ..
                }
                | PowerEffectSpec::Terrain {
                    buff: Some(buff), ..
                } => {
                    if let Some(id) = catalog.buff_id(&buff.slug) {
                        insert_unique_key(&mut by_buff_id, id, slug);
                    }
                }
                _ => {}
            }
        }

        for (slug, equip) in &rules.equipments {
            register_effect_buffs(catalog, &mut by_buff_id, &equip.effects, slug, |idx| {
                BehaviorOwnerKey::Equipment {
                    slug: slug.clone(),
                    effect_index: idx,
                }
            });
        }

        for (slug, specialist) in &rules.specialists {
            register_effect_buffs(catalog, &mut by_buff_id, &specialist.effects, slug, |idx| {
                BehaviorOwnerKey::Specialist {
                    slug: slug.clone(),
                    effect_index: idx,
                }
            });
        }

        for (unit_slug, unit) in &rules.units {
            for (tech_slug, tech) in &unit.technologies {
                if let Some(raw_tid) = catalog.ids.technology_id(unit_slug, tech_slug)
                    && let Ok(tid) = u32::try_from(raw_tid)
                {
                    insert_unique_key(&mut by_tech_id, tid, tech_slug);
                }
                register_effect_buffs(catalog, &mut by_buff_id, &tech.effects, tech_slug, |idx| {
                    BehaviorOwnerKey::Technology {
                        unit: unit_slug.clone(),
                        tech: tech_slug.clone(),
                        effect_index: idx,
                    }
                });
            }

            for (slot_id, slot) in &unit.skill_slots {
                let Some(skill) = &slot.skill else {
                    continue;
                };
                let semantic_key = slot.unlock.tech_slug().unwrap_or(slot_id.as_str());
                for buff in skill.all_buffs() {
                    if let Some(id) = catalog.buff_id(&buff.slug) {
                        insert_unique_key(&mut by_buff_id, id, semantic_key);
                    }
                }
            }
        }

        for (slug, structure) in &rules.structures {
            if let StructureSpec::Fortification { skill_slots, .. } = structure {
                for slot in skill_slots.values() {
                    if let Some(skill) = &slot.skill {
                        for buff in skill.all_buffs() {
                            if let Some(id) = catalog.buff_id(&buff.slug) {
                                insert_unique_key(&mut by_buff_id, id, slug);
                            }
                        }
                    }
                }
            }
        }

        for (slug, contraption) in &rules.contraptions {
            if let ContraptionSpec::Missile {
                buff: Some(buff), ..
            } = contraption
                && let Some(id) = catalog.buff_id(&buff.slug)
            {
                insert_unique_key(&mut by_buff_id, id, slug);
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
    use std::sync::Arc;

    use super::*;
    use mechcore_modpack::NativeIds;

    fn build_buff_key_test_catalog() -> CompiledCatalog {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let base_catalog = CompiledCatalog::load_pack(dir).expect("packs/reference loads");
        let mut rules = (*base_catalog.rules).clone();

        let template = rules
            .powers
            .get("oil_drop")
            .expect("reference pack has oil_drop")
            .clone();

        // Two distinct powers sharing one buff slug/ID -> ambiguous (must resolve to None).
        let mut alpha = template.clone();
        if let PowerEffectSpec::Terrain {
            buff: Some(buff), ..
        } = &mut alpha.effect
        {
            buff.slug = "shared_effect_buff".to_owned();
        }
        let beta = alpha.clone();

        // One power whose pinned buff ID collides with a technology ID (`long_barrel` = 2011)
        // under a different slug -> distinct namespaces keep their own BuffDataRef keys,
        // while namespace-less event resolution returns None.
        let mut tech_collision = template;
        if let PowerEffectSpec::Terrain {
            buff: Some(buff), ..
        } = &mut tech_collision.effect
        {
            buff.slug = "conflicting_buff".to_owned();
        }

        rules.powers.insert("shared_effect_alpha".to_owned(), alpha);
        rules.powers.insert("shared_effect_beta".to_owned(), beta);
        rules
            .powers
            .insert("conflicting_buff_skill".to_owned(), tech_collision);

        let mut native_ids = NativeIds::default();
        native_ids.buffs.insert("oil_drop_slow".to_owned(), 400_002);
        native_ids
            .buffs
            .insert("shared_effect_buff".to_owned(), 999_001);
        native_ids.buffs.insert("conflicting_buff".to_owned(), 2011);
        native_ids
            .technologies
            .entry("sniper".to_owned())
            .or_default()
            .insert("long_barrel".to_owned(), 2011);
        native_ids
            .technologies
            .entry("sniper".to_owned())
            .or_default()
            .insert("double_burst".to_owned(), 2012);

        CompiledCatalog::from_rules(Arc::new(rules), Some(&native_ids))
            .expect("modified catalog compiles")
    }

    #[test]
    fn buff_key_table_resolves_unique_and_omits_ambiguous_ids() {
        let compiled = build_buff_key_test_catalog();
        let table = BuffKeyTable::from_catalog(&compiled);

        // Unique buff ID resolves cleanly.
        let oil_buff_id = compiled.buff_id("oil_drop_slow").unwrap();
        assert_eq!(oil_buff_id, 400_002);
        assert_eq!(
            table.resolve_ref(BuffDataRef {
                kind: BuffDataKind::Buff,
                id: oil_buff_id,
            }),
            Some("oil_drop".to_owned())
        );
        assert_eq!(
            table.resolve_event_id(oil_buff_id),
            Some("oil_drop".to_owned())
        );

        // Same slug repeated across tower levels stays unambiguous.
        let tower_buff_id = compiled
            .buff_id(&compiled.rules.world.tower_levels[0].loss_buff)
            .unwrap();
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
                id: oil_buff_id,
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
            Some("double_burst".to_owned())
        );
        assert_eq!(
            table.resolve_event_id(2012),
            Some("double_burst".to_owned())
        );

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
