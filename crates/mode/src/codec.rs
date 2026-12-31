//! Standard-mode match and standalone-state policy codecs, board checks,
//! and `solve` problem JSON builders.
//!
//! Combines structural carriers from [`mechcore_document::r#match`] and
//! [`mechcore_document::standalone`] with [`StandardMode`] policy
//! (reinforcement pool compaction/expansion, shop allowances, opening offer
//! counts, board/flank invariants, and historical action normalization).

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::layout::{TOWER_COUNT, UnitSource};
use mechcore_document::r#match::{
    Action, Match, MatchFormat, MatchSegmentsJson, MatchSide, Offers, RawHeaderSide,
    RawMatchStream, RawOpeningStateSide, RawReinforcePool, Segments, SideState, SkillTarget, State,
    Stated, StatedOpening, StatedSide, Turn, parse_raw_match_stream_from_segments,
    parse_raw_round_state, read_from_stated, segment_values_with_pools, segments, segments_to_json,
    validate_raw_match_result, write_values,
};
use mechcore_document::standalone::{
    ChoiceVisibility, DEFAULT_SEED, RawStandaloneBody, SideJsonOpts, StandaloneBody,
    StandaloneOpening, StandaloneOpeningSide, StandaloneRound, StandaloneState, check_next_index,
    check_shop, match_opening_side_to_json, parse_raw_standalone_json_value,
    parse_raw_standalone_yaml_bytes, parse_raw_standalone_yaml_value, random_state_to_json,
    round_side_to_json, serialize_cards,
};
use mechcore_document::territory::Standard1v1Map;
use serde_json::{Map as JsonMap, Value as JsonValue};
use yaml_serde::Value as YamlValue;

use super::{StandardMode, economy::OpeningKind, normalize, opening, reinforcement, transition};

/// Validates a side's deployment board, recovery tombstones, blueprint chains,
/// officer multiplicity, opening specialist uniqueness, and worn equipment slots.
///
/// # Errors
///
/// Returns an error if any board or equipment/modifier invariant is violated.
pub fn check_side_board(
    mode: &StandardMode,
    side: &SideState,
    opening: bool,
) -> Result<(), String> {
    let rules = &mode.rules;
    let mut indices = BTreeSet::new();
    let spent: BTreeSet<_> = side
        .battle_skills
        .iter()
        .filter_map(|slot| {
            if rules.is_recovery_skill(slot.id)
                && let SkillTarget::Unit(index) = slot.release.as_ref()?.target
            {
                return Some(index);
            }
            None
        })
        .collect();
    for unit in &side.units {
        if !indices.insert(unit.index) {
            return Err(format!("formation {} appears twice", unit.index));
        }
        if unit.recovered {
            if opening
                || !spent.contains(&unit.index)
                || unit.position.is_some()
                || unit.rotated.is_some()
                || unit.exp.is_some()
                || !unit.equipments.is_empty()
                || unit.travelling.is_some()
                || unit.record_position.is_some()
                || unit.record_rotated.is_some()
            {
                return Err(format!(
                    "formation {} is an invalid recovery tombstone",
                    unit.index
                ));
            }
        } else if unit.position.is_none() || spent.contains(&unit.index) {
            return Err(format!(
                "formation {} has an invalid on-board state",
                unit.index
            ));
        }
    }
    if let Some(index) = spent.iter().find(|index| !indices.contains(index)) {
        return Err(format!("recovery of formation {index} has no tombstone"));
    }
    check_modifiers_and_equipment(mode, side)
}

fn check_modifiers_and_equipment(mode: &StandardMode, side: &SideState) -> Result<(), String> {
    for (index, &bp) in side.blueprints.iter().enumerate() {
        if side.blueprints[..index].contains(&bp) {
            return Err(format!("blueprints contains duplicate ID {bp}"));
        }
    }
    if side.blueprints.iter().any(|&bp| {
        mode.economy
            .blueprint_has_held_successor(bp, &side.blueprints)
    }) {
        return Err("blueprints holds a superseded upgrade alongside its successor".into());
    }
    for (index, &perk) in side.perks.iter().enumerate() {
        if mode.rules.chain_blueprint(perk).is_some() {
            return Err(format!(
                "perks[{index}] is a chain blueprint's officer; name its blueprint in blueprints instead"
            ));
        }
        if mode.rules.perk_key(perk).is_none() {
            return Err(format!("perks[{index}] ({perk}) is not a valid perk"));
        }
        if side.perks[..index].contains(&perk) && !reinforcement::repeatable(mode, perk) {
            let name = mode.rules.perk_key(perk).unwrap_or("?");
            return Err(format!(
                "side holds perk {name} ({perk}) more than once: the pool deals it once"
            ));
        }
    }
    for (index, &variant) in side.variants.iter().enumerate() {
        if mode.rules.variant_owner(variant).is_none() {
            return Err(format!(
                "variants[{index}] ({variant}) is not a valid unit variant"
            ));
        }
        if side.variants[..index].contains(&variant) {
            let name = mode.rules.variant_ref_key(variant).unwrap_or("?");
            return Err(format!(
                "side holds unit variant {name} ({variant}) more than once"
            ));
        }
    }
    let opening_specialists: Vec<i32> = side
        .perks
        .iter()
        .copied()
        .filter(|perk| {
            mode.economy
                .advance_team(*perk)
                .is_some_and(|team| team.kind == OpeningKind::Officer)
        })
        .collect();
    if let [first, second, ..] = opening_specialists[..] {
        let first_name = mode.rules.perk_key(first).unwrap_or("?");
        let second_name = mode.rules.perk_key(second).unwrap_or("?");
        return Err(format!(
            "side holds opening specialists {first_name} ({first}) and {second_name} ({second}): a side picks one opening"
        ));
    }
    let slots = mode.economy.equipment_slots(&side.perks, &side.variants);
    for unit in side.active_units() {
        if unit.equipments.len() > slots {
            return Err(format!(
                "formation {} ({:?}) wears {} equipment, exceeding the side's {slots} slot(s)",
                unit.index,
                unit.type_name,
                unit.equipments.len()
            ));
        }
    }
    Ok(())
}

/// Validates mode-level flank opening round and travelling-history rules on a
/// deployment round (`round >= 1`).
///
/// # Errors
///
/// Returns an error if any unit violates round-1 flank prohibition, round-2
/// first-flank `travelling=true`, or non-legacy flank `travelling=true`.
pub fn check_flank_round(
    side: &SideState,
    round: i32,
    map: &Standard1v1Map,
    red: bool,
) -> Result<(), String> {
    let territory = map.side_territory(red);
    for unit in side.active_units() {
        let Some(position) = unit.position else {
            continue;
        };
        let travelling = unit.travelling.unwrap_or(false);
        let in_ambush = territory.region_of(position).is_flank();
        if travelling && !in_ambush {
            return Err(format!(
                "unit {:?} at ({}, {}) sets travelling=true outside the ambush zones",
                unit.type_name, position.x, position.y
            ));
        }
        if !in_ambush {
            continue;
        }
        if round == 1 {
            return Err(format!(
                "unit {:?} at ({}, {}) cannot occupy an ambush zone in round 1",
                unit.type_name, position.x, position.y
            ));
        }
        if round == 2 && !travelling {
            return Err(format!(
                "unit {:?} at ({}, {}) must set travelling=true: a round 2 ambush unit is always a first flank deployment",
                unit.type_name, position.x, position.y
            ));
        }
        if !travelling && unit.source != UnitSource::Legacy {
            return Err(format!(
                "unit {} at ({}, {}) stands on a flank without travelling, and is not legacy: a unit that joins during the round reaches a flank by travelling",
                unit.type_name, position.x, position.y
            ));
        }
    }
    Ok(())
}

// ---- Match stream codecs ----

/// Reads the openings and rounds out of a match stream, or `None` when the file
/// is not a match.
///
/// # Errors
///
/// Returns an error on broken grammar, build mismatch, or malformed state/action.
pub fn stated_match(mode: &StandardMode, bytes: &[u8]) -> Result<Option<Stated>, String> {
    let Some(stream) = segments(bytes)? else {
        return Ok(None);
    };
    stated_from_segments(mode, stream).map(Some)
}

pub(crate) fn stated_from_segments(
    mode: &StandardMode,
    stream: Segments,
) -> Result<Stated, String> {
    let raw = mode.scope(|| parse_raw_match_stream_from_segments(stream, false))?;
    stated_from_raw(mode, raw)
}

/// Deserializes a round `state` segment under `mode`, compacting expanded pool
/// member lists via reinforcement policy.
///
/// # Errors
///
/// Propagates parsing or pool compaction errors.
pub(crate) fn read_round_state(
    mode: &StandardMode,
    value: YamlValue,
    seed: i32,
    reinforce: bool,
) -> Result<State, String> {
    let (mut state, raw_pool) = mode.scope(|| parse_raw_round_state(value, reinforce))?;
    if let RawReinforcePool::Members(members) = raw_pool {
        state.reinforce_pool = reinforcement::compact_pool(mode, seed, &members)?;
    }
    Ok(state)
}

pub(crate) fn stated_from_raw(mode: &StandardMode, raw: RawMatchStream) -> Result<Stated, String> {
    let max_round = match raw.header.max_round {
        Some(value) => value,
        None => opening::max_round(mode, raw.header.map_id)?,
    };
    if max_round < 1 {
        return Err(format!("match max_round must be >= 1, not {max_round}"));
    }
    let result = raw
        .result
        .as_ref()
        .map(|raw_res| validate_raw_match_result(raw_res, max_round))
        .transpose()?;
    let has_opening = raw.opening_state.is_some();
    if let Some(members) = raw
        .opening_state
        .as_ref()
        .and_then(|state| state.reinforce_pool.as_deref())
    {
        if !raw.header.reinforce {
            return Err("round 0 states reinforce_pool while reinforcements are disabled".into());
        }
        let delta = reinforcement::compact_pool(mode, raw.header.seed, members)
            .map_err(|error| format!("round 0: {error}"))?;
        if !delta.is_empty() {
            return Err(
                "round 0 reinforce_pool disagrees with the match seed's initial pool".into(),
            );
        }
    }
    let opening_actions = raw.opening_actions.unwrap_or_default();
    let (blue_open, red_open) = match raw.opening_state {
        Some(state) => (Some(state.blue), Some(state.red)),
        None => (None, None),
    };
    let blue = stated_side(raw.header.blue, blue_open, &opening_actions.blue, "blue")?;
    let red = stated_side(raw.header.red, red_open, &opening_actions.red, "red")?;
    let ends_on_actions = raw
        .rounds
        .last()
        .is_some_and(|round| round.actions.is_some());
    let bound_map = mode
        .resolve_1v1_map(Some(raw.header.map_id))
        .ok()
        .or_else(|| mode.maps.default_1v1.clone());
    let turns = raw
        .rounds
        .into_iter()
        .map(|round| {
            let mut state = round.state;
            if let RawReinforcePool::Members(members) = round.raw_reinforce_pool {
                state.reinforce_pool = reinforcement::compact_pool(mode, raw.header.seed, &members)
                    .map_err(|error| {
                        format!("round {} state is not readable: {error}", round.round)
                    })?;
            }
            state
                .check_reinforcement(true)
                .map_err(|error| format!("round {}: {error}", round.round))?;
            state
                .check_towers_for_bound_map(bound_map.as_ref(), true)
                .map_err(|error| format!("round {}: {error}", round.round))?;
            state.open_reinforcement();
            transition::open_allowances(mode, &mut state.blue);
            transition::open_allowances(mode, &mut state.red);
            Ok(Turn {
                round: round.round,
                state,
                actions: round.actions.unwrap_or_default(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let stated = Stated {
        has_opening,
        build: raw.header.build,
        source: raw.header.source,
        reinforce: raw.header.reinforce,
        max_round,
        map_id: raw.header.map_id,
        seed: raw.header.seed,
        blue,
        red,
        turns,
        opening: opening_actions,
        ends_on_actions,
        result,
    };
    validate_stated_rules(mode, &stated)?;
    Ok(stated)
}

fn stated_side(
    header: RawHeaderSide,
    open: Option<RawOpeningStateSide>,
    actions: &[Action],
    seat: &str,
) -> Result<StatedSide, String> {
    let (reactor_core, seed, offers, constructions) = match open {
        Some(open) => {
            if open.reactor_core <= 0 {
                return Err(format!(
                    "{seat} round 0 reactor_core must be > 0, not {}",
                    open.reactor_core
                ));
            }
            (
                Some(open.reactor_core),
                open.seed,
                open.offers,
                open.constructions,
            )
        }
        None => (None, None, Vec::new(), Vec::new()),
    };
    Ok(StatedSide {
        name: header.name,
        elo_score: header.elo_score,
        opening: StatedOpening::from_actions(actions, seat)?,
        reactor_core,
        seed,
        offers,
        constructions,
        tech_loadout: header.tech_loadout,
    })
}

fn validate_stated_rules(mode: &StandardMode, stated: &Stated) -> Result<(), String> {
    for (index, turn) in stated.turns.iter().enumerate() {
        if !stated.reinforce
            && (turn.state.reinforce_offers.is_some() || !turn.state.reinforce_pool.is_empty())
        {
            return Err(format!(
                "round {} states reinforcements while they are disabled",
                turn.round
            ));
        }
        let conceded = turn.actions.blue.contains(&Action::Concede)
            || turn.actions.red.contains(&Action::Concede);
        let finished = index + 1 < stated.turns.len()
            || !turn.actions.blue.is_empty()
            || !turn.actions.red.is_empty()
            || stated
                .result
                .as_ref()
                .is_some_and(|result| result.round == turn.round);
        for (name, side, opened, actions) in [
            ("blue", &stated.blue, &turn.state.blue, &turn.actions.blue),
            ("red", &stated.red, &turn.state.red, &turn.actions.red),
        ] {
            let mut techs = opened.techs.clone();
            for tech in &techs {
                validate_technology(mode, &side.tech_loadout, *tech, &techs)?;
            }
            let invalid = |error| format!("round {} {name}: {error}", turn.round);
            let mut choice = opened.reinforce_choice;
            for action in actions {
                choice = transition::reinforcement_after(
                    choice,
                    action,
                    turn.state.reinforce_offers.as_ref(),
                )
                .map_err(invalid)?;
                if let Action::UpgradeTechnology { tech, .. } = action {
                    techs.push(*tech);
                    validate_technology(mode, &side.tech_loadout, *tech, &techs)?;
                }
            }
            if finished {
                transition::check_reinforcement_finished(choice, conceded).map_err(invalid)?;
            }
        }
    }
    Ok(())
}

fn validate_technology(
    mode: &StandardMode,
    loadout: &BTreeMap<i32, Vec<i32>>,
    tech: i32,
    held: &[i32],
) -> Result<(), String> {
    let unit = mode
        .economy
        .technology_owner(tech)
        .ok_or("unknown research technology")?;
    if !loadout.get(&unit).is_some_and(|row| row.contains(&tech)) {
        return Err(format!("technology {tech} is outside its unit loadout"));
    }
    if held
        .iter()
        .filter(|id| mode.economy.technology_owner(**id) == Some(unit))
        .count()
        > mode.research_limit(unit)
    {
        return Err(format!("unit {unit} exceeds its technology research limit"));
    }
    Ok(())
}

/// Reads a match document whole, or `None` when the file is not a match.
///
/// # Errors
///
/// Propagates stream grammar, build, mode, or opening choice errors.
pub fn read_match(mode: &StandardMode, bytes: &[u8]) -> Result<Option<Match>, String> {
    let Some(stated) = stated_match(mode, bytes)? else {
        return Ok(None);
    };
    read_from_stated(stated).map(Some)
}

/// Parses a match stream once, returning both the validated [`Match`] and its
/// raw JSON header/action segments, or `None` when the file is not a match.
///
/// # Errors
///
/// Propagates stream grammar, build, mode, or segment conversion errors.
pub fn read_match_with_segments(
    mode: &StandardMode,
    bytes: &[u8],
) -> Result<Option<(Match, MatchSegmentsJson)>, String> {
    let Some(stream) = segments(bytes)? else {
        return Ok(None);
    };
    let stated_build = stream.header.get("build").and_then(YamlValue::as_str);
    mode.rules.require_build(stated_build)?;
    let segments_json = segments_to_json(&stream)?;
    let stated = stated_from_segments(mode, stream)?;
    let game = read_from_stated(stated)?;
    Ok(Some((game, segments_json)))
}

/// Produces the match's YAML segment values with compact or expanded pools.
///
/// # Errors
///
/// Propagates build, pool expansion, or serialization errors.
pub fn segment_values_with(
    mode: &StandardMode,
    game: &Match,
    format: MatchFormat,
) -> Result<Vec<YamlValue>, String> {
    let (opening_pool, round_pools) = match format {
        MatchFormat::Expanded if game.reinforce => {
            let opening = if game.has_opening {
                Some(reinforcement::initial_members(mode, game.seed)?)
            } else {
                None
            };
            let rounds = game
                .turns
                .iter()
                .map(|turn| {
                    reinforcement::expand_pool(mode, game.seed, &turn.state.reinforce_pool)
                        .map(Some)
                })
                .collect::<Result<Vec<_>, _>>()?;
            (opening, rounds)
        }
        _ => (None, vec![None; game.turns.len()]),
    };
    mode.scope(|| segment_values_with_pools(game, format, opening_pool, &round_pools))
}

/// Serializes a match in canonical compact or expanded YAML.
///
/// # Errors
///
/// Propagates build, pool expansion, or serialization errors.
pub fn canonical_match_yaml_with(
    mode: &StandardMode,
    game: &Match,
    format: MatchFormat,
) -> Result<String, String> {
    write_values(&segment_values_with(mode, game, format)?)
}

/// Serializes a match in canonical compact YAML.
///
/// # Errors
///
/// Propagates build or serialization errors.
pub fn canonical_match_yaml(mode: &StandardMode, game: &Match) -> Result<String, String> {
    canonical_match_yaml_with(mode, game, MatchFormat::Compact)
}

// ---- Standalone state codecs & solve problem JSON ----

/// Parses a standalone `kind: state` YAML document under `mode`.
///
/// # Errors
///
/// Propagates structural parsing or state invariant errors.
pub fn parse_standalone_yaml_bytes(
    mode: &StandardMode,
    bytes: &[u8],
) -> Result<StandaloneState, String> {
    let raw = mode.scope(|| parse_raw_standalone_yaml_bytes(bytes))?;
    finalize_raw_standalone(mode, raw)
}

/// Parses a standalone `kind: state` JSON value under `mode`.
///
/// # Errors
///
/// Propagates structural parsing or state invariant errors.
pub fn parse_standalone_json_value(
    mode: &StandardMode,
    value: &JsonValue,
) -> Result<StandaloneState, String> {
    let raw = mode.scope(|| parse_raw_standalone_json_value(value))?;
    finalize_raw_standalone(mode, raw)
}

/// Parses a standalone `kind: state` YAML value under `mode`.
///
/// # Errors
///
/// Propagates structural parsing or state invariant errors.
pub fn parse_standalone_yaml_value(
    mode: &StandardMode,
    value: YamlValue,
) -> Result<StandaloneState, String> {
    let raw = mode.scope(|| parse_raw_standalone_yaml_value(value))?;
    finalize_raw_standalone(mode, raw)
}

fn finalize_raw_standalone(
    mode: &StandardMode,
    raw: mechcore_document::standalone::RawStandaloneState,
) -> Result<StandaloneState, String> {
    let seed = raw.seed.unwrap_or(DEFAULT_SEED);
    match raw.body {
        RawStandaloneBody::Opening(opening) => {
            if let Some(members) = opening.reinforce_pool.as_deref() {
                let delta = reinforcement::compact_pool(mode, seed, members)
                    .map_err(|e| format!("round 0: {e}"))?;
                if !delta.is_empty() {
                    return Err(
                        "round 0 reinforce_pool disagrees with the match seed's initial pool"
                            .into(),
                    );
                }
            }
            let parsed = StandaloneState {
                build: raw.build,
                reinforce: raw.reinforce,
                max_round: raw.max_round,
                map_id: raw.map_id,
                seed,
                round: raw.round,
                body: StandaloneBody::Opening(Box::new(StandaloneOpening {
                    blue: opening.blue,
                    red: opening.red,
                })),
            };
            validate_standalone_state(mode, &parsed)?;
            Ok(parsed)
        }
        RawStandaloneBody::Round(mut round) => {
            if let RawReinforcePool::Members(members) = round.raw_reinforce_pool {
                round.state.reinforce_pool = reinforcement::compact_pool(mode, seed, &members)?;
            }
            if raw.reinforce == Some(false)
                && (round.state.reinforce_offers.is_some()
                    || !round.state.reinforce_pool.is_empty())
            {
                return Err("state states reinforcements while reinforcements are disabled".into());
            }
            if raw.round == 1 && round.state.reinforce_offers.is_some() {
                return Err("round 1 cannot hold reinforce_offers".into());
            }

            let mut explicit_shop = [false, false];
            for (idx, (side_name, side)) in [
                ("blue", &mut round.state.blue),
                ("red", &mut round.state.red),
            ]
            .into_iter()
            .enumerate()
            {
                if round.state.reinforce_offers.is_some() && side.reinforce_choice.is_none() {
                    side.reinforce_choice = Some(Offers::UNANSWERED);
                }
                if let Some(chosen) = round.reinforce_chosen[idx]
                    && chosen != side.reinforce_choice.is_some_and(|i| i >= 0)
                {
                    return Err(format!(
                        "{side_name} reinforce_chosen disagrees with reinforce_choice"
                    ));
                }
                if let Some(shop) = round.shop[idx].take() {
                    side.shop = shop;
                    explicit_shop[idx] = true;
                } else {
                    transition::open_allowances(mode, side);
                }
            }

            let parsed = StandaloneState {
                build: raw.build,
                reinforce: raw.reinforce,
                max_round: raw.max_round,
                map_id: raw.map_id,
                seed,
                round: raw.round,
                body: StandaloneBody::Round(Box::new(StandaloneRound {
                    state: round.state,
                    has_random_state: round.has_random_state,
                    side_has_random_state: round.side_has_random_state,
                    tech_loadout: round.tech_loadout,
                    explicit_shop,
                })),
            };
            validate_standalone_state(mode, &parsed)?;
            Ok(parsed)
        }
    }
}

/// Validates all structural, reinforcement, board, flank, and stream invariants
/// of a standalone state under `mode`.
///
/// # Errors
///
/// Returns an error if any standalone state invariant is violated.
pub fn validate_standalone_state(
    mode: &StandardMode,
    state: &StandaloneState,
) -> Result<(), String> {
    mode.rules.require_build(state.build.as_deref())?;
    if state.seed == 0 {
        return Err("state seed 0 is not valid".into());
    }
    if let Some(mr) = state.max_round
        && mr < 1
    {
        return Err(format!("state max_round must be >= 1, not {mr}"));
    }
    match &state.body {
        StandaloneBody::Opening(opening_body) => {
            for (name, side) in [("blue", &opening_body.blue), ("red", &opening_body.red)] {
                if side.reactor_core <= 0 {
                    return Err(format!(
                        "{name} round 0 reactor_core must be > 0, not {}",
                        side.reactor_core
                    ));
                }
                if side.offers.len() != opening::CHOOSE_COUNT {
                    return Err(format!(
                        "{name} opening requires {} offers, got {}",
                        opening::CHOOSE_COUNT,
                        side.offers.len()
                    ));
                }
                if let Some(ref shop) = side.shop {
                    check_shop(shop, name)?;
                }
                if side.reinforce_chosen == Some(true) {
                    return Err(format!("{name} round 0 reinforce_chosen cannot be true"));
                }
            }
        }
        StandaloneBody::Round(round) => {
            let s = &round.state;
            if round.has_random_state && s.random_state == [0; 4] {
                return Err("state random_state must not be all zeros".into());
            }
            if state.reinforce == Some(false)
                && (s.reinforce_offers.is_some() || !s.reinforce_pool.is_empty())
            {
                return Err("state states reinforcements while reinforcements are disabled".into());
            }
            if state.round == 1 && s.reinforce_offers.is_some() {
                return Err("round 1 cannot hold reinforce_offers".into());
            }
            if state.effective_reinforce() {
                reinforcement::expand_pool(mode, state.seed, &s.reinforce_pool)?;
            }
            s.check_reinforcement(false)?;
            let bound_map = mode.resolve_1v1_map(state.map_id).ok();
            s.check_towers_for_bound_map(bound_map.as_ref(), true)?;
            check_side_board(mode, &s.blue, false)?;
            check_side_board(mode, &s.red, false)?;
            if let Some(ref map) = bound_map {
                check_flank_round(&s.blue, state.round, map, false)
                    .map_err(|e| format!("side blue: {e}"))?;
                check_flank_round(&s.red, state.round, map, true)
                    .map_err(|e| format!("side red: {e}"))?;
            }
            for (idx, (side_name, side)) in
                [("blue", &s.blue), ("red", &s.red)].into_iter().enumerate()
            {
                if round.side_has_random_state[idx] && side.random_state == [0; 4] {
                    return Err(format!("{side_name} random_state must not be all zeros"));
                }
                check_shop(&side.shop, side_name)?;
                check_next_index(side, side_name)?;
            }
        }
    }
    Ok(())
}

/// Whether `state` represents a clean round-opening checkpoint with no in-round
/// deployment edits applied yet.
#[must_use]
pub fn standalone_is_round_opening(mode: &StandardMode, state: &StandaloneState) -> bool {
    match &state.body {
        StandaloneBody::Opening(opening) => [&opening.blue, &opening.red].into_iter().all(|side| {
            side.supply.is_none()
                && side.perks.is_empty()
                && side.shop.is_none()
                && side.reinforce_chosen.is_none()
        }),
        StandaloneBody::Round(round) => [(0, &round.state.blue), (1, &round.state.red)]
            .into_iter()
            .all(|(idx, side)| {
                let clean_choice = matches!(side.reinforce_choice, None | Some(Offers::UNANSWERED));
                let clean_deployment = side.energy_tower_skills.is_empty()
                    && side.battle_skills.iter().all(|s| s.release.is_none())
                    && side.units.iter().all(|u| {
                        !u.recovered
                            && u.travelling.is_none()
                            && u.record_position.is_none()
                            && u.record_rotated.is_none()
                            && (state.round == 1 || u.source != UnitSource::Joined)
                    });
                let clean_shop = if round.explicit_shop[idx] {
                    let mut opened = side.clone();
                    transition::open_allowances(mode, &mut opened);
                    side.shop == opened.shop
                } else {
                    true
                };
                clean_choice && clean_deployment && clean_shop
            }),
    }
}

/// Extracts the standalone opening state of `round` from an immutable [`Match`].
///
/// # Errors
///
/// Returns an error when the match lacks the requested round or opening state.
pub fn standalone_from_match_round(
    mode: &StandardMode,
    game: &Match,
    round: i32,
) -> Result<StandaloneState, String> {
    if round == 0 {
        if !game.has_opening {
            return Err("match has no round 0 opening state".into());
        }
        let extract_side =
            |side: &MatchSide, name: &str| -> Result<StandaloneOpeningSide, String> {
                let reactor_core = side
                    .reactor_core
                    .filter(|&c| c > 0)
                    .ok_or_else(|| format!("{name} round 0 state has no positive reactor_core"))?;
                Ok(StandaloneOpeningSide {
                    tech_loadout: Some(side.tech_loadout.clone()),
                    reactor_core,
                    seed: side.seed,
                    offers: side.opening.offers.clone(),
                    constructions: side.constructions.clone(),
                    supply: None,
                    perks: Vec::new(),
                    shop: None,
                    reinforce_chosen: None,
                })
            };
        let parsed = StandaloneState {
            build: Some(game.game_build.clone()),
            reinforce: Some(game.reinforce),
            max_round: Some(game.max_round),
            map_id: Some(game.map_id),
            seed: game.seed,
            round: 0,
            body: StandaloneBody::Opening(Box::new(StandaloneOpening {
                blue: extract_side(&game.blue, "blue")?,
                red: extract_side(&game.red, "red")?,
            })),
        };
        validate_standalone_state(mode, &parsed)?;
        return Ok(parsed);
    }
    let turn = game
        .turns
        .iter()
        .find(|t| t.round == round)
        .ok_or_else(|| format!("this match has no round {round}"))?;
    let mut state = turn.state.clone();
    for side in [&mut state.blue, &mut state.red] {
        if side.tower_strengthen_levels.is_empty() {
            side.tower_strengthen_levels = vec![0; TOWER_COUNT];
        }
    }
    state.open_reinforcement();
    transition::open_allowances(mode, &mut state.blue);
    transition::open_allowances(mode, &mut state.red);
    let parsed = StandaloneState {
        build: Some(game.game_build.clone()),
        reinforce: Some(game.reinforce),
        max_round: Some(game.max_round),
        map_id: Some(game.map_id),
        seed: game.seed,
        round,
        body: StandaloneBody::Round(Box::new(StandaloneRound {
            state,
            has_random_state: true,
            side_has_random_state: [true, true],
            tech_loadout: [
                Some(game.blue.tech_loadout.clone()),
                Some(game.red.tech_loadout.clone()),
            ],
            explicit_shop: [false, false],
        })),
    };
    validate_standalone_state(mode, &parsed)?;
    Ok(parsed)
}

/// Serializes `state` into a pure JSON `kind: state` object under `mode`.
///
/// # Errors
///
/// Propagates pool expansion or serialization errors.
pub fn standalone_to_json_value(
    mode: &StandardMode,
    state: &StandaloneState,
    format: MatchFormat,
    runtime_fields: bool,
) -> Result<JsonValue, String> {
    let expanded_pool = if format == MatchFormat::Expanded && state.effective_reinforce() {
        match &state.body {
            StandaloneBody::Opening(_) => Some(reinforcement::initial_members(mode, state.seed)?),
            StandaloneBody::Round(round) => Some(reinforcement::expand_pool(
                mode,
                state.seed,
                &round.state.reinforce_pool,
            )?),
        }
    } else {
        None
    };
    let is_round_opening = !runtime_fields && standalone_is_round_opening(mode, state);
    mode.scope(|| {
        state.to_json_value_with_pool(format, runtime_fields, expanded_pool, is_round_opening)
    })
}

/// Builds an expanded pure-JSON `problem` object for a standalone state
/// (`history` omitted), materializing omitted `tech_loadout` fields as full maps.
///
/// # Errors
///
/// Propagates build or serialization errors.
pub fn standalone_problem_json(
    mode: &StandardMode,
    state: &StandaloneState,
    ref_id: Option<&str>,
) -> Result<JsonValue, String> {
    mode.rules.require_build(state.build.as_deref())?;
    let mut materialized = state.clone();
    let full_loadout = || mode.economy.unit_technologies();
    match &mut materialized.body {
        StandaloneBody::Opening(opening) => {
            if opening.blue.tech_loadout.is_none() {
                opening.blue.tech_loadout = Some(full_loadout());
            }
            if opening.red.tech_loadout.is_none() {
                opening.red.tech_loadout = Some(full_loadout());
            }
        }
        StandaloneBody::Round(round) => {
            for slot in &mut round.tech_loadout {
                if slot.is_none() {
                    *slot = Some(full_loadout());
                }
            }
        }
    }
    let mut problem = JsonMap::new();
    problem.insert(
        "state".into(),
        standalone_to_json_value(mode, &materialized, MatchFormat::Expanded, false)?,
    );
    if let Some(ref_id) = ref_id {
        problem.insert("ref".into(), JsonValue::String(ref_id.into()));
    }
    Ok(JsonValue::Object(problem))
}

/// Builds the pure-JSON expanded `problem` object (`solve.md`) for solving
/// `target_round` in `game`.
///
/// # Errors
///
/// Returns an error if `target_round` is absent or segments cannot be expanded.
pub fn match_problem_json(
    mode: &StandardMode,
    game: &Match,
    target_round: i32,
    ref_id: Option<&str>,
) -> Result<JsonValue, String> {
    mode.rules.require_build(Some(&game.game_build))?;
    let state = standalone_to_json_value(
        mode,
        &standalone_from_match_round(mode, game, target_round)?,
        MatchFormat::Expanded,
        false,
    )?;
    let mut problem = JsonMap::new();
    problem.insert("state".into(), state);

    let mut history = Vec::new();
    if target_round >= 1 && game.has_opening {
        let mut open_state = JsonMap::new();
        open_state.insert("kind".into(), JsonValue::String("state".into()));
        open_state.insert("round".into(), JsonValue::from(0));
        if game.reinforce {
            let members = reinforcement::initial_members(mode, game.seed)?;
            open_state.insert(
                "reinforce_pool".into(),
                mode.scope(|| serialize_cards(&members))?,
            );
        }
        open_state.insert(
            "blue".into(),
            mode.scope(|| match_opening_side_to_json(&game.blue, "blue"))?,
        );
        open_state.insert(
            "red".into(),
            mode.scope(|| match_opening_side_to_json(&game.red, "red"))?,
        );
        let blue_open: Vec<Action> = game.blue.opening.action().into_iter().collect();
        let red_open: Vec<Action> = game.red.opening.action().into_iter().collect();
        let entry = mode.scope(|| {
            serde_json::json!({
                "round": 0,
                "state": JsonValue::Object(open_state),
                "actions": {
                    "blue": blue_open,
                    "red": red_open,
                },
            })
        });
        history.push(entry);
    }
    for turn in &game.turns {
        if turn.round >= target_round {
            break;
        }
        history.push(history_round_entry(mode, game, turn)?);
    }
    if !history.is_empty() {
        problem.insert("history".into(), JsonValue::Array(history));
    }
    if let Some(ref_id) = ref_id {
        problem.insert("ref".into(), JsonValue::String(ref_id.into()));
    }
    Ok(JsonValue::Object(problem))
}

fn history_round_entry(
    mode: &StandardMode,
    game: &Match,
    turn: &Turn,
) -> Result<JsonValue, String> {
    let mut round_state = JsonMap::new();
    round_state.insert("kind".into(), JsonValue::String("state".into()));
    round_state.insert("round".into(), JsonValue::from(turn.round));
    round_state.insert(
        "random_state".into(),
        random_state_to_json(turn.state.random_state),
    );
    if game.reinforce {
        let members = reinforcement::expand_pool(mode, game.seed, &turn.state.reinforce_pool)?;
        round_state.insert(
            "reinforce_pool".into(),
            mode.scope(|| serialize_cards(&members))?,
        );
    }
    if let Some(offers) = &turn.state.reinforce_offers {
        round_state.insert(
            "reinforce_offers".into(),
            mode.scope(|| serde_json::to_value(offers).map_err(|e| e.to_string()))?,
        );
    }
    let blue_opts = SideJsonOpts {
        has_random_state: true,
        explicit_shop: false,
        runtime_fields: false,
        choice_visibility: ChoiceVisibility::HideOpening,
        format: MatchFormat::Expanded,
        round: turn.round,
        team: 0,
    };
    let red_opts = SideJsonOpts {
        team: 1,
        ..blue_opts
    };
    round_state.insert(
        "blue".into(),
        mode.scope(|| round_side_to_json(&turn.state.blue, None, blue_opts))?,
    );
    round_state.insert(
        "red".into(),
        mode.scope(|| round_side_to_json(&turn.state.red, None, red_opts))?,
    );
    let offers = turn.state.reinforce_offers.as_ref();
    let map = mode.resolve_1v1_map(Some(game.map_id))?;
    let blue_actions = normalize::normalize_turn_side(
        mode,
        &map,
        turn.round,
        &turn.state.blue,
        &turn.actions.blue,
        offers,
        false,
    )?;
    let red_actions = normalize::normalize_turn_side(
        mode,
        &map,
        turn.round,
        &turn.state.red,
        &turn.actions.red,
        offers,
        true,
    )?;
    Ok(mode.scope(|| {
        serde_json::json!({
            "round": turn.round,
            "state": JsonValue::Object(round_state),
            "actions": {
                "blue": blue_actions,
                "red": red_actions,
            },
        })
    }))
}
