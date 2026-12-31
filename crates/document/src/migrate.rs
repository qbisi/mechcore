//! Pure static cross-version layout and fight document migration.
//!
//! `docs/spec/mechcore/migrate.md` defines the static contract:
//! - [`migrate_layout`] / [`migrate_layout_with_report`] and
//!   [`migrate_layout_with_report_in`] perform pure static migration of
//!   `layout` documents to the active pack's build, applying
//!   `compat/aliases.yaml` and refreshing derived unit `exp` bars.
//! - [`migrate_fight_layout`] / [`migrate_fight_layout_in`] projects a
//!   historical `fight` document's starting layout read-only (dropping stale
//!   `outcome`/`asserts`/trajectory) for `convert` and playback hosts.
//!
//! Match-stream migration (`migrate_match_turn*`, `adapt_match_all_rounds`)
//! belongs to standard-mode policy and lives in `mechcore_mode::migrate`.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use yaml_serde::{Mapping, Value};

use crate::compile::compile_layout;
use crate::layout::{Experience, Layout};
use mechcore_modpack::{AliasesCatalog, CompiledRules};

/// One entity rename applied from `compat/aliases.yaml` during migration.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct AppliedAlias {
    pub namespace: String,
    pub from: String,
    pub to: String,
}

/// One removed technology entry dropped from a side's `tech_loadout` during
/// migration.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DroppedTech {
    pub side: String,
    pub unit: String,
    pub tech: String,
}

/// Exact minimum round-opening `supply` shortfall added to each side when
/// migrating a match round whose actions remain otherwise legal under higher
/// target-build prices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SupplyTopUp {
    pub blue: i32,
    pub red: i32,
}

/// Structured diagnostics produced by migrating a `layout` or `match` document
/// to the active pack's build.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MigrationReport {
    pub source_build: Option<String>,
    pub target_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round: Option<i32>,
    pub aliases_applied: Vec<AppliedAlias>,
    pub retired_entities: Vec<String>,
    pub dropped_techs: Vec<DroppedTech>,
    pub supply_top_up: SupplyTopUp,
}

#[derive(Default)]
struct ReportCollector {
    aliases_applied: BTreeSet<AppliedAlias>,
    retired_entities: BTreeSet<String>,
    dropped_techs: BTreeSet<DroppedTech>,
    supply_top_up: SupplyTopUp,
}

impl ReportCollector {
    fn record_alias(&mut self, namespace: &str, from: &str, to: &str) {
        if from != to {
            self.aliases_applied.insert(AppliedAlias {
                namespace: namespace.to_owned(),
                from: from.to_owned(),
                to: to.to_owned(),
            });
        }
    }

    fn finish(self, source_build: Option<String>, round: Option<i32>) -> MigrationReport {
        MigrationReport {
            source_build,
            target_build: crate::compiled_catalog::this_build(),
            round,
            aliases_applied: self.aliases_applied.into_iter().collect(),
            retired_entities: self.retired_entities.into_iter().collect(),
            dropped_techs: self.dropped_techs.into_iter().collect(),
            supply_top_up: self.supply_top_up,
        }
    }
}

/// Reads the first YAML document's `kind` and explicit build field (`build`
/// for `match`, `game_build` for `layout`/`fight`/`state`).
///
/// # Errors
///
/// Returns an error if the bytes do not begin with a readable YAML mapping.
pub fn peek_build(bytes: &[u8]) -> Result<Option<String>, String> {
    let mut docs = yaml_serde::Deserializer::from_slice(bytes);
    let Some(first) = docs.next() else {
        return Ok(None);
    };
    let value = Value::deserialize(first).map_err(|error| format!("invalid YAML: {error}"))?;
    let Some(map) = value.as_mapping() else {
        return Ok(None);
    };
    let kind = map.get("kind").and_then(Value::as_str);
    let key = if kind == Some("match") {
        "build"
    } else {
        "game_build"
    };
    Ok(map.get(key).and_then(Value::as_str).map(str::to_owned))
}

/// Returns whether an optional stated build equals the active pack's build
/// (an omitted build always targets the active build).
#[must_use]
pub fn is_current_build(stated: Option<&str>) -> bool {
    crate::compiled_catalog::with_active_rules(|rules| {
        stated.is_none_or(|build| build == rules.build)
    })
}

/// Migrates a `layout` YAML document against explicit static [`CompiledRules`].
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn migrate_layout_with_report_in(
    rules: &Arc<CompiledRules>,
    bytes: &[u8],
) -> Result<(Layout, MigrationReport), String> {
    crate::compiled_catalog::scope_rules(rules, || migrate_layout_with_report(bytes))
}

/// Projects the starting [`Layout`] of a historical `fight` document against
/// explicit static [`CompiledRules`].
///
/// # Errors
///
/// Refuses malformed fights, unmapped deleted entities, or starting layouts
/// that fail current-build compilation.
pub fn migrate_fight_layout_in(rules: &Arc<CompiledRules>, bytes: &[u8]) -> Result<Layout, String> {
    crate::compiled_catalog::scope_rules(rules, || migrate_fight_layout(bytes))
}

/// Migrates a `layout` YAML document (from any build) to the active pack's build.
///
/// Applies `compat/aliases.yaml`, refreshes unit `exp` bars, updates `game_build`
/// to the active pack's build, and validates via the current layout parser and compiler.
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn migrate_layout(bytes: &[u8]) -> Result<Layout, String> {
    migrate_layout_with_report(bytes).map(|(layout, _)| layout)
}

/// Migrates a `layout` YAML document (from any build) to the active pack's build,
/// returning both the compiled [`Layout`] and a structured [`MigrationReport`].
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn migrate_layout_with_report(bytes: &[u8]) -> Result<(Layout, MigrationReport), String> {
    let rules_arc = crate::compiled_catalog::active_rules()?;
    let aliases = &rules_arc.aliases;
    let mut value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid layout YAML: {error}"))?;
    let root = value
        .as_mapping_mut()
        .ok_or("layout document must be a YAML mapping")?;
    crate::layout::require_layout_kind(root.get("kind").and_then(Value::as_str))?;
    let source_build = root
        .get("game_build")
        .and_then(Value::as_str)
        .map(str::to_owned);
    root.insert(
        Value::String("game_build".into()),
        Value::String(crate::compiled_catalog::this_build()),
    );
    let mut collector = ReportCollector::default();
    if let Some(sides) = root.get_mut("sides").and_then(Value::as_mapping_mut) {
        for (slot_key, side_val) in sides.iter_mut() {
            let slot_name = slot_key.as_str().unwrap_or("?").to_owned();
            if let Some(side_map) = side_val.as_mapping_mut() {
                rewrite_layout_side(&slot_name, side_map, &rules_arc, aliases, &mut collector)?;
            }
        }
    }
    let layout: Layout = yaml_serde::from_value(value)
        .map_err(|error| format!("invalid migrated layout: {error}"))?;
    compile_layout(layout.clone())?;
    Ok((layout, collector.finish(source_build, None)))
}

/// Projects the starting [`Layout`] of a historical or current `fight` document
/// read-only to the active pack's build for `convert` and playback hosts.
///
/// Applies `compat/aliases.yaml` to starting entities, refreshes unit `exp`
/// bars, drops stale `outcome`/`asserts`/trajectory fields without running any
/// combat simulation, and compiles the resulting starting layout.
///
/// # Errors
///
/// Refuses malformed fights, unmapped deleted entities, or starting layouts
/// that fail current-build compilation.
pub fn migrate_fight_layout(bytes: &[u8]) -> Result<Layout, String> {
    let rules_arc = crate::compiled_catalog::active_rules()?;
    let aliases = &rules_arc.aliases;
    let value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid fight YAML: {error}"))?;
    let root = value
        .as_mapping()
        .ok_or("fight document must be a YAML mapping")?;
    match root.get("kind").and_then(Value::as_str) {
        Some("fight") => {}
        Some(other) => return Err(format!("expected a fight document, found kind {other:?}")),
        None => {
            return Err(
                "document does not name its kind: a fight starts with `kind: fight`".into(),
            );
        }
    }
    let seed = root
        .get("seed")
        .cloned()
        .ok_or("fight document is missing `seed`")?;
    let round = root
        .get("round")
        .cloned()
        .ok_or("fight document is missing `round`")?;
    let mut sides = root
        .get("sides")
        .cloned()
        .ok_or("fight document is missing `sides`")?;
    let mut collector = ReportCollector::default();
    if let Some(sides_map) = sides.as_mapping_mut() {
        for (slot_key, side_val) in sides_map.iter_mut() {
            let slot_name = slot_key.as_str().unwrap_or("?").to_owned();
            if let Some(side_map) = side_val.as_mapping_mut() {
                rewrite_layout_side(&slot_name, side_map, &rules_arc, aliases, &mut collector)?;
            }
        }
    }
    let mut layout_map = Mapping::new();
    layout_map.insert(Value::String("kind".into()), Value::String("layout".into()));
    layout_map.insert(
        Value::String("game_build".into()),
        Value::String(crate::compiled_catalog::this_build()),
    );
    if let Some(map_slug) = root.get("map") {
        layout_map.insert(Value::String("map".into()), map_slug.clone());
    }
    layout_map.insert(Value::String("seed".into()), seed);
    layout_map.insert(Value::String("round".into()), round);
    layout_map.insert(Value::String("sides".into()), sides);
    if let Some(structure_levels) = root.get("structure_levels") {
        layout_map.insert(
            Value::String("structure_levels".into()),
            structure_levels.clone(),
        );
    }

    let layout: Layout = yaml_serde::from_value(Value::Mapping(layout_map))
        .map_err(|error| format!("invalid migrated fight layout: {error}"))?;
    compile_layout(layout.clone())?;
    Ok(layout)
}

enum ResolvedLayoutModifier {
    SideModifier(String),
    Variant {
        unit: String,
        variant: String,
        full_ref: String,
        combat_visible: bool,
    },
    EconomyOnlySideEntity(String),
    Unknown(String),
}

/// Entity-name translation for a single layout `modifiers[]` entry, separated
/// from structural placement into `modifiers` vs `variants`.
fn resolve_layout_modifier_entity(
    raw: &str,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> ResolvedLayoutModifier {
    let mapped = if aliases.perk(raw) != raw {
        let to = aliases.perk(raw);
        collector.record_alias("perks", raw, to);
        to
    } else if aliases.legacy_specialist(raw) != raw {
        let to = aliases.legacy_specialist(raw);
        collector.record_alias("legacy_specialists", raw, to);
        to
    } else if aliases.facility_upgrade(raw) != raw {
        let to = aliases.facility_upgrade(raw);
        collector.record_alias("facility_upgrades", raw, to);
        to
    } else if aliases.facility_action(raw) != raw {
        let to = aliases.facility_action(raw);
        collector.record_alias("facility_actions", raw, to);
        to
    } else {
        raw
    };

    if let Some((unit_raw, var_raw)) = mechcore_modpack::pack_rules::parse_variant_ref(mapped) {
        let mapped_unit = aliases.unit(unit_raw);
        if mapped_unit != unit_raw {
            collector.record_alias("units", unit_raw, mapped_unit);
        }
        let mapped_var = aliases.variant(mapped_unit, var_raw);
        if mapped_var != var_raw {
            collector.record_alias("variants", var_raw, mapped_var);
        }
        let canonical = mechcore_modpack::pack_rules::format_variant_ref(mapped_unit, mapped_var);
        if let Some((unit_key, variant_key, variant_spec)) = rules.rules.variant_by_ref(&canonical)
        {
            let combat_visible =
                variant_spec.has_combat_presence(&rules.rules.units[unit_key], variant_key);
            return ResolvedLayoutModifier::Variant {
                unit: unit_key.to_owned(),
                variant: variant_key.to_owned(),
                full_ref: canonical,
                combat_visible,
            };
        }
        return ResolvedLayoutModifier::Unknown(canonical);
    }

    if rules.side_modifier(mapped).is_some() {
        return ResolvedLayoutModifier::SideModifier(mapped.to_owned());
    }
    if rules.is_economy_only_side_entity(mapped) {
        return ResolvedLayoutModifier::EconomyOnlySideEntity(mapped.to_owned());
    }
    ResolvedLayoutModifier::Unknown(mapped.to_owned())
}

fn rewrite_layout_side(
    slot_name: &str,
    side: &mut Mapping,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    if side.contains_key("officers") {
        return Err(format!(
            "sides.{slot_name}: legacy `officers` field is not supported on layouts; use `modifiers` and `variants`"
        ));
    }
    rewrite_variants_map(slot_name, side, aliases, collector)?;
    migrate_layout_modifiers_and_variants(slot_name, side, rules, aliases, collector)?;
    rewrite_techs_map(side, aliases, collector);
    if let Some(units) = side.get_mut("units").and_then(Value::as_sequence_mut) {
        for unit in units {
            if let Some(unit_map) = unit.as_mapping_mut() {
                rewrite_unit_entry(unit_map, aliases, collector);
            }
        }
    }
    if let Some(constructions) = side.get_mut("constructions") {
        rewrite_constructions_seq(constructions, aliases, collector);
    }
    if let Some(contraptions) = side.get_mut("contraptions") {
        rewrite_contraptions_seq(contraptions, aliases, collector);
    }
    if let Some(skills) = side.get_mut("tactics").and_then(Value::as_sequence_mut) {
        for skill in skills {
            if let Some(skill_map) = skill.as_mapping_mut() {
                rewrite_string_field(
                    skill_map,
                    "name",
                    "tactics",
                    aliases,
                    AliasesCatalog::power,
                    collector,
                );
                skill_map.remove("sub_effects");
                if let Some(standing) = skill_map
                    .get_mut("standing")
                    .and_then(Value::as_mapping_mut)
                {
                    standing.remove("sub_effects");
                }
            }
        }
    }
    Ok(())
}

fn rewrite_variants_map(
    slot_name: &str,
    side: &mut Mapping,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let Some(val) = side.get_mut("variants") else {
        return Ok(());
    };
    let Some(map) = val.as_mapping_mut() else {
        return Err(format!(
            "sides.{slot_name}.variants must be a {{unit: [variant, ...]}} mapping"
        ));
    };
    let old = std::mem::take(map);
    for (unit_key, var_val) in old {
        let Some(unit_raw) = unit_key.as_str() else {
            map.insert(unit_key, var_val);
            continue;
        };
        let mapped_unit = aliases.unit(unit_raw).to_owned();
        collector.record_alias("units", unit_raw, &mapped_unit);
        let Value::Sequence(items) = var_val else {
            return Err(format!(
                "sides.{slot_name}.variants.{mapped_unit} must be a sequence"
            ));
        };
        let mut next_vars = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            let Value::String(text) = item else {
                return Err(format!(
                    "sides.{slot_name}.variants.{mapped_unit}[{idx}] must be a string"
                ));
            };
            let mapped = aliases.variant(&mapped_unit, &text).to_owned();
            collector.record_alias("variants", &text, &mapped);
            if next_vars
                .iter()
                .any(|existing: &Value| existing.as_str() == Some(mapped.as_str()))
            {
                return Err(format!(
                    "sides.{slot_name}.variants.{mapped_unit}[{idx}]: duplicate variant {mapped:?}"
                ));
            }
            next_vars.push(Value::String(mapped));
        }
        let key = Value::String(mapped_unit.clone());
        if let Some(Value::Sequence(existing)) = map.get_mut(&key) {
            for val in next_vars {
                if existing.contains(&val) {
                    return Err(format!(
                        "sides.{slot_name}.variants.{mapped_unit}: duplicate variant {:?} after alias resolution",
                        val.as_str().unwrap_or("?")
                    ));
                }
                existing.push(val);
            }
        } else {
            map.insert(key, Value::Sequence(next_vars));
        }
    }
    Ok(())
}

fn migrate_layout_modifiers_and_variants(
    slot_name: &str,
    side: &mut Mapping,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let Some(raw_modifiers) = side.remove("modifiers") else {
        return Ok(());
    };
    let Value::Sequence(items) = raw_modifiers else {
        return Err(format!("sides.{slot_name}.modifiers must be a sequence"));
    };
    let mut kept_modifiers = Vec::with_capacity(items.len());
    let mut moved_variants: Vec<(usize, String, String, String)> = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let Some(raw) = item.as_str() else {
            return Err(format!(
                "sides.{slot_name}.modifiers[{idx}] must be a string"
            ));
        };
        match resolve_layout_modifier_entity(raw, rules, aliases, collector) {
            ResolvedLayoutModifier::SideModifier(mapped) => {
                kept_modifiers.push(Value::String(mapped));
            }
            ResolvedLayoutModifier::Variant {
                unit,
                variant,
                full_ref,
                combat_visible,
            } => {
                if !combat_visible {
                    return Err(format!(
                        "sides.{slot_name}.modifiers[{idx}]: variant {full_ref:?} is economy-only and cannot be migrated into a combat layout"
                    ));
                }
                moved_variants.push((idx, unit, variant, full_ref));
            }
            ResolvedLayoutModifier::EconomyOnlySideEntity(mapped) => {
                return Err(format!(
                    "sides.{slot_name}.modifiers[{idx}]: modifier {mapped:?} is economy-only and cannot be migrated into a combat layout"
                ));
            }
            ResolvedLayoutModifier::Unknown(name) => {
                return Err(format!(
                    "sides.{slot_name}.modifiers[{idx}]: cannot migrate unknown or retired modifier {name:?}"
                ));
            }
        }
    }
    if !kept_modifiers.is_empty() {
        side.insert(
            Value::String("modifiers".into()),
            Value::Sequence(kept_modifiers),
        );
    }
    if !moved_variants.is_empty() {
        let variants_entry = side
            .entry(Value::String("variants".into()))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        let Some(variants_map) = variants_entry.as_mapping_mut() else {
            return Err(format!(
                "sides.{slot_name}.variants must be a {{unit: [variant, ...]}} mapping"
            ));
        };
        for (idx, unit, variant, full_ref) in moved_variants {
            let list = variants_map
                .entry(Value::String(unit.clone()))
                .or_insert_with(|| Value::Sequence(Vec::new()));
            let Some(seq) = list.as_sequence_mut() else {
                return Err(format!(
                    "sides.{slot_name}.variants.{unit} must be a sequence"
                ));
            };
            let var_val = Value::String(variant);
            if seq.contains(&var_val) {
                return Err(format!(
                    "sides.{slot_name}.modifiers[{idx}]: variant {full_ref:?} conflicts with existing sides.{slot_name}.variants.{unit}"
                ));
            }
            seq.push(var_val);
        }
    }
    Ok(())
}

fn rewrite_unit_entry(
    unit_map: &mut Mapping,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    rewrite_string_field(
        unit_map,
        "name",
        "units",
        aliases,
        AliasesCatalog::unit,
        collector,
    );
    rewrite_string_seq(
        unit_map,
        "equipments",
        "equipments",
        aliases,
        AliasesCatalog::equipment,
        collector,
    );
    if let Some(mapped_unit) = unit_map
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        refresh_unit_exp(unit_map, &mapped_unit);
    }
}

fn refresh_unit_exp(unit_map: &mut Mapping, mapped_unit: &str) {
    let level = unit_map
        .get("level")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(1);
    let Some(exp_text) = unit_map.get("exp").and_then(Value::as_str) else {
        return;
    };
    let Ok(parsed) = exp_text.parse::<Experience>() else {
        return;
    };
    match crate::experience::full(mapped_unit, level) {
        Some(new_max) => {
            let new_current = if parsed.maximum > 0 && parsed.current >= parsed.maximum {
                new_max
            } else {
                parsed.current.clamp(0, new_max)
            };
            if new_current == 0 {
                unit_map.remove("exp");
            } else {
                unit_map.insert(
                    Value::String("exp".into()),
                    Value::String(format!("{new_current}/{new_max}")),
                );
            }
        }
        None => {
            unit_map.remove("exp");
        }
    }
}

fn rewrite_constructions_seq(
    val: &mut Value,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    if let Some(seq) = val.as_sequence_mut() {
        for item in seq {
            if let Some(map) = item.as_mapping_mut() {
                rewrite_string_field(
                    map,
                    "name",
                    "constructions",
                    aliases,
                    AliasesCatalog::construction,
                    collector,
                );
            }
        }
    }
}

fn rewrite_contraptions_seq(
    val: &mut Value,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    if let Some(seq) = val.as_sequence_mut() {
        for item in seq {
            if let Some(map) = item.as_mapping_mut() {
                rewrite_string_field(
                    map,
                    "name",
                    "contraptions",
                    aliases,
                    AliasesCatalog::contraption,
                    collector,
                );
            }
        }
    }
}

fn rewrite_techs_map(
    side: &mut Mapping,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let Some(Value::Mapping(map)) = side.get_mut("techs") else {
        return;
    };
    let old = std::mem::take(map);
    for (unit_key, tech_val) in old {
        let Some(unit_raw) = unit_key.as_str() else {
            map.insert(unit_key, tech_val);
            continue;
        };
        let mapped_unit = aliases.unit(unit_raw).to_owned();
        collector.record_alias("units", unit_raw, &mapped_unit);
        let mut next_techs = match tech_val {
            Value::Sequence(items) => items
                .into_iter()
                .map(|item| match item {
                    Value::String(text) => {
                        let mapped = aliases.technology(&mapped_unit, &text).to_owned();
                        collector.record_alias("technologies", &text, &mapped);
                        Value::String(mapped)
                    }
                    other => other,
                })
                .collect::<Vec<_>>(),
            other => {
                map.insert(Value::String(mapped_unit), other);
                continue;
            }
        };
        let key = Value::String(mapped_unit);
        if let Some(Value::Sequence(existing)) = map.get_mut(&key) {
            existing.append(&mut next_techs);
        } else {
            map.insert(key, Value::Sequence(next_techs));
        }
    }
}

fn rewrite_string_field(
    map: &mut Mapping,
    key: &str,
    namespace: &str,
    aliases: &AliasesCatalog,
    rename: for<'a> fn(&'a AliasesCatalog, &'a str) -> &'a str,
    collector: &mut ReportCollector,
) {
    if let Some(Value::String(current)) = map.get_mut(key) {
        let updated = rename(aliases, current);
        if updated != current.as_str() {
            collector.record_alias(namespace, current, updated);
            *current = updated.to_owned();
        }
    }
}

fn rewrite_string_seq(
    map: &mut Mapping,
    key: &str,
    namespace: &str,
    aliases: &AliasesCatalog,
    rename: for<'a> fn(&'a AliasesCatalog, &'a str) -> &'a str,
    collector: &mut ReportCollector,
) {
    if let Some(Value::Sequence(seq)) = map.get_mut(key) {
        for item in seq {
            if let Value::String(text) = item {
                let updated = rename(aliases, text);
                if updated != text.as_str() {
                    collector.record_alias(namespace, text, updated);
                    *text = updated.to_owned();
                }
            }
        }
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    const OLD_BUILD: &str = "0.0.0.0.1";

    fn sample_old_layout() -> String {
        format!(
            "\
kind: layout
game_build: {OLD_BUILD}
seed: 7
round: 2
sides:
  south:
    team: blue
    modifiers: [aerial_specialist]
    units:
    - {{name: fang, index: 0, position: {{x: 5, y: -120}}, exp: 100/9999, equipments: [small_amplifying_core]}}
  north:
    team: red
    units:
    - {{name: marksman, index: 0, position: {{x: 0, y: -120}}, equipments: [secondary_heavy_armor]}}
"
        )
    }

    #[test]
    fn peek_build_detects_old_and_current_builds() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let old_layout = sample_old_layout();
        let stated = peek_build(old_layout.as_bytes()).unwrap();
        assert_eq!(stated.as_deref(), Some(OLD_BUILD));
        assert!(!is_current_build(stated.as_deref()));

        let implicit = "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: []\n  north:\n    team: red\n    units: []\n";
        assert_eq!(peek_build(implicit.as_bytes()).unwrap(), None);
        assert!(is_current_build(None));
        assert!(is_current_build(Some(
            crate::test_mechabellum_rules().build.as_str()
        )));
    }

    #[test]
    fn migrate_layout_applies_aliases_refreshes_exp_and_reports_diagnostics() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let (layout, report) = migrate_layout_with_report(sample_old_layout().as_bytes()).unwrap();
        assert_eq!(
            layout.game_build,
            crate::test_mechabellum_rules().build.as_str()
        );
        let catalog = crate::test_mechabellum_rules();
        let expected_equip = catalog.names.equipment.id("basic_amplifying_core").unwrap();
        let expected_red_equip = catalog.names.equipment.id("basic_heavy_armor").unwrap();
        let blue = layout.blue().unwrap();
        let red = layout.red().unwrap();
        assert_eq!(blue.modifiers, vec!["aerial_specialist".to_owned()]);
        assert_eq!(blue.units[0].equipments, vec![expected_equip]);
        assert_eq!(red.units[0].equipments, vec![expected_red_equip]);
        let expected_max = crate::experience::full("fang", 1).unwrap();
        assert_eq!(
            blue.units[0].exp,
            Some(Experience {
                current: 100,
                maximum: expected_max,
            })
        );

        assert_eq!(report.source_build.as_deref(), Some(OLD_BUILD));
        assert_eq!(
            report.target_build,
            crate::test_mechabellum_rules().build.as_str()
        );
        assert_eq!(report.round, None);
        assert_eq!(report.supply_top_up, SupplyTopUp::default());
        assert_eq!(report.dropped_techs, [] as [DroppedTech; 0]);
        assert!(report.aliases_applied.contains(&AppliedAlias {
            namespace: "equipments".into(),
            from: "small_amplifying_core".into(),
            to: "basic_amplifying_core".into(),
        }));
        assert!(report.aliases_applied.contains(&AppliedAlias {
            namespace: "equipments".into(),
            from: "secondary_heavy_armor".into(),
            to: "basic_heavy_armor".into(),
        }));
    }

    #[test]
    fn migrate_fight_layout_projects_starting_layout_without_reading_outcome() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let old_fight = format!(
            "\
kind: fight
source: game
game_build: {OLD_BUILD}
seed: 7
round: 1
sides:
  south:
    team: blue
    modifiers: [aerial_specialist]
    units:
    - {{name: fang, index: 0, position: {{x: 5, y: -120}}, equipments: [small_amplifying_core]}}
  north:
    team: red
    units:
    - {{name: marksman, index: 0, position: {{x: 0, y: -120}}}}
outcome:
  blue:
    core_damage: 0
  red:
    core_damage: 100
asserts:
- sql: SELECT 1
  rows:
  - [1]
ticks: 42
hash: 25:0000000000000000000000000000000000000000000000000000000000000000
"
        );
        let layout = migrate_fight_layout(old_fight.as_bytes()).unwrap();
        assert_eq!(
            layout.game_build,
            crate::test_mechabellum_rules().build.as_str()
        );
        assert_eq!(layout.seed, Some(7));
        assert_eq!(layout.round, 1);
        let catalog = crate::test_mechabellum_rules();
        assert_eq!(
            layout.blue().unwrap().units[0].equipments,
            vec![catalog.names.equipment.id("basic_amplifying_core").unwrap()]
        );
    }
}

#[cfg(test)]
mod static_migrate_tests {
    use super::*;

    #[test]
    fn static_layout_and_fight_migration_work_on_modeless_compiled_rules() {
        let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
        Arc::make_mut(&mut pack.rules).modes.clear();
        pack.aliases
            .units
            .insert("old_sniper".to_owned(), "sniper".to_owned());
        let rules = pack.try_compiled_rules().expect("modeless pack compiles");

        let old_layout = br"kind: layout
game_build: 0.9.0
round: 1
seed: 7
sides:
  south:
    team: blue
    units: [{name: old_sniper, index: 0, position: {x: 0, y: -120}}]
  north:
    team: red
    units: [{name: trooper, index: 0, position: {x: 5, y: -120}}]
";
        let (migrated, report) =
            migrate_layout_with_report_in(&rules, old_layout).expect("layout migrates statically");
        assert_eq!(migrated.game_build, rules.build);
        assert_eq!(migrated.blue().unwrap().units[0].type_name, "sniper");
        assert_eq!(report.source_build.as_deref(), Some("0.9.0"));
        assert_eq!(report.aliases_applied.len(), 1);

        let old_fight = br"kind: fight
game_build: 0.9.0
source: simulator
round: 1
seed: 7
sides:
  south:
    team: blue
    units: [{name: old_sniper, index: 0, position: {x: 0, y: -120}}]
  north:
    team: red
    units: [{name: trooper, index: 0, position: {x: 5, y: -120}}]
outcome:
  winner: blue
  blue: {damage: 0}
  red: {damage: 10}
";
        let projected =
            migrate_fight_layout_in(&rules, old_fight).expect("fight layout migrates statically");
        assert_eq!(projected.blue().unwrap().units[0].type_name, "sniper");
    }
}
