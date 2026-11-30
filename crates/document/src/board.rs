//! What stands on the board before anyone deploys.
//!
//! Each side's Energy Tower and Research Center are elements of its main
//! deployment region, and `MapRegion.IsAvailible` refuses a new element that
//! overlaps one exactly as it refuses one that overlaps a unit: a placement on
//! a tower is `PlayerActionCheckResult.RegionLimit` (16). Their deployment
//! footprint is a 20 m square on the tower's centre. The build keeps it in the
//! map asset, which this repository does not read, so it was measured against
//! the game: a 20 x 20 Marksman ten metres off a tower's centre, on either
//! axis, is refused, and one twenty metres off is placed; a Crawler whose edge
//! meets the square is placed.

use serde::Serialize;
use serde_json::{Map as JsonMap, Value as JsonValue};
use serde_yaml::{Mapping as YamlMap, Value as YamlValue};

use crate::r#match::SideState;

/// The side of a tower's deployment footprint, in metres.
pub(crate) const TOWER_FOOTPRINT: i64 = 20;

/// The four towers, as world centres with their names: blue's at `y = -170`,
/// red's at `y = 170`, each side's Energy Tower on its own left.
pub(crate) const TOWERS: [((i64, i64), &str); 4] = [
    ((-140, -170), "blue Energy Tower"),
    ((140, -170), "blue Research Center"),
    ((140, 170), "red Energy Tower"),
    ((-140, 170), "red Research Center"),
];

/// A side's own two towers, as local centres: the same for either side,
/// because red's frame is the world turned half a turn.
pub(crate) const OWN_TOWERS_LOCAL: [(i64, i64); 2] = [(-140, -170), (140, -170)];

pub(crate) const TOWER_NAMES: [&str; 2] = ["energy_tower", "research_center"];

pub(crate) fn expand_round_side_json(
    ordered: &mut JsonMap<String, JsonValue>,
    side: &SideState,
    round: i32,
    team: u32,
) -> Result<(), String> {
    if !side.battle_skills.is_empty()
        && let Some(JsonValue::Array(skills)) = ordered.get_mut("battle_skills")
    {
        let expanded_releases =
            crate::skill_effects::expand_side_releases(round, team, &side.battle_skills)?;
        for (idx, (item, skill)) in skills.iter_mut().zip(&side.battle_skills).enumerate() {
            let Some(obj) = item.as_object_mut() else {
                continue;
            };
            if let Some(Some(sub_effects)) = expanded_releases.get(idx)
                && let Some(rel_obj) = obj.get_mut("release").and_then(JsonValue::as_object_mut)
            {
                rel_obj.insert(
                    "sub_effects".into(),
                    serde_json::to_value(sub_effects).map_err(|e| e.to_string())?,
                );
            }
            if let Some(JsonValue::Array(standing_arr)) = obj.get_mut("standing") {
                for (s_item, standing) in standing_arr.iter_mut().zip(&skill.standing) {
                    if let crate::layout::Standing::Oil(oil) = standing
                        && let Some(s_obj) = s_item.as_object_mut()
                    {
                        let sub_effects = crate::skill_effects::expand_standing_oil(team, oil)?;
                        s_obj.insert(
                            "sub_effects".into(),
                            serde_json::to_value(&sub_effects).map_err(|e| e.to_string())?,
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn serialize_expanded_round_side<S: serde::Serializer>(
    side: &SideState,
    round: i32,
    team: u32,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let val = expand_round_side_yaml(side, round, team).map_err(serde::ser::Error::custom)?;
    val.serialize(serializer)
}

fn expand_round_side_yaml(side: &SideState, round: i32, team: u32) -> Result<YamlValue, String> {
    let YamlValue::Mapping(fields) = serde_yaml::to_value(side).map_err(|e| e.to_string())? else {
        return Err("serialized SideState must be a mapping".into());
    };
    let mut rebuilt = YamlMap::with_capacity(fields.len());
    for (k, mut v) in fields {
        if k.as_str() == Some("battle_skills") {
            attach_battle_skill_sub_effects_yaml(&mut v, &side.battle_skills, round, team)?;
        }
        rebuilt.insert(k, v);
    }
    Ok(YamlValue::Mapping(rebuilt))
}

fn attach_battle_skill_sub_effects_yaml(
    val: &mut YamlValue,
    skills: &[crate::r#match::PanelSkill],
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(seq) = val.as_sequence_mut() else {
        return Ok(());
    };
    let expanded_releases = crate::skill_effects::expand_side_releases(round, team, skills)?;
    let key_release = YamlValue::String("release".into());
    let key_standing = YamlValue::String("standing".into());
    let key_sub = YamlValue::String("sub_effects".into());
    for (idx, (item, skill)) in seq.iter_mut().zip(skills).enumerate() {
        let Some(map) = item.as_mapping_mut() else {
            continue;
        };
        if let Some(Some(sub_effects)) = expanded_releases.get(idx)
            && let Some(rel_map) = map
                .get_mut(&key_release)
                .and_then(YamlValue::as_mapping_mut)
        {
            rel_map.insert(
                key_sub.clone(),
                serde_yaml::to_value(sub_effects).map_err(|e| e.to_string())?,
            );
        }
        if let Some(standing_seq) = map
            .get_mut(&key_standing)
            .and_then(YamlValue::as_sequence_mut)
        {
            for (s_item, standing) in standing_seq.iter_mut().zip(&skill.standing) {
                if let crate::layout::Standing::Oil(oil) = standing
                    && let Some(s_map) = s_item.as_mapping_mut()
                {
                    let sub_effects = crate::skill_effects::expand_standing_oil(team, oil)?;
                    s_map.insert(
                        key_sub.clone(),
                        serde_yaml::to_value(&sub_effects).map_err(|e| e.to_string())?,
                    );
                }
            }
        }
    }
    Ok(())
}

/// Validates and strips expanded `battle_skills` `sub_effects` fields on a
/// round >= 1 side mapping back into internal compact fields.
pub(crate) fn normalize_expanded_round_side(
    side_map: &mut YamlMap,
    side_name: &str,
    round: i32,
    team: u32,
) -> Result<(), String> {
    strip_battle_skill_sub_effects(side_map, side_name, round, team)
}

fn strip_battle_skill_sub_effects(
    side_map: &mut YamlMap,
    side_name: &str,
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(skills_val) = side_map.get_mut(YamlValue::String("battle_skills".into())) else {
        return Ok(());
    };
    let Some(seq) = skills_val.as_sequence_mut() else {
        return Ok(());
    };
    let key_release = YamlValue::String("release".into());
    let key_standing = YamlValue::String("standing".into());
    let key_sub = YamlValue::String("sub_effects".into());

    let mut any_sub_effects = false;
    let mut release_subs: Vec<Option<YamlValue>> = Vec::with_capacity(seq.len());
    let mut standing_subs: Vec<Vec<Option<YamlValue>>> = Vec::with_capacity(seq.len());
    for item in seq.iter_mut() {
        let mut rel_sub = None;
        let mut stand_subs = Vec::new();
        if let Some(map) = item.as_mapping_mut() {
            if let Some(rel_map) = map
                .get_mut(&key_release)
                .and_then(YamlValue::as_mapping_mut)
                && let Some(sub) = rel_map.remove(&key_sub)
            {
                any_sub_effects = true;
                rel_sub = Some(sub);
            }
            if let Some(stand_seq) = map
                .get_mut(&key_standing)
                .and_then(YamlValue::as_sequence_mut)
            {
                stand_subs.reserve(stand_seq.len());
                for s_item in stand_seq.iter_mut() {
                    let sub = s_item
                        .as_mapping_mut()
                        .and_then(|s_map| s_map.remove(&key_sub));
                    if sub.is_some() {
                        any_sub_effects = true;
                    }
                    stand_subs.push(sub);
                }
            }
        }
        release_subs.push(rel_sub);
        standing_subs.push(stand_subs);
    }

    if !any_sub_effects {
        return Ok(());
    }

    let skills: Vec<crate::r#match::PanelSkill> = serde_yaml::from_value(skills_val.clone())
        .map_err(|e| format!("{side_name} battle_skills: {e}"))?;
    let expected_releases = crate::skill_effects::expand_side_releases(round, team, &skills)?;

    for (idx, (skill, (rel_sub, stand_subs))) in skills
        .iter()
        .zip(release_subs.into_iter().zip(standing_subs))
        .enumerate()
    {
        if let Some(raw_rel) = rel_sub {
            let Some(expected) = expected_releases.get(idx).and_then(Option::as_ref) else {
                return Err(format!(
                    "{side_name} battle_skills[{idx}] ({}) release must not carry sub_effects",
                    skill.id
                ));
            };
            let actual: Vec<crate::skill_effects::ExpandedSubEffect> =
                serde_yaml::from_value(raw_rel).map_err(|e| {
                    format!("{side_name} battle_skills[{idx}].release.sub_effects: {e}")
                })?;
            crate::skill_effects::validate_sub_effects(
                expected,
                &actual,
                &format!("{side_name} battle_skills[{idx}].release"),
            )?;
        }
        for (s_idx, raw_stand) in stand_subs.into_iter().enumerate() {
            let Some(raw_s) = raw_stand else {
                continue;
            };
            let Some(crate::layout::Standing::Oil(oil)) = skill.standing.get(s_idx) else {
                return Err(format!(
                    "{side_name} battle_skills[{idx}].standing[{s_idx}] must not carry sub_effects"
                ));
            };
            let expected = crate::skill_effects::expand_standing_oil(team, oil)?;
            let actual: Vec<crate::skill_effects::ExpandedSubEffect> =
                serde_yaml::from_value(raw_s).map_err(|e| {
                    format!("{side_name} battle_skills[{idx}].standing[{s_idx}].sub_effects: {e}")
                })?;
            crate::skill_effects::validate_sub_effects(
                &expected,
                &actual,
                &format!("{side_name} battle_skills[{idx}].standing[{s_idx}]"),
            )?;
        }
    }
    Ok(())
}

/// Attaches expanded `battle_skills` `sub_effects` onto a serialized `layout::Side` mapping.
pub(crate) fn expand_layout_side_yaml(
    side_map: &mut YamlMap,
    side: &crate::layout::Side,
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(seq) = side_map
        .get_mut(YamlValue::String("battle_skills".into()))
        .and_then(YamlValue::as_sequence_mut)
    else {
        return Ok(());
    };
    let expanded_releases =
        crate::skill_effects::expand_layout_releases(round, team, &side.battle_skills)?;
    let key_standing = YamlValue::String("standing".into());
    let key_sub = YamlValue::String("sub_effects".into());
    for (idx, (item, entry)) in seq.iter_mut().zip(&side.battle_skills).enumerate() {
        let Some(map) = item.as_mapping_mut() else {
            continue;
        };
        if let Some(Some(sub_effects)) = expanded_releases.get(idx) {
            map.insert(
                key_sub.clone(),
                serde_yaml::to_value(sub_effects).map_err(|e| e.to_string())?,
            );
        }
        if let crate::layout::BattleSkillEntry::Standing(crate::layout::Standing::Oil(oil)) = entry
            && let Some(s_map) = map
                .get_mut(&key_standing)
                .and_then(YamlValue::as_mapping_mut)
        {
            let sub_effects = crate::skill_effects::expand_standing_oil(team, oil)?;
            s_map.insert(
                key_sub.clone(),
                serde_yaml::to_value(&sub_effects).map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(())
}

/// Validates and strips expanded `battle_skills` `sub_effects` fields from `blue`/`red`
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
    for (team, side_name) in ["blue", "red"].into_iter().enumerate() {
        if let Some(side_map) = fields
            .get_mut(YamlValue::String(side_name.into()))
            .and_then(YamlValue::as_mapping_mut)
        {
            strip_layout_battle_skill_sub_effects(
                side_map,
                side_name,
                round,
                u32::try_from(team).unwrap_or(0),
            )?;
        }
    }
    Ok(())
}

fn strip_layout_battle_skill_sub_effects(
    side_map: &mut YamlMap,
    side_name: &str,
    round: i32,
    team: u32,
) -> Result<(), String> {
    let Some(skills_val) = side_map.get_mut(YamlValue::String("battle_skills".into())) else {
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

    let entries: Vec<crate::layout::BattleSkillEntry> = serde_yaml::from_value(skills_val.clone())
        .map_err(|e| format!("{side_name} battle_skills: {e}"))?;
    let expected_releases = crate::skill_effects::expand_layout_releases(round, team, &entries)?;

    for (idx, (entry, (top_sub, s_sub))) in entries
        .iter()
        .zip(item_subs.into_iter().zip(stand_subs))
        .enumerate()
    {
        if let Some(raw_rel) = top_sub {
            let Some(expected) = expected_releases.get(idx).and_then(Option::as_ref) else {
                return Err(format!(
                    "{side_name} battle_skills[{idx}] must not carry sub_effects"
                ));
            };
            let actual: Vec<crate::skill_effects::ExpandedSubEffect> =
                serde_yaml::from_value(raw_rel)
                    .map_err(|e| format!("{side_name} battle_skills[{idx}].sub_effects: {e}"))?;
            crate::skill_effects::validate_sub_effects(
                expected,
                &actual,
                &format!("{side_name} battle_skills[{idx}]"),
            )?;
        }
        if let Some(raw_stand) = s_sub {
            let crate::layout::BattleSkillEntry::Standing(crate::layout::Standing::Oil(oil)) =
                entry
            else {
                return Err(format!(
                    "{side_name} battle_skills[{idx}].standing must not carry sub_effects"
                ));
            };
            let expected = crate::skill_effects::expand_standing_oil(team, oil)?;
            let actual: Vec<crate::skill_effects::ExpandedSubEffect> =
                serde_yaml::from_value(raw_stand).map_err(|e| {
                    format!("{side_name} battle_skills[{idx}].standing.sub_effects: {e}")
                })?;
            crate::skill_effects::validate_sub_effects(
                &expected,
                &actual,
                &format!("{side_name} battle_skills[{idx}].standing"),
            )?;
        }
    }
    Ok(())
}
