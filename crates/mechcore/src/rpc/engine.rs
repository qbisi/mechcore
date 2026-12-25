//! Stateless calculation engine and parallel worker pool shared by
//! `mechcore rpc`, `mechcore solve`, and `mechcore arena`.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use mechcore_document::{
    Layout,
    r#match::{Action, Match, MatchFormat, State, TurnActions},
    standalone::StandaloneState,
};
use mechcore_engine::MechEngine;
pub(crate) use mechcore_engine::StateContext;
#[cfg(feature = "timeline")]
use mechcore_engine::timeline::{Timeline, TimelineView};
use serde::Deserialize;
#[cfg(feature = "timeline")]
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, Semaphore, oneshot},
    task::JoinSet,
};

use crate::{
    cli::Failure,
    kind::Kind,
    rpc::wire::{RequestId, RpcError, RpcOutput},
    side::Side,
};

pub(crate) type RefStore = HashMap<String, Arc<StateContext>>;

fn engine_rpc_error(operation: &str, error: mechcore_engine::Error) -> RpcError {
    if error.kind() == mechcore_engine::ErrorKind::Cancelled {
        RpcError::cancelled(operation)
    } else {
        RpcError::from_failure(operation, Failure::from(error))
    }
}

/// Resolved immutable combat context for `simulate` and `timeline`.
enum SimContext {
    State(Arc<StateContext>),
    Layout(Box<Layout>),
}

/// Resolves `{"state": <object>}` or `{"ref": "<string>"}`, enforcing strict exclusivity.
fn resolve_context(
    engine: &Arc<MechEngine>,
    context: Value,
    refs: &RefStore,
    operation: &str,
) -> Result<Arc<StateContext>, RpcError> {
    let Value::Object(mut obj) = context else {
        return Err(RpcError::invalid_params(
            operation,
            Failure::usage("context must be a JSON object"),
        ));
    };
    let state_val = obj.remove("state");
    let ref_val = obj.remove("ref");
    if let Some((unknown, _)) = obj.iter().next() {
        return Err(RpcError::invalid_params(
            operation,
            Failure::usage(format!("unknown field {unknown:?} in context")),
        ));
    }
    match (state_val, ref_val) {
        (Some(state_obj), None) => {
            if !state_obj.is_object() {
                return Err(RpcError::invalid_params(
                    operation,
                    Failure::usage(
                        "context.state must be a JSON object (YAML strings are rejected; use convert)",
                    ),
                ));
            }
            engine
                .state_context_from_json(&state_obj)
                .map(Arc::new)
                .map_err(|e| engine_rpc_error(operation, e))
        }
        (None, Some(ref_val)) => {
            let Some(ref_str) = ref_val.as_str() else {
                return Err(RpcError::invalid_params(
                    operation,
                    Failure::usage("context.ref must be a string"),
                ));
            };
            refs.get(ref_str).cloned().ok_or_else(|| {
                RpcError::from_failure(
                    operation,
                    Failure::refused(format!(
                        "context ref {ref_str:?} does not exist or has expired"
                    )),
                )
            })
        }
        (Some(_), Some(_)) => Err(RpcError::invalid_params(
            operation,
            Failure::usage("context must provide exactly one of \"state\" or \"ref\", not both"),
        )),
        (None, None) => Err(RpcError::invalid_params(
            operation,
            Failure::usage("context must provide \"state\" or \"ref\""),
        )),
    }
}

/// Resolves `{"state": <object>}`, `{"ref": "<string>"}`, or `{"layout": <object>}`,
/// enforcing strict mutual exclusivity.
fn resolve_sim_context(
    engine: &Arc<MechEngine>,
    context: Value,
    refs: &RefStore,
    operation: &str,
) -> Result<SimContext, RpcError> {
    let Value::Object(mut obj) = context else {
        return Err(RpcError::invalid_params(
            operation,
            Failure::usage("context must be a JSON object"),
        ));
    };
    let state_val = obj.remove("state");
    let ref_val = obj.remove("ref");
    let layout_val = obj.remove("layout");
    if let Some((unknown, _)) = obj.iter().next() {
        return Err(RpcError::invalid_params(
            operation,
            Failure::usage(format!("unknown field {unknown:?} in context")),
        ));
    }
    match (state_val, ref_val, layout_val) {
        (Some(state_obj), None, None) => {
            if !state_obj.is_object() {
                return Err(RpcError::invalid_params(
                    operation,
                    Failure::usage(
                        "context.state must be a JSON object (YAML strings are rejected; use convert)",
                    ),
                ));
            }
            engine
                .state_context_from_json(&state_obj)
                .map(|ctx| SimContext::State(Arc::new(ctx)))
                .map_err(|e| engine_rpc_error(operation, e))
        }
        (None, Some(ref_val), None) => {
            let Some(ref_str) = ref_val.as_str() else {
                return Err(RpcError::invalid_params(
                    operation,
                    Failure::usage("context.ref must be a string"),
                ));
            };
            refs.get(ref_str)
                .cloned()
                .map(SimContext::State)
                .ok_or_else(|| {
                    RpcError::from_failure(
                        operation,
                        Failure::refused(format!(
                            "context ref {ref_str:?} does not exist or has expired"
                        )),
                    )
                })
        }
        (None, None, Some(layout_obj)) => {
            let Value::Object(ref map) = layout_obj else {
                return Err(RpcError::invalid_params(
                    operation,
                    Failure::usage(
                        "context.layout must be a JSON object (YAML strings are rejected; use convert)",
                    ),
                ));
            };
            if map.get("kind").and_then(Value::as_str) != Some("layout") {
                return Err(RpcError::from_failure(
                    operation,
                    Failure::refused("context.layout must be a kind: layout object"),
                ));
            }
            let bytes = serde_json::to_vec(&layout_obj)
                .map_err(|e| RpcError::from_failure(operation, Failure::failed(e.to_string())))?;
            let layout = engine
                .parse_layout(&bytes)
                .map_err(|e| engine_rpc_error(operation, e))?;
            Ok(SimContext::Layout(Box::new(layout)))
        }
        (None, None, None) => Err(RpcError::invalid_params(
            operation,
            Failure::usage("context must provide \"state\", \"ref\", or \"layout\""),
        )),
        _ => Err(RpcError::invalid_params(
            operation,
            Failure::usage("context must provide exactly one of \"state\", \"ref\", or \"layout\""),
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConvertParams {
    input: Value,
    to: String,
    #[serde(default)]
    round: Option<i32>,
    #[serde(default)]
    apply_actions: Option<bool>,
    #[serde(default)]
    expanded: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConvertTarget {
    State,
    Layout,
    Fight,
    Match,
}

impl ConvertTarget {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "state" => Some(Self::State),
            "layout" => Some(Self::Layout),
            "fight" => Some(Self::Fight),
            "match" => Some(Self::Match),
            _ => None,
        }
    }

    const fn field(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Layout => "layout",
            Self::Fight => "fight",
            Self::Match => "match",
        }
    }
}

/// Executes stateless `convert` (`state`, `layout`, `fight`, or `match` -> JSON).
pub(crate) fn run_convert(
    engine: &Arc<MechEngine>,
    params: Option<Value>,
    cancel: &AtomicBool,
) -> Result<Value, RpcError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("convert"));
    }
    let Some(params_val) = params else {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("convert requires params"),
        ));
    };
    let params: ConvertParams = serde_json::from_value(params_val)
        .map_err(|e| RpcError::invalid_params("convert", Failure::usage(e.to_string())))?;
    let target = ConvertTarget::parse(&params.to).ok_or_else(|| {
        RpcError::invalid_params(
            "convert",
            Failure::usage(format!(
                "unsupported convert target {:?}; expected \"state\", \"layout\", \"fight\", or \"match\"",
                params.to
            )),
        )
    })?;
    let format = if params.expanded.unwrap_or(true) {
        MatchFormat::Expanded
    } else {
        MatchFormat::Compact
    };

    let (source_kind, converted) = match target {
        ConvertTarget::State => convert_to_state(engine, &params, format, cancel)?,
        ConvertTarget::Layout => convert_to_layout(engine, &params, format, cancel)?,
        ConvertTarget::Fight => convert_to_fight(engine, &params, format)?,
        ConvertTarget::Match => convert_to_match(engine, &params, format, cancel)?,
    };

    Ok(json!({
        "source_kind": source_kind,
        target.field(): converted,
    }))
}

fn convert_to_state(
    engine: &Arc<MechEngine>,
    params: &ConvertParams,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<(&'static str, Value), RpcError> {
    match &params.input {
        Value::Object(obj) => {
            if obj.get("kind").and_then(Value::as_str) != Some("state") {
                return Err(RpcError::from_failure(
                    "convert",
                    Failure::refused("convert only accepts kind: match or kind: state"),
                ));
            }
            reject_match_only_opts(params.round, params.apply_actions)?;
            let standalone = engine
                .catalog()
                .parse_standalone_state_json(&params.input)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
            Ok((
                "state",
                convert_standalone_state(engine, &standalone, format)?,
            ))
        }
        Value::String(text) => {
            let bytes = text.as_bytes();
            let kind = mechcore_document::identify(bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
            match kind {
                Kind::State => {
                    reject_match_only_opts(params.round, params.apply_actions)?;
                    let standalone = engine
                        .catalog()
                        .parse_standalone_state_yaml(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    Ok((
                        "state",
                        convert_standalone_state(engine, &standalone, format)?,
                    ))
                }
                Kind::Match => {
                    let json_state = convert_match_to_state(
                        engine,
                        bytes,
                        params.round,
                        params.apply_actions.unwrap_or(false),
                        format,
                        cancel,
                    )?;
                    Ok(("match", json_state))
                }
                other => Err(RpcError::from_failure(
                    "convert",
                    Failure::refused(format!(
                        "convert does not accept {} documents; expected match or state",
                        other.name()
                    )),
                )),
            }
        }
        _ => Err(RpcError::invalid_params(
            "convert",
            Failure::usage("convert input must be a string or JSON object"),
        )),
    }
}

fn convert_to_layout(
    engine: &Arc<MechEngine>,
    params: &ConvertParams,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<(&'static str, Value), RpcError> {
    if params.apply_actions.is_some() {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("apply_actions only applies when converting match to state"),
        ));
    }
    let (source_kind, layout) = match &params.input {
        Value::Object(obj) => {
            if params.round.is_some() {
                return Err(RpcError::invalid_params(
                    "convert",
                    Failure::usage("round only applies when input is kind: match"),
                ));
            }
            let bytes = serde_json::to_vec(&params.input)
                .map_err(|e| RpcError::from_failure("convert", Failure::failed(e.to_string())))?;
            match obj.get("kind").and_then(Value::as_str) {
                Some("layout") => (
                    "layout",
                    engine
                        .catalog()
                        .parse_layout_yaml(&bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?,
                ),
                Some("fight") => {
                    let fight = engine
                        .catalog()
                        .parse_fight_yaml(&bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    ("fight", mechcore_document::fight::project(&fight))
                }
                _ => {
                    return Err(RpcError::from_failure(
                        "convert",
                        Failure::refused("convert to layout only accepts layout, fight, or match"),
                    ));
                }
            }
        }
        Value::String(text) => {
            let bytes = text.as_bytes();
            let kind = mechcore_document::identify(bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
            if kind != Kind::Match && params.round.is_some() {
                return Err(RpcError::invalid_params(
                    "convert",
                    Failure::usage("round only applies when input is kind: match"),
                ));
            }
            match kind {
                Kind::Layout => (
                    "layout",
                    engine
                        .catalog()
                        .parse_layout_yaml(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?,
                ),
                Kind::Fight => {
                    let fight = engine
                        .catalog()
                        .parse_fight_yaml(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    ("fight", mechcore_document::fight::project(&fight))
                }
                Kind::Match => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(RpcError::cancelled("convert"));
                    }
                    let stated_build = mechcore_document::migrate::peek_build(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    engine
                        .catalog()
                        .require_build(stated_build.as_deref())
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    let layout = crate::convert::match_layout(engine, bytes, params.round)
                        .map_err(|f| RpcError::from_failure("convert", f))?;
                    ("match", layout)
                }
                other => {
                    return Err(RpcError::from_failure(
                        "convert",
                        Failure::refused(format!(
                            "convert to layout does not accept {} documents; expected layout, fight, or match",
                            other.name()
                        )),
                    ));
                }
            }
        }
        _ => {
            return Err(RpcError::invalid_params(
                "convert",
                Failure::usage("convert input must be a string or JSON object"),
            ));
        }
    };
    let value = engine
        .scope(|| mechcore_document::layout::to_json_value(layout, format))
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
    Ok((source_kind, value))
}

fn convert_to_fight(
    engine: &Arc<MechEngine>,
    params: &ConvertParams,
    format: MatchFormat,
) -> Result<(&'static str, Value), RpcError> {
    if params.round.is_some() || params.apply_actions.is_some() {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("round and apply_actions only apply when input is kind: match"),
        ));
    }
    let fight = match &params.input {
        Value::Object(obj) => {
            if obj.get("kind").and_then(Value::as_str) != Some("fight") {
                return Err(RpcError::from_failure(
                    "convert",
                    Failure::refused("convert to fight only accepts kind: fight"),
                ));
            }
            let bytes = serde_json::to_vec(&params.input)
                .map_err(|e| RpcError::from_failure("convert", Failure::failed(e.to_string())))?;
            engine
                .catalog()
                .parse_fight_yaml(&bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        }
        Value::String(text) => {
            let bytes = text.as_bytes();
            let kind = mechcore_document::identify(bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
            if kind != Kind::Fight {
                return Err(RpcError::from_failure(
                    "convert",
                    Failure::refused(format!(
                        "convert to fight does not accept {} documents; expected fight",
                        kind.name()
                    )),
                ));
            }
            engine
                .catalog()
                .parse_fight_yaml(bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        }
        _ => {
            return Err(RpcError::invalid_params(
                "convert",
                Failure::usage("convert input must be a string or JSON object"),
            ));
        }
    };
    let value = engine
        .catalog()
        .fight_to_json_value(fight, format)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
    Ok(("fight", value))
}

fn convert_to_match(
    engine: &Arc<MechEngine>,
    params: &ConvertParams,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<(&'static str, Value), RpcError> {
    if params.round.is_some() || params.apply_actions.is_some() {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("round and apply_actions do not apply when converting to match"),
        ));
    }
    let Value::String(text) = &params.input else {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("convert to match requires a YAML match stream string"),
        ));
    };
    let bytes = text.as_bytes();
    let kind = mechcore_document::identify(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
    if kind != Kind::Match {
        return Err(RpcError::from_failure(
            "convert",
            Failure::refused(format!(
                "convert to match does not accept {} documents; expected match",
                kind.name()
            )),
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("convert"));
    }
    let segments = mechcore_document::r#match::segments_json(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        .ok_or_else(|| {
            RpcError::from_failure("convert", Failure::refused("input is not a match document"))
        })?;
    let stated_build = segments.header.get("build").and_then(Value::as_str);
    engine
        .catalog()
        .require_build(stated_build)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("convert"));
    }
    let game = engine
        .catalog()
        .parse_match_yaml(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        .ok_or_else(|| {
            RpcError::from_failure("convert", Failure::refused("input is not a match document"))
        })?;

    let opening_state = if segments.opening_state.is_some() {
        let standalone = engine
            .scope(|| StandaloneState::from_match_round(&game, 0))
            .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
        Some(convert_standalone_state(engine, &standalone, format)?)
    } else {
        None
    };

    let mut rounds = Vec::with_capacity(segments.rounds.len());
    for r in segments.rounds {
        if cancel.load(Ordering::Relaxed) {
            return Err(RpcError::cancelled("convert"));
        }
        let standalone = engine
            .scope(|| StandaloneState::from_match_round(&game, r.round))
            .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
        let state_json = convert_standalone_state(engine, &standalone, format)?;
        rounds.push(json!({
            "round": r.round,
            "state": state_json,
            "actions": r.actions,
        }));
    }
    let result = segments
        .result
        .map(|res| serde_json::to_value(res).map_err(|e| e.to_string()))
        .transpose()
        .map_err(|e| RpcError::from_failure("convert", Failure::failed(e)))?;

    Ok((
        "match",
        json!({
            "header": segments.header,
            "opening_state": opening_state,
            "opening": segments.opening,
            "rounds": rounds,
            "result": result,
        }),
    ))
}

fn reject_match_only_opts(round: Option<i32>, apply_actions: Option<bool>) -> Result<(), RpcError> {
    if round.is_some() || apply_actions.is_some() {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("round and apply_actions only apply when input is kind: match"),
        ));
    }
    Ok(())
}

fn convert_standalone_state(
    engine: &Arc<MechEngine>,
    standalone: &StandaloneState,
    format: MatchFormat,
) -> Result<Value, RpcError> {
    engine
        .scope(|| standalone.to_json_value(format, false))
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))
}

fn convert_match_to_state(
    engine: &Arc<MechEngine>,
    bytes: &[u8],
    requested_round: Option<i32>,
    apply_actions: bool,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<Value, RpcError> {
    let segments = mechcore_document::r#match::segments_json(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        .ok_or_else(|| {
            RpcError::from_failure("convert", Failure::refused("input is not a match document"))
        })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("convert"));
    }
    let game = engine
        .catalog()
        .parse_match_yaml(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        .ok_or_else(|| {
            RpcError::from_failure("convert", Failure::refused("input is not a match document"))
        })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("convert"));
    }

    let target_round = match requested_round {
        Some(r) => r,
        None => {
            if let Some(last) = segments.rounds.last() {
                last.round
            } else if segments.opening_state.is_some() {
                0
            } else {
                return Err(RpcError::from_failure(
                    "convert",
                    Failure::refused("match stream contains no state segment"),
                ));
            }
        }
    };

    let standalone = engine
        .scope(|| StandaloneState::from_match_round(&game, target_round))
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;

    if !apply_actions {
        return engine
            .scope(|| standalone.to_json_value(format, false))
            .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)));
    }

    let has_actions = if target_round == 0 {
        segments.opening.is_some()
    } else {
        segments
            .rounds
            .iter()
            .find(|r| r.round == target_round)
            .is_some_and(|r| r.actions.is_some())
    };
    if !has_actions {
        return Err(RpcError::from_failure(
            "convert",
            Failure::refused(format!(
                "round {target_round} has no action segment to apply"
            )),
        ));
    }
    if standalone.is_terminal() {
        return Err(RpcError::from_failure(
            "convert",
            Failure::refused(format!(
                "round {target_round} is terminal and has no actions"
            )),
        ));
    }

    apply_match_round_actions(engine, &game, target_round, standalone, format, cancel)
}

fn apply_match_round_actions(
    engine: &Arc<MechEngine>,
    game: &Match,
    target_round: i32,
    standalone: StandaloneState,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<Value, RpcError> {
    let turn_actions = extract_match_round_actions(game, target_round)?;
    let ctx = engine
        .state_context(standalone)
        .map_err(|e| engine_rpc_error("convert", e))?;
    let (blue_state, _) = ctx
        .step_side_actions(Side::Blue, &turn_actions.blue, cancel)
        .map_err(|e| engine_rpc_error("convert", e))?;
    let (red_state, _) = ctx
        .step_side_actions(Side::Red, &turn_actions.red, cancel)
        .map_err(|e| engine_rpc_error("convert", e))?;
    let blue_conceded = turn_actions.blue.contains(&Action::Concede);
    let red_conceded = turn_actions.red.contains(&Action::Concede);
    if blue_conceded && red_conceded {
        return Err(RpcError::from_failure(
            "convert",
            Failure::refused("both sides conceded in the same round"),
        ));
    }
    let either_conceded = blue_conceded || red_conceded;
    ctx.finish_side_actions(Side::Blue, &turn_actions.blue, &blue_state, either_conceded)
        .map_err(|e| engine_rpc_error("convert", e))?;
    ctx.finish_side_actions(Side::Red, &turn_actions.red, &red_state, either_conceded)
        .map_err(|e| engine_rpc_error("convert", e))?;

    let deployed = ctx.with_updated_sides(Some(blue_state), Some(red_state), [true, true]);
    engine
        .scope(|| deployed.to_json_value(format, false))
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))
}

fn extract_match_round_actions(game: &Match, target_round: i32) -> Result<TurnActions, RpcError> {
    if target_round == 0 {
        return Ok(TurnActions {
            blue: game.blue.opening.action().into_iter().collect(),
            red: game.red.opening.action().into_iter().collect(),
        });
    }
    game.turns
        .iter()
        .find(|t| t.round == target_round)
        .map(|t| t.actions.clone())
        .ok_or_else(|| {
            RpcError::from_failure(
                "convert",
                Failure::refused(format!("match has no round {target_round}")),
            )
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActParams {
    context: Value,
    #[serde(default)]
    actions: Option<ActActions>,
    #[serde(default)]
    expanded: Option<bool>,
}

fn deserialize_present_actions<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Value>>, D::Error> {
    Vec::<Value>::deserialize(deserializer).map(Some)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ActActions {
    #[serde(default, deserialize_with = "deserialize_present_actions")]
    blue: Option<Vec<Value>>,
    #[serde(default, deserialize_with = "deserialize_present_actions")]
    red: Option<Vec<Value>>,
}

/// Executes stateless `act` dry-run validation & deployment transition.
pub(crate) fn run_act(
    engine: &Arc<MechEngine>,
    params: Option<Value>,
    refs: &RefStore,
    cancel: &AtomicBool,
) -> Result<Value, RpcError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("act"));
    }
    let Some(params_val) = params else {
        return Err(RpcError::invalid_params(
            "act",
            Failure::usage("act requires params"),
        ));
    };
    let params: ActParams = serde_json::from_value(params_val)
        .map_err(|e| RpcError::invalid_params("act", Failure::usage(e.to_string())))?;
    let ctx = resolve_context(engine, params.context, refs, "act")?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("act"));
    }
    if ctx.state.is_terminal() {
        return Err(RpcError::from_failure(
            "act",
            Failure::refused("state is already terminal (reactor_core <= 0)"),
        ));
    }
    let actions = params.actions.unwrap_or_default();

    let (blue_state, red_state) = match (actions.blue.as_deref(), actions.red.as_deref()) {
        (Some(blue_raw), Some(red_raw)) => {
            let (blue_actions, blue_state, _) = ctx
                .step_raw_side_actions(Side::Blue, blue_raw, cancel)
                .map_err(|e| engine_rpc_error("act", e))?;
            let (red_actions, red_state, _) = ctx
                .step_raw_side_actions(Side::Red, red_raw, cancel)
                .map_err(|e| engine_rpc_error("act", e))?;
            let blue_conceded = blue_actions.contains(&Action::Concede);
            let red_conceded = red_actions.contains(&Action::Concede);
            if blue_conceded && red_conceded {
                return Err(RpcError::from_failure(
                    "act",
                    Failure::refused("a round ends on its first concession"),
                ));
            }
            let either_conceded = blue_conceded || red_conceded;
            ctx.finish_side_actions(Side::Blue, &blue_actions, &blue_state, either_conceded)
                .map_err(|e| engine_rpc_error("act", e))?;
            ctx.finish_side_actions(Side::Red, &red_actions, &red_state, either_conceded)
                .map_err(|e| engine_rpc_error("act", e))?;
            (Some(blue_state), Some(red_state))
        }
        (Some(blue_raw), None) => {
            let (actions, blue_state, _) = ctx
                .step_raw_side_actions(Side::Blue, blue_raw, cancel)
                .map_err(|e| engine_rpc_error("act", e))?;
            let conceded = actions.contains(&Action::Concede);
            ctx.finish_side_actions(Side::Blue, &actions, &blue_state, conceded)
                .map_err(|e| engine_rpc_error("act", e))?;
            (Some(blue_state), None)
        }
        (None, Some(red_raw)) => {
            let (actions, red_state, _) = ctx
                .step_raw_side_actions(Side::Red, red_raw, cancel)
                .map_err(|e| engine_rpc_error("act", e))?;
            let conceded = actions.contains(&Action::Concede);
            ctx.finish_side_actions(Side::Red, &actions, &red_state, conceded)
                .map_err(|e| engine_rpc_error("act", e))?;
            (None, Some(red_state))
        }
        (None, None) => (None, None),
    };

    let next = ctx.with_updated_sides(blue_state, red_state, [true, true]);
    let format = if params.expanded.unwrap_or(true) {
        MatchFormat::Expanded
    } else {
        MatchFormat::Compact
    };
    let state_json = engine
        .scope(|| next.to_json_value(format, true))
        .map_err(|e| RpcError::from_failure("act", Failure::refused(e)))?;

    Ok(json!({ "state": state_json }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimParams {
    context: Value,
    #[serde(default)]
    actions: Option<SimActions>,
    #[serde(default)]
    seed: Option<i32>,
    #[serde(default)]
    until: Option<Value>,
    #[serde(default)]
    collect: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SimActions {
    blue: Vec<Value>,
    red: Vec<Value>,
}

struct PreparedStateFight {
    #[cfg(feature = "timeline")]
    turn_actions: TurnActions,
    #[cfg(feature = "timeline")]
    deployed: State,
    layout: Layout,
    #[cfg(feature = "timeline")]
    seed: i32,
    warnings: Vec<String>,
}

enum PreparedStateCombat {
    NoFight {
        #[cfg(feature = "timeline")]
        conceded: bool,
    },
    Fight(Box<PreparedStateFight>),
}

fn prepare_state_combat(
    engine: &Arc<MechEngine>,
    ctx: &StateContext,
    actions: &SimActions,
    seed_override: Option<i32>,
    operation: &str,
    cancel: &AtomicBool,
) -> Result<PreparedStateCombat, RpcError> {
    if ctx.state.is_terminal() {
        return Err(RpcError::from_failure(
            operation,
            Failure::refused("state is already terminal (reactor_core <= 0)"),
        ));
    }
    let (blue_actions, blue_state, mut warnings) = ctx
        .step_raw_side_actions(Side::Blue, &actions.blue, cancel)
        .map_err(|e| engine_rpc_error(operation, e))?;
    let (red_actions, red_state, red_warnings) = ctx
        .step_raw_side_actions(Side::Red, &actions.red, cancel)
        .map_err(|e| engine_rpc_error(operation, e))?;
    warnings.extend(red_warnings);

    let blue_conceded = blue_actions.contains(&Action::Concede);
    let red_conceded = red_actions.contains(&Action::Concede);
    if blue_conceded && red_conceded {
        return Err(RpcError::from_failure(
            operation,
            Failure::refused("a round ends on its first concession"),
        ));
    }
    let either_conceded = blue_conceded || red_conceded;
    ctx.finish_side_actions(Side::Blue, &blue_actions, &blue_state, either_conceded)
        .map_err(|e| engine_rpc_error(operation, e))?;
    ctx.finish_side_actions(Side::Red, &red_actions, &red_state, either_conceded)
        .map_err(|e| engine_rpc_error(operation, e))?;

    if ctx.round() == 0 || either_conceded {
        return Ok(PreparedStateCombat::NoFight {
            #[cfg(feature = "timeline")]
            conceded: either_conceded,
        });
    }

    let seed = seed_override.unwrap_or(ctx.state.seed);
    let opening = ctx.round_state();
    let deployed = State {
        blue: blue_state,
        red: red_state,
        ..State::default()
    };
    let layout = engine
        .scope(|| {
            mechcore_document::project::project_standalone(
                &opening,
                &deployed,
                ctx.round(),
                ctx.state.effective_build_in(engine.catalog()),
                ctx.state.map_id,
                Some(seed),
            )
        })
        .map_err(|e| RpcError::from_failure(operation, Failure::refused(e)))?;

    Ok(PreparedStateCombat::Fight(Box::new(PreparedStateFight {
        #[cfg(feature = "timeline")]
        turn_actions: TurnActions {
            blue: blue_actions,
            red: red_actions,
        },
        #[cfg(feature = "timeline")]
        deployed,
        layout,
        #[cfg(feature = "timeline")]
        seed,
        warnings,
    })))
}

/// Executes stateless `simulate` (including tick-0 `preview` and limited battle observation).
pub(crate) fn run_simulate(
    engine: &Arc<MechEngine>,
    params: Option<Value>,
    refs: &RefStore,
    cancel: &AtomicBool,
    parallelism: mechcore_engine::Parallelism,
) -> Result<Value, RpcError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("simulate"));
    }
    let Some(params_val) = params else {
        return Err(RpcError::invalid_params(
            "simulate",
            Failure::usage("simulate requires params"),
        ));
    };
    let params: SimParams = serde_json::from_value(params_val)
        .map_err(|e| RpcError::invalid_params("simulate", Failure::usage(e.to_string())))?;

    if params.seed == Some(0) {
        return Err(RpcError::invalid_params(
            "simulate",
            Failure::usage("seed 0 is not valid for reproducible simulation"),
        ));
    }
    let is_tick_zero = matches!(
        params.until.as_ref(),
        Some(Value::Object(map)) if map.get("tick").and_then(Value::as_u64) == Some(0)
    );
    let plan = mechcore_engine::ObservationPlan::parse(params.until, params.collect)
        .map_err(|e| RpcError::invalid_params("simulate", Failure::usage(e)))?;

    let resolved = resolve_sim_context(engine, params.context, refs, "simulate")?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("simulate"));
    }
    let (layout, warnings) = match resolved {
        SimContext::Layout(mut layout) => {
            if params.actions.is_some() {
                return Err(RpcError::invalid_params(
                    "simulate",
                    Failure::usage("actions are not allowed when context is \"layout\""),
                ));
            }
            if let Some(seed) = params.seed {
                layout.seed = Some(seed);
            }
            (*layout, Vec::new())
        }
        SimContext::State(ctx) => match prepare_state_combat(
            engine,
            &ctx,
            &params.actions.unwrap_or_default(),
            params.seed,
            "simulate",
            cancel,
        )? {
            PreparedStateCombat::NoFight { .. } => {
                return Ok(json!({
                    "tick": 0,
                    "stop": "no_fight",
                    "settled": false,
                    "collect": {},
                }));
            }
            PreparedStateCombat::Fight(prepared) => (prepared.layout, prepared.warnings),
        },
    };

    let observation = engine
        .simulate_observed(layout, is_tick_zero, plan, cancel, parallelism)
        .map_err(|e| engine_rpc_error("simulate", e))?;

    let mut response = json!({
        "tick": observation.tick,
        "settled": observation.settled,
    });
    response["stop"] = observation.stop;
    response["collect"] = Value::Object(observation.collect);
    if !warnings.is_empty() {
        response["warnings"] = json!(warnings);
    }
    Ok(response)
}

#[cfg(feature = "timeline")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimelineParams {
    context: Value,
    #[serde(default)]
    actions: Option<SimActions>,
    #[serde(default)]
    seed: Option<i32>,
    #[serde(default)]
    view: Option<TimelineView>,
}

#[cfg(feature = "timeline")]
#[derive(Serialize)]
struct TimelineRpcResult<'a> {
    pack_fingerprint: &'a str,
    round: i32,
    view: TimelineView,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: &'a Vec<String>,
    timeline: &'a Timeline,
}

/// Executes stateless `timeline` simulation for a `layout` or `state` + `actions` context,
/// streaming the result directly into a pre-serialized [`serde_json::value::RawValue`].
#[cfg(feature = "timeline")]
pub(crate) fn run_timeline(
    engine: &Arc<MechEngine>,
    params: Option<Value>,
    refs: &RefStore,
    cancel: &AtomicBool,
    parallelism: mechcore_engine::Parallelism,
) -> Result<RpcOutput, RpcError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("timeline"));
    }
    let Some(params_val) = params else {
        return Err(RpcError::invalid_params(
            "timeline",
            Failure::usage("timeline requires params"),
        ));
    };
    let params: TimelineParams = serde_json::from_value(params_val)
        .map_err(|e| RpcError::invalid_params("timeline", Failure::usage(e.to_string())))?;

    if params.seed == Some(0) {
        return Err(RpcError::invalid_params(
            "timeline",
            Failure::usage("seed 0 is not valid for reproducible simulation"),
        ));
    }
    let view = params.view.unwrap_or_default();
    let resolved = resolve_sim_context(engine, params.context, refs, "timeline")?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("timeline"));
    }

    let (mut computed, mut warnings) = match resolved {
        SimContext::Layout(layout) => {
            if params.actions.is_some() {
                return Err(RpcError::invalid_params(
                    "timeline",
                    Failure::usage("actions are not allowed when context is \"layout\""),
                ));
            }
            let computed = engine
                .timeline_from_layout(&layout, params.seed, parallelism, cancel)
                .map_err(|e| engine_rpc_error("timeline", e))?;
            (computed, Vec::new())
        }
        SimContext::State(ctx) => match prepare_state_combat(
            engine,
            &ctx,
            &params.actions.unwrap_or_default(),
            params.seed,
            "timeline",
            cancel,
        )? {
            PreparedStateCombat::NoFight { conceded } => {
                let reason = if conceded {
                    "conceded round holds no combat to simulate"
                } else {
                    "round 0 holds no combat to simulate"
                };
                return Err(RpcError::from_failure("timeline", Failure::refused(reason)));
            }
            PreparedStateCombat::Fight(prepared) => {
                let seed_source = if params.seed.is_some() {
                    "external"
                } else {
                    "state"
                };
                let computed = engine
                    .timeline_from_state(
                        &ctx,
                        &prepared.turn_actions,
                        [&prepared.deployed.blue, &prepared.deployed.red],
                        &prepared.layout,
                        prepared.seed,
                        seed_source,
                        parallelism,
                        cancel,
                    )
                    .map_err(|e| engine_rpc_error("timeline", e))?;
                (computed, prepared.warnings)
            }
        },
    };

    warnings.append(&mut computed.warnings);
    computed.timeline.apply_view(view);
    let pack_fingerprint = &engine.catalog().fingerprint;
    let payload = TimelineRpcResult {
        pack_fingerprint,
        round: computed.timeline.round,
        view,
        seed: computed.seed,
        seed_source: computed.seed_source,
        warnings: &warnings,
        timeline: &computed.timeline,
    };
    let raw = serde_json::value::to_raw_value(&payload)
        .map_err(|e| RpcError::from_failure("timeline", Failure::failed(e.to_string())))?;
    Ok(RpcOutput::Raw(raw))
}

/// Queued blocking RPC job dispatched onto [`ComputePool`].
pub(crate) enum ComputeJob {
    Convert {
        params: Option<Value>,
    },
    Act {
        params: Option<Value>,
        refs: Arc<RefStore>,
    },
    Simulate {
        params: Option<Value>,
        refs: Arc<RefStore>,
    },
    #[cfg(feature = "timeline")]
    Timeline {
        params: Option<Value>,
        refs: Arc<RefStore>,
    },
}

impl ComputeJob {
    const fn operation(&self) -> &'static str {
        match self {
            Self::Convert { .. } => "convert",
            Self::Act { .. } => "act",
            Self::Simulate { .. } => "simulate",
            #[cfg(feature = "timeline")]
            Self::Timeline { .. } => "timeline",
        }
    }

    fn execute(
        self,
        engine: &Arc<MechEngine>,
        cancel: &AtomicBool,
        parallelism: mechcore_engine::Parallelism,
    ) -> Result<RpcOutput, RpcError> {
        match self {
            Self::Convert { params } => run_convert(engine, params, cancel).map(RpcOutput::Value),
            Self::Act { params, refs } => {
                run_act(engine, params, &refs, cancel).map(RpcOutput::Value)
            }
            Self::Simulate { params, refs } => {
                run_simulate(engine, params, &refs, cancel, parallelism).map(RpcOutput::Value)
            }
            #[cfg(feature = "timeline")]
            Self::Timeline { params, refs } => {
                run_timeline(engine, params, &refs, cancel, parallelism)
            }
        }
    }
}

struct QueuedTask {
    id: RequestId,
    job: ComputeJob,
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

struct InFlight {
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    queued: bool,
    operation: &'static str,
}

/// Shared bounded compute runtime (single Rayon thread pool + slot semaphore + active job
/// counter) shared across `ComputePool` instances in a process (`rpc`, `solve`, `arena`) so
/// inter-fight concurrency and intra-fight work-stealing never oversubscribe CPU cores.
#[derive(Clone)]
pub(crate) struct ComputeRuntime {
    engine: Arc<MechEngine>,
    max_threads: usize,
    slots: Arc<Semaphore>,
    pool: Arc<rayon::ThreadPool>,
    active_jobs: Arc<AtomicUsize>,
}

impl ComputeRuntime {
    pub(crate) fn new(parallel: usize, engine: Arc<MechEngine>) -> Self {
        let max_threads = parallel.max(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(max_threads)
            .thread_name(|index| format!("mechcore-compute-{index}"))
            .build()
            .expect("building mechcore compute rayon thread pool");
        Self {
            engine,
            max_threads,
            slots: Arc::new(Semaphore::new(max_threads)),
            pool: Arc::new(pool),
            active_jobs: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(crate) fn engine(&self) -> &Arc<MechEngine> {
        &self.engine
    }

    fn parallelism(&self) -> mechcore_engine::Parallelism {
        if self.max_threads <= 1 {
            mechcore_engine::Parallelism::Serial
        } else {
            mechcore_engine::Parallelism::Adaptive {
                active_jobs: Arc::clone(&self.active_jobs),
                max_threads: self.max_threads,
            }
        }
    }
}

struct ActiveJobGuard(Arc<AtomicUsize>);

impl ActiveJobGuard {
    fn enter(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(counter))
    }
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Bounded FIFO + shared Rayon threadpool scheduler for concurrent compute RPCs.
pub(crate) struct ComputePool {
    parallel: usize,
    runtime: ComputeRuntime,
    queue: VecDeque<QueuedTask>,
    running: JoinSet<(RequestId, Result<RpcOutput, RpcError>)>,
    in_flight: HashMap<RequestId, InFlight>,
}

impl ComputePool {
    pub(crate) fn new(parallel: usize, engine: Arc<MechEngine>) -> Self {
        let cap = parallel.max(1);
        Self::with_runtime(cap, ComputeRuntime::new(cap, engine))
    }

    pub(crate) fn with_runtime(parallel: usize, runtime: ComputeRuntime) -> Self {
        Self {
            parallel: parallel.max(1),
            runtime,
            queue: VecDeque::new(),
            running: JoinSet::new(),
            in_flight: HashMap::new(),
        }
    }

    pub(crate) fn engine(&self) -> &Arc<MechEngine> {
        self.runtime.engine()
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.queue.is_empty() && self.running.is_empty()
    }

    pub(crate) fn is_running_empty(&self) -> bool {
        self.running.is_empty()
    }

    pub(crate) fn contains_id(&self, id: &RequestId) -> bool {
        self.in_flight.contains_key(id)
    }

    /// Enqueues a compute job if `id` is not already in flight.
    /// Returns `Some(error_response_err)` synchronously on duplicate in-flight ID.
    pub(crate) fn enqueue(&mut self, id: RequestId, job: ComputeJob) -> Option<RpcError> {
        let operation = job.operation();
        if self.in_flight.contains_key(&id) {
            return Some(RpcError::invalid_params(
                operation,
                Failure::usage("duplicate in-flight request id"),
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        self.in_flight.insert(
            id.clone(),
            InFlight {
                cancel: Arc::clone(&cancel),
                cancel_notify: Arc::clone(&cancel_notify),
                queued: true,
                operation,
            },
        );
        self.queue.push_back(QueuedTask {
            id,
            job,
            cancel,
            cancel_notify,
        });
        self.pump();
        None
    }

    /// Cancels `id` if queued or running; ignores unknown/completed IDs.
    /// If `id` was still in the FIFO queue, removes it and immediately returns
    /// `(id, Err(Cancelled))` so the caller writes `-32800` right away.
    pub(crate) fn cancel(&mut self, id: &RequestId) -> Option<(RequestId, RpcError)> {
        let entry = self.in_flight.get_mut(id)?;
        entry.cancel.store(true, Ordering::Relaxed);
        entry.cancel_notify.notify_one();
        if entry.queued {
            let operation = entry.operation;
            self.in_flight.remove(id);
            if let Some(pos) = self.queue.iter().position(|t| &t.id == id) {
                let removed = self.queue.remove(pos).expect("located item");
                return Some((removed.id, RpcError::cancelled(operation)));
            }
        }
        None
    }

    /// Cancels all queued and running tasks and drains tracking structures.
    pub(crate) fn cancel_all(&mut self) {
        self.queue.clear();
        for (_, entry) in self.in_flight.drain() {
            entry.cancel.store(true, Ordering::Relaxed);
            entry.cancel_notify.notify_one();
        }
    }

    /// Awaits the next finished worker job and pumps queued work into the freed slot.
    pub(crate) async fn next_completed(
        &mut self,
    ) -> Option<Result<(RequestId, Result<RpcOutput, RpcError>), tokio::task::JoinError>> {
        let joined = self.running.join_next().await?;
        if let Ok((ref id, _)) = joined {
            self.in_flight.remove(id);
        }
        self.pump();
        Some(joined)
    }

    fn pump(&mut self) {
        while self.running.len() < self.parallel {
            let Some(task) = self.queue.pop_front() else {
                break;
            };
            if let Some(entry) = self.in_flight.get_mut(&task.id) {
                entry.queued = false;
            }
            let id = task.id;
            let cancel = task.cancel;
            let notify = task.cancel_notify;
            let job = task.job;
            let operation = job.operation();
            let runtime = self.runtime.clone();
            self.running.spawn(async move {
                if cancel.load(Ordering::Relaxed) {
                    return (id, Err(RpcError::cancelled(operation)));
                }
                let permit = tokio::select! {
                    biased;
                    () = notify.notified() => {
                        return (id, Err(RpcError::cancelled(operation)));
                    }
                    acquired = Arc::clone(&runtime.slots).acquire_owned() => match acquired {
                        Ok(permit) => permit,
                        Err(_) => return (id, Err(RpcError::cancelled(operation))),
                    }
                };
                if cancel.load(Ordering::Relaxed) {
                    return (id, Err(RpcError::cancelled(operation)));
                }
                let cancel_exec = Arc::clone(&cancel);
                let parallelism = runtime.parallelism();
                let active_jobs = Arc::clone(&runtime.active_jobs);
                let engine = Arc::clone(&runtime.engine);
                let (tx, rx) = oneshot::channel();
                runtime.pool.spawn(move || {
                    let _permit = permit;
                    let _active = ActiveJobGuard::enter(&active_jobs);
                    let res = job.execute(&engine, &cancel_exec, parallelism);
                    let out = if cancel_exec.load(Ordering::Relaxed) {
                        Err(RpcError::cancelled(operation))
                    } else {
                        res
                    };
                    let _ = tx.send(out);
                });
                match rx.await {
                    Ok(res) => (id, res),
                    Err(_) => (
                        id,
                        Err(RpcError::from_failure(
                            operation,
                            Failure::failed("compute worker terminated unexpectedly"),
                        )),
                    ),
                }
            });
        }
    }
}
