//! A layout written as a replay the game can fight.
//!
//! A replay's `PlayerRoundRecord` holds the position each side opens a round
//! with, and the game's replay starts a round from that snapshot rather than
//! from the rounds before it, then plays the round's recorded decisions on
//! it. A layout replay uses that snapshot and native commands to restore the
//! projected fight state: sources, experience, travelling membership, releases
//! and Energy Tower activations. It does not reconstruct the deployment
//! history that produced that state.
//!
//! The fight draws only from streams the game derives from `SystemSeed` and
//! the round, so the record carries no random state. The rest of the record
//! is what the game needs to open it: two players, the map, and the 1v1
//! header constants. What a replay cannot open or play it refuses by name.
//!
//! The file around the record is a .NET `BinaryFormatter` stream of one
//! `GameRiver.Replay`, which holds the record as an XML string.
//! `docs/spec/document/layout.md` states both.

use crate::catalog::NativeFormation;
use crate::compile::{Placement, Plan, SidePlan};
use crate::layout::{OilArea, Position};
use std::fmt::Write as _;

mod read;
pub use read::{read, read_with_context};

/// Per-side non-combat provenance needed by native `.grbr` layout replay export.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutReplaySideContext {
    /// Pure-economic officers omitted from `Layout.sides.<slot>.modifiers`
    /// (e.g. unit-delivering specialists or `equipment_expansion`).
    pub extra_officers: Vec<i32>,
    /// Delivered squad indices recovered during deployment.
    pub recovered: Vec<i32>,
}

/// Non-combat provenance carried alongside a pure [`crate::Layout`] when
/// exporting from a `Match` or `State` to native `.grbr` replay format.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutReplayContext {
    /// Explicit native scenario `MapID` when multiple mode scenarios share one
    /// physical map (e.g. `railway_town` -> 1001 / 1031 / 1032).
    pub map_id: Option<i32>,
    pub blue: LayoutReplaySideContext,
    pub red: LayoutReplaySideContext,
}

/// Writes a pure `plan` as a replay whose round `plan.round` is the layout's
/// fight. Fails closed with an explicit loss report whenever native replay
/// reconstruction requires non-combat provenance omitted from a pure layout
/// (ambiguous physical-map scenario ID, pure-economic delivering specialists,
/// recovered squad indices, or slot-expanding officers).
///
/// # Errors
///
/// Returns an error when the plan holds anything this writer cannot
/// reconstruct uniquely, or when it names no seed.
pub fn layout_replay(plan: &Plan, game_build: &str) -> Result<Vec<u8>, String> {
    layout_replay_with_context(plan, game_build, &LayoutReplayContext::default())
}

/// Writes `plan` as a native `.grbr` layout replay using explicit non-combat
/// provenance from `context` (typically derived from a `Match` or `State`).
///
/// # Errors
///
/// Returns an error when the plan or context is inconsistent, lacks a seed, or
/// omits provenance required by the native replay format.
pub fn layout_replay_with_context(
    plan: &Plan,
    game_build: &str,
    context: &LayoutReplayContext,
) -> Result<Vec<u8>, String> {
    crate::economy::require_current_build(Some(game_build))?;
    let catalog = crate::CompiledCatalog::active()?;
    let economy = &catalog.economy;
    let map_id = resolve_replay_map_id(&catalog, &plan.map, context.map_id)?;
    let mut refusals = Vec::new();
    let mut deployments = Vec::new();
    let mut merged_officers = Vec::new();
    for (name, side, side_ctx) in [
        ("blue", &plan.blue, &context.blue),
        ("red", &plan.red, &context.red),
    ] {
        let mut officers = side.techs.officers.clone();
        officers.extend_from_slice(&side_ctx.extra_officers);
        officers.sort_unstable();
        refusals.extend(side_refusals(economy, name, side, &officers));
        match deployment(economy, side, &officers, &side_ctx.recovered, plan.round) {
            Ok(deployment) => deployments.push(deployment),
            Err(reasons) => {
                refusals.extend(
                    reasons
                        .into_iter()
                        .map(|reason| format!("side {name} {reason}")),
                );
                deployments.push(Deployment::default());
            }
        }
        merged_officers.push(officers);
    }
    if !refusals.is_empty() {
        return Err(format!(
            "a layout replay cannot state {}",
            refusals.join("; ")
        ));
    }
    let seed = plan
        .seed
        .ok_or("a layout replay needs a seed: the game seeds the fight from it")?;
    let version = build_number(game_build)?;
    let mut xml = String::from("\u{feff}");
    write_record(
        &mut xml,
        plan,
        &deployments,
        [&merged_officers[0], &merged_officers[1]],
        seed,
        map_id,
        version,
    );
    Ok(binary_formatter(BATTLE_ID, version, map_id, xml.as_bytes()))
}

fn resolve_replay_map_id(
    catalog: &crate::CompiledCatalog,
    physical_map: &str,
    explicit_map_id: Option<i32>,
) -> Result<i32, String> {
    if let Some(id) = explicit_map_id {
        let bound = catalog.resolve_1v1_map(Some(id))?;
        if bound.map_slug != physical_map {
            return Err(format!(
                "layout replay context map_id {id} resolves to map {:?}, not layout map {physical_map:?}",
                bound.map_slug
            ));
        }
        return Ok(id);
    }
    let scenarios = catalog.scenario_ids_for_physical_map(physical_map);
    match scenarios.as_slice() {
        [only] => Ok(*only),
        [] => catalog
            .physical_map_id_for_slug(physical_map)
            .ok_or_else(|| {
                format!(
                    "physical map {physical_map:?} has no native MapID for layout replay export"
                )
            }),
        many => Err(format!(
            "physical map {physical_map:?} maps to multiple native scenario MapIDs ({many:?}): \
             pure layout does not record which scenario variant produced it; pass explicit \
             LayoutReplayContext::map_id from match/state context instead of guessing"
        )),
    }
}

fn side_refusals(
    economy: &crate::economy::Economy,
    name: &str,
    side: &SidePlan,
    officers: &[i32],
) -> Vec<String> {
    let mut refusals = Vec::new();
    let mut refuse = |present: bool, what: &str| {
        if present {
            refusals.push(format!("side {name} {what}"));
        }
    };
    for technology in &side.techs.units {
        refuse(
            crate::names::technology_owner(*technology).is_none(),
            &format!("technology {technology}, which names no unit"),
        );
    }
    let slots = economy.equipment_slots(officers);
    for unit in &side.units {
        if unit.equipment.len() > slots {
            refusals.push(format!(
                "side {name} unit {:?} (index {:?}) wearing {} equipment(s) above native slot limit {slots}: \
                 pure layout omits pure-economic slot-expanding officers required by native replay",
                unit.type_name,
                unit.index,
                unit.equipment.len()
            ));
        }
    }
    refusals
}

/// The replay format's version: the build's last component.
pub(crate) fn build_number(game_build: &str) -> Result<i32, String> {
    game_build
        .rsplit('.')
        .next()
        .and_then(|number| number.parse().ok())
        .ok_or_else(|| format!("game build {game_build:?} does not end in a build number"))
}

fn write_record(
    xml: &mut String,
    plan: &Plan,
    deployments: &[Deployment],
    officers: [&[i32]; 2],
    seed: i32,
    map_id: i32,
    version: i32,
) {
    xml.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<BattleRecord \
         xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><playerRecords>",
    );
    // Both sides are written in the board's frame, which is blue's own.
    let sides = [
        (1, "blue", &plan.blue, officers[0], 1),
        (2, "red", &plan.red, officers[1], -1),
    ];
    for ((id, name, side, side_officers, sign), deployment) in sides.into_iter().zip(deployments) {
        write_player(
            xml,
            id,
            name,
            side,
            side_officers,
            deployment,
            sign,
            plan.round,
        );
    }
    xml.push_str("</playerRecords><matchDatas>");
    for round in 0..=plan.round {
        let _ = write!(
            xml,
            "<MatchSnapshotData><round>{round}</round>{EMPTY_RANDOM}<reinforceItems />\
             <teamRanks><int>0</int><int>1</int></teamRanks><useConstruction>false</useConstruction>\
             <poolOPs /><deadCount>0</deadCount><RoundExcludeReinforce /></MatchSnapshotData>"
        );
    }
    let _ = write!(
        xml,
        "</matchDatas><reinforceItems /><Version>{version}</Version><Seat>0</Seat><BattleInfo>\
         <gameRules /><StartTime>0</StartTime><SystemSeed>{seed}</SystemSeed>\
         <BattleID>{BATTLE_ID}</BattleID><PrepareTime>30</PrepareTime><DeployTime>100</DeployTime>\
         <FightTime>120</FightTime><MapID>{map_id}</MapID><MaxRound>40</MaxRound>\
         <BlueprintIncreaseSupply>0</BlueprintIncreaseSupply>\
         <EnableAdvanceTeam>false</EnableAdvanceTeam><EnableReinforcement>false</EnableReinforcement>\
         <EnableUnitReinforcement>false</EnableUnitReinforcement>\
         <EnableConstruction>true</EnableConstruction><GameMode>Normal</GameMode>\
         <MatchMode>VS_1_1</MatchMode><ScoreMode>ReduceScore</ScoreMode><HostID>0</HostID>\
         <SurviveModeDifficulty>VeryEasy</SurviveModeDifficulty></BattleInfo>\
         <CreateTime>0001-01-01T00:00:00</CreateTime></BattleRecord>"
    );
}

const BATTLE_ID: &str = "layout";
/// Supply enough for a round's upgrades, which the Training Ground's is too.
const UPGRADE_SUPPLY: i32 = 10_000;
const EMPTY_RANDOM: &str = "<randomStateData><randomStates /></randomStateData>";

#[allow(clippy::too_many_arguments)]
fn write_player(
    xml: &mut String,
    id: u64,
    name: &str,
    side: &SidePlan,
    officers: &[i32],
    deployment: &Deployment,
    sign: i32,
    round: i32,
) {
    let _ = write!(
        xml,
        "<PlayerRecord><id>{id}</id><name>{name}</name><seed>0</seed><ad>0</ad><data>\
         <reactorCore>4500</reactorCore><MaxReactorCore>4500</MaxReactorCore>\
         <maxRoundSupply>4000</maxRoundSupply><firstRoundSupply>200</firstRoundSupply>\
         <roundSupplyIncreaseValue>200</roundSupplyIncreaseValue><team>0</team>\
         <isLeader>false</isLeader><type>Player</type>"
    );
    // The loadout a side brought: a technology is researched only out of it.
    write_technology_rows(xml, "unitDatas", "unitData", &side.techs.units);
    xml.push_str("<style><unitStyles /></style><plugins /></data><playerRoundRecords>");
    // Round 0 is the opening, which holds nothing; the layout's round opens
    // with the whole side.
    for snapshot in 0..=round {
        let _ = write!(
            xml,
            "<PlayerRoundRecord><round>{snapshot}</round><playerData>{EMPTY_RANDOM}\
             <reinforceRandomStateData><randomStates /></reinforceRandomStateData>\
             <reactorCore>4500</reactorCore><supply>{}</supply>\
             <preRoundFightResult>Win</preRoundFightResult>",
            if snapshot == round && !deployment.delivered.is_empty() {
                UPGRADE_SUPPLY
            } else {
                0
            }
        );
        if snapshot == round {
            write_side(xml, side, officers, deployment, sign, round);
            xml.push_str("</playerData>");
            write_actions(xml, side, deployment, sign);
            xml.push_str("</PlayerRoundRecord>");
        } else {
            write_side(
                xml,
                &SidePlan::default(),
                &[],
                &Deployment::default(),
                sign,
                round,
            );
            xml.push_str("</playerData><actionRecords /></PlayerRoundRecord>");
        }
    }
    xml.push_str("</playerRoundRecords></PlayerRecord>");
}

/// One side's `PlayerSnapshotData` after its random state, reactor, supply
/// and last result, in the order `XmlSerializer` writes its members.
fn write_side(
    xml: &mut String,
    side: &SidePlan,
    officers: &[i32],
    deployment: &Deployment,
    sign: i32,
    round: i32,
) {
    // Every legacy unit opens at its actual preparation position.
    let settled: Vec<(&Placement, Position)> = deployment
        .settled
        .iter()
        .map(|at| {
            let unit = &side.units[*at];
            let position = unit.record_position.unwrap_or(unit.position);
            (unit, position)
        })
        .collect();
    write_units(xml, &settled, sign, round);
    let _ = write!(xml, "<unitIndex>{}</unitIndex>", deployment.next_unit);
    write_ints(xml, "officers", officers);
    xml.push_str("<mainEffects /><lastRoundSupply>0</lastRoundSupply><reinforceShopStrengthens />");
    write_battle_skill_panel(xml, side, deployment, sign, round);
    write_technologies(xml, &side.techs.units);
    // The inventory holds every item a side owns, the fitted ones among them.
    let fitted: Vec<i32> = side
        .units
        .iter()
        .flat_map(|unit| unit.equipment.iter().copied())
        .collect();
    if fitted.is_empty() {
        xml.push_str("<equipmentDatas />");
    } else {
        xml.push_str("<equipmentDatas>");
        for item in fitted {
            let _ = write!(
                xml,
                "<EquipmentData><id>{item}</id><durability>-1</durability></EquipmentData>"
            );
        }
        xml.push_str("</equipmentDatas>");
    }
    xml.push_str("<shop>");
    write_ints(xml, "unlockedUnits", &[]);
    let _ = write!(
        xml,
        "<lockedUnits />{EMPTY_RANDOM}<BuyCount>0</BuyCount>\
         <MaxUnlockCount>0</MaxUnlockCount><UnlockCount>0</UnlockCount>\
         <DiscountBalance>0</DiscountBalance><MaxUnitCount>0</MaxUnitCount></shop>"
    );
    write_contraptions(xml, &side.contraptions, sign);
    let _ = write!(
        xml,
        "<contraptionIndex>{}</contraptionIndex>",
        next_index(&side.contraptions)
    );
    let blueprints: Vec<i32> = officers
        .iter()
        .filter_map(|officer| crate::catalog::chain_blueprint(*officer))
        .collect();
    write_ints(xml, "bluepints", &blueprints);
    xml.push_str("<researchQueue /><energyTowerSkills />");
    let mut levels = side.tower_strengthen_levels.clone();
    levels.resize(2, 0);
    write_ints(xml, "towerStrengthenLevels", &levels);
    write_constructions(xml, &side.constructions, sign);
    let _ = write!(
        xml,
        "<constructionIndex>{}</constructionIndex><asynReinforcePools />\
         <asynReinforcePoolOPs /><IsSpecialSupply>false</IsSpecialSupply>",
        next_index(&side.constructions)
    );
}

pub(crate) fn write_ints(xml: &mut String, tag: &str, values: &[i32]) {
    if values.is_empty() {
        let _ = write!(xml, "<{tag} />");
        return;
    }
    let _ = write!(xml, "<{tag}>");
    for value in values {
        let _ = write!(xml, "<int>{value}</int>");
    }
    let _ = write!(xml, "</{tag}>");
}

fn write_technologies(xml: &mut String, technologies: &[i32]) {
    write_technology_rows(xml, "activeTechnologies", "UnitData", technologies);
}

/// Technologies, one row per unit type that owns some.
pub(crate) fn write_technology_rows(xml: &mut String, tag: &str, row: &str, technologies: &[i32]) {
    let mut rows: Vec<(i32, Vec<i32>)> = Vec::new();
    for technology in technologies {
        let unit = crate::names::technology_owner(*technology)
            .expect("a refused technology never reaches the writer");
        match rows.iter_mut().find(|(row_unit, _)| *row_unit == unit) {
            Some((_, owned)) => owned.push(*technology),
            None => rows.push((unit, vec![*technology])),
        }
    }
    if rows.is_empty() {
        let _ = write!(xml, "<{tag} />");
        return;
    }
    let _ = write!(xml, "<{tag}>");
    for (unit, owned) in rows {
        let _ = write!(xml, "<{row}><id>{unit}</id><techs>");
        for technology in owned {
            let _ = write!(xml, "<tech data=\"{technology}\" />");
        }
        let _ = write!(xml, "</techs><unlockedTechs /></{row}>");
    }
    let _ = write!(xml, "</{tag}>");
}

fn unit_type(unit: &Placement) -> i32 {
    let NativeFormation::Unit(type_id) = unit.native else {
        unreachable!("a compiled unit is a native unit")
    };
    type_id
}

fn next_index(placements: &[Placement]) -> i32 {
    placements
        .iter()
        .map(|placement| index(placement) + 1)
        .max()
        .unwrap_or(0)
}

fn index(placement: &Placement) -> i32 {
    placement
        .index
        .expect("a compiled placement carries its layout index")
}

fn write_units(xml: &mut String, units: &[(&Placement, Position)], sign: i32, round: i32) {
    if units.is_empty() {
        xml.push_str("<units />");
        return;
    }
    xml.push_str("<units>");
    for (unit, position) in units {
        let NativeFormation::Unit(type_id) = unit.native else {
            unreachable!("a compiled unit is a native unit")
        };
        // The record counts paid upgrades from zero, where a layout counts
        // levels from one, and holds the experience within the level.
        // First-round loading does not age the snapshot's formations; a
        // synthetic legacy formation needs a positive native count already
        // (`MechTeam.IsOldUnit`). Later round entry ages a zero count.
        let _ = write!(
            xml,
            "<NewUnitData><id>{type_id}</id><Index>{}</Index><RoundCount>{}</RoundCount>\
             <Durability>0</Durability><Exp>{}</Exp><Level>{}</Level><Position><x>{}</x>\
             <y>{}</y></Position><EquipmentID>0</EquipmentID><IsRotate>{}</IsRotate>\
             <SellSupply>0</SellSupply>",
            index(unit),
            i32::from(round == 1),
            unit.exp.unwrap_or(0),
            unit.level.unwrap_or(1) - 1,
            sign * position.x,
            sign * position.y,
            unit.record_rotated.unwrap_or(unit.rotated),
        );
        if unit.equipment.is_empty() {
            xml.push_str("<equipments />");
        } else {
            xml.push_str("<equipments>");
            for item in &unit.equipment {
                let _ = write!(xml, "<equipment data=\"{item}\" />");
            }
            xml.push_str("</equipments>");
        }
        xml.push_str("</NewUnitData>");
    }
    xml.push_str("</units>");
}

fn write_contraptions(xml: &mut String, contraptions: &[Placement], sign: i32) {
    if contraptions.is_empty() {
        xml.push_str("<contraptions />");
        return;
    }
    xml.push_str("<contraptions>");
    for contraption in contraptions {
        let NativeFormation::Contraption(type_id) = contraption.native else {
            unreachable!("a compiled contraption is a native contraption")
        };
        let _ = write!(
            xml,
            "<ContraptionData><index>{}</index><id>{type_id}</id><position><x>{}</x>\
             <y>{}</y></position></ContraptionData>",
            index(contraption),
            sign * contraption.position.x,
            sign * contraption.position.y,
        );
    }
    xml.push_str("</contraptions>");
}

/// Constructions, each with the one durability entry per segment the game
/// records: five for a wall, one for anything else.
fn write_constructions(xml: &mut String, constructions: &[Placement], sign: i32) {
    if constructions.is_empty() {
        xml.push_str("<constructionSnapshotDatas />");
        return;
    }
    xml.push_str("<constructionSnapshotDatas>");
    for construction in constructions {
        let NativeFormation::Construction(type_id) = construction.native else {
            unreachable!("a compiled construction is a native construction")
        };
        let segments = if type_id == DEFENSIVE_WALL { 5 } else { 1 };
        xml.push_str("<ConstructionSnapshotData><durability>");
        for _ in 0..segments {
            xml.push_str("<int>-1</int>");
        }
        let _ = write!(
            xml,
            "</durability><Index>{}</Index><ID>{type_id}</ID><Position><x>{}</x><y>{}</y>\
             </Position></ConstructionSnapshotData>",
            index(construction),
            sign * construction.position.x,
            sign * construction.position.y,
        );
    }
    xml.push_str("</constructionSnapshotDatas>");
}

const DEFENSIVE_WALL: i32 = 1;

/// The side's battle skill panel: one slot per release, in release order,
/// each ready this round, then one slot per object an earlier release left
/// standing, which the game restores from the slot's `rangeItems`.
fn write_battle_skill_panel(
    xml: &mut String,
    side: &SidePlan,
    deployment: &Deployment,
    sign: i32,
    round: i32,
) {
    let mut slots: Vec<(i32, bool, String)> = side
        .battle_skills
        .iter()
        .map(|skill| {
            (
                skill.commander_skill_id,
                true,
                String::from("<rangeItems />"),
            )
        })
        .collect();
    let (recovery_skill_id, training_skill_id) = crate::CompiledCatalog::with_current(|catalog| {
        (
            catalog.bindings.recovery_skills.first().copied(),
            catalog.bindings.training_skills.first().copied(),
        )
    });
    for shield in &side.standing_shields {
        slots.push((
            shield.commander_skill_id,
            true,
            format!(
                "<rangeItems>{}</rangeItems>",
                shield_range_data(shield.position, sign)
            ),
        ));
    }
    for oil in &side.standing_oil {
        let (count, grid_size_y) = crate::CompiledCatalog::with_current(|catalog| {
            catalog
                .oil_power_spec(&oil.type_name)
                .ok()
                .flatten()
                .map_or((TERRAIN_POINTS, 12), |spec| (spec.count, spec.grid_size_y))
        });
        slots.push((
            oil.commander_skill_id,
            true,
            oil_range_item(&oil.area, count, grid_size_y, sign),
        ));
    }
    // Recovery slots follow the fight's slots, one inactive slot per
    // recovered squad (2.1+ refuses an already-active unit-effect skill).
    if let Some(recovery_skill) = recovery_skill_id {
        for _ in &deployment.recovered {
            slots.push((recovery_skill, false, String::from("<rangeItems />")));
        }
    }
    // Auxiliary deployment slots follow the fight's slots and recovery, so
    // none of their indices changes. Each training target gets its own slot.
    if let Some(training_skill) = training_skill_id {
        for _ in &deployment.trained {
            slots.push((training_skill, false, String::from("<rangeItems />")));
        }
    }
    if slots.is_empty() {
        xml.push_str("<commanderSkills />");
        return;
    }
    xml.push_str("<commanderSkills>");
    for (slot, (skill, active, range_items)) in slots.iter().enumerate() {
        let _ = write!(
            xml,
            "<CommanderSkillData><index>{slot}</index><id>{skill}</id><isActive>{active}</isActive>\
             <coolingRound>0</coolingRound><getRound>{round}</getRound>{range_items}\
             </CommanderSkillData>"
        );
    }
    xml.push_str("</commanderSkills>");
}

/// Default points a Sticky Oil Bomb's line expands into.
const TERRAIN_POINTS: u32 = 7;
/// The rounds a standing oil area has left as the round opens: it lasts two,
/// and the one that released it is over.
const TERRAIN_ROUNDS_LEFT: i32 = 1;

/// A standing oil area as its skill's range item: the two control points, the
/// points still standing, and the clipped grid of each that is not whole,
/// turned half a turn for red as its coordinates are.
fn oil_range_item(area: &OilArea, point_count: u32, grid_size_y: u32, sign: i32) -> String {
    format!(
        "<rangeItems>{}</rangeItems>",
        oil_range_data(area, point_count, grid_size_y, sign)
    )
}

/// One standing oil area's `CommanderSkillRangeItemData`.
pub(crate) fn oil_range_data(
    area: &OilArea,
    point_count: u32,
    grid_size_y: u32,
    sign: i32,
) -> String {
    let active: Vec<bool> = (0..point_count)
        .map(|point| area.grid_rows.is_empty() || area.grid_rows.contains_key(&point))
        .collect();
    let mut grids = String::new();
    for point in (0..point_count).filter(|point| active[*point as usize]) {
        match area.grid_rows.get(&point).filter(|rows| !rows.is_empty()) {
            None => grids.push_str("<int>0</int>"),
            Some(rows) => {
                let rows = if sign < 0 {
                    crate::layout::rotate_oil_grid_rows_sized(rows, grid_size_y)
                } else {
                    rows.clone()
                };
                let chunks = grid_chunks(&rows);
                let _ = write!(grids, "<int>{}</int>", chunks.len());
                for chunk in chunks {
                    let _ = write!(grids, "<int>{chunk}</int>");
                }
            }
        }
    }
    let mut positions = String::new();
    for point in &area.control_points {
        let _ = write!(
            positions,
            "<Vector2Int><x>{}</x><y>{}</y></Vector2Int>",
            sign * point.x,
            sign * point.y
        );
    }
    format!(
        "<CommanderSkillRangeItemData><positions>{positions}</positions>\
         <activeState>{}</activeState><gridInfo>{grids}</gridInfo><round>{TERRAIN_ROUNDS_LEFT}</round>\
         </CommanderSkillRangeItemData>",
        byte_mask(&active)
    )
}

/// One retained Shield Airdrop's `CommanderSkillRangeItemData`: one point,
/// always whole, and no lifetime.
pub(crate) fn shield_range_data(center: crate::layout::Position, sign: i32) -> String {
    format!(
        "<CommanderSkillRangeItemData><positions><Vector2Int><x>{}</x><y>{}</y></Vector2Int>\
         </positions><activeState>{}</activeState><gridInfo><int>0</int></gridInfo>\
         <round>0</round></CommanderSkillRangeItemData>",
        sign * center.x,
        sign * center.y,
        byte_mask(&[true])
    )
}

/// A 12 x 12 grid as the game stores it: its 144 cells column by column, in
/// masks of 31 cells and a last one of 20.
fn grid_chunks(rows: &[u32]) -> Vec<i32> {
    let cells: Vec<bool> = (0..144)
        .map(|cell: usize| rows[cell % 12] >> (cell / 12) & 1 == 1)
        .collect();
    cells.chunks(31).map(byte_mask).collect()
}

/// A run of flags as the game's `ByteMask` stores them: first flag highest,
/// under a set bit that marks the length. A run of 31 takes the sign bit as
/// that mark.
fn byte_mask(flags: &[bool]) -> i32 {
    let mut value: u32 = 1;
    for flag in flags {
        value = (value << 1) | u32::from(*flag);
    }
    value.cast_signed()
}

/// How a side's units reach the layout. A `legacy` unit opens the round in
/// the snapshot; a `delivered` squad an officer hands out as the round opens,
/// which the side then upgrades, fits and moves. Every other unit joins during the round: `MAD_AddUnit` adds it
/// where the side deploys, as the Training Ground does, and the side fits it
/// and moves it into place. Moving onto a flank from elsewhere is what makes
/// a unit travel.
#[derive(Debug, Default)]
struct Deployment {
    /// The units the round opens with, as positions in the side's `units`.
    settled: Vec<usize>,
    /// Each delivered squad's unit and the level it arrives at, in the order
    /// the officers deliver.
    delivered: Vec<(usize, i32)>,
    /// The legacy units the round sends travelling, as positions in the
    /// side's `units`: each opens it on the other flank and restores its
    /// position and travelling membership through a native test command.
    redeployed: Vec<usize>,
    /// Joining or delivered units whose full experience bar is restored by
    /// Intensive Training after their creation and upgrades.
    trained: Vec<usize>,
    /// The units that join during the round, in index order.
    joined: Vec<usize>,
    /// The unit allocator the round opens with, which names what the
    /// officers deliver.
    next_unit: i32,
    /// Whether the units that join take the allocator's next indices, from
    /// where the deliveries leave it, so that the allocator hands them out.
    allocated: bool,
    /// The indices of the delivered squads the layout no longer holds, which
    /// the round's first decisions recover.
    recovered: Vec<i32>,
}

/// One squad an officer delivers as the round opens.
#[derive(Debug, Clone, Copy)]
struct Squad {
    /// The index the allocator names it by.
    index: i32,
    /// The unit it becomes, as a position in the side's `units`, and the
    /// level it arrives at; none when it was recovered before the fight.
    unit: Option<(usize, i32)>,
}

/// Each squad the side's officers deliver as the round opens, in index order,
/// or why the layout's delivered units and recovered indices cannot be them.
/// Each officer whose `opening_unit` the round activates delivers one, which
/// the layout states as a `delivered` unit, of the squad's type, at its level
/// or above and without experience, or as a `recovered` index.
fn delivered_squads(
    economy: &crate::economy::Economy,
    side: &SidePlan,
    officers: &[i32],
    recovered: &[i32],
    round: i32,
) -> Result<Vec<Squad>, Vec<String>> {
    let mut squads: Vec<(i32, i32, i32)> = Vec::new();
    let mut delivering_officers: Vec<i32> = Vec::new();
    for officer in officers {
        let Some(row) = economy.officer(*officer) else {
            continue;
        };
        let mut officer_delivered = false;
        for grant in &row.grants {
            if grant.timing.fires_on_round(round)
                && let crate::economy::CompiledGrantPayload::Unit { unit, level } = grant.payload
            {
                squads.push((*officer, unit, level));
                officer_delivered = true;
            }
        }
        if officer_delivered {
            delivering_officers.push(*officer);
        }
    }
    // Which of two officers delivers first is the game's, not the layout's,
    // and a standard 1v1 never deals a side two officers that deliver in the
    // same round.
    if delivering_officers.len() > 1 {
        let officers: Vec<String> = delivering_officers
            .iter()
            .map(ToString::to_string)
            .collect();
        return Err(vec![format!(
            "officers {} each deliver a squad as round {round} opens: a standard 1v1 never \
             deals a side two officers that deliver in one round, and which delivers first is \
             the game's",
            officers.join(" and ")
        )]);
    }
    let mut stated: Vec<(i32, Option<usize>)> = (0..side.units.len())
        .filter(|at| side.units[*at].source == crate::layout::UnitSource::Delivered)
        .map(|at| (self::index(&side.units[at]), Some(at)))
        .chain(recovered.iter().map(|&index| (index, None)))
        .collect();
    stated.sort_by_key(|(index, _)| *index);
    if stated.len() != squads.len() {
        return Err(vec![format!(
            "{} delivered unit(s) and recovered index(es) for {} officer(s) delivering a squad \
             as round {round} opens: pure layout omits pure-economic delivering specialists and \
             recovered squad indices required for native replay reconstruction",
            stated.len(),
            squads.len()
        )]);
    }
    let mut reasons = Vec::new();
    let mut delivered = Vec::new();
    for ((officer, squad_unit, squad_level), (index, at)) in squads.into_iter().zip(stated) {
        if let Some(at) = at {
            let unit = &side.units[at];
            if unit_type(unit) != squad_unit || unit.level.unwrap_or(1) < squad_level {
                reasons.push(format!(
                    "delivered unit {} at index {index}, which officer {officer}'s level {} {} \
                     squad becomes as round {round} opens: the squad's unit is of that type, at \
                     that level or above",
                    unit.type_name,
                    squad_level,
                    crate::catalog::unit_type_from_id(squad_unit)
                        .map_or_else(|| "unknown".to_owned(), |(name, _)| name)
                ));
            }
        }
        delivered.push(Squad {
            index,
            unit: at.map(|at| (at, squad_level)),
        });
    }
    if reasons.is_empty() {
        Ok(delivered)
    } else {
        Err(reasons)
    }
}

/// Works out how a side's units reach the layout, or why some cannot.
fn deployment(
    economy: &crate::economy::Economy,
    side: &SidePlan,
    officers: &[i32],
    recovered_ctx: &[i32],
    round: i32,
) -> Result<Deployment, Vec<String>> {
    let mut reasons = Vec::new();
    let squads = delivered_squads(economy, side, officers, recovered_ctx, round).unwrap_or_else(
        |mut refused| {
            reasons.append(&mut refused);
            Vec::new()
        },
    );
    // The game delivers a squad on top of the snapshot, so one the layout
    // no longer holds is recovered by a decision.
    let recovered: Vec<i32> = squads
        .iter()
        .filter(|squad| squad.unit.is_none())
        .map(|squad| squad.index)
        .collect();
    let delivered: Vec<(usize, i32)> = squads.iter().filter_map(|squad| squad.unit).collect();
    let squad_count = i32::try_from(squads.len()).unwrap_or(i32::MAX);
    let settled: Vec<usize> = (0..side.units.len())
        .filter(|at| side.units[*at].source == crate::layout::UnitSource::Legacy)
        .collect();
    // A layout states the fight's position, not the deployment's history.
    // MAP_MoveUnit's forced undo path restores the travelling membership
    // without requiring the mobility that a player's move would require.
    let redeployed = settled
        .iter()
        .copied()
        .filter(|at| side.units[*at].travelling)
        .collect();
    let mut joined: Vec<usize> = (0..side.units.len())
        .filter(|at| side.units[*at].source == crate::layout::UnitSource::Joined)
        .collect();
    joined.sort_by_key(|at| index(&side.units[*at]));
    // The allocator opens where the round opened it: at the first squad an
    // officer delivers, which takes its index; with none, where the first
    // unit to join is named, or one past every index the side holds.
    let opened = squads.first().map_or_else(
        || {
            joined.first().map_or_else(
                || {
                    side.units
                        .iter()
                        .map(|unit| index(unit) + 1)
                        .max()
                        .unwrap_or(0)
                },
                |at| index(&side.units[*at]),
            )
        },
        |squad| squad.index,
    );
    let legacy = opened + squad_count;
    let mut trained = Vec::new();
    for at in joined
        .iter()
        .copied()
        .chain(delivered.iter().map(|(at, _)| *at))
    {
        let unit = &side.units[at];
        if unit.exp.is_some_and(|exp| exp != 0) {
            let level = unit.level.unwrap_or(1);
            let max_level = crate::CompiledCatalog::with_current(|catalog| {
                catalog.unit_max_level(&unit.type_name)
            })
            .unwrap_or(crate::experience::MAX_LEVEL);
            if level < max_level && unit.exp == crate::experience::full(&unit.type_name, level) {
                trained.push(at);
            } else {
                reasons.push(format!(
                    "unit {} at ({}, {}) exp: a unit created this round can restore only a \
                     full bar below the last level, through Intensive Training",
                    unit.type_name, unit.position.x, unit.position.y
                ));
            }
        }
    }
    trained.sort_by_key(|at| index(&side.units[*at]));
    // A unit added at the index its action states leaves the allocator where
    // it was, and as the round ends the game enters the next round's
    // deployment, where an officer due then delivers its squad at the
    // allocator. So units that join at the allocator's next indices are
    // handed them by it, as buying them was; ones that skip an index, which
    // a unit sold in the round took, state theirs, which an officer due next
    // round would then collide with.
    let allocated = joined
        .iter()
        .zip(legacy..)
        .all(|(at, next)| index(&side.units[*at]) == next);
    if !allocated {
        for officer in delivering(economy, officers, round + 1) {
            reasons.push(format!(
                "officer {officer}, who delivers a squad as round {} opens: the units that join \
                 skip an index, so they state theirs, which leaves the allocator where the \
                 deliveries left it, where one of them already stands",
                round + 1
            ));
        }
    }
    if !reasons.is_empty() {
        return Err(reasons);
    }
    Ok(Deployment {
        settled,
        delivered,
        redeployed,
        trained,
        joined,
        next_unit: opened,
        allocated,
        recovered,
    })
}

/// The side's officers whose schedule delivers a squad as `round` opens.
fn delivering(economy: &crate::economy::Economy, officers: &[i32], round: i32) -> Vec<i32> {
    officers
        .iter()
        .copied()
        .filter(|officer| {
            economy.officer(*officer).is_some_and(|row| {
                row.grants.iter().any(|grant| {
                    grant.timing.fires_on_round(round)
                        && matches!(
                            grant.payload,
                            crate::economy::CompiledGrantPayload::Unit { .. }
                        )
                })
            })
        })
        .collect()
}

/// The round's decisions: each delivered squad fitted and moved into place,
/// each unit that joins added and fitted, full bars trained, legacy travelling
/// membership restored, each Energy Tower activation, then each battle skill's
/// release in the layout's order, which is the order its side's skills draw
/// their scatter in, and the end of the side's deployment.
fn write_actions(xml: &mut String, side: &SidePlan, deployment: &Deployment, sign: i32) {
    let mut actions: Vec<(&str, String)> = Vec::new();
    // Recovery slots follow the fight's slots, one per recovered squad.
    let recovery_slot =
        side.battle_skills.len() + side.standing_shields.len() + side.standing_oil.len();
    for (offset, index) in deployment.recovered.iter().enumerate() {
        let slot = recovery_slot + offset;
        actions.push((
            "PAD_ReleaseCommanderSkill",
            format!(
                "<ID>0</ID><SkillIndex>{slot}</SkillIndex><Positions />\
                 <UnitIndex>{index}</UnitIndex><ConstructionIndex>-1</ConstructionIndex>"
            ),
        ));
    }
    for (at, level) in &deployment.delivered {
        let unit = &side.units[*at];
        prepare(&mut actions, unit, *level);
        train(&mut actions, side, deployment, *at);
        // Where the board landed the squad is the game's; the move only
        // needs where it goes.
        move_unit(&mut actions, unit, Position { x: 0, y: 0 }, sign);
    }
    for at in &deployment.redeployed {
        let unit = &side.units[*at];
        restore_travelling(&mut actions, unit, sign);
    }
    for at in &deployment.settled {
        let unit = &side.units[*at];
        if (unit.record_position.unwrap_or(unit.position) != unit.position
            || unit.record_rotated.unwrap_or(unit.rotated) != unit.rotated)
            && !deployment.redeployed.contains(at)
        {
            restore_position(
                &mut actions,
                unit,
                unit.record_position.unwrap_or(unit.position),
                unit.record_rotated.unwrap_or(unit.rotated),
                sign,
                unit.travelling,
            );
        }
    }
    // The replay seats blue first, and each side's main deployment area is
    // its territory's region 1 for blue and 4 for red.
    let (room, main_region) = if sign == 1 { (0, 1) } else { (1, 4) };
    for at in &deployment.joined {
        let unit = &side.units[*at];
        let level = unit.level.unwrap_or(1);
        // A replay plays a match action as the test command that carries it,
        // as the Training Ground performs one.
        actions.push((
            "PAD_TestCommand",
            format!(
                "<Command xsi:type=\"MAD_AddUnit\"><Time>0</Time><LocalTime>0</LocalTime>\
                 <PIDX>{room}</PIDX><UID>{}</UID><Level>Level{level}</Level><UIDX>{}</UIDX>\
                 <IsFixedPosition>false</IsFixedPosition><Position><x>0</x><y>0</y></Position>\
                 <IsRotate>false</IsRotate><SellSupply>-1</SellSupply>\
                 <RegionID>{main_region}</RegionID></Command>",
                unit_type(unit),
                if deployment.allocated {
                    -1
                } else {
                    index(unit)
                },
            ),
        ));
        prepare(&mut actions, unit, level);
        train(&mut actions, side, deployment, *at);
        move_unit(&mut actions, unit, Position { x: 0, y: 0 }, sign);
    }
    for skill in &side.energy_tower_skills {
        actions.push((
            "PAD_ActiveEnergyTowerSkill",
            format!("<SkillID>{skill}</SkillID>"),
        ));
    }
    for (slot, skill) in side.battle_skills.iter().enumerate() {
        let mut fields = format!("<ID>0</ID><SkillIndex>{slot}</SkillIndex><Positions>");
        for position in &skill.positions {
            let _ = write!(
                fields,
                "<MapVector><x>{}</x><y>{}</y></MapVector>",
                sign * position.x,
                sign * position.y
            );
        }
        fields.push_str(
            "</Positions><UnitIndex>-1</UnitIndex><ConstructionIndex>-1</ConstructionIndex>",
        );
        actions.push(("PAD_ReleaseCommanderSkill", fields));
    }
    if actions.is_empty() {
        xml.push_str("<actionRecords />");
        return;
    }
    // A side that records decisions ends its deployment by recording that it
    // did; without it the replay waits on the side for good.
    actions.push(("PAD_FinishDeploy", String::new()));
    xml.push_str("<actionRecords>");
    for (time, (kind, fields)) in actions.iter().enumerate() {
        let _ = write!(
            xml,
            "<MatchActionData xsi:type=\"{kind}\"><Time>{}</Time><LocalTime>0</LocalTime>\
             {fields}</MatchActionData>",
            time + 1
        );
    }
    xml.push_str("</actionRecords>");
}

/// Restores a newly created unit's full experience bar. Snapshot loading
/// ages its formations on later round entry, so it cannot hold a joining
/// unit without changing the unit's source. Training restores the bar after
/// creation, without changing that source or touching the fight's skills.
fn train(actions: &mut Vec<(&str, String)>, side: &SidePlan, deployment: &Deployment, at: usize) {
    let Some(offset) = deployment.trained.iter().position(|trained| *trained == at) else {
        return;
    };
    let slot = side.battle_skills.len()
        + side.standing_shields.len()
        + side.standing_oil.len()
        + deployment.recovered.len()
        + offset;
    actions.push((
        "PAD_ReleaseCommanderSkill",
        format!(
            "<ID>0</ID><SkillIndex>{slot}</SkillIndex><Positions />\
             <UnitIndex>{}</UnitIndex><ConstructionIndex>-1</ConstructionIndex>",
            index(&side.units[at]),
        ),
    ));
}

/// `MAP_MoveUnit.Perform` with `IsUndo` restores travelling membership from
/// `superDeployRecord`. The refresh requires crossing a region boundary, so
/// a same-region restoration first visits the opposite flank. Both moves
/// retain the snapshot's actual preparation position.
fn restore_travelling(actions: &mut Vec<(&str, String)>, unit: &Placement, sign: i32) {
    let mut from = unit.record_position.unwrap_or(unit.position);
    let mut from_rotated = unit.record_rotated.unwrap_or(unit.rotated);
    if crate::Region::of(from) == crate::Region::of(unit.position) {
        let mut intermediate = unit.clone();
        intermediate.position = redeployed_from(unit.position);
        restore_position(actions, &intermediate, from, from_rotated, sign, false);
        from = intermediate.position;
        from_rotated = intermediate.rotated;
    }
    restore_position(actions, unit, from, from_rotated, sign, true);
}

fn restore_position(
    actions: &mut Vec<(&str, String)>,
    unit: &Placement,
    from: Position,
    from_rotated: bool,
    sign: i32,
    travelling: bool,
) {
    let fields = move_fields(unit, from, from_rotated, sign, travelling);
    let room = i32::from(sign < 0);
    actions.push((
        "PAD_TestCommand",
        format!(
            "<Command xsi:type=\"MAD_MoveUnit\"><Time>0</Time><LocalTime>0</LocalTime>\
             <PIDX>{room}</PIDX><IsForce>true</IsForce><IsUndo>true</IsUndo>\
             {fields}</Command>"
        ),
    ));
}

/// Upgrades a unit that arrived at `from_level` to its layout level and fits
/// its equipment.
fn prepare(actions: &mut Vec<(&str, String)>, unit: &Placement, from_level: i32) {
    for _ in from_level..unit.level.unwrap_or(1) {
        actions.push((
            "PAD_UpgradeUnit",
            format!("<UIDX>{}</UIDX><UID>0</UID>", index(unit)),
        ));
    }
    for item in &unit.equipment {
        actions.push((
            "PAD_UseEquipment",
            format!(
                "<EquipmentID>{item}</EquipmentID><UnitIndex>{}</UnitIndex>",
                index(unit)
            ),
        ));
    }
}

/// Where a legacy unit the round sends travelling opens it: the same place
/// on the other flank, from which the move onto its own makes it travel, as a
/// Deployment Module's move across did in the match.
fn redeployed_from(position: Position) -> Position {
    Position {
        x: -position.x,
        y: position.y,
    }
}

/// Moves a unit from `from` to its layout position and facing.
fn move_unit(actions: &mut Vec<(&str, String)>, unit: &Placement, from: Position, sign: i32) {
    actions.push(("PAD_MoveUnit", move_fields(unit, from, false, sign, false)));
}

fn move_fields(
    unit: &Placement,
    from: Position,
    from_rotated: bool,
    sign: i32,
    travelling: bool,
) -> String {
    format!(
        "<moveUnitDatas><MoveUnitData><unitID>{}</unitID><unitIndex>{}</unitIndex>\
             <position><x>{}</x><y>{}</y></position><isRotate>{}</isRotate>\
             <positionRecord><x>{}</x><y>{}</y></positionRecord><rotateRecord>{from_rotated}</rotateRecord>\
             <superDeployRecord>{travelling}</superDeployRecord></MoveUnitData></moveUnitDatas>",
        unit_type(unit),
        index(unit),
        sign * unit.position.x,
        sign * unit.position.y,
        unit.rotated,
        sign * from.x,
        sign * from.y,
    )
}

const LIBRARY: &str = "GRCore, Version=0.0.0.0, Culture=neutral, PublicKeyToken=null";
const PLAYER_DATA: &str = "GameRiver.Replay+PlayerData";

/// The `BinaryFormatter` stream of one `GameRiver.Replay` holding `xml`, with
/// the two players the record names.
pub(crate) fn binary_formatter(battle_id: &str, version: i32, map_id: i32, xml: &[u8]) -> Vec<u8> {
    let list = format!("System.Collections.Generic.List`1[[{PLAYER_DATA}, {LIBRARY}]]");
    let mut out = Nrbf::default();
    // SerializationHeaderRecord: root object 1, header -1, format 1.0.
    out.byte(0x00).i32(1).i32(-1).i32(1).i32(0);
    // BinaryLibrary 2.
    out.byte(0x0c).i32(2).string(LIBRARY);
    // ClassWithMembersAndTypes 1: GameRiver.Replay.
    out.byte(0x05).i32(1).string("GameRiver.Replay").i32(7);
    for member in [
        "battleID",
        "version",
        "seat",
        "mapID",
        "playerDatas",
        "realBattleRecordData",
        "<CreateTime>k__BackingField",
    ] {
        out.string(member);
    }
    // String, Int32 x3, SystemClass, String, DateTime.
    out.bytes(&[1, 0, 0, 0, 3, 1, 0, 8, 8, 8])
        .string(&list)
        .byte(0x0d)
        .i32(2);
    out.byte(0x06).i32(3).string(battle_id);
    out.i32(version).i32(0).i32(map_id);
    out.byte(0x09).i32(4);
    out.byte(0x06).i32(5).length(xml.len()).bytes(xml);
    out.bytes(&0_u64.to_le_bytes());
    // SystemClassWithMembersAndTypes 4: the player list.
    out.byte(0x04).i32(4).string(&list).i32(3);
    out.string("_items").string("_size").string("_version");
    out.bytes(&[4, 0, 0])
        .string(&format!("{PLAYER_DATA}[]"))
        .i32(2)
        .bytes(&[8, 8]);
    out.byte(0x09).i32(6).i32(2).i32(2);
    // BinaryArray 6: single-dimensional, length 4, of PlayerData.
    out.byte(0x07)
        .i32(6)
        .byte(0)
        .i32(1)
        .i32(4)
        .byte(4)
        .string(PLAYER_DATA)
        .i32(2);
    out.byte(0x09).i32(7).byte(0x09).i32(8).byte(0x0d).byte(2);
    // ClassWithMembersAndTypes 7 and ClassWithId 8: the two players.
    out.byte(0x05).i32(7).string(PLAYER_DATA).i32(2);
    out.string("id").string("name").bytes(&[0, 1, 0x10]).i32(2);
    out.bytes(&1_u64.to_le_bytes())
        .byte(0x06)
        .i32(9)
        .string("blue");
    out.byte(0x01).i32(8).i32(7);
    out.bytes(&2_u64.to_le_bytes())
        .byte(0x06)
        .i32(10)
        .string("red");
    out.byte(0x0b);
    out.0
}

#[derive(Default)]
struct Nrbf(Vec<u8>);

impl Nrbf {
    fn byte(&mut self, value: u8) -> &mut Self {
        self.0.push(value);
        self
    }

    fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.0.extend_from_slice(value);
        self
    }

    fn i32(&mut self, value: i32) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    /// A length as `BinaryFormatter` prefixes strings with: seven bits a byte,
    /// low first, the high bit marking that another byte follows.
    fn length(&mut self, mut value: usize) -> &mut Self {
        loop {
            let low = u8::try_from(value & 0x7f).expect("seven bits fit a byte");
            value >>= 7;
            if value == 0 {
                return self.byte(low);
            }
            self.byte(low | 0x80);
        }
    }

    fn string(&mut self, value: &str) -> &mut Self {
        self.length(value.len()).bytes(value.as_bytes())
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use crate::compile::compile;
    use serde_json::json;

    fn plan(layout: &serde_json::Value) -> Plan {
        let plan = compile(layout).unwrap();
        if let Ok(replay) = layout_replay(
            &plan,
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        ) {
            let restored = read(&replay, plan.round).unwrap();
            let restored = crate::compile_layout(restored).unwrap();
            assert_eq!(
                layout_replay(
                    &restored,
                    crate::CompiledCatalog::test_mechabellum().build.as_str()
                )
                .unwrap(),
                replay
            );
        }
        plan
    }

    #[test]
    fn legacy_record_position_survives_projection_and_replay() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let value = json!({
            "kind": "layout", "seed": 4242, "round": 7,
            "sides": {
                "south": {"team": "blue", "units": [{"name": "marksman", "index": 0,
                    "position": {"x": 100, "y": -100},
                    "recordPosition": {"x": -100, "y": -100}}]},
                "north": {"team": "red", "units": [{"name": "arclight", "index": 0,
                    "position": {"x": 0, "y": -100}}]}
            }
        });
        let compiled = plan(&value);
        assert_eq!(
            compiled.blue.units[0].record_position,
            Some(Position { x: -100, y: -100 })
        );
        let replay = layout_replay(
            &compiled,
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let xml = embedded_xml(&replay);
        assert!(xml.contains("<Position><x>-100</x><y>-100</y></Position>"));
        assert!(xml.contains("<position><x>100</x><y>-100</y></position>"));
        assert_eq!(
            read(&replay, 7).unwrap().blue().unwrap().units[0].record_position,
            Some(Position { x: -100, y: -100 })
        );
        for source in ["joined", "delivered"] {
            let mut invalid = value.clone();
            invalid["sides"]["south"]["units"][0]["source"] = source.into();
            assert!(
                compile(&invalid)
                    .unwrap_err()
                    .contains("only valid for legacy")
            );
        }
        let mut equal: crate::Layout = serde_json::from_value(value).unwrap();
        let pos = equal.blue().unwrap().units[0].position;
        equal.blue_mut().unwrap().units[0].record_position = Some(pos);
        assert!(
            equal.normalized().blue().unwrap().units[0]
                .record_position
                .is_none()
        );
    }

    #[test]
    fn historical_rotation_is_explicit_even_when_both_footprints_fit() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for slot in ["south", "north"] {
            for rotated in [false, true] {
                for travelling in [false, true] {
                    let mut value = json!({
                        "kind": "layout", "map": "forest_eye", "seed": 4242, "round": 7,
                        "sides": {
                            "south": {"team": "blue", "units": [{"name": "typhoon", "index": 0,
                                "position": {"x": 0, "y": -100}}]},
                            "north": {"team": "red", "units": [{"name": "typhoon", "index": 0,
                                "position": {"x": 0, "y": -100}}]}
                        }
                    });
                    let unit = &mut value["sides"][slot]["units"][0];
                    if travelling {
                        unit["position"] = json!({"x": 340, "y": 280});
                        unit["travelling"] = json!(true);
                    }
                    unit["rotated"] = json!(rotated);
                    // The center fits both orientations; position alone cannot
                    // recover which member grid the round opened with.
                    unit["recordRotated"] = json!(!rotated);
                    let compiled = plan(&value);
                    // Pure layout on multi-scenario `forest_eye` (1011/1012) refuses
                    // without explicit scenario context instead of guessing.
                    let ambiguous_err = layout_replay(
                        &compiled,
                        crate::CompiledCatalog::test_mechabellum().build.as_str(),
                    )
                    .unwrap_err();
                    assert!(
                        ambiguous_err.contains("multiple native scenario MapIDs"),
                        "{ambiguous_err}"
                    );
                    let ctx = LayoutReplayContext {
                        map_id: Some(1012),
                        ..LayoutReplayContext::default()
                    };
                    let replay = layout_replay_with_context(
                        &compiled,
                        crate::CompiledCatalog::test_mechabellum().build.as_str(),
                        &ctx,
                    )
                    .unwrap();
                    let xml = embedded_xml(&replay);
                    assert!(xml.contains(&format!("<rotateRecord>{}</rotateRecord>", !rotated)));
                    {
                        let (restored, restored_ctx) = read_with_context(&replay, 7).unwrap();
                        assert_eq!(restored_ctx.map_id, Some(1012));
                        let expected: crate::Layout =
                            serde_json::from_value(value.clone()).unwrap();
                        assert_eq!(restored.normalized(), expected.normalized());
                    }
                    for source in ["joined", "delivered"] {
                        let mut invalid = value.clone();
                        invalid["sides"][slot]["units"][0]["source"] = json!(source);
                        assert!(
                            compile(&invalid)
                                .unwrap_err()
                                .contains("recordRotated is only valid for legacy")
                        );
                    }
                    value["sides"][slot]["units"][0]["recordRotated"] = json!(rotated);
                    let redundant: crate::Layout = serde_json::from_value(value).unwrap();
                    let normalized = serde_json::to_value(redundant.normalized()).unwrap();
                    assert!(
                        normalized["sides"][slot]["units"][0]
                            .get("recordRotated")
                            .is_none()
                    );
                }
            }
        }
    }

    #[test]
    fn record_rotation_defaults_to_current_rotation_without_guessing() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut value = json!({
            "kind": "layout", "map": "forest_eye", "seed": 4242, "round": 9,
            "sides": {
                "south": {"team": "blue", "units": [{"name": "arclight", "index": 0,
                    "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"name": "sledgehammer", "index": 22,
                    "position": {"x": 90, "y": -35}, "rotated": true,
                    "recordPosition": {"x": -350, "y": 285}}]}
            }
        });
        assert!(
            compile(&value)
                .unwrap_err()
                .contains("recordPosition/recordRotated")
        );
        value["sides"]["north"]["units"][0]["recordRotated"] = json!(false);
        let compiled = plan(&value);
        let ctx = LayoutReplayContext {
            map_id: Some(1012),
            ..LayoutReplayContext::default()
        };
        let replay = layout_replay_with_context(
            &compiled,
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
            &ctx,
        )
        .unwrap();
        let expected: crate::Layout = serde_json::from_value(value).unwrap();
        assert_eq!(
            read(&replay, 9).unwrap().normalized(),
            expected.normalized()
        );
    }

    #[test]
    fn extraction_refuses_placeholder_rounds_and_noncanonical_native_fields() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut layout = rhino_mirror();
        layout["round"] = json!(3);
        let replay = layout_replay(
            &plan(&layout),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let selected = crate::record::select_round(&replay, None).unwrap();
        assert_eq!(selected.round, 3);
        assert!(selected.synthetic);
        assert!(
            read(&replay, 2)
                .unwrap_err()
                .contains("no available round 2")
        );
        let xml = embedded_xml(&replay).replace("<FightTime>120", "<FightTime>119");
        let altered = binary_formatter(
            BATTLE_ID,
            build_number(crate::CompiledCatalog::test_mechabellum().build.as_str()).unwrap(),
            crate::CompiledCatalog::test_mechabellum().default_map_id(),
            xml.as_bytes(),
        );
        assert!(
            read(&altered, 3)
                .unwrap_err()
                .contains("not a canonical layout replay")
        );
    }

    fn rhino_mirror() -> serde_json::Value {
        json!({
            "kind": "layout",
            "seed": 4242,
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"name": "rhino", "index": 0, "position": {"x": 5, "y": -95}, "source": "joined"}]},
                "north": {"team": "red", "units": [{"name": "rhino", "index": 0, "position": {"x": 5, "y": -95}, "source": "joined"}]}
            }
        })
    }

    fn embedded_xml(replay: &[u8]) -> &str {
        crate::record::embedded_xml(replay).unwrap()
    }

    #[test]
    fn a_first_round_legacy_snapshot_already_has_native_age() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for (round, expected) in [(1, 1), (2, 0)] {
            let mut layout = rhino_mirror();
            layout["round"] = round.into();
            for slot in ["south", "north"] {
                layout["sides"][slot]["units"][0]["source"] = "legacy".into();
            }
            let replay = layout_replay(
                &plan(&layout),
                crate::CompiledCatalog::test_mechabellum().build.as_str(),
            )
            .unwrap();
            let xml = embedded_xml(&replay);
            let units = xml.split("<NewUnitData>").skip(1).collect::<Vec<_>>();
            assert_eq!(units.len(), 2);
            for unit in units {
                let unit = unit.split("</NewUnitData>").next().unwrap();
                assert!(unit.contains(&format!("<RoundCount>{expected}</RoundCount>")));
            }
        }
    }

    #[test]
    fn the_record_string_is_prefixed_by_its_byte_length() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let replay = layout_replay(
            &plan(&rhino_mirror()),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let start = replay
            .windows(3)
            .position(|window| window == b"\xef\xbb\xbf")
            .unwrap();
        let end = replay
            .windows(15)
            .position(|window| window == b"</BattleRecord>")
            .unwrap()
            + 15;
        let mut prefix = Nrbf::default();
        prefix.length(end - start);
        assert_eq!(&replay[start - prefix.0.len()..start], prefix.0.as_slice());
        assert_eq!(replay.last(), Some(&0x0b));
    }

    #[test]
    fn red_is_written_in_the_board_frame() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let replay = layout_replay(
            &plan(&rhino_mirror()),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let xml = embedded_xml(&replay);
        // Each Rhino joins during the round, at the index the allocator hands
        // it, and is moved into place.
        assert_eq!(
            xml.matches("<UID>5</UID><Level>Level1</Level><UIDX>-1</UIDX>")
                .count(),
            2
        );
        assert!(xml.contains("<position><x>5</x><y>-95</y></position>"));
        assert!(xml.contains("<position><x>-5</x><y>95</y></position>"));
        assert!(xml.contains("<SystemSeed>4242</SystemSeed>"));
        let default_map = crate::CompiledCatalog::test_mechabellum().default_map_id();
        assert!(xml.contains(&format!("<MapID>{default_map}</MapID>")));
        let build = crate::CompiledCatalog::test_mechabellum()
            .build
            .as_str()
            .rsplit('.')
            .next()
            .unwrap();
        assert!(xml.contains(&format!("<Version>{build}</Version>")));
    }

    #[test]
    fn what_is_not_measured_is_refused_by_name() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut layout = rhino_mirror();
        layout["round"] = json!(3);
        layout["sides"]["south"]["units"] = json!([{
            "name": "marksman", "index": 0, "travelling": true, "exp": "100/650",
            "position": {"x": -330, "y": 100}, "source": "joined",
        }]);
        let error = layout_replay(
            &plan(&layout),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap_err();
        assert!(
            error.contains("side blue unit marksman at (-330, 100) exp"),
            "{error}"
        );
    }

    #[test]
    fn a_clipped_grid_reads_back_through_the_replay_reader() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let rows = vec![
            240, 1020, 2046, 2046, 4095, 4095, 1023, 511, 254, 126, 60, 48,
        ];
        let chunks = grid_chunks(&rows);
        let mut info = vec![i32::try_from(chunks.len()).unwrap()];
        info.extend(&chunks);
        assert_eq!(
            crate::grbr::decode_grbr_grid_groups(&info).unwrap(),
            vec![rows]
        );
        assert_eq!(
            crate::grbr::decode_grbr_byte_mask(byte_mask(&[true, false, true])).unwrap(),
            vec![true, false, true]
        );
    }

    #[test]
    fn a_squad_an_officer_delivers_is_a_unit_of_the_layout() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let marksman_spec = catalog.names.officers.id("marksman_specialist").unwrap();
        let legacy = json!({"name": "marksman", "index": 0, "position": {"x": 0, "y": -50}, "source": "legacy"});
        let layout = |units: serde_json::Value| {
            json!({
                "kind": "layout",
                "seed": 4242,
                "round": 2,
                "sides": {
                    "south": {"team": "blue", "units": units},
                    "north": {"team": "red", "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -50}, "source": "joined"}]}
                }
            })
        };
        let ctx_with = |recovered: Vec<i32>| LayoutReplayContext {
            map_id: None,
            blue: LayoutReplaySideContext {
                extra_officers: vec![marksman_spec],
                recovered,
            },
            red: LayoutReplaySideContext::default(),
        };
        // A squad the context lists as recovered: the round's first decision
        // recovers it from a Field Recovery slot, the panel's last.
        let lone = layout(json!([legacy.clone()]));
        let replay =
            layout_replay_with_context(&plan(&lone), &catalog.build, &ctx_with(vec![1])).unwrap();
        let xml = embedded_xml(&replay);
        assert!(xml.contains("<index>0</index><id>900001</id>"), "{xml}");
        assert!(xml.contains("<SkillIndex>0</SkillIndex><Positions /><UnitIndex>1</UnitIndex>"));
        let (_, restored_ctx) = read_with_context(&replay, 2).unwrap();
        assert_eq!(restored_ctx.blue.extra_officers, vec![marksman_spec]);
        assert_eq!(restored_ctx.blue.recovered, vec![1]);

        let held = layout(json!([
            legacy.clone(),
            {"name": "marksman", "index": 1, "level": 4, "position": {"x": -100, "y": -100}, "source": "delivered"},
        ]));
        // Pure layout without delivering-officer context fails closed with explicit loss.
        let pure_err = layout_replay(&plan(&held), &catalog.build).unwrap_err();
        assert!(
            pure_err.contains("pure layout omits pure-economic delivering specialists"),
            "{pure_err}"
        );
        let replay =
            layout_replay_with_context(&plan(&held), &catalog.build, &ctx_with(vec![])).unwrap();
        let xml = embedded_xml(&replay);
        // The round opens with the allocator at the squad's index, which the
        // delivery takes, and the round upgrades and moves it.
        assert!(xml.contains("<unitIndex>1</unitIndex>"));
        assert!(xml.contains("xsi:type=\"PAD_UpgradeUnit\""));
        assert!(xml.contains("<position><x>-100</x><y>-100</y></position>"));
        // A delivered unit that cannot be the officer's squad is refused, and
        // so is a delivery the layout does not state.
        let mut wrong = held.clone();
        wrong["sides"]["south"]["units"][1]["name"] = json!("arclight");
        let error = layout_replay_with_context(&plan(&wrong), &catalog.build, &ctx_with(vec![]))
            .unwrap_err();
        assert!(error.contains("level 3 marksman squad"), "{error}");
        let unstated = layout(json!([legacy]));
        let error = layout_replay_with_context(&plan(&unstated), &catalog.build, &ctx_with(vec![]))
            .unwrap_err();
        assert!(error.contains("0 delivered unit(s)"), "{error}");
    }

    #[test]
    fn round_one_units_join_through_actions_instead_of_the_snapshot() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = json!({
            "kind": "layout", "seed": 4242, "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}, "source": "joined"},
                    {"name": "marksman", "index": 1, "position": {"x": 40, "y": -100}, "source": "joined"}
                ]},
                "north": {"team": "red", "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -100}, "source": "joined"}]}
            }
        });
        let replay = layout_replay(
            &plan(&layout),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let xml = embedded_xml(&replay);
        assert!(!xml.contains("<NewUnitData>"));
        assert_eq!(xml.matches("<UIDX>-1</UIDX><IsFixedPosition>").count(), 3);
        assert!(xml.contains("</unitID><unitIndex>0</unitIndex>"));
        assert!(xml.contains("</unitID><unitIndex>1</unitIndex>"));
    }

    #[test]
    fn a_unit_that_joins_during_the_round_is_added_in_index_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let travelling = |index: i32, x: i32, y: i32| json!({"name": "marksman", "index": index, "travelling": true, "position": {"x": x, "y": y}, "source": "joined"});
        let layout = json!({
            "kind": "layout", "seed": 4242, "round": 3,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"name": "marksman", "index": 0, "position": {"x": 0, "y": -50}, "source": "legacy"},
                    travelling(1, -330, 100),
                    {"name": "marksman", "index": 2, "position": {"x": 100, "y": -60}, "source": "joined"},
                    travelling(3, 330, 100),
                ]},
                "north": {"team": "red", "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -50}, "source": "legacy"}]}
            }
        });
        let replay = layout_replay(
            &plan(&layout),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let xml = embedded_xml(&replay);
        // The legacy unit opens the round, and the allocator after it hands
        // each joining unit its index, in index order.
        assert!(xml.contains("<unitIndex>1</unitIndex>"));
        assert_eq!(xml.matches("<UIDX>-1</UIDX><IsFixedPosition>").count(), 3);
        let moved: Vec<usize> = (1..=3)
            .map(|index| {
                xml.find(&format!("</unitID><unitIndex>{index}</unitIndex>"))
                    .expect("each joining unit is moved")
            })
            .collect();
        assert!(moved.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(xml.matches("xsi:type=\"MAD_AddUnit\"").count(), 3);
        assert!(!xml.contains("PAD_BuyUnit"));
    }

    /// Units that skip an index state theirs, which leaves the allocator
    /// behind them, so an officer that delivers as the next round opens would
    /// take an index one of them stands at.
    #[test]
    fn units_that_skip_an_index_state_theirs() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let marksman_spec = catalog.names.officers.id("marksman_specialist").unwrap();
        let unit = |index: i32, x: i32| json!({"name": "marksman", "index": index, "position": {"x": x, "y": -60}, "source": "joined"});
        let layout = json!({
            "kind": "layout", "seed": 4242, "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [unit(0, 0), unit(2, 100)]},
                "north": {"team": "red", "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -50}, "source": "joined"}]}
            }
        });
        let replay = layout_replay(&plan(&layout), &catalog.build).unwrap();
        let xml = embedded_xml(&replay);
        for index in [0, 2] {
            assert!(xml.contains(&format!("<UIDX>{index}</UIDX><IsFixedPosition>")));
        }
        // Red's one unit takes the allocator's first index.
        assert!(xml.contains("<UIDX>-1</UIDX><IsFixedPosition>"));
        let ctx = LayoutReplayContext {
            blue: LayoutReplaySideContext {
                extra_officers: vec![marksman_spec],
                recovered: Vec::new(),
            },
            ..LayoutReplayContext::default()
        };
        let error = layout_replay_with_context(&plan(&layout), &catalog.build, &ctx).unwrap_err();
        assert!(
            error.contains("delivers a squad as round 2 opens"),
            "{error}"
        );
    }

    /// A legacy unit's travelling membership is restored by a native forced
    /// undo, independent of how a match made the formation movable.
    #[test]
    fn a_legacy_traveller_preserves_its_preparation_position() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |equipment: serde_json::Value| {
            json!({
                "kind": "layout", "seed": 4242, "round": 3,
                "sides": {
                    "south": {"team": "blue", "units": [
                        {"name": "wasp", "index": 0, "travelling": true, "equipments": equipment, "position": {"x": 330, "y": 285}, "source": "legacy"},
                    ]},
                    "north": {"team": "red", "units": [{"name": "arclight", "index": 0, "position": {"x": 0, "y": -50}, "source": "legacy"}]}
                }
            })
        };
        let replay = layout_replay(
            &plan(&layout(json!(["deployment_module"]))),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let xml = embedded_xml(&replay);
        assert!(xml.contains("<Position><x>330</x><y>285</y></Position>"));
        assert_eq!(xml.matches("xsi:type=\"MAD_MoveUnit\"").count(), 2);
        assert!(xml.contains(
            "<position><x>330</x><y>285</y></position><isRotate>false</isRotate>\
             <positionRecord><x>-330</x><y>285</y></positionRecord>"
        ));
        let replay = layout_replay(
            &plan(&layout(json!([]))),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap();
        let xml = embedded_xml(&replay);
        assert!(xml.contains("xsi:type=\"MAD_MoveUnit\""));
        assert!(xml.contains("<IsForce>true</IsForce><IsUndo>true</IsUndo>"));
        assert!(xml.contains("<superDeployRecord>true</superDeployRecord>"));
        assert!(!xml.contains("<id>1000001</id>"));
        for record in [Position { x: -330, y: 285 }, Position { x: 330, y: 255 }] {
            let mut explicit = layout(json!([]));
            explicit["sides"]["south"]["units"][0]["recordPosition"] =
                serde_json::to_value(record).unwrap();
            let replay = layout_replay(
                &plan(&explicit),
                crate::CompiledCatalog::test_mechabellum().build.as_str(),
            )
            .unwrap();
            assert!(embedded_xml(&replay).contains(&format!(
                "<positionRecord><x>{}</x><y>{}</y></positionRecord>",
                record.x, record.y
            )));
            assert_eq!(
                read(&replay, 3).unwrap().blue().unwrap().units[0].record_position,
                Some(record)
            );
        }
    }

    #[test]
    fn delivered_and_joined_full_bars_are_restored_after_creation_and_upgrades() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let marksman_spec = catalog.names.officers.id("marksman_specialist").unwrap();
        let layout = json!({
            "kind": "layout", "seed": 4242, "round": 2,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"name": "marksman", "index": 0, "level": 4, "exp": "2919/2919",
                     "position": {"x": -100, "y": -100}, "source": "delivered"},
                    {"name": "marksman", "index": 1, "exp": "650/650",
                     "position": {"x": 100, "y": -100}, "source": "joined"}
                ]},
                "north": {"team": "red", "units": [{"name": "arclight", "index": 0,
                         "position": {"x": 0, "y": -50}}]}
            }
        });
        let ctx = LayoutReplayContext {
            blue: LayoutReplaySideContext {
                extra_officers: vec![marksman_spec],
                recovered: Vec::new(),
            },
            ..LayoutReplayContext::default()
        };
        let replay = layout_replay_with_context(&plan(&layout), &catalog.build, &ctx).unwrap();
        let xml = embedded_xml(&replay);
        assert_eq!(xml.matches("<id>1100001</id>").count(), 2);
        assert_eq!(
            xml.matches("<id>1100001</id><isActive>false</isActive>")
                .count(),
            2
        );
        let upgrade = xml.find("xsi:type=\"PAD_UpgradeUnit\"").unwrap();
        let delivered = xml
            .find("<SkillIndex>0</SkillIndex><Positions /><UnitIndex>0</UnitIndex>")
            .unwrap();
        let add = xml.find("xsi:type=\"MAD_AddUnit\"").unwrap();
        let joined = xml
            .find("<SkillIndex>1</SkillIndex><Positions /><UnitIndex>1</UnitIndex>")
            .unwrap();
        let moved = xml
            .find("<position><x>100</x><y>-100</y></position>")
            .unwrap();
        assert!(upgrade < delivered && delivered < add && add < joined && joined < moved);
    }

    #[test]
    fn training_slots_follow_fight_and_recovery_slots() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let marksman_spec = catalog.names.officers.id("marksman_specialist").unwrap();
        let layout = json!({
            "kind": "layout", "seed": 4242, "round": 2,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"name": "marksman", "index": 1, "exp": "650/650",
                               "position": {"x": 0, "y": -100}, "source": "joined"}],
                    "tactics": [{"name": "shield_airdrop", "positions": [{"x": 0, "y": -100}]}]
                },
                "north": {"team": "red", "units": [{"name": "arclight", "index": 0,
                         "position": {"x": 0, "y": -50}}]}
            }
        });
        let ctx = LayoutReplayContext {
            blue: LayoutReplaySideContext {
                extra_officers: vec![marksman_spec],
                recovered: vec![0],
            },
            ..LayoutReplayContext::default()
        };
        let replay = layout_replay_with_context(&plan(&layout), &catalog.build, &ctx).unwrap();
        let xml = embedded_xml(&replay);
        assert!(xml.contains("<index>1</index><id>900001</id>"));
        assert!(xml.contains("<index>2</index><id>1100001</id>"));
        assert!(xml.contains("<SkillIndex>1</SkillIndex><Positions /><UnitIndex>0</UnitIndex>"));
        assert!(xml.contains("<SkillIndex>2</SkillIndex><Positions /><UnitIndex>1</UnitIndex>"));
        assert!(xml.contains("<SkillIndex>0</SkillIndex><Positions><MapVector>"));
    }

    #[test]
    fn new_last_level_experience_cannot_be_restored_by_training() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut layout = rhino_mirror();
        layout["round"] = json!(3);
        layout["sides"]["south"]["units"][0]["level"] = json!(9);
        let full = crate::experience::full("rhino", 9).unwrap();
        layout["sides"]["south"]["units"][0]["exp"] = json!(format!("{full}/{full}"));
        let error = layout_replay(
            &plan(&layout),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap_err();
        assert!(error.contains("full bar below the last level"), "{error}");
    }

    #[test]
    fn a_layout_without_a_seed_is_refused() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut layout = rhino_mirror();
        layout.as_object_mut().unwrap().remove("seed");
        let error = layout_replay(
            &plan(&layout),
            crate::CompiledCatalog::test_mechabellum().build.as_str(),
        )
        .unwrap_err();
        assert!(error.contains("needs a seed"), "{error}");
    }
}
