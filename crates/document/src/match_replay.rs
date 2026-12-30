//! A match written back as the replay it converts from.
//!
//! `mechcore convert --to match` reads a replay into a match; this writes a
//! match into a replay that the same conversion reads back as that match.
//! Each of a replay's rounds holds the position a side opens the round with,
//! taken before the round's own opening, and the decisions it takes from
//! there. A match's state segment is the position after the opening, so a
//! round is written by undoing the opening: taking back what the round's
//! officers deliver, the round's income and cooldown count-down, and the
//! energy tower debt the previous round owes. Each undone position is opened
//! again with the conversion's own rule, and a position that does not open
//! onto the match's is refused rather than written.
//!
//! The random streams a replay records are where the match's seeds put them.
//! `docs/spec/document/match.md` states what the file holds.

use crate::economy::Economy;
use crate::layout::{Position, Standing};
use crate::layout_replay::{
    binary_formatter, build_number, oil_range_data, shield_range_data, write_ints,
    write_technology_rows,
};
use crate::r#match::{Action, DEFAULT_DEPLOY_TIME, SideState, SkillTarget, Turn};
use crate::opening::{Stated, StatedSide, Stream};
use crate::reinforcement::Pool;
use std::fmt::Write as _;

/// Energy tower skill `1`, whose price the next round's income repays.
const RAPID_SUPPLY_SKILL: i32 = 1;
const BATTLE_ID: &str = "battle";
/// The opening round's clock, the game's `PrepareTime`.
const PREPARE_TIME: i32 = 30;
/// The game's ticks per second, the resolution of a decision's `LocalTime`.
const TICKS_PER_SECOND: i64 = 20;

/// Writes `stated` as a replay `convert --to match` reads back in standard form.
///
/// # Errors
///
/// Returns an error when the match holds what a replay cannot record: a
/// position after its last decisions, a side without an opening or a seed, a
/// deal that does not verify, or a round whose opening cannot be undone onto a
/// position that opens back onto the match's.
pub fn match_replay(
    economy: &Economy,
    stated: &Stated,
    game_build: &str,
) -> Result<Vec<u8>, String> {
    crate::economy::require_current_build(Some(game_build))?;
    if !stated.has_opening {
        return Err("a partial match cannot reconstruct a complete native replay".into());
    }
    if !stated.ends_on_actions {
        return Err(
            "a replay records no position after its last decisions, and this match states one"
                .into(),
        );
    }
    let version = build_number(game_build)?;
    let (match_states, pools) = match_states(economy, stated)?;
    let level_four_skills = crate::reinforcement::level_four_skills()?;
    let mut xml = String::from("\u{feff}");
    xml.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<BattleRecord \
             xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" \
             xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">",
    );
    let _ = write!(
        xml,
        "<MechcoreMatch><Source>{}</Source><Reinforcements>{}</Reinforcements></MechcoreMatch><playerRecords>",
        stated.source.as_str(),
        stated.reinforce
    );
    let map = crate::CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(Some(stated.map_id)))?;
    for (id, name, side, sign) in [(1, "blue", &stated.blue, 1), (2, "red", &stated.red, -1)] {
        write_player(&mut xml, economy, &map, stated, id, name, side, sign)?;
    }
    xml.push_str("</playerRecords><matchDatas>");
    for (round, state) in match_states.iter().enumerate() {
        let offers = usize::checked_sub(round, 1)
            .and_then(|at| stated.turns.get(at))
            .and_then(|turn| turn.state.reinforce_offers.as_ref());
        let _ = write!(xml, "<MatchSnapshotData><round>{round}</round>");
        write_random(&mut xml, "randomStateData", Some(state));
        match offers {
            Some(offers) => {
                xml.push_str("<reinforceItems>");
                write_ints(&mut xml, "ArrayOfInt", &offers.dealt);
                xml.push_str("</reinforceItems>");
            }
            None => xml.push_str("<reinforceItems />"),
        }
        xml.push_str(
                "<teamRanks><int>0</int><int>1</int></teamRanks><useConstruction>false</useConstruction>",
            );
        let pool = usize::checked_sub(round, 1).and_then(|at| pools.get(at));
        write_pool(&mut xml, pool, &level_four_skills);
        xml.push_str("</MatchSnapshotData>");
    }
    let _ = write!(
        xml,
        "</matchDatas><reinforceItems /><Version>{version}</Version><Seat>0</Seat><BattleInfo>\
             <gameRules /><StartTime>0</StartTime><SystemSeed>{}</SystemSeed>\
             <BattleID>{BATTLE_ID}</BattleID><PrepareTime>30</PrepareTime><DeployTime>{}</DeployTime>\
             <FightTime>120</FightTime><MapID>{}</MapID><MaxRound>{}</MaxRound>\
             <BlueprintIncreaseSupply>0</BlueprintIncreaseSupply>\
             <EnableAdvanceTeam>true</EnableAdvanceTeam><EnableReinforcement>{reinforcements}</EnableReinforcement>\
             <EnableUnitReinforcement>{reinforcements}</EnableUnitReinforcement>\
             <EnableConstruction>true</EnableConstruction><GameMode>Normal</GameMode>\
             <MatchMode>VS_1_1</MatchMode><ScoreMode>ReduceScore</ScoreMode><HostID>0</HostID>\
             <SurviveModeDifficulty>VeryEasy</SurviveModeDifficulty></BattleInfo>\
             <CreateTime>0001-01-01T00:00:00</CreateTime></BattleRecord>",
        stated.seed,
        DEFAULT_DEPLOY_TIME,
        stated.map_id,
        stated.max_round,
        reinforcements = stated.reinforce
    );
    Ok(binary_formatter(
        BATTLE_ID,
        version,
        stated.map_id,
        xml.as_bytes(),
    ))
}

/// The match's reinforcement stream as each round opened, and the pool as
/// each round from 1 opened. Round 0 holds the seed's own state, from which
/// the opening is dealt; a round that deals offers holds the state its deal
/// starts from, and the round after it the state the deal ends on. A round
/// that deals nothing holds the one before it.
fn match_states(economy: &Economy, stated: &Stated) -> Result<(Vec<[u64; 4]>, Vec<Pool>), String> {
    let seeded = crate::opening::initialize(stated.seed)?.stream.state();
    // The streams a replay records are where the match's deal leaves them, so
    // a match whose deal does not verify has none to write.
    let deal = crate::opening::verify(economy, stated)
        .and_then(|opening| crate::reinforcement::verify(economy, stated, &opening))
        .map_err(|reason| format!("the match's deal does not verify: {reason}"))?;
    let dealt = |round: i32| deal.rounds.iter().find(|entry| entry.round == round);
    let mut recorded = vec![seeded];
    for turn in &stated.turns {
        let previous = *recorded.last().expect("round 0 is written");
        let state = dealt(turn.round).map_or_else(
            || dealt(turn.round - 1).map_or(previous, |entry| entry.after_state),
            |entry| entry.before_state,
        );
        recorded.push(state);
    }
    Ok((recorded, deal.pools))
}

/// The pool's log and the rounds excluding the level-4 commander skills, each
/// listing them in the build's order. Round 0, which has no pool, restores the
/// one the seed initializes.
fn write_pool(xml: &mut String, pool: Option<&Pool>, level_four_skills: &[i32]) {
    let (log, excluded) = pool.map_or((&[][..], &[][..]), |pool| {
        (pool.log.as_slice(), pool.excluded.as_slice())
    });
    if log.is_empty() {
        xml.push_str("<poolOPs />");
    } else {
        xml.push_str("<poolOPs>");
        for (operation, id) in log {
            let _ = write!(
                xml,
                "<ValueTupleOfInt32Int32><Item1>{operation}</Item1><Item2>{id}</Item2>\
                 </ValueTupleOfInt32Int32>"
            );
        }
        xml.push_str("</poolOPs>");
    }
    xml.push_str("<deadCount>0</deadCount>");
    if excluded.is_empty() {
        xml.push_str("<RoundExcludeReinforce />");
        return;
    }
    xml.push_str("<RoundExcludeReinforce>");
    for round in excluded {
        let _ = write!(xml, "<DictItem><Key>{round}</Key><Values>");
        for id in level_four_skills {
            let _ = write!(xml, "<Value>{id}</Value>");
        }
        xml.push_str("</Values></DictItem>");
    }
    xml.push_str("</RoundExcludeReinforce>");
}

fn write_random(xml: &mut String, tag: &str, state: Option<&[u64; 4]>) {
    let _ = write!(xml, "<{tag}>");
    match state {
        Some(words) => {
            xml.push_str("<randomStates>");
            for word in words {
                let _ = write!(xml, "<unsignedLong>{word}</unsignedLong>");
            }
            xml.push_str("</randomStates>");
        }
        None => xml.push_str("<randomStates />"),
    }
    let _ = write!(xml, "</{tag}>");
}

#[allow(clippy::too_many_arguments)]
fn write_player(
    xml: &mut String,
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    stated: &Stated,
    id: u64,
    name: &str,
    side: &StatedSide,
    sign: i32,
) -> Result<(), String> {
    let red = sign < 0;
    let seed = side
        .seed
        .ok_or_else(|| format!("{name} states no seed, and a replay records each side's"))?;
    let opening = side
        .opening
        .as_ref()
        .ok_or_else(|| format!("{name} takes no opening, and a replay records one"))?;
    let shared = economy.round_supply();
    let reactor = side
        .reactor_core
        .ok_or_else(|| format!("{name} states no round-0 reactor_core"))?;
    let display_name = side
        .name
        .as_deref()
        .unwrap_or(name)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let _ = write!(
        xml,
        "<PlayerRecord><id>{id}</id><name>{display_name}</name><seed>{seed}</seed><ad>0</ad><data>\
         <reactorCore>{reactor}</reactorCore><MaxReactorCore>{reactor}</MaxReactorCore>\
         <maxRoundSupply>{}</maxRoundSupply><firstRoundSupply>{}</firstRoundSupply>\
         <roundSupplyIncreaseValue>{}</roundSupplyIncreaseValue><team>0</team>\
         <isLeader>false</isLeader><type>Player</type><unitDatas>",
        shared.max, shared.first, shared.increase
    );
    for (unit, techs) in &side.tech_loadout {
        let _ = write!(xml, "<unitData><id>{unit}</id><techs>");
        for tech in techs {
            let _ = write!(xml, "<tech data=\"{tech}\" />");
        }
        xml.push_str("</techs><unlockedTechs /></unitData>");
    }
    xml.push_str("</unitDatas><style><unitStyles /></style><plugins /></data><playerRoundRecords>");

    // Round 0: nothing held, and the opening's one decision.
    let mut stream = Stream::seeded(seed);
    xml.push_str("<PlayerRoundRecord><round>0</round><playerData>");
    let empty = crate::transition::before_opening(reactor, side.constructions.clone());
    write_snapshot(xml, &empty, &[], sign, 0, &stream.state())?;
    let team = side
        .offers
        .get(usize::try_from(opening.choose).unwrap_or(usize::MAX))
        .map(|offer| offer.team)
        .ok_or_else(|| {
            format!(
                "{name} takes opening {}, which it is not dealt",
                opening.choose
            )
        })?;
    xml.push_str("</playerData>");
    let choose = format!("<Index>{}</Index><ID>{team}</ID>", opening.choose);
    write_records(xml, &[("PAD_ChooseAdvanceTeam", choose)], PREPARE_TIME);
    xml.push_str("</PlayerRoundRecord>");

    let mut previous: &[Action] = &[];
    let mut earlier_officers: Vec<i32> = Vec::new();
    for turn in &stated.turns {
        let state = if red {
            &turn.state.red
        } else {
            &turn.state.blue
        };
        let actions = if red {
            &turn.actions.red
        } else {
            &turn.actions.blue
        };
        stream.skip(crate::transition::player_draws(
            economy,
            &earlier_officers,
            turn.round - 1,
        ));
        let spent = spent_slots(previous);
        let snapshot = unopen(economy, state, turn.round, previous, &spent, red, stream)
            .map_err(|error| format!("round {} {name}: {error}", turn.round))?;
        let _ = write!(
            xml,
            "<PlayerRoundRecord><round>{}</round><playerData>",
            turn.round
        );
        write_snapshot(xml, &snapshot, &spent, sign, turn.round, &stream.state())?;
        xml.push_str("</playerData>");
        // The round's decisions are taken from the position it opened with,
        // deliveries and all, which is the match's.
        write_actions(
            xml,
            economy,
            map,
            state,
            turn,
            actions,
            sign,
            DEFAULT_DEPLOY_TIME,
        )?;
        xml.push_str("</PlayerRoundRecord>");
        earlier_officers.clone_from(&snapshot.officers);
        previous = actions;
    }
    xml.push_str("</playerRoundRecords></PlayerRecord>");
    Ok(())
}

/// The position a side's round opened from, before the round's own opening:
/// what `open_round` makes `state` of.
fn unopen(
    economy: &Economy,
    state: &SideState,
    round: i32,
    previous: &[Action],
    spent: &[i32],
    red: bool,
    stream: Stream,
) -> Result<SideState, String> {
    let mut snapshot = take_back_deliveries(economy, state, round, stream)?;
    undo_reset(economy, &mut snapshot, round, previous, spent);
    // The conversion's own opening has to make the match's position of it.
    let mut placement = crate::landing::placement(red);
    let mut opened = crate::transition::open_round_with_spent(
        economy,
        &snapshot,
        round,
        &mut placement,
        Some(stream),
        spent,
        &mut |_| {},
    )
    .map_err(|reason| format!("the undone position does not open: {reason:?}"))?;
    opened.reinforce_choice = state
        .reinforce_choice
        .map(|_| crate::r#match::Offers::UNANSWERED);
    if &opened != state {
        return Err("the undone position does not open onto the match's".into());
    }
    Ok(snapshot)
}

/// Takes back what the round's officers deliver as it opens: the skills they
/// add to the panel, the items they add to the inventory, the squads they
/// hand out and the units they unlock.
fn take_back_deliveries(
    economy: &Economy,
    state: &SideState,
    round: i32,
    stream: Stream,
) -> Result<SideState, String> {
    let mut snapshot = state.clone();
    let mut squads = 0;
    // The officers that draw what they hand out draw in officers' order and
    // grant order, one value each, from the side's stream as the round opens.
    let mut picker = stream;
    let mut handed_out = std::collections::VecDeque::new();
    for officer in &state.officers {
        let Some(row) = economy.officer(*officer) else {
            continue;
        };
        for grant in &row.grants {
            if grant.timing.fires_on_round(round)
                && let crate::economy::CompiledGrantPayload::RandomEquipment { pool } =
                    &grant.payload
            {
                handed_out.push_back(pool[picker.pick(0, pool.len())]);
            }
        }
    }
    for officer in &state.officers {
        let Some(row) = economy.officer(*officer) else {
            continue;
        };
        for grant in &row.grants {
            if !grant.timing.fires_on_round(round) {
                continue;
            }
            match &grant.payload {
                crate::economy::CompiledGrantPayload::Unlock { unit } => {
                    snapshot.unlocked_units.retain(|u| u != unit);
                }
                crate::economy::CompiledGrantPayload::Tactic { tactic } => {
                    let expected_cooldown = economy.cooldown(*tactic).map_or(0, |c| c.initial);
                    let slot = snapshot
                        .battle_skills
                        .iter()
                        .rposition(|slot| slot.id == *tactic && slot.cooldown == expected_cooldown)
                        .ok_or_else(|| {
                            format!(
                                "officer {officer} delivers skill {tactic}, which the panel lacks"
                            )
                        })?;
                    snapshot.battle_skills.remove(slot);
                }
                crate::economy::CompiledGrantPayload::Equipment { equipment, count } => {
                    for _ in 0..*count {
                        take_item(&mut snapshot, *equipment, *officer)?;
                    }
                }
                crate::economy::CompiledGrantPayload::RandomEquipment { .. } => {
                    // Which item the draw handed out is the side's stream's to say.
                    let item = handed_out
                        .pop_front()
                        .ok_or_else(|| format!("officer {officer} draws no item"))?;
                    take_item(&mut snapshot, item, *officer)?;
                }
                crate::economy::CompiledGrantPayload::Unit { .. } => {
                    squads += 1;
                }
            }
        }
    }
    snapshot.next_index.unit -= squads;
    let first_delivered = snapshot.next_index.unit;
    snapshot.units.retain(|entry| entry.index < first_delivered);
    Ok(snapshot)
}

fn spent_slots(actions: &[Action]) -> Vec<i32> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::ReleaseCommanderSkill { index, .. } => Some(*index),
            _ => None,
        })
        .collect()
}

/// Undoes the round's reset: a slot the previous round spent restarts as the
/// round opens and every other counts down, and the income, less what the
/// previous round's Rapid Resupply still owes, is paid.
fn undo_reset(
    economy: &Economy,
    snapshot: &mut SideState,
    round: i32,
    previous: &[Action],
    spent: &[i32],
) {
    snapshot.reinforce_choice = None;
    for slot in &mut snapshot.battle_skills {
        slot.cooldown = if spent.contains(&slot.index) || slot.cooldown == 0 {
            0
        } else {
            slot.cooldown + 1
        };
    }
    let repays = previous.iter().any(|action| {
        matches!(action, Action::ActiveEnergyTowerSkill { skill } if *skill == RAPID_SUPPLY_SKILL)
    });
    snapshot.energy_tower_skills = if repays {
        vec![RAPID_SUPPLY_SKILL]
    } else {
        Vec::new()
    };
    let debt: i32 = snapshot
        .energy_tower_skills
        .iter()
        .filter_map(|skill| economy.energy_tower_skill(*skill))
        .map(|skill| skill.owed)
        .sum();
    let worn: i32 = snapshot
        .active_units()
        .flat_map(|unit| unit.equipments.iter().copied())
        .map(|id| economy.equipment_round_supply(id))
        .sum();
    let income =
        crate::ledger::round_income(economy, round, &snapshot.officers, economy.round_supply());
    snapshot.supply -= income + worn - debt;
    snapshot.shop = crate::r#match::Allowances::default();
}

fn take_item(snapshot: &mut SideState, item: i32, officer: i32) -> Result<(), String> {
    let at = snapshot
        .equipments
        .iter()
        .rposition(|held| *held == item)
        .ok_or_else(|| {
            format!("officer {officer} delivers item {item}, which the side does not hold")
        })?;
    snapshot.equipments.remove(at);
    Ok(())
}

/// One `PlayerSnapshotData` body.
fn write_snapshot(
    xml: &mut String,
    side: &SideState,
    spent: &[i32],
    sign: i32,
    round: i32,
    stream: &[u64; 4],
) -> Result<(), String> {
    write_random(xml, "randomStateData", Some(stream));
    write_random(xml, "reinforceRandomStateData", None);
    let _ = write!(
        xml,
        "<reactorCore>{}</reactorCore><supply>{}</supply><preRoundFightResult>Win</preRoundFightResult>",
        side.reactor_core, side.supply
    );
    write_units(xml, side, sign)?;
    let _ = write!(xml, "<unitIndex>{}</unitIndex>", side.next_index.unit);
    let mut officers = side.officers.clone();
    officers.extend(
        side.blueprints
            .iter()
            .filter_map(|id| crate::catalog::chain_officer(*id)),
    );
    officers.sort_unstable();
    write_ints(xml, "officers", &officers);
    xml.push_str("<mainEffects /><lastRoundSupply>0</lastRoundSupply><reinforceShopStrengthens />");
    write_panel(xml, side, spent, sign, round);
    write_technology_rows(xml, "activeTechnologies", "UnitData", &side.techs);
    write_inventory(xml, side);
    xml.push_str("<shop>");
    write_ints(xml, "unlockedUnits", &side.unlocked_units);
    xml.push_str(
        "<lockedUnits /><randomStateData><randomStates /></randomStateData><BuyCount>0</BuyCount>\
         <MaxUnlockCount>0</MaxUnlockCount><UnlockCount>0</UnlockCount>\
         <DiscountBalance>0</DiscountBalance><MaxUnitCount>0</MaxUnitCount></shop>",
    );
    write_contraptions(xml, side, sign)?;
    write_ints(xml, "bluepints", &side.blueprints);
    xml.push_str("<researchQueue />");
    write_ints(xml, "energyTowerSkills", &side.energy_tower_skills);
    let levels = crate::territory::native_tower_levels(sign < 0, &side.tower_strengthen_levels)?;
    write_ints(xml, "towerStrengthenLevels", &levels);
    write_constructions(xml, side, sign)?;
    xml.push_str(
        "<asynReinforcePools /><asynReinforcePoolOPs /><IsSpecialSupply>false</IsSpecialSupply>",
    );
    Ok(())
}

fn write_units(xml: &mut String, side: &SideState, sign: i32) -> Result<(), String> {
    if side.active_units().next().is_none() {
        xml.push_str("<units />");
        return Ok(());
    }
    xml.push_str("<units>");
    for unit in side.active_units() {
        let position = unit
            .position
            .ok_or_else(|| format!("formation {} has no position", unit.index))?;
        let equipment = &unit.equipments;
        let type_id = crate::catalog::unit_id_from_type(&unit.type_name)
            .ok_or_else(|| format!("unit type {:?} has no ID", unit.type_name))?;
        let _ = write!(
            xml,
            "<NewUnitData><id>{type_id}</id><Index>{}</Index><RoundCount>0</RoundCount>\
             <Durability>0</Durability><Exp>{}</Exp><Level>{}</Level><Position>{}</Position>\
             <EquipmentID>0</EquipmentID><IsRotate>{}</IsRotate><SellSupply>{}</SellSupply>",
            unit.index,
            unit.exp.map_or(0, |exp| exp.current),
            unit.level.unwrap_or(1) - 1,
            board(position, sign),
            unit.rotated.unwrap_or(false),
            unit.value.unwrap_or(0),
        );
        if equipment.is_empty() {
            xml.push_str("<equipments />");
        } else {
            xml.push_str("<equipments>");
            for item in equipment {
                let _ = write!(xml, "<equipment data=\"{item}\" />");
            }
            xml.push_str("</equipments>");
        }
        xml.push_str("</NewUnitData>");
    }
    xml.push_str("</units>");
    Ok(())
}

/// The inventory: every item the side owns, the fitted ones among them.
fn write_inventory(xml: &mut String, side: &SideState) {
    let mut items: Vec<i32> = side
        .active_units()
        .flat_map(|unit| unit.equipments.iter().copied())
        .chain(side.equipments.iter().copied())
        .collect();
    if items.is_empty() {
        xml.push_str("<equipmentDatas />");
        return;
    }
    items.sort_unstable();
    xml.push_str("<equipmentDatas>");
    for id in items {
        let _ = write!(
            xml,
            "<EquipmentData><id>{id}</id><durability>-1</durability></EquipmentData>"
        );
    }
    xml.push_str("</equipmentDatas>");
}

fn write_contraptions(xml: &mut String, side: &SideState, sign: i32) -> Result<(), String> {
    if side.contraptions.is_empty() {
        xml.push_str("<contraptions />");
    } else {
        xml.push_str("<contraptions>");
        for contraption in &side.contraptions {
            let id = native_id(crate::catalog::resolve_contraption_type(
                &contraption.type_name,
            ))
            .ok_or_else(|| format!("contraption type {:?} has no ID", contraption.type_name))?;
            let _ = write!(
                xml,
                "<ContraptionData><index>{}</index><id>{id}</id><position>{}</position>\
                 </ContraptionData>",
                contraption.index,
                board(contraption.position, sign)
            );
        }
        xml.push_str("</contraptions>");
    }
    let _ = write!(
        xml,
        "<contraptionIndex>{}</contraptionIndex>",
        side.next_index.contraption
    );
    Ok(())
}

/// Constructions, each with the one durability entry per segment the game
/// records: five for a wall, one for anything else.
fn write_constructions(xml: &mut String, side: &SideState, sign: i32) -> Result<(), String> {
    if side.constructions.is_empty() {
        xml.push_str("<constructionSnapshotDatas />");
    } else {
        xml.push_str("<constructionSnapshotDatas>");
        for construction in &side.constructions {
            let id = native_id(crate::catalog::resolve_construction_type(
                &construction.type_name,
            ))
            .ok_or_else(|| format!("construction type {:?} has no ID", construction.type_name))?;
            let segments = if id == DEFENSIVE_WALL { 5 } else { 1 };
            xml.push_str("<ConstructionSnapshotData><durability>");
            for _ in 0..segments {
                xml.push_str("<int>-1</int>");
            }
            let _ = write!(
                xml,
                "</durability><Index>{}</Index><ID>{id}</ID><Position>{}</Position>\
                 </ConstructionSnapshotData>",
                construction.index,
                board(construction.position, sign)
            );
        }
        xml.push_str("</constructionSnapshotDatas>");
    }
    let next = side
        .constructions
        .iter()
        .map(|construction| construction.index + 1)
        .max()
        .unwrap_or(0);
    let _ = write!(xml, "<constructionIndex>{next}</constructionIndex>");
    Ok(())
}

/// A side-local position in the board's frame, as the record spells one.
fn board(position: Position, sign: i32) -> String {
    format!("<x>{}</x><y>{}</y>", sign * position.x, sign * position.y)
}

const DEFENSIVE_WALL: i32 = 1;

fn native_id(spec: Option<crate::catalog::FormationSpec>) -> Option<i32> {
    use crate::catalog::NativeFormation;
    match spec?.native {
        NativeFormation::Unit(id)
        | NativeFormation::Construction(id)
        | NativeFormation::Contraption(id) => Some(id),
    }
}

/// The panel, each slot with the objects its earlier releases left standing
/// in its `rangeItems`.
fn write_panel(xml: &mut String, side: &SideState, spent: &[i32], sign: i32, round: i32) {
    if side.battle_skills.is_empty() {
        xml.push_str("<commanderSkills />");
        return;
    }
    xml.push_str("<commanderSkills>");
    for slot in &side.battle_skills {
        let _ = write!(
            xml,
            "<CommanderSkillData><index>{}</index><id>{}</id><isActive>{}</isActive>\
             <coolingRound>{}</coolingRound><getRound>{round}</getRound>",
            slot.index,
            slot.id,
            spent.contains(&slot.index),
            slot.cooldown
        );
        if slot.standing.is_empty() {
            xml.push_str("<rangeItems />");
        } else {
            xml.push_str("<rangeItems>");
            for standing in &slot.standing {
                xml.push_str(&match standing {
                    Standing::Shield { position } => shield_range_data(*position, sign),
                    Standing::Oil(area) => {
                        let (count, grid_size_y) =
                            crate::CompiledCatalog::with_current(|catalog| {
                                catalog
                                    .battle_skill_type_from_id(slot.id)
                                    .and_then(|slug| catalog.oil_power_spec(slug).ok().flatten())
                                    .map_or((7, 12), |spec| (spec.count, spec.grid_size_y))
                            });
                        oil_range_data(area, count, grid_size_y, sign)
                    }
                });
            }
            xml.push_str("</rangeItems>");
        }
        xml.push_str("</CommanderSkillData>");
    }
    xml.push_str("</commanderSkills>");
}

/// A round's decisions as the replay records them, each side ending its
/// deployment. An explicitly placed purchase expands into a default purchase
/// and an immediate move; all match decisions retain their relative order.
#[allow(clippy::too_many_arguments)]
fn write_actions(
    xml: &mut String,
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    opened: &SideState,
    turn: &Turn,
    actions: &[Action],
    sign: i32,
    deploy_time: i32,
) -> Result<(), String> {
    let red = sign < 0;
    let offers = turn.state.reinforce_offers.as_ref();
    let actions = native_actions(economy, map, opened, actions, offers, red)?;
    let mut records: Vec<(&str, String)> = Vec::new();
    // Each decision is stepped as conversion steps it, which is what names
    // the formation a purchase creates and the type a move carries. A match
    // holds only decisions the board allows in its order, so each is recorded
    // where it stands.
    let mut position = opened.clone();
    for action in &actions {
        let moved = match action {
            Action::MoveUnit { index, .. } => position
                .active_units()
                .find(|entry| entry.index == *index)
                .and_then(|entry| crate::catalog::unit_id_from_type(&entry.type_name))
                .unwrap_or(0),
            _ => 0,
        };
        let context = Context {
            moved,
            offers,
            sign,
        };
        crate::transition::check_place_on_map(map, red, &position, action).map_err(|reason| {
            format!(
                "round {} decision {action:?} is not one the board allows: {reason:?}",
                turn.round
            )
        })?;
        records.extend(
            action_records(action, &context)
                .map_err(|error| format!("round {}: {error}", turn.round))?,
        );
        position = crate::transition::step_placing_on_map(
            economy,
            map,
            red,
            &position,
            action,
            offers,
            &mut crate::landing::placement_on_map(map.clone(), red),
        )
        .map_err(|reason| {
            format!(
                "round {} decision {action:?} does not step: {reason:?}",
                turn.round
            )
        })?;
    }
    if !matches!(actions.last(), Some(Action::Concede)) {
        records.push(("PAD_FinishDeploy", String::new()));
    }
    write_records(xml, &records, deploy_time);
    Ok(())
}

/// Expand explicit purchase placement without rescheduling match decisions.
fn native_actions(
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    opened: &SideState,
    actions: &[Action],
    offers: Option<&crate::r#match::Offers>,
    red: bool,
) -> Result<Vec<Action>, String> {
    let mut native = NativeDeployment {
        economy,
        map,
        position: opened.clone(),
        actions: Vec::new(),
        offers,
        red,
    };
    for action in actions {
        match action {
            Action::BuyUnit {
                unit,
                position,
                rotated,
            } => {
                let type_name = crate::catalog::unit_type_from_id(*unit)
                    .ok_or("unknown purchase unit")?
                    .0;
                let landing =
                    crate::landing::landing_on_map(map, &native.position, &type_name, red)
                        .ok_or("native purchase has no default landing")?;
                let index = native.position.next_index.unit;
                native.push(Action::BuyUnit {
                    unit: *unit,
                    position: Some(landing),
                    rotated: false,
                })?;
                if let Some(position) = position {
                    if *position != landing || *rotated {
                        native.push(Action::MoveUnit {
                            index,
                            position: *position,
                            rotated: *rotated,
                        })?;
                    }
                } else if *rotated {
                    return Err("a default purchase cannot be rotated".into());
                }
            }
            _ => native.push(action.clone())?,
        }
    }
    Ok(native.actions)
}

struct NativeDeployment<'a> {
    economy: &'a Economy,
    map: &'a crate::territory::Standard1v1Map,
    position: SideState,
    actions: Vec<Action>,
    offers: Option<&'a crate::r#match::Offers>,
    red: bool,
}

impl NativeDeployment<'_> {
    fn push(&mut self, action: Action) -> Result<(), String> {
        crate::transition::check_operation(&self.position, &action)
            .map_err(|error| format!("native {action:?}: {error}"))?;
        self.position = crate::transition::deployed_on_map(
            self.economy,
            self.map,
            &self.position,
            std::slice::from_ref(&action),
            self.red,
            self.offers,
        )
        .map_err(|error| format!("native {action:?}: {error}"))?;
        self.actions.push(action);
        Ok(())
    }
}

/// Writes a round's records on the clock a player would have taken them on.
///
/// The game stamps each decision with `LocalTime`, the seconds since the round
/// opened, in steps of its 0.05-second tick, and leaves `Time` at zero. A match
/// keeps only the order, so the records are placed two seconds apart, as a
/// player takes them, and closer when that would run past the round's clock.
fn write_records(xml: &mut String, records: &[(&str, String)], clock: i32) {
    let ticks = i64::from(clock) * TICKS_PER_SECOND;
    let count = i64::try_from(records.len()).unwrap_or(i64::MAX);
    let step = (2 * TICKS_PER_SECOND)
        .min(ticks / count.saturating_add(1))
        .max(1);
    xml.push_str("<actionRecords>");
    for (at, (kind, fields)) in (1..).zip(records) {
        let tick = step * at;
        let seconds = tick / TICKS_PER_SECOND;
        let hundredths = tick % TICKS_PER_SECOND * (100 / TICKS_PER_SECOND);
        let local = match hundredths {
            0 => seconds.to_string(),
            h if h % 10 == 0 => format!("{seconds}.{}", h / 10),
            h => format!("{seconds}.{h:02}"),
        };
        let _ = write!(
            xml,
            "<MatchActionData xsi:type=\"{kind}\"><Time>0</Time><LocalTime>{local}</LocalTime>\
             {fields}</MatchActionData>"
        );
    }
    xml.push_str("</actionRecords>");
}

/// The round's deployment clock, which the match states or the standard one.
/// What recording one decision needs from the position it is taken from.
struct Context<'a> {
    /// The unit type a move carries.
    moved: i32,
    offers: Option<&'a crate::r#match::Offers>,
    sign: i32,
}

/// One decision as the actions the replay records for it.
fn action_records(
    action: &Action,
    context: &Context,
) -> Result<Vec<(&'static str, String)>, String> {
    let sign = context.sign;
    Ok(match action {
        Action::ChooseReinforceItem { index, id } => {
            let offers = context
                .offers
                .ok_or("reinforcement choice without offers")?;
            if offers.choice(*index) != Some(*id) {
                return Err("reinforcement choice differs from its offer".into());
            }
            let (index, id) = id.card().map_or((-1, 0), |card| (*index, card));
            vec![(
                "PAD_ChooseReinforceItem",
                format!("<ID>{id}</ID><Index>{index}</Index><paras />"),
            )]
        }
        Action::ChooseAdvanceTeam { .. } => {
            return Err("a deployment round takes an opening, and only round 0 does".into());
        }
        // `native_actions` resolves the default landing and expands any
        // explicit placement into a separate native move.
        Action::BuyUnit { unit, position, .. } => vec![(
            "PAD_BuyUnit",
            format!(
                "<UID>{unit}</UID><position>{}</position><UIDX>-1</UIDX>",
                board(position.unwrap_or(Position { x: 0, y: 0 }), sign)
            ),
        )],
        Action::UpgradeUnit { index } => vec![(
            "PAD_UpgradeUnit",
            format!("<UIDX>{index}</UIDX><UID>0</UID>"),
        )],
        Action::UnlockUnit { unit } => vec![("PAD_UnlockUnit", format!("<UID>{unit}</UID>"))],
        Action::UpgradeTechnology { unit, tech } => vec![(
            "PAD_UpgradeTechnology",
            format!("<UID>{unit}</UID><TechID>{tech}</TechID>"),
        )],
        Action::ActiveBlueprint { id } => vec![("PAD_ActiveBlueprint", format!("<ID>{id}</ID>"))],
        Action::ActiveEnergyTowerSkill { skill } => vec![(
            "PAD_ActiveEnergyTowerSkill",
            format!("<SkillID>{skill}</SkillID>"),
        )],
        Action::StrengthenTower { tower } => {
            let native = crate::territory::native_tower_index(sign < 0, *tower)?;
            vec![("PAD_StrengthenTower", format!("<Index>{native}</Index>"))]
        }
        Action::UseEquipment { equipment, index } => vec![(
            "PAD_UseEquipment",
            format!("<EquipmentID>{equipment}</EquipmentID><UnitIndex>{index}</UnitIndex>"),
        )],
        Action::MoveUnit {
            index,
            position,
            rotated,
        } => vec![(
            "PAD_MoveUnit",
            move_record(context.moved, *index, *position, *rotated, sign),
        )],
        Action::ReleaseCommanderSkill { index, target, .. } => {
            vec![(
                "PAD_ReleaseCommanderSkill",
                release_record(*index, target, sign),
            )]
        }
        Action::ReleaseContraption {
            contraption,
            position,
        } => vec![(
            "PAD_ReleaseContraption",
            format!(
                "<ContraptionID>{contraption}</ContraptionID><Position>{}</Position>\
                 <ExtraPosition>{}</ExtraPosition>",
                board(*position, sign),
                board(Position { x: 0, y: 0 }, sign)
            ),
        )],
        Action::Concede => vec![("PAD_GiveUp", String::new())],
    })
}

/// A release from panel slot `index`: an area at its positions, or the unit
/// or construction it names.
fn release_record(index: i32, target: &SkillTarget, sign: i32) -> String {
    let (positions, unit, construction) = match target {
        SkillTarget::Area(points) => (
            points.iter().fold(String::new(), |mut all, point| {
                let _ = write!(all, "<MapVector>{}</MapVector>", board(*point, sign));
                all
            }),
            -1,
            -1,
        ),
        SkillTarget::Unit(unit) => (String::new(), *unit, -1),
        SkillTarget::Construction(construction) => (String::new(), -1, *construction),
    };
    format!(
        "<ID>0</ID><SkillIndex>{index}</SkillIndex><Positions>{positions}</Positions>\
         <UnitIndex>{unit}</UnitIndex><ConstructionIndex>{construction}</ConstructionIndex>"
    )
}

fn move_record(unit: i32, index: i32, position: Position, rotated: bool, sign: i32) -> String {
    format!(
        "<moveUnitDatas><MoveUnitData><unitID>{unit}</unitID><unitIndex>{index}</unitIndex>\
         <position>{}</position><isRotate>{rotated}</isRotate>\
         <positionRecord><x>0</x><y>0</y></positionRecord><rotateRecord>false</rotateRecord>\
         <superDeployRecord>false</superDeployRecord></MoveUnitData></moveUnitDatas>",
        board(position, sign)
    )
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use crate::r#match::Allowances;

    fn opened() -> SideState {
        SideState {
            supply: 10_000,
            unlocked_units: (1..=32).collect(),
            shop: Allowances {
                buys_remaining: 2,
                unlocks_remaining: 1,
                contraptions_remaining: 8,
            },
            ..SideState::default()
        }
    }

    #[test]
    fn snapshot_writes_every_copy_and_preserves_the_units_fitting_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut unit: crate::r#match::StateUnit =
            yaml_serde::from_str("{name: crawler, index: 0, position: {x: 0, y: -160}}").unwrap();
        unit.equipments = vec![13_030_002, 13_030_001];
        let side = SideState {
            units: vec![unit],
            equipments: vec![13_030_001],
            ..Default::default()
        };
        let mut xml = String::new();
        write_units(&mut xml, &side, 1).unwrap();
        write_inventory(&mut xml, &side);
        assert!(xml.contains(
            r#"<equipments><equipment data="13030002" /><equipment data="13030001" /></equipments>"#
        ));
        assert_eq!(xml.matches("<EquipmentData>").count(), 3);
        assert_eq!(xml.matches("<durability>-1</durability>").count(), 3);
    }

    fn buy(unit: i32, x: i32, y: i32) -> Action {
        Action::BuyUnit {
            unit,
            position: Some(Position { x, y }),
            rotated: false,
        }
    }

    fn native(actions: &[Action]) -> Vec<Action> {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let economy = &catalog.economy;
        let map = catalog.resolve_1v1_map(None).unwrap();
        let opened = opened();
        let lowered = native_actions(economy, &map, &opened, actions, None, false).unwrap();
        assert_eq!(
            crate::transition::deployed_on_map(economy, &map, &opened, &lowered, false, None)
                .unwrap(),
            crate::transition::deployed_on_map(economy, &map, &opened, actions, false, None)
                .unwrap()
        );
        lowered
    }

    #[test]
    fn native_encoding_does_not_pull_research_before_explicit_flank_placement() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let lowered = native(&[
            buy(25, 310, 50),
            Action::UpgradeTechnology {
                unit: 25,
                tech: 3925,
            },
        ]);
        assert!(matches!(
            lowered.as_slice(),
            [
                Action::BuyUnit {
                    position: Some(_),
                    ..
                },
                Action::MoveUnit { index: 0, .. },
                Action::UpgradeTechnology { tech: 3925, .. },
            ]
        ));
    }

    #[test]
    fn research_stays_after_both_purchases_and_their_explicit_placements() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let lowered = native(&[
            buy(6, -100, -160),
            buy(6, 100, -160),
            Action::UpgradeTechnology { unit: 6, tech: 206 },
        ]);
        assert!(matches!(
            lowered.as_slice(),
            [
                Action::BuyUnit { .. },
                Action::MoveUnit { index: 0, .. },
                Action::BuyUnit { .. },
                Action::MoveUnit { index: 1, .. },
                Action::UpgradeTechnology { tech: 206, .. },
            ]
        ));
    }

    #[test]
    fn native_encoding_keeps_research_and_the_upfront_supply_stage_in_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut opening = opened();
        let cost = crate::ledger::Purse::new(economy, &opening.officers)
            .buy(6)
            .unwrap();
        opening.supply = 2 * cost + economy.technology(206).unwrap()
            - economy.energy_tower_skill(1).unwrap().granted;
        let actions = [
            Action::ActiveEnergyTowerSkill { skill: 1 },
            buy(6, -100, -160),
            buy(6, 100, -160),
            Action::UpgradeTechnology { unit: 6, tech: 206 },
        ];
        let map = crate::CompiledCatalog::test_mechabellum()
            .resolve_1v1_map(None)
            .unwrap();
        let lowered = native_actions(economy, &map, &opening, &actions, None, false).unwrap();
        assert_eq!(
            crate::transition::deployed_on_map(economy, &map, &opening, &lowered, false, None)
                .unwrap(),
            crate::transition::deployed_on_map(economy, &map, &opening, &actions, false, None)
                .unwrap()
        );
        assert_eq!(
            lowered
                .iter()
                .filter(|a| matches!(a, Action::ActiveEnergyTowerSkill { skill: 1 }))
                .count(),
            1
        );
        assert!(matches!(
            lowered[0],
            Action::ActiveEnergyTowerSkill { skill: 1 }
        ));
        assert!(matches!(
            lowered.last(),
            Some(Action::UpgradeTechnology { tech: 206, .. })
        ));
        assert!(native_actions(economy, &map, &opening, &actions[1..], None, false).is_err());
    }

    #[test]
    fn default_purchase_research_and_movement_are_encoded_in_match_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let actions = [
            Action::BuyUnit {
                unit: 6,
                position: None,
                rotated: false,
            },
            Action::UpgradeTechnology { unit: 6, tech: 206 },
            Action::MoveUnit {
                index: 0,
                position: Position { x: 310, y: 50 },
                rotated: false,
            },
        ];
        let encoded = native(&actions);
        assert!(matches!(
            encoded[0],
            Action::BuyUnit {
                position: Some(_),
                ..
            }
        ));
        assert_eq!(&encoded[1..], &actions[1..]);
    }

    #[test]
    fn purchases_keep_their_elite_recruitment_position() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let lowered = native(&[
            buy(10, -100, -160),
            Action::ActiveEnergyTowerSkill { skill: 4 },
            buy(15, 100, -160),
        ]);
        assert!(matches!(lowered[0], Action::BuyUnit { .. }));
        assert!(matches!(
            lowered[2],
            Action::ActiveEnergyTowerSkill { skill: 4 }
        ));
    }

    #[test]
    fn native_encoding_refuses_research_before_its_formation_exists() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let map = catalog.resolve_1v1_map(None).unwrap();
        let error = native_actions(
            &catalog.economy,
            &map,
            &opened(),
            &[
                Action::UpgradeTechnology { unit: 6, tech: 206 },
                buy(6, -100, -160),
            ],
            None,
            false,
        )
        .unwrap_err();
        assert!(error.contains("without a formation"));
    }
}
