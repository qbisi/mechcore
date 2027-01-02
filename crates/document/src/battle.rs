//! Public battle documents bind map slots and scoped activations. MCFR v2
//! serializes the internal placement tables directly and never enters this codec.
use crate::{Layout, active_rules, r#match::MatchFormat};
use mechcore_modpack::{
    CompiledRules,
    perks::{CombatEffect, PerkCatalog},
};
use serde::Deserialize;
use serde_json::{Value, json};
use yaml_serde::{Mapping, Value as Yaml};

#[cfg(test)]
#[path = "battle_tests.rs"]
mod tests;

fn combat(effects: &[CombatEffect], project: bool, name: &str) -> Result<bool, String> {
    if !project {
        if effects.is_empty() {
            return Err(format!("mode-only definition {name}"));
        }
        for e in effects {
            if let CombatEffect::Deferred(reason) = e {
                return Err(format!("deferred {name}: {reason}"));
            }
        }
    }
    Ok(!effects.is_empty())
}

/// Project combat-bearing activations or check standalone activations.
/// # Errors
/// Rejects unknown, economic-only and deferred activations in standalone battles.
pub fn filter_side(
    catalog: &PerkCatalog,
    side: &mut Value,
    project: bool,
) -> Result<Value, String> {
    let obj = side.as_object_mut().ok_or("expected combat side")?;
    let mut groups = json!({});
    if let Some(raw) = obj.remove("perks") {
        for (scope, items) in raw.as_object().ok_or("expected scoped perks")? {
            let mut kept = Vec::new();
            if !catalog.perks().any(|(s, _, _)| s == scope) {
                return Err(format!("unknown scope {scope}"));
            }
            for item in items.as_array().ok_or("expected perk list")? {
                let name = item.as_str().ok_or("invalid perk")?;
                let def = catalog
                    .perk(scope, name)
                    .ok_or_else(|| format!("unknown perk {scope}.{name}"))?;
                if combat(&def.effects, project, name)? {
                    kept.push(name);
                }
            }
            if !kept.is_empty() {
                groups[scope] = json!(kept);
            }
        }
    }
    if let Some(items) = obj.get_mut("units") {
        let units = items.as_array_mut().ok_or("expected units")?;
        if project {
            units.retain(|u| u["recovered"] != true);
        }
        for u in units {
            let fields = u.as_object_mut().ok_or("expected formation")?;
            if project {
                fields.remove("value");
                fields.remove("recovered");
            }
            if let Some(raw) = fields.remove("equipments") {
                let mut worn = Vec::new();
                for item in raw.as_array().ok_or("expected equipment list")? {
                    let name = item.as_str().ok_or("invalid equipment")?;
                    let def = catalog
                        .equipment(name)
                        .ok_or_else(|| format!("unknown equipment {name}"))?;
                    if combat(&def.effects, project, name)? {
                        worn.push(name);
                    }
                }
                if !worn.is_empty() {
                    fields.insert("equipments".into(), json!(worn));
                }
            }
        }
    }
    Ok(groups)
}

fn lower(rules: &CompiledRules, mut doc: Value) -> Result<Value, String> {
    let Some(source) = &rules.combat else {
        return Ok(doc);
    };
    if doc.get("structure_levels").is_some() {
        return Err("unexpected structure_levels".into());
    }
    let slug = doc
        .get("map")
        .map_or(Ok(rules.default_physical_map()), |m| {
            m.as_str().ok_or("invalid map")
        })?;
    let map = rules.map(slug).ok_or("unknown physical map")?;
    let mut levels = json!({});
    if doc.get("sides").is_some() {
        return Err("expected battle with top-level slots".into());
    }
    let mut sides = json!({});
    for slot in map.slots.keys() {
        sides[slot] = doc
            .as_object_mut()
            .and_then(|obj| obj.remove(slot))
            .ok_or_else(|| format!("missing slot {slot}"))?;
        let side = &mut sides[slot];
        if side.is_object() && side.get("team").is_none() {
            side["team"] = json!(slot);
        }
        if ["modifiers", "techs", "variants"]
            .iter()
            .any(|k| side.get(k).is_some())
        {
            return Err("expected scoped perks".into());
        }
        let groups = filter_side(&source.catalog, side, false)?;
        if side.get("units").is_none() {
            side["units"] = json!([]);
        }
        for (scope, items) in groups.as_object().ok_or("expected groups")? {
            if scope == "global" {
                side["modifiers"] = items.clone();
                continue;
            }
            for item in items.as_array().ok_or("expected list")? {
                let name = item.as_str().ok_or("invalid perk")?;
                if let Some(level) = source.tower_level(scope, name) {
                    let mut found = false;
                    for s in map
                        .structures
                        .iter()
                        .filter(|s| s.slot == *slot && s.structure_type == *scope)
                    {
                        if levels.get(&s.id).is_some() {
                            return Err(format!("multiple fortifications for {scope}"));
                        }
                        levels[&s.id] = json!(level);
                        found = true;
                    }
                    if !found {
                        return Err(format!("missing {scope} on {slot}"));
                    }
                } else {
                    let kind = if rules
                        .rules
                        .units
                        .get(scope)
                        .is_some_and(|u| u.technologies.contains_key(name))
                    {
                        "techs"
                    } else {
                        "variants"
                    };
                    let group = &mut side[kind][scope];
                    if group.is_null() {
                        *group = json!([]);
                    }
                    group
                        .as_array_mut()
                        .ok_or("invalid group")?
                        .push(item.clone());
                }
            }
        }
    }
    doc["sides"] = sides;
    doc["structure_levels"] = levels;
    Ok(doc)
}

/// Decode dynamic slot names and validate a Layout's structure in the active scope.
/// # Errors
/// Rejects unknown fields, malformed bindings and conflicting activations.
pub fn parse_layout_value(doc: Value) -> Result<Layout, String> {
    if doc["kind"] != "layout" {
        return Err("expected layout".into());
    }
    let rules = active_rules()?;
    let raw = lower(&rules, doc)?;
    serde_json::from_value(raw).map_err(|e| format!("invalid layout: {e}"))
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let rules = active_rules()?;
    let mut doc: Yaml = yaml_serde::from_slice(bytes).map_err(|e| e.to_string())?;
    if rules.combat.is_some() {
        let raw = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let lowered = lower(&rules, raw)?;
        if !bytes
            .windows(b"sub_effects".len())
            .any(|w| w == b"sub_effects")
        {
            return serde_json::from_value(lowered).map_err(|e| e.to_string());
        }
        doc = Yaml::deserialize(lowered).map_err(|e| e.to_string())?;
        crate::board::normalize_expanded_layout_doc(&mut doc)?;
        return serde_json::from_value(serde_json::to_value(doc).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string());
    }
    crate::board::normalize_expanded_layout_doc(&mut doc)?;
    yaml_serde::from_value(doc).map_err(|e| e.to_string())
}

fn public_slot(
    slot: &str,
    mut fields: Mapping,
    mut perks: std::collections::BTreeMap<String, Vec<String>>,
    expanded: bool,
) -> Result<Yaml, String> {
    let mut out = Mapping::new();
    let team = fields.remove("team").ok_or("missing team")?;
    if expanded || team.as_str() != Some(slot) {
        out.insert("team".into(), team);
    }
    if let Some(items) = fields.remove("modifiers") {
        perks.insert(
            "global".to_owned(),
            yaml_serde::from_value(items).map_err(|e| e.to_string())?,
        );
    }
    for key in ["techs", "variants"] {
        if let Some(items) = fields.remove(key) {
            let groups: std::collections::BTreeMap<String, Vec<String>> =
                yaml_serde::from_value(items).map_err(|e| e.to_string())?;
            for (owner, items) in groups {
                perks.entry(owner).or_default().extend(items);
            }
        }
    }
    for names in perks.values_mut() {
        names.sort_unstable();
    }
    if expanded || !perks.is_empty() {
        out.insert(
            "perks".into(),
            yaml_serde::to_value(perks).map_err(|e| e.to_string())?,
        );
    }
    for key in ["units", "constructions", "contraptions", "tactics"] {
        let items = fields.remove(key).unwrap_or_else(|| Yaml::Sequence(vec![]));
        if expanded || !items.as_sequence().is_some_and(Vec::is_empty) {
            out.insert(key.into(), items);
        }
    }
    if !fields.is_empty() {
        return Err("unrecognized combat fields".into());
    }
    Ok(Yaml::Mapping(out))
}

pub(crate) fn encode(doc: Yaml, format: MatchFormat) -> Result<Yaml, String> {
    let rules = active_rules()?;
    let Some(combat) = &rules.combat else {
        return Ok(doc);
    };
    let map = rules
        .map(
            doc.get("map")
                .and_then(Yaml::as_str)
                .unwrap_or_else(|| rules.default_physical_map()),
        )
        .ok_or("unknown physical map")?;

    let mut result = Mapping::new();
    let Yaml::Mapping(mut root) = doc else {
        return Err("expected battle".into());
    };
    let levels = root.remove("structure_levels");
    for (key, value) in root {
        match key.as_str() {
            Some("sides") => {
                let Yaml::Mapping(sides) = value else {
                    return Err("invalid combat slots".into());
                };
                for (name, side) in sides {
                    let slot = name.as_str().ok_or("invalid slot")?;
                    let mut perks = std::collections::BTreeMap::new();
                    for tower in map.structures.iter().filter(|s| s.slot == slot) {
                        let level = levels
                            .as_ref()
                            .and_then(|ls| ls.get(tower.id.as_str()))
                            .and_then(Yaml::as_u64)
                            .unwrap_or(0);
                        if level > 0 {
                            let perk = combat
                                .tower_perk(
                                    &tower.structure_type,
                                    usize::try_from(level).map_err(|e| e.to_string())?,
                                )
                                .ok_or("unknown fortification")?;
                            perks.insert(tower.structure_type.clone(), vec![perk.to_owned()]);
                        }
                    }
                    let Yaml::Mapping(fields) = side else {
                        return Err("invalid combat slot".into());
                    };
                    let bound = public_slot(slot, fields, perks, format == MatchFormat::Expanded)?;
                    result.insert(name, bound);
                }
            }
            _ => {
                result.insert(key, value);
            }
        }
    }
    Ok(Yaml::Mapping(result))
}

pub(crate) fn encode_json(doc: Value, format: MatchFormat) -> Result<Value, String> {
    if active_rules()?.combat.is_none() {
        return Ok(doc);
    }
    let yaml = Yaml::deserialize(doc).map_err(|e| e.to_string())?;
    serde_json::to_value(encode(yaml, format)?).map_err(|e| e.to_string())
}

/// Verify any supplied scatter predictions and optionally expand them from the battle stream.
/// # Errors
/// Rejects malformed tactic payloads and inconsistent derived points.
pub fn checkpoint_tactics(doc: &mut Value, expanded: bool) -> Result<(), String> {
    let round = doc["round"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .ok_or("invalid round")?;
    for (slot, team) in [("blue", 0), ("red", 1)] {
        let Some(raw) = doc.get_mut(slot).and_then(|v| v.get_mut("tactics")) else {
            continue;
        };
        if raw.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        let mut yaml = Yaml::deserialize(json!({"tactics":raw})).map_err(|e| e.to_string())?;
        crate::board::strip_layout_tactic_sub_effects(
            yaml.as_mapping_mut().ok_or("invalid tactics")?,
            slot,
            round,
            team,
        )?;
        *raw = serde_json::to_value(&yaml["tactics"]).map_err(|e| e.to_string())?;
        let entries: Vec<crate::layout::BattleSkillEntry> =
            serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        if expanded {
            for (i, points) in crate::skill_effects::expand_layout_releases(round, team, &entries)?
                .into_iter()
                .enumerate()
            {
                if let Some(points) = points {
                    raw[i]["sub_effects"] = json!(points);
                }
            }
        }
    }
    Ok(())
}
