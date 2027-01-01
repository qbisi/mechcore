//! Preserve decision order and compact only equivalent runs of same-region moves.

use mechcore_document::r#match::{Action, MatchFormat, Offers, SideState};
use mechcore_document::spelling;

use super::StandardMode;
use super::codec::{read_match, segment_values_with, stated_match};
use super::rules::SideDeployer;
use super::transition;

/// Formats a match with compact state fields.
///
/// # Errors
/// Rejects malformed matches and invalid deployments.
pub fn match_yaml(mode: &StandardMode, bytes: &[u8]) -> Result<String, String> {
    match_yaml_with(mode, bytes, MatchFormat::Compact)
}

/// A crossing is a barrier even when the next move stays in the destination
/// region. Validate every original step before considering any deletion.
pub(crate) fn normalize_turn_side(
    mode: &StandardMode,
    map_id: Option<i32>,
    round: i32,
    opened: &SideState,
    actions: &[Action],
    offers: Option<&Offers>,
    red: bool,
) -> Result<Vec<Action>, String> {
    let map = mode.resolve_1v1_map(map_id)?;
    if actions.is_empty() {
        return Ok(Vec::new());
    }
    let start = || {
        let mut opening = opened.clone();
        if offers.is_some() && opening.reinforce_choice.is_none() {
            opening.reinforce_choice = Some(Offers::UNANSWERED);
        }
        transition::open_allowances(mode, &mut opening);
        SideDeployer::new(mode, round, red, opening)
            .with_map_id(map_id)
            .with_offers(offers)
    };
    let mut original = start();
    let mut compacted = Vec::with_capacity(actions.len());
    let mut previous = None;
    for (at, action) in actions.iter().enumerate() {
        let current = match action {
            Action::MoveUnit {
                index, position, ..
            } => original
                .state()
                .active_units()
                .find(|unit| unit.index == *index)
                .and_then(|unit| {
                    let region = map.region_of(red, unit.position?);
                    (region == map.region_of(red, *position)).then_some((*index, region))
                }),
            _ => None,
        };
        original.step(action).map_err(|error| {
            format!(
                "round {round} {} action[{at}]: {error}",
                original.side_name()
            )
        })?;
        if current.is_some() && current == previous {
            compacted.pop();
        }
        compacted.push(action.clone());
        previous = current;
    }
    if compacted.len() == actions.len() {
        return Ok(compacted);
    }
    let mut replay = start();
    if compacted.iter().all(|action| replay.step(action).is_ok())
        && replay.conceded() == original.conceded()
        && replay.state() == original.state()
    {
        Ok(compacted)
    } else {
        Ok(actions.to_vec())
    }
}

/// Formats a match with the requested compact or expanded representation.
///
/// # Errors
/// Rejects malformed matches and invalid deployments.
pub fn match_yaml_with(
    mode: &StandardMode,
    bytes: &[u8],
    format: MatchFormat,
) -> Result<String, String> {
    let stated = stated_match(mode, bytes)?.ok_or("not a match document")?;
    let mut game = read_match(mode, bytes)?.ok_or("not a match document")?;
    mode.rules.require_build(Some(&game.game_build))?;
    let last = game.turns.len().saturating_sub(1);
    for (at, turn) in game.turns.iter_mut().enumerate() {
        if at == last && !stated.ends_on_actions {
            continue;
        }
        let offers = turn.state.reinforce_offers.as_ref();
        for (red, opened, actions) in [
            (false, &turn.state.blue, &mut turn.actions.blue),
            (true, &turn.state.red, &mut turn.actions.red),
        ] {
            *actions = normalize_turn_side(
                mode,
                Some(game.map_id),
                turn.round,
                opened,
                actions,
                offers,
                red,
            )?;
        }
    }
    let mut values = segment_values_with(mode, &game, format)?;
    if !game.turns.is_empty()
        && !stated.ends_on_actions
        && values
            .last()
            .and_then(|value| value.get("kind"))
            .and_then(yaml_serde::Value::as_str)
            == Some("action")
    {
        values.pop();
    }
    values
        .iter()
        .map(spelling::document)
        .collect::<Result<Vec<_>, _>>()
        .map(|segments| segments.join("---\n"))
}

#[cfg(test)]
#[path = "normalize_tests.rs"]
mod tests;
