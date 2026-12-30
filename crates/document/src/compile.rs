//! Compiles a layout into an execution plan, and refuses one that cannot stand.
//!
//! The rules here are geometric rather than syntactic: footprints, deployment
//! regions, collisions between placements, and where a battle skill may land.
//! They are pinned to one build through [`crate::catalog`].

use std::collections::BTreeMap;

use crate::catalog::{
    BattleSkillMapRule, BattleSkillShape, BattleSkillSpec, NativeFormation,
    resolve_battle_skill_type, resolve_construction_type, resolve_contraption_type,
    resolve_unit_type,
};
use crate::compiled_catalog::OilTacticSpec;
use crate::layout::{
    BattleSkillEntry, BattleSkillRelease, ContraptionPlacement, Layout, OilArea, Position, Region,
    Side, Standing, StandingBattleSkill, StaticPlacement, Techs, UnitPlacement, UnitSource,
    require_layout_kind,
};
use crate::territory::{CompiledMapStructure, Rect, Standard1v1Map, Territory};
use serde_json::Value;
#[derive(Debug, PartialEq, Eq)]
pub struct BattleSkill {
    pub type_name: String,
    pub commander_skill_id: i32,
    pub positions: Vec<Position>,
}

/// A compiled prior-round standing shield with its originating power slug,
/// numeric skill ID, and normalized `layout.battle_skills` ordinal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingShield {
    pub type_name: String,
    pub commander_skill_id: i32,
    pub layout_ordinal: usize,
    pub position: Position,
}

/// A compiled prior-round standing oil field with its originating power slug,
/// numeric skill ID, and normalized `layout.battle_skills` ordinal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingOil {
    pub type_name: String,
    pub commander_skill_id: i32,
    pub layout_ordinal: usize,
    pub area: OilArea,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub type_name: String,
    pub native: NativeFormation,
    pub footprint: Option<(i64, i64)>,
    pub position: Position,
    pub record_position: Option<Position>,
    pub record_rotated: Option<bool>,
    pub index: Option<i32>,
    pub level: Option<i32>,
    pub exp: Option<i32>,
    pub rotated: bool,
    pub equipment: Vec<i32>,
    pub travelling: bool,
    /// How a unit came to its side; a construction or contraption joined.
    pub source: UnitSource,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SidePlan {
    pub techs: Techs,
    pub energy_tower_skills: Vec<i32>,
    pub tower_strengthen_levels: Vec<i32>,
    pub units: Vec<Placement>,
    /// The delivered squads the side recovered before the fight, by index.
    pub recovered: Vec<i32>,
    pub constructions: Vec<Placement>,
    pub contraptions: Vec<Placement>,
    /// The standing shields earlier releases left behind, installed after the
    /// contraptions.
    pub standing_shields: Vec<StandingShield>,
    /// The standing oil areas earlier releases left behind, installed after the
    /// standing shields.
    pub standing_oil: Vec<StandingOil>,
    /// This round's releases, in release order, installed last.
    pub battle_skills: Vec<BattleSkill>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// Physical map slug resolved from `map_id` (or the default map).
    pub map: String,
    pub map_id: Option<i32>,
    pub seed: Option<i32>,
    pub round: i32,
    /// Non-zero map tower strengthen levels keyed by unique structure instance ID.
    pub structure_levels: BTreeMap<String, i32>,
    pub blue: SidePlan,
    pub red: SidePlan,
}

impl Plan {
    #[must_use]
    pub fn unit_count(&self) -> usize {
        self.blue.units.len() + self.red.units.len()
    }

    #[must_use]
    pub fn construction_count(&self) -> usize {
        self.blue.constructions.len() + self.red.constructions.len()
    }

    #[must_use]
    pub fn contraption_count(&self) -> usize {
        self.blue.contraptions.len() + self.red.contraptions.len()
    }

    #[must_use]
    pub fn standing_shield_count(&self) -> usize {
        self.blue.standing_shields.len() + self.red.standing_shields.len()
    }

    #[must_use]
    pub fn standing_oil_count(&self) -> usize {
        self.blue.standing_oil.len() + self.red.standing_oil.len()
    }
}

/// Deserializes, validates, and normalizes a JSON layout into an execution plan.
///
/// # Errors
///
/// Returns an error when the JSON does not match [`Layout`], names a build other
/// than the active pack's build, or violates any shared static layout rule.
pub fn compile(value: &Value) -> Result<Plan, String> {
    match value.get("kind") {
        Some(Value::String(kind)) => require_layout_kind(Some(kind))?,
        // A non-string `kind` is a type error, which serde reports better.
        Some(_) => {}
        None => require_layout_kind(None)?,
    }
    let stated_build = value.get("game_build").and_then(Value::as_str);
    crate::economy::require_current_build(stated_build)?;
    let layout: Layout = serde_json::from_value(value.clone())
        .map_err(|error| format!("invalid layout: {error}"))?;
    compile_layout(layout)
}

/// Validates and normalizes a parsed public layout into an execution plan.
///
/// # Errors
///
/// Returns an error when the layout violates any shared static layout rule.
pub fn compile_layout(layout: Layout) -> Result<Plan, String> {
    compile_layout_inner(layout, false)
}

/// Compiles a deployment observation, admitting an empty side before purchase.
///
/// # Errors
/// Returns the same geometry and metadata errors as [`compile_layout`], except
/// that an empty side is a valid observation rather than an executable fight.
pub fn compile_placement_layout(layout: Layout) -> Result<Plan, String> {
    compile_layout_inner(layout, true)
}

/// Validates one side's projected deployment (allowing an empty side before
/// purchases) without cloning or compiling the opposing side.
pub(crate) fn compile_side_placement(
    side_name: &str,
    side: Side,
    round: i32,
    map_id: Option<i32>,
) -> Result<SidePlan, String> {
    if round < 1 {
        return Err("layout round must be at least 1".to_owned());
    }
    let map = crate::CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(map_id))?;
    let red = side_name == "red";
    let territory = map.side_territory(red);
    let plan = compile_side(side_name, side, round, true, &map)?;
    validate_record_positions(side_name, &plan.units, territory)?;
    validate_placement_footprints(side_name, &plan.units, territory)?;
    validate_placement_footprints(side_name, &plan.constructions, territory)?;
    validate_placement_footprints(side_name, &plan.contraptions, territory)?;
    let empty = SidePlan::default();
    if red {
        validate_placement_collisions(&empty, &plan, &map)?;
    } else {
        validate_placement_collisions(&plan, &empty, &map)?;
    }
    Ok(plan)
}

fn compile_layout_inner(layout: Layout, allow_empty: bool) -> Result<Plan, String> {
    crate::economy::require_current_build(Some(&layout.game_build))?;
    compile_layout_scoped(layout, allow_empty)
}

fn compile_layout_scoped(layout: Layout, allow_empty: bool) -> Result<Plan, String> {
    if layout.round < 1 {
        return Err("layout round must be at least 1".to_owned());
    }
    if layout.seed == Some(0) {
        return Err(
            "layout seed 0 is the native system-random request, not a match seed: omit the field \
             to ask for a generated seed"
                .to_owned(),
        );
    }
    if layout.map_id.is_some_and(|id| id <= 0) {
        return Err("layout map_id must be positive".into());
    }
    let map = crate::CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(layout.map_id))?;
    let blue_doc_levels = layout.blue.tower_strengthen_levels.clone();
    let red_doc_levels = layout.red.tower_strengthen_levels.clone();
    let blue = compile_side("blue", layout.blue, layout.round, allow_empty, &map)?;
    let red = compile_side("red", layout.red, layout.round, allow_empty, &map)?;
    let structure_levels = map.structure_levels_from_sides(&blue_doc_levels, &red_doc_levels)?;
    let blue_territory = map.side_territory(false);
    let red_territory = map.side_territory(true);
    validate_record_positions("blue", &blue.units, blue_territory)?;
    validate_record_positions("red", &red.units, red_territory)?;
    validate_placement_footprints("blue", &blue.units, blue_territory)?;
    validate_placement_footprints("red", &red.units, red_territory)?;
    validate_placement_footprints("blue", &blue.constructions, blue_territory)?;
    validate_placement_footprints("red", &red.constructions, red_territory)?;
    validate_placement_footprints("blue", &blue.contraptions, blue_territory)?;
    validate_placement_footprints("red", &red.contraptions, red_territory)?;
    validate_placement_collisions(&blue, &red, &map)?;
    Ok(Plan {
        map: map.map_slug,
        map_id: layout.map_id,
        seed: layout.seed,
        round: layout.round,
        structure_levels,
        blue,
        red,
    })
}

fn compile_side(
    side_name: &str,
    side: Side,
    round: i32,
    allow_empty: bool,
    map: &Standard1v1Map,
) -> Result<SidePlan, String> {
    let red = side_name == "red";
    let territory = map.side_territory(red);
    validate_techs(side_name, &side)?;
    validate_side_modifiers(side_name, &side, map.doc_structures(red))?;
    let Side {
        officers,
        techs,
        blueprints,
        energy_tower_skills,
        tower_strengthen_levels,
        units,
        recovered,
        constructions,
        contraptions,
        battle_skills,
    } = side;
    let tower_strengthen_levels = if tower_strengthen_levels.iter().all(|level| *level == 0) {
        Vec::new()
    } else {
        map.native_tower_levels(red, &tower_strengthen_levels)?
    };
    // A chain blueprint is applied as the officer it hands out, which is what
    // a fight reads.
    let mut officers = officers;
    officers.extend(
        blueprints
            .iter()
            .filter_map(|blueprint| crate::catalog::chain_officer(*blueprint)),
    );
    officers.sort_unstable();
    let slots = crate::CompiledCatalog::try_with_current(|catalog| {
        Ok(catalog.economy.equipment_slots(&officers))
    })?;
    let units = compile_units(side_name, units, round, slots, allow_empty, territory)?;
    validate_sources(side_name, &units, &recovered, territory)?;
    let constructions = compile_constructions(side_name, constructions)?;
    let contraptions = compile_contraptions(side_name, contraptions)?;
    let mut standing_entries: Vec<StandingBattleSkill> = Vec::new();
    let mut releases = Vec::new();
    for entry in battle_skills {
        match entry {
            BattleSkillEntry::Standing(standing) => standing_entries.push(standing),
            BattleSkillEntry::Release(release) => releases.push(release),
        }
    }
    compile_standing_entries(side_name, &standing_entries, territory.bound)?;
    // Normal form orders standing entries by `(type_name, points)` rather than
    // keeping them as written, so they are restored in that order with their
    // exact normalized `layout_ordinal`, and a layout and its normal form fight
    // the same fight. A refusal above still counts them as written.
    standing_entries.sort_by_cached_key(StandingBattleSkill::sort_key);
    let mut standing_shields = Vec::new();
    let mut standing_oil = Vec::new();
    for (layout_ordinal, entry) in standing_entries.into_iter().enumerate() {
        let commander_skill_id = resolve_battle_skill_type(&entry.type_name)
            .ok_or_else(|| {
                format!(
                    "side {side_name} standing battle skill type {:?} is unknown",
                    entry.type_name
                )
            })?
            .commander_skill_id;
        match entry.standing {
            Standing::Shield { position } => standing_shields.push(StandingShield {
                type_name: entry.type_name,
                commander_skill_id,
                layout_ordinal,
                position,
            }),
            Standing::Oil(area) => standing_oil.push(StandingOil {
                type_name: entry.type_name,
                commander_skill_id,
                layout_ordinal,
                area,
            }),
        }
    }
    let battle_skills = compile_battle_skills(side_name, releases, map, red)?;
    Ok(SidePlan {
        techs: Techs {
            officers,
            units: techs,
        },
        energy_tower_skills,
        tower_strengthen_levels,
        units,
        recovered,
        constructions,
        contraptions,
        standing_shields,
        standing_oil,
        battle_skills,
    })
}

/// The allocator names units in the order they are created, so every legacy
/// unit's index is below every delivered or recovered squad's, and those below
/// every joined unit's. A unit reaches a flank during the round only by
/// travelling there, so one that stands on a flank without travelling is
/// legacy.
fn validate_sources(
    side_name: &str,
    units: &[Placement],
    recovered: &[i32],
    territory: Territory,
) -> Result<(), String> {
    if let Some(index) = recovered.iter().find(|index| **index < 0) {
        return Err(format!(
            "{side_name} recovered index {index} must not be negative"
        ));
    }
    if !recovered.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(format!("{side_name} recovered must list ascending indices"));
    }
    if let Some(index) = recovered
        .iter()
        .find(|index| units.iter().any(|unit| unit.index == Some(**index)))
    {
        return Err(format!(
            "{side_name} recovered index {index} is a unit's: a recovered squad has no entry"
        ));
    }
    let rank = |source: UnitSource| match source {
        UnitSource::Legacy => 0,
        UnitSource::Delivered => 1,
        UnitSource::Joined => 2,
    };
    let mut ranked: Vec<(i32, u8, String)> = units
        .iter()
        .filter_map(|unit| {
            unit.index
                .map(|index| (index, rank(unit.source), format!("{:?}", unit.source)))
        })
        .chain(
            recovered
                .iter()
                .map(|&index| (index, 1, "recovered".to_owned())),
        )
        .collect();
    ranked.sort_unstable();
    if let Some(pair) = ranked.windows(2).find(|pair| pair[0].1 > pair[1].1) {
        return Err(format!(
            "{side_name} index {} is {} and index {} after it is {}: the allocator names \
             legacy units, then delivered squads, then joined units",
            pair[0].0,
            pair[0].2.to_lowercase(),
            pair[1].0,
            pair[1].2.to_lowercase()
        ));
    }
    if let Some(unit) = units.iter().find(|unit| {
        !unit.travelling
            && territory.region_of(unit.position).is_flank()
            && unit.source != UnitSource::Legacy
    }) {
        return Err(format!(
            "{side_name} unit {} at ({}, {}) stands on a flank without travelling, and is not \
             legacy: a unit that joins during the round reaches a flank by travelling",
            unit.type_name, unit.position.x, unit.position.y
        ));
    }
    Ok(())
}

pub(crate) struct EquipmentRow {
    id: i32,
    name: String,
    filter: Option<mechcore_modpack::pack_rules::UnitFilter>,
}

pub(crate) fn equipment_rows_from_rules(
    rules: &mechcore_modpack::PackRules,
    ids: &mechcore_modpack::ResolvedIds,
) -> Vec<EquipmentRow> {
    rules
        .equipments
        .iter()
        .filter_map(|(slug, spec)| {
            let &id = ids.equipments.get(slug)?;
            Some(EquipmentRow {
                id,
                name: slug.clone(),
                filter: spec.filter.clone(),
            })
        })
        .collect()
}

/// Whether a unit of `type_name` may wear item `equipment` besides having a
/// free slot: its card must allow equipment and the item's own target filter
/// must admit the unit.
///
/// # Errors
///
/// Returns why the unit may not wear it.
pub fn wears(type_name: &str, unit_id: i32, equipment: i32) -> Result<(), String> {
    crate::CompiledCatalog::try_with_current(|catalog| {
        if !catalog.economy.unit_wears_equipment(unit_id) {
            return Err(format!("the {type_name} card wears no equipment"));
        }
        let row = catalog
            .equipment_targets
            .iter()
            .find(|row| row.id == equipment)
            .ok_or_else(|| format!("equipment {equipment} is not in the equipment table"))?;
        let category = catalog
            .unit_category(type_name)
            .ok_or_else(|| format!("unit type {type_name:?} has no unit file"))?;
        let who = format!("equipment {} ({})", row.id, row.name);
        if row
            .filter
            .as_ref()
            .is_none_or(|filter| filter.matches(&category))
        {
            Ok(())
        } else {
            Err(format!("{who} does not reach a {type_name}"))
        }
    })
}

#[allow(clippy::too_many_lines)]
fn compile_units(
    side_name: &str,
    definitions: Vec<UnitPlacement>,
    round: i32,
    slots: usize,
    allow_empty: bool,
    territory: Territory,
) -> Result<Vec<Placement>, String> {
    let placements = definitions
        .into_iter()
        .map(|formation| {
            let UnitPlacement {
                type_name,
                index,
                position,
                record_position,
                record_rotated,
                level,
                exp,
                rotated,
                equipments: equipment,
                travelling,
                source,
            } = formation;
            let spec = resolve_unit_type(&type_name).ok_or_else(|| {
                if resolve_construction_type(&type_name).is_some() {
                    return format!(
                        "side {side_name} unit type {type_name:?} at ({}, {}) belongs in constructions",
                        position.x, position.y
                    );
                }
                if resolve_contraption_type(&type_name).is_some() {
                    return format!(
                        "side {side_name} unit type {type_name:?} at ({}, {}) belongs in contraptions",
                        position.x, position.y
                    );
                }
                format!(
                    "side {side_name} unit type {type_name:?} at ({}, {}) is unknown",
                    position.x, position.y
                )
            })?;
            let NativeFormation::Unit(unit_id) = spec.native else {
                unreachable!("unit resolver returned non-unit placement")
            };
            let level = level.unwrap_or(1);
            let rotated = rotated.unwrap_or(false);
            let travelling = travelling.unwrap_or(false);
            let max_level = crate::CompiledCatalog::with_current(|catalog| {
                catalog.unit_max_level(&type_name)
            })
            .unwrap_or(crate::experience::MAX_LEVEL);
            if !(1..=max_level).contains(&level) {
                return Err(format!(
                    "side {side_name} unit type {type_name:?} at ({}, {}) level must be 1..={max_level}",
                    position.x, position.y
                ));
            }
            // The native call takes the current experience. The maximum is
            // the level's full bar, which the document states and the table
            // decides, so the two have to agree.
            let exp = match exp {
                None => 0,
                Some(exp) => {
                    let full = crate::experience::full(&type_name, level);
                    if full != Some(exp.maximum) {
                        return Err(format!(
                            "side {side_name} unit type {type_name:?} at ({}, {}) exp \
                             maximum {} is not its level {level} bar {full:?}",
                            position.x, position.y, exp.maximum
                        ));
                    }
                    exp.current
                }
            };
            if index < 0 {
                return Err(format!(
                    "side {side_name} unit type {type_name:?} at ({}, {}) index must be non-negative",
                    position.x, position.y
                ));
            }
            if exp < 0 {
                return Err(format!(
                    "side {side_name} unit type {type_name:?} at ({}, {}) exp must be non-negative",
                    position.x, position.y
                ));
            }
            if equipment.iter().any(|id| *id <= 0) {
                return Err(format!(
                    "side {side_name} unit type {type_name:?} at ({}, {}) equipment must be positive integers",
                    position.x, position.y
                ));
            }
            if equipment.len() > slots {
                return Err(format!(
                    "side {side_name} unit type {type_name:?} at ({}, {}) wears {} equipment, and its \
                     side's officers give a formation {slots} slot(s)",
                    position.x,
                    position.y,
                    equipment.len()
                ));
            }
            for &item in &equipment {
                wears(&type_name, unit_id, item).map_err(|why| {
                    format!(
                        "side {side_name} unit type {type_name:?} at ({}, {}) cannot wear \
                         equipment {item}: {why}",
                        position.x, position.y
                    )
                })?;
            }
            if record_position.is_some() && source != UnitSource::Legacy {
                return Err(format!("side {side_name} unit {index}: recordPosition is only valid for legacy units"));
            }
            if record_rotated.is_some() && source != UnitSource::Legacy {
                return Err(format!("side {side_name} unit {index}: recordRotated is only valid for legacy units"));
            }
            validate_unit_placement(side_name, &type_name, position, travelling, round, territory)?;
            Ok(Placement {
                type_name,
                native: NativeFormation::Unit(unit_id),
                footprint: spec.footprint,
                position,
                record_position,
                record_rotated,
                index: Some(index),
                level: Some(level),
                exp: Some(exp),
                rotated,
                equipment,
                travelling,
                source,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if placements.is_empty() && !allow_empty {
        return Err(format!(
            "side {side_name} units must contain at least one valid unit"
        ));
    }
    validate_increasing_indices(side_name, "unit", &placements)?;
    Ok(placements)
}

/// A deployment index is a cross-round identity allocated in deployment order,
/// so a collection is in normal form only when it is sorted by it. Indices are
/// never reused, so a sold or destroyed object leaves a permanent gap.
fn validate_increasing_indices(
    side_name: &str,
    kind: &str,
    placements: &[Placement],
) -> Result<(), String> {
    let mut previous = None;
    for placement in placements {
        let index = placement
            .index
            .expect("indexed placements carry their index");
        if index < 0 {
            return Err(format!(
                "side {side_name} {kind} index must be non-negative, got {index}"
            ));
        }
        if previous.is_some_and(|previous| index <= previous) {
            return Err(format!(
                "side {side_name} {kind} indices must be strictly increasing in declaration order; found {index} after {}",
                previous.expect("checked as some")
            ));
        }
        previous = Some(index);
    }
    Ok(())
}

fn compile_constructions(
    side_name: &str,
    definitions: Vec<StaticPlacement>,
) -> Result<Vec<Placement>, String> {
    definitions
        .into_iter()
        .map(|definition| {
            let StaticPlacement {
                type_name,
                index,
                position,
            } = definition;
            let spec =
                crate::CompiledCatalog::with_current(|c| c.resolve_construction_type(&type_name))
                    .ok_or_else(|| {
                    format!(
                        "side {side_name} construction type {type_name:?} at ({}, {}) is unknown",
                        position.x, position.y
                    )
                })?;
            Ok(Placement {
                type_name,
                native: spec.native,
                footprint: spec.footprint,
                position,
                index: Some(index),
                level: None,
                exp: None,
                rotated: false,
                equipment: Vec::new(),
                travelling: false,
                record_position: None,
                record_rotated: None,
                source: UnitSource::Joined,
            })
        })
        .collect::<Result<Vec<_>, String>>()
        .and_then(|placements| {
            validate_increasing_indices(side_name, "construction", &placements)?;
            Ok(placements)
        })
}

fn compile_contraptions(
    side_name: &str,
    definitions: Vec<ContraptionPlacement>,
) -> Result<Vec<Placement>, String> {
    definitions
        .into_iter()
        .map(|definition| {
            let ContraptionPlacement {
                type_name,
                index,
                position,
            } = definition;
            let spec = resolve_contraption_type(&type_name).ok_or_else(|| {
                format!(
                    "side {side_name} contraption type {type_name:?} at ({}, {}) is unknown",
                    position.x, position.y
                )
            })?;
            Ok(Placement {
                type_name,
                native: spec.native,
                footprint: spec.footprint,
                position,
                index: Some(index),
                level: None,
                exp: None,
                rotated: false,
                equipment: Vec::new(),
                travelling: false,
                record_position: None,
                record_rotated: None,
                source: UnitSource::Joined,
            })
        })
        .collect::<Result<Vec<_>, String>>()
        .and_then(|placements| {
            validate_increasing_indices(side_name, "contraption", &placements)?;
            Ok(placements)
        })
}

/// Validates every prior-round standing shield and standing oil entry against
/// its own originating power specification.
fn compile_standing_entries(
    side_name: &str,
    entries: &[StandingBattleSkill],
    battlefield: Rect,
) -> Result<(), String> {
    let mut shield_index = 0_usize;
    let mut oil_index = 0_usize;
    for entry in entries {
        let skill_name = entry.type_name.as_str();
        let spec = resolve_battle_skill_type(skill_name).ok_or_else(|| {
            format!("side {side_name} standing battle skill type {skill_name:?} is unknown")
        })?;
        entry.standing.require_skill(spec.commander_skill_id)?;
        match &entry.standing {
            Standing::Shield { position } => {
                if !position_within(
                    *position,
                    battlefield.min_x,
                    battlefield.max_x,
                    battlefield.min_y,
                    battlefield.max_y,
                ) {
                    return Err(format!(
                        "side {side_name} standing {skill_name}[{shield_index}] center ({}, {}) is \
                         outside the battlefield",
                        position.x, position.y
                    ));
                }
                shield_index += 1;
            }
            Standing::Oil(area) => {
                let at = format!("side {side_name} standing {skill_name}[{oil_index}]");
                let oil_spec = crate::CompiledCatalog::try_with_current(|catalog| {
                    catalog.oil_power_spec(skill_name)
                })?
                .ok_or_else(|| format!("{at} is not an oil terrain power"))?;
                if !oil_spec.recoverable {
                    return Err(format!(
                        "{at} cannot persist across rounds (requires line deployment and rounds = 2)"
                    ));
                }
                if area.control_points.len() != 2 {
                    return Err(format!(
                        "{at} control_points must contain exactly two points"
                    ));
                }
                if let BattleSkillShape::Line { length, .. } = spec.shape
                    && length > 0
                    && !is_within_line_truncation_cell(
                        area.control_points[0],
                        area.control_points[1],
                        length,
                    )
                {
                    return Err(format!(
                        "{at} control_points from ({}, {}) to ({}, {}) do not match its {length} m fixed length after coordinate truncation",
                        area.control_points[0].x,
                        area.control_points[0].y,
                        area.control_points[1].x,
                        area.control_points[1].y
                    ));
                }
                let radius = oil_spec.radius_metres;
                let xs = area
                    .control_points
                    .iter()
                    .map(|position| i64::from(position.x));
                let ys = area
                    .control_points
                    .iter()
                    .map(|position| i64::from(position.y));
                let (min_x, max_x) = (xs.clone().min().expect("two"), xs.max().expect("two"));
                let (min_y, max_y) = (ys.clone().min().expect("two"), ys.max().expect("two"));
                if max_x + radius < battlefield.min_x
                    || min_x - radius > battlefield.max_x
                    || max_y + radius < battlefield.min_y
                    || min_y - radius > battlefield.max_y
                {
                    return Err(format!("{at} path does not overlap the battlefield"));
                }
                validate_grid_rows_for(&at, &area.grid_rows, oil_spec)?;
                oil_index += 1;
            }
        }
    }
    Ok(())
}

/// Checks a standing oil area's `grid_rows` against its originating power's
/// `count` and template dimensions derived from `circle_grid_template`.
pub(crate) fn validate_grid_rows_for(
    at: &str,
    grid_rows: &std::collections::BTreeMap<u32, Vec<u32>>,
    oil_spec: OilTacticSpec,
) -> Result<(), String> {
    let expected_rows = usize::try_from(oil_spec.grid_size_x).unwrap_or(0);
    let row_mask = oil_spec.row_mask();
    for (&point_index, rows) in grid_rows {
        if point_index >= oil_spec.count {
            return Err(format!(
                "{at} grid_rows point index {point_index} must be within 0..{}",
                oil_spec.count.saturating_sub(1)
            ));
        }
        if rows.is_empty() {
            continue;
        }
        if rows.len() != expected_rows {
            return Err(format!(
                "{at} grid_rows[{point_index}] must be empty or contain exactly \
                 {expected_rows} rows"
            ));
        }
        for (row_index, &row) in rows.iter().enumerate() {
            if row & !row_mask != 0 {
                return Err(format!(
                    "{at} grid_rows[{point_index}][{row_index}] uses bits outside width {}",
                    oil_spec.grid_size_y
                ));
            }
        }
        if rows.iter().all(|&row| row == 0) {
            return Err(format!(
                "{at} grid_rows[{point_index}] must activate at least one cell"
            ));
        }
    }
    Ok(())
}

fn compile_battle_skills(
    side_name: &str,
    definitions: Vec<BattleSkillRelease>,
    map: &Standard1v1Map,
    red: bool,
) -> Result<Vec<BattleSkill>, String> {
    let mut skills = Vec::with_capacity(definitions.len());
    for definition in definitions {
        let BattleSkillRelease {
            type_name,
            positions,
        } = definition;
        let spec = resolve_battle_skill_type(&type_name).ok_or_else(|| {
            format!("side {side_name} battle skill type {type_name:?} is unknown")
        })?;
        validate_battle_skill_position_count(
            &format!("side {side_name} battle skill type {type_name:?}"),
            positions.len(),
            spec,
        )?;
        validate_battle_skill_positions(side_name, &type_name, &positions, spec, map, red)?;
        skills.push(BattleSkill {
            type_name,
            commander_skill_id: spec.commander_skill_id,
            positions,
        });
    }
    Ok(skills)
}

/// Checks a waypoint release against the native mouse-placement range.
///
/// Integer grid quantization truncates each world coordinate towards zero after
/// the client clamps it. Test the endpoint's truncation cell, so real
/// recordings just beyond the nominal radius remain representable.
///
/// # Errors
/// Returns an error for an unknown skill or an unreachable waypoint segment.
pub fn validate_battle_skill_path(type_name: &str, positions: &[Position]) -> Result<(), String> {
    let spec = resolve_battle_skill_type(type_name)
        .ok_or_else(|| format!("unknown battle skill {type_name:?}"))?;
    let BattleSkillShape::Path { max_segment, .. } = spec.shape else {
        return Ok(());
    };
    for (index, pair) in positions.windows(2).enumerate() {
        let [from, to] = pair else { unreachable!() };
        let dx = i64::from(to.x) - i64::from(from.x);
        let dy = i64::from(to.y) - i64::from(from.y);
        let squared = i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy);
        let limit = i128::from(max_segment) * i128::from(max_segment);
        let (nx, _) = truncation_axis_bounds(from.x, to.x);
        let (ny, _) = truncation_axis_bounds(from.y, to.y);
        let nearest_squared = nx * nx + ny * ny;
        // A diagonal float normalization can cross an open truncation edge
        // even when its cell only touches the disc. Axis-aligned normalization
        // is exact, so a full extra metre on that axis remains unreachable.
        let float_tangent = nearest_squared == limit && nx != 0 && ny != 0;
        if squared > limit && nearest_squared >= limit && !float_tangent {
            return Err(format!(
                "battle skill {type_name:?} segment {} from ({}, {}) to ({}, {}) exceeds its {max_segment} m placement range after coordinate truncation",
                index + 1,
                from.x,
                from.y,
                to.x,
                to.y
            ));
        }
    }
    Ok(())
}

/// Projects a fixed-length line skill's aim point onto the native client
/// placement length `length` (mirroring `InteractiveController.CalculateEffectPosition`).
///
/// If `aim` already falls within the toward-zero integer truncation cell of a
/// real endpoint at distance `length` from `from` (for instance, endpoints
/// imported from a recorded replay), `aim` is returned verbatim so recorded
/// coordinates never drift by 1 m on re-projection. When `|aim - from| < 0.1`,
/// the projection defaults to `+y` (`Vector3.forward`), matching the client.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "mirrors native float32 projection and toward-zero integer MapVector truncation"
)]
pub fn project_line_endpoints(from: Position, aim: Position, length: i64) -> Position {
    if length <= 0 || is_within_line_truncation_cell(from, aim, length) {
        return aim;
    }
    let dx = (i64::from(aim.x) - i64::from(from.x)) as f32;
    let dy = (i64::from(aim.y) - i64::from(from.y)) as f32;
    let dist = dx.hypot(dy);
    let (dir_x, dir_y) = if dist < 0.1_f32 {
        (0.0_f32, 1.0_f32)
    } else {
        (dx / dist, dy / dist)
    };
    let len = length as f32;
    Position {
        x: (from.x as f32 + dir_x * len) as i32,
        y: (from.y as f32 + dir_y * len) as i32,
    }
}

/// Returns the closed `[lo, hi]` interval of real coordinates that truncate
/// toward zero to integer `v`.
fn truncation_cell(v: i32) -> (i64, i64) {
    let v = i64::from(v);
    match v.cmp(&0) {
        std::cmp::Ordering::Greater => (v, v + 1),
        std::cmp::Ordering::Less => (v - 1, v),
        std::cmp::Ordering::Equal => (-1, 1),
    }
}

/// Returns `(min_distance, max_distance)` from `origin` to the toward-zero
/// truncation cell of `target`.
fn truncation_axis_bounds(origin: i32, target: i32) -> (i128, i128) {
    let origin = i64::from(origin);
    let (lo, hi) = truncation_cell(target);
    let near = if (lo..=hi).contains(&origin) {
        0
    } else {
        (origin - lo).abs().min((origin - hi).abs())
    };
    let far = (origin - lo).abs().max((origin - hi).abs());
    (i128::from(near), i128::from(far))
}

fn is_within_line_truncation_cell(from: Position, aim: Position, length: i64) -> bool {
    let (near_x, far_x) = truncation_axis_bounds(from.x, aim.x);
    let (near_y, far_y) = truncation_axis_bounds(from.y, aim.y);
    let min_sq = near_x * near_x + near_y * near_y;
    let max_sq = far_x * far_x + far_y * far_y;
    let target_sq = i128::from(length) * i128::from(length);
    min_sq <= target_sq && target_sq <= max_sq
}

pub(crate) fn project_battle_skill_positions(
    positions: &[Position],
    shape: BattleSkillShape,
) -> Vec<Position> {
    match (shape, positions) {
        (BattleSkillShape::Line { length, .. }, [from, aim]) if length > 0 => {
            vec![*from, project_line_endpoints(*from, *aim, length)]
        }
        _ => positions.to_vec(),
    }
}

pub(crate) fn project_battle_skill_positions_by_id(
    skill_id: i32,
    positions: &[Position],
) -> Vec<Position> {
    let shape = crate::CompiledCatalog::with_current(|catalog| {
        catalog
            .battle_skill_type_from_id(skill_id)
            .and_then(|name| catalog.resolve_battle_skill_type(name))
            .map(|spec| spec.shape)
    });
    match shape {
        Some(shape) => project_battle_skill_positions(positions, shape),
        None => positions.to_vec(),
    }
}

pub(crate) fn validate_battle_skill_position_count(
    label: &str,
    len: usize,
    spec: BattleSkillSpec,
) -> Result<(), String> {
    if matches!(spec.shape, BattleSkillShape::Path { .. }) {
        if !(2..=spec.positions).contains(&len) {
            return Err(format!(
                "{label} requires 2..={} positions, got {len}",
                spec.positions
            ));
        }
    } else if len != spec.positions {
        return Err(format!(
            "{label} requires {} positions, got {len}",
            spec.positions
        ));
    }
    Ok(())
}

pub(crate) fn validate_battle_skill_area_by_name(
    type_name: &str,
    positions: &[Position],
) -> Result<(), String> {
    let spec = resolve_battle_skill_type(type_name)
        .ok_or_else(|| format!("unknown battle skill {type_name:?}"))?;
    validate_battle_skill_position_count(
        &format!("battle skill {type_name:?}"),
        positions.len(),
        spec,
    )?;
    let map = crate::CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(None))?;
    let projected = project_battle_skill_positions(positions, spec.shape);
    validate_battle_skill_positions("side", type_name, &projected, spec, &map, false)
}

fn validate_battle_skill_positions(
    side_name: &str,
    type_name: &str,
    positions: &[Position],
    spec: BattleSkillSpec,
    map: &Standard1v1Map,
    red: bool,
) -> Result<(), String> {
    let battlefield = map.side_territory(red).bound;
    validate_battle_skill_path(type_name, positions)
        .map_err(|reason| format!("side {side_name} {reason}"))?;
    if let BattleSkillShape::Line { length, .. } = spec.shape
        && length > 0
        && let [from, to] = positions
        && !is_within_line_truncation_cell(*from, *to, length)
    {
        return Err(format!(
            "side {side_name} battle skill {type_name:?} line from ({}, {}) to ({}, {}) does not match its {length} m fixed length after coordinate truncation",
            from.x, from.y, to.x, to.y
        ));
    }
    let valid_map_position = match spec.map_rule {
        BattleSkillMapRule::Overlap => {
            battle_skill_overlaps_map(positions, spec.shape, battlefield)
        }
        BattleSkillMapRule::Center => positions.iter().all(|&position| {
            position_within(
                position,
                battlefield.min_x,
                battlefield.max_x,
                battlefield.min_y,
                battlefield.max_y,
            )
        }),
        BattleSkillMapRule::Contained => {
            let margin = battle_skill_margin(spec.shape);
            positions.iter().all(|&position| {
                position_within(
                    position,
                    battlefield.min_x + margin,
                    battlefield.max_x - margin,
                    battlefield.min_y + margin,
                    battlefield.max_y - margin,
                )
            })
        }
    };
    if !valid_map_position {
        return Err(format!(
            "side {side_name} battle skill type {type_name:?} at {positions:?} violates its battlefield map rule within x=[{},{}], y=[{},{}]",
            battlefield.min_x, battlefield.max_x, battlefield.min_y, battlefield.max_y,
        ));
    }

    if let Some(radius) = spec.tower_exclusion_radius {
        let minimum_distance = map.enemy_tower_protection_range(red) + radius;
        let minimum_distance_q32 = minimum_distance << 32;
        let enemy_towers = map.enemy_towers_local(red);
        for &position in positions {
            let x = i64::from(position.x);
            let y = i64::from(position.y);
            for &(tower_x, tower_y) in enemy_towers {
                let dx = x - tower_x;
                let dy = y - tower_y;
                // Fixed-point distance uses the fast Q32.32 square-root
                // approximation, which decides which side of the protection
                // boundary wins.
                let distance_q32 =
                    mechcore_modpack::fixed::fpcs_sqrt_fastest((dx * dx + dy * dy) << 32);
                if distance_q32 <= minimum_distance_q32 {
                    return Err(format!(
                        "side {side_name} battle skill type {type_name:?} at ({}, {}) must be more than {minimum_distance} m from enemy tower center ({tower_x}, {tower_y})",
                        position.x, position.y
                    ));
                }
            }
        }
    }
    Ok(())
}

const fn battle_skill_margin(shape: BattleSkillShape) -> i64 {
    match shape {
        BattleSkillShape::Circle { radius } => radius,
        BattleSkillShape::RandomCircle {
            outer_radius,
            radius,
        } => outer_radius + radius,
        BattleSkillShape::Line { width, .. } | BattleSkillShape::Path { width, .. } => width / 2,
    }
}

fn battle_skill_overlaps_map(
    positions: &[Position],
    shape: BattleSkillShape,
    battlefield: Rect,
) -> bool {
    match shape {
        BattleSkillShape::Circle { radius } => positions
            .iter()
            .any(|&position| circle_overlaps_map(position, radius, battlefield)),
        BattleSkillShape::RandomCircle {
            outer_radius,
            radius,
        } => positions
            .iter()
            .any(|&position| circle_overlaps_map(position, outer_radius + radius, battlefield)),
        BattleSkillShape::Line { width, .. } | BattleSkillShape::Path { width, .. } => {
            positions.windows(2).any(|segment| {
                thick_segment_overlaps_map(segment[0], segment[1], width / 2, battlefield)
            })
        }
    }
}

fn circle_overlaps_map(position: Position, radius: i64, battlefield: Rect) -> bool {
    let x = i64::from(position.x);
    let y = i64::from(position.y);
    let nearest_x = x.clamp(battlefield.min_x, battlefield.max_x);
    let nearest_y = y.clamp(battlefield.min_y, battlefield.max_y);
    let dx = i128::from(x - nearest_x);
    let dy = i128::from(y - nearest_y);
    dx * dx + dy * dy <= i128::from(radius).pow(2)
}

fn thick_segment_overlaps_map(
    start: Position,
    end: Position,
    radius: i64,
    battlefield: Rect,
) -> bool {
    let start = (i64::from(start.x), i64::from(start.y));
    let end = (i64::from(end.x), i64::from(end.y));
    let corners = [
        (battlefield.min_x, battlefield.min_y),
        (battlefield.min_x, battlefield.max_y),
        (battlefield.max_x, battlefield.max_y),
        (battlefield.max_x, battlefield.min_y),
    ];
    if point_in_battlefield(start, battlefield)
        || point_in_battlefield(end, battlefield)
        || corners
            .iter()
            .copied()
            .zip(corners.iter().copied().cycle().skip(1))
            .take(4)
            .any(|(left, right)| segments_intersect(start, end, left, right))
    {
        return true;
    }

    let radius_squared = i128::from(radius).pow(2);
    point_to_map_distance_squared(start, battlefield) <= radius_squared
        || point_to_map_distance_squared(end, battlefield) <= radius_squared
        || corners
            .iter()
            .copied()
            .any(|corner| point_within_segment_distance(corner, start, end, radius_squared))
}

fn point_in_battlefield((x, y): (i64, i64), battlefield: Rect) -> bool {
    (battlefield.min_x..=battlefield.max_x).contains(&x)
        && (battlefield.min_y..=battlefield.max_y).contains(&y)
}

fn point_to_map_distance_squared((x, y): (i64, i64), battlefield: Rect) -> i128 {
    let nearest_x = x.clamp(battlefield.min_x, battlefield.max_x);
    let nearest_y = y.clamp(battlefield.min_y, battlefield.max_y);
    let dx = i128::from(x - nearest_x);
    let dy = i128::from(y - nearest_y);
    dx * dx + dy * dy
}

fn point_within_segment_distance(
    point: (i64, i64),
    start: (i64, i64),
    end: (i64, i64),
    radius_squared: i128,
) -> bool {
    let dx = i128::from(end.0 - start.0);
    let dy = i128::from(end.1 - start.1);
    let offset_x = i128::from(point.0 - start.0);
    let offset_y = i128::from(point.1 - start.1);
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0 {
        return offset_x * offset_x + offset_y * offset_y <= radius_squared;
    }
    let projection = offset_x * dx + offset_y * dy;
    if projection <= 0 {
        return offset_x * offset_x + offset_y * offset_y <= radius_squared;
    }
    if projection >= length_squared {
        let end_x = i128::from(point.0 - end.0);
        let end_y = i128::from(point.1 - end.1);
        return end_x * end_x + end_y * end_y <= radius_squared;
    }
    let perpendicular = offset_x * dy - offset_y * dx;
    perpendicular
        .checked_mul(perpendicular)
        .is_some_and(|distance| distance <= radius_squared * length_squared)
}

fn segments_intersect(
    first_start: (i64, i64),
    first_end: (i64, i64),
    second_start: (i64, i64),
    second_end: (i64, i64),
) -> bool {
    let first_left = cross(first_start, first_end, second_start);
    let first_right = cross(first_start, first_end, second_end);
    let second_left = cross(second_start, second_end, first_start);
    let second_right = cross(second_start, second_end, first_end);
    if first_left == 0 && point_on_segment(second_start, first_start, first_end)
        || first_right == 0 && point_on_segment(second_end, first_start, first_end)
        || second_left == 0 && point_on_segment(first_start, second_start, second_end)
        || second_right == 0 && point_on_segment(first_end, second_start, second_end)
    {
        return true;
    }
    first_left.signum() != first_right.signum() && second_left.signum() != second_right.signum()
}

fn cross(origin: (i64, i64), left: (i64, i64), right: (i64, i64)) -> i128 {
    i128::from(left.0 - origin.0) * i128::from(right.1 - origin.1)
        - i128::from(left.1 - origin.1) * i128::from(right.0 - origin.0)
}

fn point_on_segment(point: (i64, i64), start: (i64, i64), end: (i64, i64)) -> bool {
    (start.0.min(end.0)..=start.0.max(end.0)).contains(&point.0)
        && (start.1.min(end.1)..=start.1.max(end.1)).contains(&point.1)
}

fn validate_record_positions(
    side_name: &str,
    placements: &[Placement],
    territory: Territory,
) -> Result<(), String> {
    for placement in placements {
        if placement.record_position.is_some() || placement.record_rotated.is_some() {
            let mut recorded = placement.clone();
            recorded.position = placement.record_position.unwrap_or(placement.position);
            recorded.rotated = placement.record_rotated.unwrap_or(placement.rotated);
            recorded.record_position = None;
            recorded.record_rotated = None;
            validate_placement_footprints(side_name, &[recorded], territory)
                .map_err(|error| format!("recordPosition/recordRotated: {error}"))?;
        }
    }
    Ok(())
}

pub(crate) fn validate_placement_footprints(
    side_name: &str,
    placements: &[Placement],
    territory: Territory,
) -> Result<(), String> {
    let deployment = territory.main;
    let left_flank = territory.left_flank;
    let right_flank = territory.right_flank;
    for placement in placements {
        if let NativeFormation::Contraption(id) = placement.native {
            match crate::catalog::contraption_kind_from_id(id) {
                Some(mechcore_modpack::ContraptionKind::Shield) => {
                    validate_shield_position(side_name, placement, id, deployment)?;
                    continue;
                }
                Some(mechcore_modpack::ContraptionKind::Missile) => {
                    validate_missile_position(side_name, placement, deployment)?;
                    continue;
                }
                Some(mechcore_modpack::ContraptionKind::Interceptor) | None => {}
            }
        }
        let (width, height) = placement_footprint_on(placement, territory)
            .ok_or_else(|| missing_footprint(side_name, placement))?;
        let x = i64::from(placement.position.x);
        let y = i64::from(placement.position.y);
        let min_x = x - width / 2;
        let max_x = x + width / 2;
        let min_y = y - height / 2;
        let max_y = y + height / 2;
        let required_x = grid_center_remainder(width).ok_or_else(|| {
            format!(
                "side {side_name} placement type {:?} at ({}, {}) has unsupported footprint width {width}",
                placement.type_name, placement.position.x, placement.position.y
            )
        })?;
        let required_y = grid_center_remainder(height).ok_or_else(|| {
            format!(
                "side {side_name} placement type {:?} at ({}, {}) has unsupported footprint height {height}",
                placement.type_name, placement.position.x, placement.position.y
            )
        })?;
        if x.rem_euclid(10) != required_x || y.rem_euclid(10) != required_y {
            return Err(format!(
                "side {side_name} placement type {:?} at ({}, {}) is off the native 10x10 grid: footprint {width}x{height} requires center x≡{required_x}, y≡{required_y} (mod 10)",
                placement.type_name, placement.position.x, placement.position.y,
            ));
        }
        if is_ambush_unit_on(placement, territory) {
            let inside_left = rect_within(min_x, max_x, min_y, max_y, left_flank);
            let inside_right = rect_within(min_x, max_x, min_y, max_y, right_flank);
            if !inside_left && !inside_right {
                return Err(format!(
                    "side {side_name} placement type {:?} at ({}, {}) footprint {width}x{height} must fit completely inside one ambush zone: left x=[{},{}] or right x=[{},{}], y=[{},{}]",
                    placement.type_name,
                    placement.position.x,
                    placement.position.y,
                    left_flank.min_x,
                    left_flank.max_x,
                    right_flank.min_x,
                    right_flank.max_x,
                    left_flank.min_y,
                    left_flank.max_y,
                ));
            }
        } else if !rect_within(min_x, max_x, min_y, max_y, deployment) {
            return Err(format!(
                "side {side_name} placement type {:?} at ({}, {}) footprint {width}x{height} exceeds the main deployment boundary x=[{},{}], y=[{},{}]",
                placement.type_name,
                placement.position.x,
                placement.position.y,
                deployment.min_x,
                deployment.max_x,
                deployment.min_y,
                deployment.max_y,
            ));
        }
    }
    Ok(())
}

const fn rect_within(min_x: i64, max_x: i64, min_y: i64, max_y: i64, bound: Rect) -> bool {
    min_x >= bound.min_x && max_x <= bound.max_x && min_y >= bound.min_y && max_y <= bound.max_y
}

fn validate_shield_position(
    side_name: &str,
    placement: &Placement,
    contraption_id: i32,
    deployment: Rect,
) -> Result<(), String> {
    let shield_radius = crate::CompiledCatalog::with_current(|catalog| {
        catalog
            .contraption_shield_radius(contraption_id)
            .unwrap_or_else(|| catalog.default_shield_radius())
    });
    let min_x = deployment.min_x + shield_radius;
    let max_x = deployment.max_x - shield_radius;
    let min_y = deployment.min_y + shield_radius;
    let max_y = deployment.max_y - shield_radius;
    if position_within(placement.position, min_x, max_x, min_y, max_y) {
        Ok(())
    } else {
        Err(format!(
            "side {side_name} placement type {:?} at ({}, {}) places its radius-{shield_radius} edge outside the own-side deployment boundary: center must be within x=[{min_x},{max_x}], y=[{min_y},{max_y}]",
            placement.type_name, placement.position.x, placement.position.y
        ))
    }
}

fn validate_missile_position(
    side_name: &str,
    placement: &Placement,
    deployment: Rect,
) -> Result<(), String> {
    if position_within(
        placement.position,
        deployment.min_x,
        deployment.max_x,
        deployment.min_y,
        deployment.max_y,
    ) {
        Ok(())
    } else {
        Err(format!(
            "side {side_name} placement type {:?} at ({}, {}) is outside the own-side deployment boundary x=[{},{}], y=[{},{}]",
            placement.type_name,
            placement.position.x,
            placement.position.y,
            deployment.min_x,
            deployment.max_x,
            deployment.min_y,
            deployment.max_y,
        ))
    }
}

fn position_within(position: Position, min_x: i64, max_x: i64, min_y: i64, max_y: i64) -> bool {
    let x = i64::from(position.x);
    let y = i64::from(position.y);
    (min_x..=max_x).contains(&x) && (min_y..=max_y).contains(&y)
}

pub(crate) fn grid_center_remainder(extent: i64) -> Option<i64> {
    match extent.rem_euclid(20) {
        0 => Some(0),
        10 => Some(5),
        _ => None,
    }
}

pub(crate) fn validate_placement_collisions(
    blue: &SidePlan,
    red: &SidePlan,
    map: &Standard1v1Map,
) -> Result<(), String> {
    let blue_territory = map.side_territory(false);
    let red_territory = map.side_territory(true);
    let mut world = Vec::with_capacity(
        blue.units.len()
            + blue.constructions.len()
            + blue.contraptions.len()
            + red.units.len()
            + red.constructions.len()
            + red.contraptions.len(),
    );
    world.extend(
        blue.units
            .iter()
            .chain(&blue.constructions)
            .chain(&blue.contraptions)
            .filter(|placement| participates_in_collision(placement))
            .map(|placement| {
                (
                    "blue",
                    blue_territory,
                    placement,
                    i64::from(placement.position.x),
                    i64::from(placement.position.y),
                )
            }),
    );
    world.extend(
        red.units
            .iter()
            .chain(&red.constructions)
            .chain(&red.contraptions)
            .filter(|placement| participates_in_collision(placement))
            .map(|placement| {
                (
                    "red",
                    red_territory,
                    placement,
                    -i64::from(placement.position.x),
                    -i64::from(placement.position.y),
                )
            }),
    );

    for (index, &(left_side, left_territory, left, left_x, left_y)) in world.iter().enumerate() {
        let (left_width, left_height) = placement_footprint_on(left, left_territory)
            .ok_or_else(|| missing_footprint(left_side, left))?;
        for tower in &map.world_towers {
            let (tower_x, tower_y) = tower.world;
            let (tower_w, tower_h) = tower.footprint;
            let overlaps_x = (left_x - tower_x).abs() * 2 < left_width + tower_w;
            let overlaps_y = (left_y - tower_y).abs() * 2 < left_height + tower_h;
            if overlaps_x && overlaps_y {
                return Err(format!(
                    "placement collides with a tower: {left_side} type {:?} at ({}, {}) overlaps tower {} ({})",
                    left.type_name,
                    left.position.x,
                    left.position.y,
                    tower.id,
                    tower.structure_type
                ));
            }
        }
        for &(right_side, right_territory, right, right_x, right_y) in &world[index + 1..] {
            let (right_width, right_height) = placement_footprint_on(right, right_territory)
                .ok_or_else(|| missing_footprint(right_side, right))?;
            let overlaps_x = (left_x - right_x).abs() * 2 < left_width + right_width;
            let overlaps_y = (left_y - right_y).abs() * 2 < left_height + right_height;
            if overlaps_x && overlaps_y {
                return Err(format!(
                    "placements collide: {left_side} type {:?} at ({}, {}) and {right_side} type {:?} at ({}, {})",
                    left.type_name,
                    left.position.x,
                    left.position.y,
                    right.type_name,
                    right.position.x,
                    right.position.y
                ));
            }
        }
    }
    Ok(())
}

fn participates_in_collision(placement: &Placement) -> bool {
    match placement.native {
        NativeFormation::Contraption(id) => crate::catalog::contraption_kind_from_id(id)
            .is_none_or(mechcore_modpack::ContraptionKind::participates_in_deployment_collision),
        NativeFormation::Unit(_) | NativeFormation::Construction(_) => true,
    }
}

fn missing_footprint(side_name: &str, placement: &Placement) -> String {
    format!(
        "side {side_name} placement type {:?} at ({}, {}) has no deployment footprint",
        placement.type_name, placement.position.x, placement.position.y
    )
}

/// Occupied width and depth in metres, including rotation and flank orientation,
/// on a specific territory.
#[must_use]
pub fn placement_footprint_on(placement: &Placement, territory: Territory) -> Option<(i64, i64)> {
    let (width, height) = placement.footprint?;
    Some(
        if matches!(placement.native, NativeFormation::Unit(_))
            && (placement.rotated ^ territory.region_of(placement.position).is_flank())
        {
            (height, width)
        } else {
            (width, height)
        },
    )
}

/// Occupied width and depth in metres, including rotation and flank orientation.
#[must_use]
pub fn placement_footprint(placement: &Placement) -> Option<(i64, i64)> {
    let (width, height) = placement.footprint?;
    Some(
        if matches!(placement.native, NativeFormation::Unit(_))
            && turned(placement.rotated, placement.position)
        {
            (height, width)
        } else {
            (width, height)
        },
    )
}

/// A unit formation's occupied width and depth in metres where it stands,
/// as [`placement_footprint`] gives it for the unit's placement.
#[must_use]
pub fn unit_footprint(type_name: &str, position: Position, rotated: bool) -> Option<(i64, i64)> {
    crate::CompiledCatalog::with_current(|catalog| {
        unit_footprint_with(catalog, type_name, position, rotated)
    })
}

/// Resolves the same occupied extents against a recording's explicit catalog.
#[must_use]
pub fn unit_footprint_with(
    catalog: &crate::CompiledCatalog,
    type_name: &str,
    position: Position,
    rotated: bool,
) -> Option<(i64, i64)> {
    let (width, height) = catalog.resolve_unit_type(type_name)?.footprint?;
    Some(if rotated ^ catalog.region_of(position).is_flank() {
        (height, width)
    } else {
        (width, height)
    })
}

/// A unit formation turns a quarter when rotated, and again in a flank.
fn turned(rotated: bool, position: Position) -> bool {
    rotated ^ Region::of(position).is_flank()
}

fn is_ambush_unit_on(placement: &Placement, territory: Territory) -> bool {
    matches!(placement.native, NativeFormation::Unit(_))
        && territory.region_of(placement.position).is_flank()
}

fn validate_unit_placement(
    side_name: &str,
    type_name: &str,
    position: Position,
    travelling: bool,
    round: i32,
    territory: Territory,
) -> Result<(), String> {
    let in_ambush = territory.region_of(position).is_flank();
    if travelling && !in_ambush {
        return Err(format!(
            "side {side_name} unit type {type_name:?} at ({}, {}) sets travelling=true outside the ambush zones",
            position.x, position.y
        ));
    }
    if !in_ambush {
        return Ok(());
    }
    if round == 1 {
        return Err(format!(
            "side {side_name} unit type {type_name:?} at ({}, {}) cannot occupy an ambush zone in round 1",
            position.x, position.y
        ));
    }
    if round == 2 && !travelling {
        return Err(format!(
            "side {side_name} unit type {type_name:?} at ({}, {}) must set travelling=true: a round 2 ambush unit is always a first flank deployment",
            position.x, position.y
        ));
    }
    Ok(())
}

fn validate_techs(side_name: &str, side: &Side) -> Result<(), String> {
    // An Officer may repeat. Some Officer cards can be taken again, and taking
    // one twice stacks it rather than doing nothing: two copies of Advanced
    // Offensive Tactics are +60% damage, which a fight plainly sees. A unit
    // technology has no second copy to hold.
    for (index, &id) in side.officers.iter().enumerate() {
        if id <= 0 {
            return Err(format!(
                "side {side_name} officers[{index}] must be a positive integer"
            ));
        }
        // A chain's officer is stated by its blueprint, once.
        if crate::catalog::chain_blueprint(id).is_some() {
            return Err(format!(
                "side {side_name} officers[{index}] is a chain blueprint's officer; \
                 name its blueprint in blueprints instead"
            ));
        }
    }
    validate_unique_positive_ids(side_name, "techs", &side.techs)?;
    validate_unique_positive_ids(side_name, "blueprints", &side.blueprints)?;
    for &blueprint in &side.blueprints {
        if crate::catalog::chain_officer(blueprint).is_none() {
            return Err(format!(
                "side {side_name} blueprints holds {blueprint}, which is not an \
                 enhancement chain; a layout lists only the chains a fight sees"
            ));
        }
    }
    // Any successor in an upgrade chain replaces all earlier stages.
    let holds_superseded = crate::CompiledCatalog::with_current(|catalog| {
        side.blueprints.iter().any(|&bp| {
            catalog
                .economy
                .blueprint_has_held_successor(bp, &side.blueprints)
        })
    });
    if holds_superseded {
        return Err(format!(
            "side {side_name} blueprints holds both levels of one chain"
        ));
    }
    Ok(())
}

fn validate_unique_positive_ids(side_name: &str, field: &str, ids: &[i32]) -> Result<(), String> {
    for (index, &id) in ids.iter().enumerate() {
        if id <= 0 {
            return Err(format!(
                "side {side_name} {field}[{index}] must be a positive integer"
            ));
        }
        if ids[..index].contains(&id) {
            return Err(format!(
                "side {side_name} {field} contains duplicate ID {id}"
            ));
        }
    }
    Ok(())
}

fn validate_side_modifiers(
    side_name: &str,
    side: &Side,
    expected_towers: &[CompiledMapStructure],
) -> Result<(), String> {
    let named = |officer: i32| {
        crate::CompiledCatalog::with_current(|catalog| {
            let name = <crate::names::Officer as crate::names::Kind>::name(catalog, officer)
                .unwrap_or("?");
            format!("{name} ({officer})")
        })
    };
    for (index, &officer) in side.officers.iter().enumerate() {
        if side.officers[..index].contains(&officer) && !crate::reinforcement::repeatable(officer)?
        {
            return Err(format!(
                "side {side_name} holds officer {} more than once: the pool deals it once, so no \
                 side of a standard 1v1 holds it twice",
                named(officer)
            ));
        }
    }
    // A side picks one opening in round 0, a team of units or a specialist.
    let specialists: Vec<i32> = crate::CompiledCatalog::try_with_current(|catalog| {
        Ok(side
            .officers
            .iter()
            .copied()
            .filter(|officer| {
                catalog
                    .economy
                    .advance_team(*officer)
                    .is_some_and(|team| team.kind == crate::economy::OpeningKind::Officer)
            })
            .collect())
    })?;
    if let [first, second, ..] = specialists[..] {
        return Err(format!(
            "side {side_name} holds opening specialists {} and {}: a side of a standard 1v1 picks \
             one opening",
            named(first),
            named(second)
        ));
    }

    let skills = &side.energy_tower_skills;
    let visible = crate::CompiledCatalog::with_current(|c| {
        c.bindings.fight_visible_energy_tower_skills.clone()
    });
    for (index, &skill) in skills.iter().enumerate() {
        if !visible.contains(&skill) {
            return Err(format!(
                "side {side_name} energy_tower_skills[{index}] is {skill}, which no fight can see: a layout carries {visible:?}"
            ));
        }
        if skills[..index].contains(&skill) {
            return Err(format!(
                "side {side_name} energy_tower_skills contains duplicate ID {skill}"
            ));
        }
    }

    let levels = &side.tower_strengthen_levels;
    if !levels.is_empty() && levels.len() != expected_towers.len() {
        return Err(format!(
            "side {side_name} tower_strengthen_levels must hold {} levels, one per fixed tower, or none at all",
            expected_towers.len()
        ));
    }
    for (index, (&level, structure)) in levels.iter().zip(expected_towers.iter()).enumerate() {
        let max_level = structure.max_level;
        if !(0..=max_level).contains(&level) {
            return Err(format!(
                "side {side_name} tower_strengthen_levels[{index}] must be 0..={max_level}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod unit_tests {
    use std::sync::Arc;

    use crate::CompiledCatalog;

    #[test]
    fn compile_units_enforces_per_unit_max_level_bounds() {
        let mut rules = (*CompiledCatalog::test_reference().rules).clone();
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.max_level = 3;
        guardian.experience.upgrade_exp = vec![800, 1600];
        guardian.experience.loot_exp = vec![200, 400, 600];

        let sniper = rules.units.get_mut("sniper").unwrap();
        sniper.max_level = 12;
        sniper.experience.upgrade_exp = (1..=11).map(|n| n * 100).collect();
        sniper.experience.loot_exp = (1..=12).map(|n| n * 50).collect();

        let catalog = Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap());
        let compile = |unit: &str, extra: &str| {
            let yaml = format!(
                "kind: layout\nround: 1\nblue:\n  units: [{{name: {unit}, index: 0, position: {{x: 0, y: -150}}{extra}}}]\nred:\n  units: [{{name: sniper, index: 0, position: {{x: 0, y: -150}}}}]\n"
            );
            catalog
                .parse_layout_yaml(yaml.as_bytes())
                .and_then(|layout| catalog.compile_layout(layout))
        };

        // `max_level < 9`: level 3 accepted (with or without explicit exp), level 4/5/0 rejected.
        compile("guardian", ", level: 3").unwrap();
        compile("guardian", ", level: 3, exp: 0/1600").unwrap();
        assert!(
            compile("guardian", ", level: 4")
                .unwrap_err()
                .contains("1..=3")
        );
        assert!(
            compile("guardian", ", level: 5")
                .unwrap_err()
                .contains("1..=3")
        );
        assert!(
            compile("guardian", ", level: 0")
                .unwrap_err()
                .contains("1..=3")
        );

        // `max_level > 9`: levels 10 and 12 accepted (matching tail-clamped exp bars), 13 rejected.
        compile("sniper", ", level: 10").unwrap();
        compile("sniper", ", level: 10, exp: 0/1000").unwrap();
        compile("sniper", ", level: 12, exp: 0/1100").unwrap();
        assert!(
            compile("sniper", ", level: 13")
                .unwrap_err()
                .contains("1..=12")
        );
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::wears;

    const BARRIER: i32 = 1_307_001;
    const LASER_SIGHTS: i32 = 13_030_001;
    const HASTE_MODULE: i32 = 13_030_005;

    #[test]
    fn a_unit_wears_what_its_card_and_the_item_allow() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        // Huge and ground, which Barrier's `mech_type: [7, 2]` asks.
        assert!(wears("fortress", 1, BARRIER).is_ok());
        // A wasp is neither.
        assert!(wears("wasp", 6, BARRIER).is_err());
        // Laser Sights reach a ranged unit, and a crawler is melee.
        assert!(wears("marksman", 2, LASER_SIGHTS).is_ok());
        assert!(wears("crawler", 10, LASER_SIGHTS).is_err());
        // Haste Module reaches every unit, but a War Factory's card wears none.
        assert!(wears("wraith", 18, HASTE_MODULE).is_ok());
        assert!(wears("war_factory", 17, HASTE_MODULE).is_err());
    }
}
