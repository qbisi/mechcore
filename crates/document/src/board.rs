//! Shared scatter predictions for ordered tactics.
use serde_json::{Map as JsonMap, Value as JsonValue};
use yaml_serde::{Mapping as YamlMap, Value as YamlValue};
/// Attaches expanded `tactics` `sub_effects` onto a serialized `layout::Side` mapping.
pub(crate) fn expand_layout_side_yaml(
    side_map: &mut YamlMap,
    side: &crate::layout::Side,
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(seq) = side_map
        .get_mut(YamlValue::String("tactics".into()))
        .and_then(YamlValue::as_sequence_mut)
    else {
        return Ok(());
    };
    let expanded_releases =
        crate::skill_effects::expand_layout_releases(round, team, &side.tactics)?;
    let key_sub = YamlValue::String("sub_effects".into());
    for (idx, item) in seq.iter_mut().enumerate() {
        let Some(map) = item.as_mapping_mut() else {
            continue;
        };
        if let Some(Some(sub_effects)) = expanded_releases.get(idx) {
            map.insert(
                key_sub.clone(),
                yaml_serde::to_value(sub_effects).map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(())
}

/// Attaches expanded `tactics` `sub_effects` onto a serialized `layout::Side` JSON object.
pub(crate) fn expand_layout_side_json(
    side_map: &mut JsonMap<String, JsonValue>,
    side: &crate::layout::Side,
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(JsonValue::Array(seq)) = side_map.get_mut("tactics") else {
        return Ok(());
    };
    let expanded_releases =
        crate::skill_effects::expand_layout_releases(round, team, &side.tactics)?;
    for (idx, item) in seq.iter_mut().enumerate() {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        if let Some(Some(sub_effects)) = expanded_releases.get(idx) {
            obj.insert(
                "sub_effects".into(),
                serde_json::to_value(sub_effects).map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(())
}

/// Validates and strips expanded `tactics` `sub_effects` fields from `sides`
/// in a `layout` or `fight` root YAML value before deserialization.
pub(crate) fn normalize_expanded_layout_doc(root: &mut YamlValue) -> Result<(), String> {
    let Some(fields) = root.as_mapping_mut() else {
        return Ok(());
    };
    let round = fields
        .get(YamlValue::String("round".into()))
        .and_then(YamlValue::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0);
    let Some(sides_map) = fields
        .get_mut(YamlValue::String("sides".into()))
        .and_then(YamlValue::as_mapping_mut)
    else {
        return Ok(());
    };
    for (slot_key, side_val) in sides_map.iter_mut() {
        let slot_name = slot_key.as_str().unwrap_or("side");
        if let Some(side_map) = side_val.as_mapping_mut() {
            let team = match side_map
                .get(YamlValue::String("team".into()))
                .and_then(YamlValue::as_str)
            {
                Some("red") => 1,
                _ => 0,
            };
            strip_layout_tactic_sub_effects(side_map, slot_name, round, team)?;
        }
    }
    Ok(())
}

pub(crate) fn strip_layout_tactic_sub_effects(
    side_map: &mut YamlMap,
    side_name: &str,
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(skills_val) = side_map.get_mut(YamlValue::String("tactics".into())) else {
        return Ok(());
    };
    let Some(seq) = skills_val.as_sequence_mut() else {
        return Ok(());
    };
    let key_standing = YamlValue::String("standing".into());
    let key_sub = YamlValue::String("sub_effects".into());

    let mut any_sub_effects = false;
    let mut item_subs: Vec<Option<YamlValue>> = Vec::with_capacity(seq.len());
    let mut stand_subs: Vec<Option<YamlValue>> = Vec::with_capacity(seq.len());
    for item in seq.iter_mut() {
        let mut top_sub = None;
        let mut s_sub = None;
        if let Some(map) = item.as_mapping_mut() {
            top_sub = map.remove(&key_sub);
            if top_sub.is_some() {
                any_sub_effects = true;
            }
            if let Some(s_map) = map
                .get_mut(&key_standing)
                .and_then(YamlValue::as_mapping_mut)
            {
                s_sub = s_map.remove(&key_sub);
                if s_sub.is_some() {
                    any_sub_effects = true;
                }
            }
        }
        item_subs.push(top_sub);
        stand_subs.push(s_sub);
    }

    if !any_sub_effects {
        return Ok(());
    }

    let entries: Vec<crate::layout::BattleSkillEntry> = yaml_serde::from_value(skills_val.clone())
        .map_err(|e| format!("{side_name} tactics: {e}"))?;
    let expected_releases = crate::skill_effects::expand_layout_releases(round, team, &entries)?;

    for (idx, (_entry, (top_sub, s_sub))) in entries
        .iter()
        .zip(item_subs.into_iter().zip(stand_subs))
        .enumerate()
    {
        if let Some(raw_rel) = top_sub {
            let Some(expected) = expected_releases.get(idx).and_then(Option::as_ref) else {
                return Err(format!(
                    "{side_name} tactics[{idx}] must not carry sub_effects"
                ));
            };
            let actual: Vec<crate::skill_effects::ExpandedSubEffect> =
                yaml_serde::from_value(raw_rel)
                    .map_err(|e| format!("{side_name} tactics[{idx}].sub_effects: {e}"))?;
            crate::skill_effects::validate_sub_effects(
                expected,
                &actual,
                &format!("{side_name} tactics[{idx}]"),
            )?;
        }
        if s_sub.is_some() {
            return Err(format!(
                "{side_name} tactics[{idx}].standing must not carry sub_effects"
            ));
        }
    }
    Ok(())
}
