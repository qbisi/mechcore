//! Stateless calculation engine and parallel worker pool shared by
//! `mechcore rpc`, `mechcore solve`, and `mechcore arena`.

use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use mechcore_document::{
    CompiledCatalog,
    r#match::{Action, Match, MatchFormat, Offers, OpeningOffer, SideState, State, TurnActions},
    project::InitializationHistory,
    standalone::{StandaloneBody, StandaloneOpeningSide, StandaloneState},
    transition,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, Semaphore, oneshot},
    task::JoinSet,
};

use crate::{
    cli::Failure,
    kind::Kind,
    rpc::wire::{RequestId, RpcError},
    side::Side,
};

/// Pre-parsed immutable standalone state context referenced by `context.state` or `context.ref`.
#[derive(Clone)]
pub(crate) struct StateContext {
    pub(crate) state: StandaloneState,
    catalog: Arc<CompiledCatalog>,
}

pub(crate) type RefStore = HashMap<String, Arc<StateContext>>;

impl StateContext {
    pub(crate) fn from_standalone(state: StandaloneState) -> Result<Self, Failure> {
        mechcore_document::economy::require_current_build(Some(state.effective_build()))
            .map_err(Failure::refused)?;
        let catalog = Arc::clone(CompiledCatalog::embedded().map_err(Failure::failed)?);
        Ok(Self { state, catalog })
    }

    pub(crate) fn from_json_state(value: &Value) -> Result<Self, Failure> {
        if !value.is_object() {
            return Err(Failure::usage("context.state must be a JSON object"));
        }
        let state = StandaloneState::from_json_value(value).map_err(Failure::refused)?;
        Self::from_standalone(state)
    }

    pub(crate) const fn round(&self) -> i32 {
        self.state.round
    }

    fn offers(&self) -> Option<&Offers> {
        match &self.state.body {
            StandaloneBody::Opening(_) => None,
            StandaloneBody::Round(r) => r.state.reinforce_offers.as_ref(),
        }
    }

    fn opening_side(&self, side: Side) -> Option<&StandaloneOpeningSide> {
        match &self.state.body {
            StandaloneBody::Opening(o) => Some(match side {
                Side::Blue => &o.blue,
                Side::Red => &o.red,
            }),
            StandaloneBody::Round(_) => None,
        }
    }

    fn opening_offers(&self, side: Side) -> Option<&[OpeningOffer]> {
        self.opening_side(side).map(|s| s.offers.as_slice())
    }

    fn round_state(&self) -> Cow<'_, State> {
        match &self.state.body {
            StandaloneBody::Opening(o) => {
                let opened = |side: &StandaloneOpeningSide| {
                    let mut base =
                        transition::before_opening(side.reactor_core, side.constructions.clone());
                    if let Some(supply) = side.supply {
                        base.supply = supply;
                    }
                    base.officers.clone_from(&side.officers);
                    if let Some(shop) = &side.shop {
                        base.shop.clone_from(shop);
                    } else {
                        transition::open_allowances(&mut base);
                    }
                    base
                };
                Cow::Owned(State {
                    blue: opened(&o.blue),
                    red: opened(&o.red),
                    ..State::default()
                })
            }
            StandaloneBody::Round(r) => Cow::Borrowed(&r.state),
        }
    }

    fn deployable(&self, opened: &State, side: Side, position: &SideState) -> Result<(), Failure> {
        if self.round() == 0 {
            return Ok(());
        }
        let (blue, red) = match side {
            Side::Blue => (position, &opened.red),
            Side::Red => (&opened.blue, position),
        };
        let deployed = State {
            blue: blue.clone(),
            red: red.clone(),
            ..State::default()
        };
        let layout = mechcore_document::project::project_standalone(
            opened,
            &deployed,
            self.round(),
            self.state.effective_build(),
            self.state.map_id,
            Some(self.state.seed),
        )
        .map_err(Failure::refused)?;
        mechcore_document::compile::compile_placement_layout(layout)
            .map(|_| ())
            .map_err(Failure::refused)
    }

    fn allowed(&self, side: Side, decision: &Action) -> Result<(), Failure> {
        let opening = self.round() == 0;
        match decision {
            Action::ChooseAdvanceTeam {
                index: offer,
                id,
                specialist,
            } => {
                if !opening {
                    return Err(Failure::refused(
                        "an opening is round zero's decision, and this round is not round zero",
                    ));
                }
                if self
                    .opening_side(side)
                    .is_some_and(StandaloneOpeningSide::has_chosen)
                {
                    return Err(Failure::refused(format!(
                        "{} has already chosen its round zero advance team",
                        side.name()
                    )));
                }
                let offers = self
                    .opening_offers(side)
                    .ok_or_else(|| Failure::refused("no opening offers present"))?;
                let dealt = usize::try_from(*offer)
                    .ok()
                    .and_then(|at| offers.get(at))
                    .ok_or_else(|| {
                        Failure::refused(format!(
                            "offer {offer} is not one of the {} {} was dealt",
                            offers.len(),
                            side.name()
                        ))
                    })?;
                if dealt.team != *id || dealt.specialist != *specialist {
                    let held = serde_json::to_string(dealt).unwrap_or_default();
                    return Err(Failure::refused(format!(
                        "offer {offer} holds {held}, and the decision names another"
                    )));
                }
                Ok(())
            }
            _ if opening => Err(Failure::refused(
                "round zero holds one decision, and it is the opening",
            )),
            Action::UpgradeTechnology { unit, tech } => {
                let Some(loadout) = self.state.tech_loadout(side.red()) else {
                    return Ok(());
                };
                let brought = loadout.get(unit).is_some_and(|techs| techs.contains(tech));
                if brought {
                    return Ok(());
                }
                Err(Failure::refused(format!(
                    "technology {tech} is not in the loadout {} brought for unit {unit}",
                    side.name()
                )))
            }
            _ => Ok(()),
        }
    }

    fn apply_action(
        &self,
        opened: &State,
        side: Side,
        before: &SideState,
        decision: &Action,
    ) -> Result<SideState, Failure> {
        self.allowed(side, decision)?;
        transition::check_operation(before, decision)
            .map_err(|unsettled| Failure::refused(unsettled.to_string()))?;
        let mut placement = mechcore_document::landing::placement(side.red());
        let mut after = transition::step_placing(
            &self.catalog.economy,
            before,
            decision,
            self.offers(),
            &mut placement,
        )
        .map_err(|unsettled| Failure::refused(unsettled.to_string()))?;
        mechcore_document::project::record_legacy_pose(before, &mut after);
        self.deployable(opened, side, &after)?;
        transition::check_place(before, decision)
            .map_err(|unsettled| Failure::refused(unsettled.to_string()))?;
        Ok(after)
    }

    fn check_answer(
        &self,
        opened: &State,
        side: Side,
        decisions: &[Action],
        position: &SideState,
        either_conceded: bool,
    ) -> Result<(), Failure> {
        transition::check_reinforcement_finished(position.reinforce_choice, either_conceded)
            .map_err(|error| Failure::refused(error.to_string()))?;
        if self.round() == 0 {
            if self
                .opening_side(side)
                .is_some_and(StandaloneOpeningSide::has_chosen)
            {
                if !decisions.is_empty() {
                    return Err(Failure::refused(
                        "this side has already taken its round zero opening",
                    ));
                }
            } else {
                let [decision] = decisions else {
                    return Err(Failure::refused(
                        "an opening is one decision, and this side has taken another number of them",
                    ));
                };
                let Action::ChooseAdvanceTeam { .. } = decision else {
                    return Err(Failure::refused("round zero's decision is the opening"));
                };
            }
        } else {
            self.deployable(opened, side, position)?;
        }
        Ok(())
    }

    /// Parses and steps `raw_actions` for `side` without yet running cross-side
    /// end-of-sequence checks.
    pub(crate) fn step_side_actions(
        &self,
        operation: &str,
        side: Side,
        raw_actions: &[Value],
        cancel: &AtomicBool,
    ) -> Result<(Vec<Action>, SideState, Vec<String>), RpcError> {
        let round = self.round();
        let opened_state = self.round_state();
        let opened_side = match side {
            Side::Blue => &opened_state.blue,
            Side::Red => &opened_state.red,
        };
        let mut position = opened_side.clone();
        let mut actions = Vec::with_capacity(raw_actions.len());
        let mut history = InitializationHistory::default();

        for (index, value) in raw_actions.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(RpcError::cancelled(operation));
            }
            let step_err = |failure: Failure| {
                RpcError::from_failure(
                    operation,
                    failure.with_details(json!({"side": side, "action_index": index})),
                )
            };
            let action = Action::read_in_round(value, round)
                .map_err(|e| step_err(Failure::usage(e.to_string())))?;
            if actions.last() == Some(&Action::Concede) {
                return Err(step_err(Failure::refused("concede ends the sequence")));
            }
            let next = self
                .apply_action(&opened_state, side, &position, &action)
                .map_err(step_err)?;
            if round > 0 {
                history.record(&position, &next, &action);
            }
            position = next;
            actions.push(action);
        }

        let warnings = if round > 0 {
            history
                .warnings(opened_side, &position)
                .into_iter()
                .map(|w| format!("round {round} {}: {w}", side.name()))
                .collect()
        } else {
            Vec::new()
        };

        Ok((actions, position, warnings))
    }

    /// Verifies end-of-sequence completeness for `side` given whether either side conceded.
    pub(crate) fn finish_side_actions(
        &self,
        operation: &str,
        side: Side,
        actions: &[Action],
        position: &SideState,
        either_conceded: bool,
    ) -> Result<(), RpcError> {
        let opened_state = self.round_state();
        self.check_answer(&opened_state, side, actions, position, either_conceded)
            .map_err(|e| RpcError::from_failure(operation, e.with_details(json!({"side": side}))))
    }

    /// Parses, steps, and validates `raw_actions` for `side` independently.
    pub(crate) fn validate_side_actions(
        &self,
        operation: &str,
        side: Side,
        raw_actions: &[Value],
    ) -> Result<(Vec<Action>, SideState, Vec<String>), RpcError> {
        let never_cancel = AtomicBool::new(false);
        let (actions, position, warnings) =
            self.step_side_actions(operation, side, raw_actions, &never_cancel)?;
        let conceded = actions.contains(&Action::Concede);
        self.finish_side_actions(operation, side, &actions, &position, conceded)?;
        Ok((actions, position, warnings))
    }

    fn with_updated_sides(
        &self,
        blue: Option<SideState>,
        red: Option<SideState>,
        explicit_shop: [bool; 2],
    ) -> StandaloneState {
        let mut next = self.state.clone();
        match &mut next.body {
            StandaloneBody::Opening(opening) => {
                for (side_state, dst) in [(blue, &mut opening.blue), (red, &mut opening.red)] {
                    if let Some(s) = side_state {
                        dst.reactor_core = s.reactor_core;
                        dst.supply = Some(s.supply);
                        dst.officers = s.officers;
                        dst.constructions = s.constructions;
                        dst.shop = Some(s.shop);
                        dst.reinforce_chosen = Some(false);
                    }
                }
            }
            StandaloneBody::Round(round) => {
                if let Some(b) = blue {
                    round.state.blue = b;
                }
                if let Some(r) = red {
                    round.state.red = r;
                }
                round.explicit_shop = explicit_shop;
            }
        }
        next
    }
}

/// Resolves `{"state": <object>}` or `{"ref": "<string>"}`, enforcing strict exclusivity.
fn resolve_context(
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
            StateContext::from_json_state(&state_obj)
                .map(Arc::new)
                .map_err(|f| RpcError::from_failure(operation, f))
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
pub(crate) fn run_convert(params: Option<Value>, cancel: &AtomicBool) -> Result<Value, RpcError> {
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
        ConvertTarget::State => convert_to_state(&params, format, cancel)?,
        ConvertTarget::Layout => convert_to_layout(&params, format, cancel)?,
        ConvertTarget::Fight => convert_to_fight(&params, format)?,
        ConvertTarget::Match => convert_to_match(&params, cancel)?,
    };

    Ok(json!({
        "source_kind": source_kind,
        target.field(): converted,
    }))
}

fn convert_to_state(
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
            let standalone = StandaloneState::from_json_value(&params.input)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
            Ok(("state", convert_standalone_state(&standalone, format)?))
        }
        Value::String(text) => {
            let bytes = text.as_bytes();
            let kind = Kind::of(bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
            match kind {
                Kind::State => {
                    reject_match_only_opts(params.round, params.apply_actions)?;
                    let standalone = StandaloneState::from_yaml_bytes(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    Ok(("state", convert_standalone_state(&standalone, format)?))
                }
                Kind::Match => {
                    let json_state = convert_match_to_state(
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
                    mechcore_document::parse_yaml(&bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?,
                ),
                Some("fight") => {
                    let fight = mechcore_document::fight::parse_yaml(&bytes)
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
            let kind = Kind::of(bytes)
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
                    mechcore_document::parse_yaml(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?,
                ),
                Kind::Fight => {
                    let fight = mechcore_document::fight::parse_yaml(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    ("fight", mechcore_document::fight::project(&fight))
                }
                Kind::Match => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(RpcError::cancelled("convert"));
                    }
                    let stated_build = mechcore_document::upgrade::peek_build(bytes)
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    mechcore_document::economy::require_current_build(stated_build.as_deref())
                        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
                    let layout = crate::convert::match_layout(bytes, params.round)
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
    let value = mechcore_document::layout::to_json_value(layout, format)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
    Ok((source_kind, value))
}

fn convert_to_fight(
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
            mechcore_document::fight::parse_yaml(&bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        }
        Value::String(text) => {
            let bytes = text.as_bytes();
            let kind = Kind::of(bytes)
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
            mechcore_document::fight::parse_yaml(bytes)
                .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        }
        _ => {
            return Err(RpcError::invalid_params(
                "convert",
                Failure::usage("convert input must be a string or JSON object"),
            ));
        }
    };
    let value = mechcore_document::fight::to_json_value(fight, format)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
    Ok(("fight", value))
}

fn convert_to_match(
    params: &ConvertParams,
    cancel: &AtomicBool,
) -> Result<(&'static str, Value), RpcError> {
    if params.round.is_some() || params.apply_actions.is_some() || params.expanded.is_some() {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage(
                "round, apply_actions, and expanded do not apply when converting to match",
            ),
        ));
    }
    let Value::String(text) = &params.input else {
        return Err(RpcError::invalid_params(
            "convert",
            Failure::usage("convert to match requires a YAML match stream string"),
        ));
    };
    let bytes = text.as_bytes();
    let kind =
        Kind::of(bytes).map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;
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
    let segments = mechcore_document::r#match::segments(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        .ok_or_else(|| {
            RpcError::from_failure("convert", Failure::refused("input is not a match document"))
        })?;
    let stated_build = segments
        .header
        .get("build")
        .and_then(serde_yaml::Value::as_str);
    mechcore_document::economy::require_current_build(stated_build)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;

    let header = yaml_to_json(segments.header)
        .map_err(|e| RpcError::from_failure("convert", Failure::failed(e)))?;
    let opening_state = segments
        .opening_state
        .map(yaml_to_json)
        .transpose()
        .map_err(|e| RpcError::from_failure("convert", Failure::failed(e)))?;
    let opening = segments
        .opening
        .map(yaml_to_json)
        .transpose()
        .map_err(|e| RpcError::from_failure("convert", Failure::failed(e)))?;
    let mut rounds = Vec::with_capacity(segments.rounds.len());
    for r in segments.rounds {
        let state = yaml_to_json(r.state)
            .map_err(|e| RpcError::from_failure("convert", Failure::failed(e)))?;
        let actions = r
            .actions
            .map(yaml_to_json)
            .transpose()
            .map_err(|e| RpcError::from_failure("convert", Failure::failed(e)))?;
        rounds.push(json!({
            "round": r.round,
            "state": state,
            "actions": actions,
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
            "header": header,
            "opening_state": opening_state,
            "opening": opening,
            "rounds": rounds,
            "result": result,
        }),
    ))
}

fn yaml_to_json(value: serde_yaml::Value) -> Result<Value, String> {
    match value {
        serde_yaml::Value::Null => Ok(Value::Null),
        serde_yaml::Value::Bool(b) => Ok(Value::Bool(b)),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Number(i.into()))
            } else if let Some(u) = n.as_u64() {
                Ok(Value::Number(u.into()))
            } else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .ok_or_else(|| format!("non-finite YAML number: {n}"))
            } else {
                Err(format!("unsupported YAML number: {n}"))
            }
        }
        serde_yaml::Value::String(s) => Ok(Value::String(s)),
        serde_yaml::Value::Sequence(items) => items
            .into_iter()
            .map(yaml_to_json)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        serde_yaml::Value::Mapping(entries) => {
            let mut map = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                let key = match k {
                    serde_yaml::Value::String(s) => s,
                    serde_yaml::Value::Number(n) => n.to_string(),
                    serde_yaml::Value::Bool(b) => b.to_string(),
                    serde_yaml::Value::Null => "null".to_owned(),
                    other => return Err(format!("unsupported YAML mapping key: {other:?}")),
                };
                map.insert(key, yaml_to_json(v)?);
            }
            Ok(Value::Object(map))
        }
        serde_yaml::Value::Tagged(tagged) => yaml_to_json(tagged.value),
    }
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
    standalone: &StandaloneState,
    format: MatchFormat,
) -> Result<Value, RpcError> {
    standalone
        .to_json_value(format, false)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))
}

fn convert_match_to_state(
    bytes: &[u8],
    requested_round: Option<i32>,
    apply_actions: bool,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<Value, RpcError> {
    let segments = mechcore_document::r#match::segments(bytes)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?
        .ok_or_else(|| {
            RpcError::from_failure("convert", Failure::refused("input is not a match document"))
        })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("convert"));
    }
    let game = mechcore_document::r#match::read(bytes)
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

    let standalone = StandaloneState::from_match_round(&game, target_round)
        .map_err(|e| RpcError::from_failure("convert", Failure::refused(e)))?;

    if !apply_actions {
        return standalone
            .to_json_value(format, false)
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

    apply_match_round_actions(&game, target_round, standalone, format, cancel)
}

fn apply_match_round_actions(
    game: &Match,
    target_round: i32,
    standalone: StandaloneState,
    format: MatchFormat,
    cancel: &AtomicBool,
) -> Result<Value, RpcError> {
    let turn_actions = extract_match_round_actions(game, target_round)?;
    let ctx = StateContext::from_standalone(standalone)
        .map_err(|f| RpcError::from_failure("convert", f))?;
    let blue_raw: Vec<Value> = turn_actions
        .blue
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(|e| RpcError::from_failure("convert", Failure::failed(e.to_string())))?;
    let red_raw: Vec<Value> = turn_actions
        .red
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(|e| RpcError::from_failure("convert", Failure::failed(e.to_string())))?;

    let (blue_actions, blue_state, _) =
        ctx.step_side_actions("convert", Side::Blue, &blue_raw, cancel)?;
    let (red_actions, red_state, _) =
        ctx.step_side_actions("convert", Side::Red, &red_raw, cancel)?;
    let blue_conceded = blue_actions.contains(&Action::Concede);
    let red_conceded = red_actions.contains(&Action::Concede);
    if blue_conceded && red_conceded {
        return Err(RpcError::from_failure(
            "convert",
            Failure::refused("both sides conceded in the same round"),
        ));
    }
    let either_conceded = blue_conceded || red_conceded;
    ctx.finish_side_actions(
        "convert",
        Side::Blue,
        &blue_actions,
        &blue_state,
        either_conceded,
    )?;
    ctx.finish_side_actions(
        "convert",
        Side::Red,
        &red_actions,
        &red_state,
        either_conceded,
    )?;

    let deployed = ctx.with_updated_sides(Some(blue_state), Some(red_state), [true, true]);
    deployed
        .to_json_value(format, false)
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
    let ctx = resolve_context(params.context, refs, "act")?;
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
            let (blue_actions, blue_state, _) =
                ctx.step_side_actions("act", Side::Blue, blue_raw, cancel)?;
            let (red_actions, red_state, _) =
                ctx.step_side_actions("act", Side::Red, red_raw, cancel)?;
            let blue_conceded = blue_actions.contains(&Action::Concede);
            let red_conceded = red_actions.contains(&Action::Concede);
            if blue_conceded && red_conceded {
                return Err(RpcError::from_failure(
                    "act",
                    Failure::refused("a round ends on its first concession"),
                ));
            }
            let either_conceded = blue_conceded || red_conceded;
            ctx.finish_side_actions(
                "act",
                Side::Blue,
                &blue_actions,
                &blue_state,
                either_conceded,
            )?;
            ctx.finish_side_actions("act", Side::Red, &red_actions, &red_state, either_conceded)?;
            (Some(blue_state), Some(red_state))
        }
        (Some(blue_raw), None) => {
            let (actions, blue_state, _) =
                ctx.step_side_actions("act", Side::Blue, blue_raw, cancel)?;
            let conceded = actions.contains(&Action::Concede);
            ctx.finish_side_actions("act", Side::Blue, &actions, &blue_state, conceded)?;
            (Some(blue_state), None)
        }
        (None, Some(red_raw)) => {
            let (actions, red_state, _) =
                ctx.step_side_actions("act", Side::Red, red_raw, cancel)?;
            let conceded = actions.contains(&Action::Concede);
            ctx.finish_side_actions("act", Side::Red, &actions, &red_state, conceded)?;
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
    let state_json = next
        .to_json_value(format, true)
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

/// Executes stateless `simulate` (including tick-0 `preview` and limited battle observation).
pub(crate) fn run_simulate(
    params: Option<Value>,
    refs: &RefStore,
    cancel: &AtomicBool,
    parallelism: mechcore_simulation::Parallelism,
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
    let plan = mechcore_simulation::ObservationPlan::parse(params.until, params.collect)
        .map_err(|e| RpcError::invalid_params("simulate", Failure::usage(e)))?;

    let ctx = resolve_context(params.context, refs, "simulate")?;
    if cancel.load(Ordering::Relaxed) {
        return Err(RpcError::cancelled("simulate"));
    }
    if ctx.state.is_terminal() {
        return Err(RpcError::from_failure(
            "simulate",
            Failure::refused("state is already terminal (reactor_core <= 0)"),
        ));
    }
    let actions = params.actions.unwrap_or_default();

    let (blue_actions, blue_state, mut warnings) =
        ctx.step_side_actions("simulate", Side::Blue, &actions.blue, cancel)?;
    let (red_actions, red_state, red_warnings) =
        ctx.step_side_actions("simulate", Side::Red, &actions.red, cancel)?;
    warnings.extend(red_warnings);

    let blue_conceded = blue_actions.contains(&Action::Concede);
    let red_conceded = red_actions.contains(&Action::Concede);
    if blue_conceded && red_conceded {
        return Err(RpcError::from_failure(
            "simulate",
            Failure::refused("a round ends on its first concession"),
        ));
    }
    let either_conceded = blue_conceded || red_conceded;
    ctx.finish_side_actions(
        "simulate",
        Side::Blue,
        &blue_actions,
        &blue_state,
        either_conceded,
    )?;
    ctx.finish_side_actions(
        "simulate",
        Side::Red,
        &red_actions,
        &red_state,
        either_conceded,
    )?;

    if ctx.round() == 0 || either_conceded {
        return Ok(json!({
            "tick": 0,
            "stop": "no_fight",
            "settled": false,
            "collect": {},
        }));
    }

    let seed = params.seed.unwrap_or(ctx.state.seed);

    let opening = ctx.round_state();
    let deployed = State {
        blue: blue_state,
        red: red_state,
        ..State::default()
    };
    let layout = mechcore_document::project::project_standalone(
        &opening,
        &deployed,
        ctx.round(),
        ctx.state.effective_build(),
        ctx.state.map_id,
        Some(seed),
    )
    .map_err(|e| RpcError::from_failure("simulate", Failure::refused(e)))?;

    execute_simulation(layout, is_tick_zero, plan, &warnings, cancel, parallelism)
}

fn execute_simulation(
    layout: mechcore_document::Layout,
    is_tick_zero: bool,
    plan: mechcore_simulation::ObservationPlan,
    warnings: &[String],
    cancel: &AtomicBool,
    parallelism: mechcore_simulation::Parallelism,
) -> Result<Value, RpcError> {
    mechcore_document::economy::require_current_build(Some(&layout.game_build))
        .map_err(|e| RpcError::from_failure("simulate", Failure::refused(e)))?;

    if is_tick_zero {
        mechcore_document::compile::compile_placement_layout(layout.clone())
    } else {
        mechcore_document::compile_layout(layout.clone())
    }
    .map_err(|e| RpcError::from_failure("simulate", Failure::refused(e)))?;

    let outcome_names = plan.outcome_names();
    let mut observation = plan
        .run_with_parallelism(&layout, cancel, parallelism)
        .map_err(|e| {
            if e.is_cancelled() {
                RpcError::cancelled("simulate")
            } else {
                RpcError::from_failure(
                    "simulate",
                    Failure::unsimulated(&e).with_details(json!({"status": "unresolved"})),
                )
            }
        })?;

    if let Some(evidence) = observation.evidence {
        let fight = crate::outcome::observed_expanded(layout, evidence, observation.tick)
            .map_err(|f| RpcError::from_failure("simulate", f))?;
        for name in outcome_names {
            observation.values.insert(name, json!(fight.outcome));
        }
    }

    let mut response = json!({
        "tick": observation.tick,
        "settled": observation.settled,
    });
    response["stop"] = observation.stop;
    response["collect"] = Value::Object(observation.values.into_iter().collect());
    if !warnings.is_empty() {
        response["warnings"] = json!(warnings);
    }
    Ok(response)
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
}

impl ComputeJob {
    const fn operation(&self) -> &'static str {
        match self {
            Self::Convert { .. } => "convert",
            Self::Act { .. } => "act",
            Self::Simulate { .. } => "simulate",
        }
    }

    fn execute(
        self,
        cancel: &AtomicBool,
        parallelism: mechcore_simulation::Parallelism,
    ) -> Result<Value, RpcError> {
        match self {
            Self::Convert { params } => run_convert(params, cancel),
            Self::Act { params, refs } => run_act(params, &refs, cancel),
            Self::Simulate { params, refs } => run_simulate(params, &refs, cancel, parallelism),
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
    max_threads: usize,
    slots: Arc<Semaphore>,
    pool: Arc<rayon::ThreadPool>,
    active_jobs: Arc<AtomicUsize>,
}

impl ComputeRuntime {
    pub(crate) fn new(parallel: usize) -> Self {
        let max_threads = parallel.max(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(max_threads)
            .thread_name(|index| format!("mechcore-compute-{index}"))
            .build()
            .expect("building mechcore compute rayon thread pool");
        Self {
            max_threads,
            slots: Arc::new(Semaphore::new(max_threads)),
            pool: Arc::new(pool),
            active_jobs: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn parallelism(&self) -> mechcore_simulation::Parallelism {
        if self.max_threads <= 1 {
            mechcore_simulation::Parallelism::Serial
        } else {
            mechcore_simulation::Parallelism::Adaptive {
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

/// Bounded FIFO + shared Rayon threadpool scheduler for concurrent `convert`/`act`/`simulate`.
pub(crate) struct ComputePool {
    parallel: usize,
    runtime: ComputeRuntime,
    queue: VecDeque<QueuedTask>,
    running: JoinSet<(RequestId, Result<Value, RpcError>)>,
    in_flight: HashMap<RequestId, InFlight>,
}

impl ComputePool {
    pub(crate) fn new(parallel: usize) -> Self {
        let cap = parallel.max(1);
        Self::with_runtime(cap, ComputeRuntime::new(cap))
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
    ) -> Option<Result<(RequestId, Result<Value, RpcError>), tokio::task::JoinError>> {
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
                let (tx, rx) = oneshot::channel();
                runtime.pool.spawn(move || {
                    let _permit = permit;
                    let _active = ActiveJobGuard::enter(&active_jobs);
                    let res = job.execute(&cancel_exec, parallelism);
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
