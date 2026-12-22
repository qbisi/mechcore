//! Stateless deployment validation (`StateContext`) and round-by-round match
//! progression (`MatchGame`).

use std::{
    borrow::Cow,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use mechcore_document::{
    CompiledCatalog, Fight, Layout,
    layout::StaticPlacement,
    r#match::{
        Action, FinalCore, Match, MatchResult, MatchSide, Offers, Opening, OpeningOffer, PoolDelta,
        SideState, State, Turn as MatchTurn, TurnActions, Winner,
    },
    opening::{self, Stated, StatedSide, Stream},
    project::InitializationHistory,
    standalone::{
        StandaloneBody, StandaloneOpeningSide, StandaloneRound, StandaloneState, problem_json,
    },
    transition,
};
use mechcore_mcfr::MemoryRecording;
use mechcore_simulation::Parallelism;
use serde_json::{Value, json};

use crate::{
    catalog, document,
    error::{Error, Result},
    outcome,
    side::Side,
    simulate,
};

/// Embedded standard technology loadout used by [`MatchGame::new_match`] when
/// `full_tech_loadout` is `false`.
const DEFAULT_LOADOUT_YAML: &str = include_str!("../default-loadout.yaml");

/// Pre-parsed immutable standalone state context for stateless deployment
/// validation, state transitions, and layout projection.
#[derive(Clone)]
pub struct StateContext {
    pub state: StandaloneState,
    catalog: Arc<CompiledCatalog>,
}

/// Optional per-side action sequences supplied to [`StateContext::act`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ActActions<'a> {
    pub blue: Option<&'a [Action]>,
    pub red: Option<&'a [Action]>,
}

/// Result of applying validated actions onto a [`StateContext`].
#[derive(Clone, Debug)]
pub struct ActResult {
    pub state: StandaloneState,
    pub warnings: Vec<String>,
    pub either_conceded: bool,
}

/// Options controlling stateless cross-round advancement ([`advance`] /
/// [`StateContext::advance`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct AdvanceOptions {
    /// Optional battle seed override for combat rounds (`Some(0)` is rejected as
    /// [`crate::error::ErrorKind::Usage`]). Defaults to `state.seed`.
    pub seed: Option<i32>,
    /// When `true` on a combat round, simulates once in memory and returns the
    /// resulting [`MemoryRecording`] alongside settlement.
    pub capture_recording: bool,
}

/// Result of statelessly advancing one round from a round-opening
/// [`StandaloneState`] and both sides' [`TurnActions`].
pub struct StatelessAdvance {
    /// The round that just completed (`0` for opening, `>= 1` for combat).
    pub round: i32,
    /// Next round's opening [`StandaloneState`], or `None` when the match ended
    /// by concession or reached `max_round` without a reactor core knockout.
    pub next_state: Option<StandaloneState>,
    /// Settled fight document when combat was simulated (`None` on round 0 or concession).
    pub fight: Option<Fight>,
    /// In-memory combat recording when `AdvanceOptions::capture_recording` is `true`.
    pub recording: Option<MemoryRecording>,
    /// Final match result when this round concludes the match.
    pub result: Option<MatchResult>,
    /// Order-sensitivity deployment warnings collected while validating actions.
    pub warnings: Vec<String>,
}

/// Statelessly validates both sides' `actions`, settles the current round
/// (simulating combat when `state.round >= 1`), and returns the next round's
/// opening [`StandaloneState`] (with reinforcements dealt when enabled) and/or
/// final [`MatchResult`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Usage`] when `options.seed == Some(0)`,
/// [`crate::error::ErrorKind::Cancelled`] if `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] if `state` is not a valid current-build
/// non-terminal round-opening state, actions fail validation, or required
/// reinforcement checkpoint metadata (`map_id`, `random_state`) is missing, and
/// [`crate::error::ErrorKind::Failed`] on internal simulation/settlement error.
pub fn advance(
    state: &StandaloneState,
    actions: &TurnActions,
    options: AdvanceOptions,
    cancel: &AtomicBool,
) -> Result<StatelessAdvance> {
    let ctx = StateContext::from_standalone(state.clone())?;
    ctx.advance(actions, options, cancel)
}

impl StateContext {
    /// Builds a context from an already-parsed [`StandaloneState`], enforcing
    /// that its effective build matches `GAME_VERSION`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on build mismatch or
    /// [`crate::error::ErrorKind::Failed`] if the embedded catalog cannot load.
    pub fn from_standalone(state: StandaloneState) -> Result<Self> {
        catalog::require_current_build(Some(state.effective_build()))?;
        let catalog = Arc::clone(catalog::compiled()?);
        Ok(Self { state, catalog })
    }

    /// Parses a JSON `kind: state` object into an immutable [`StateContext`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] if `value` is not a JSON
    /// object, or [`crate::error::ErrorKind::Refused`] if parsing or build
    /// verification fails.
    pub fn from_json_state(value: &Value) -> Result<Self> {
        if !value.is_object() {
            return Err(Error::usage("context.state must be a JSON object"));
        }
        let state = StandaloneState::from_json_value(value).map_err(Error::refused)?;
        Self::from_standalone(state)
    }

    #[must_use]
    pub const fn round(&self) -> i32 {
        self.state.round
    }

    #[must_use]
    pub fn offers(&self) -> Option<&Offers> {
        match &self.state.body {
            StandaloneBody::Opening(_) => None,
            StandaloneBody::Round(r) => r.state.reinforce_offers.as_ref(),
        }
    }

    #[must_use]
    pub fn opening_side(&self, side: Side) -> Option<&StandaloneOpeningSide> {
        match &self.state.body {
            StandaloneBody::Opening(o) => Some(match side {
                Side::Blue => &o.blue,
                Side::Red => &o.red,
            }),
            StandaloneBody::Round(_) => None,
        }
    }

    #[must_use]
    pub fn opening_offers(&self, side: Side) -> Option<&[OpeningOffer]> {
        self.opening_side(side).map(|s| s.offers.as_slice())
    }

    /// Returns the opening round state (synthesizing pre-opening `SideState`
    /// values on round 0).
    #[must_use]
    pub fn round_state(&self) -> Cow<'_, State> {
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

    fn deployable(&self, opened: &State, side: Side, position: &SideState) -> Result<()> {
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
        .map_err(Error::refused)?;
        mechcore_document::compile::compile_placement_layout(layout)
            .map(|_| ())
            .map_err(Error::refused)
    }

    fn allowed(&self, side: Side, decision: &Action) -> Result<()> {
        let opening = self.round() == 0;
        match decision {
            Action::ChooseAdvanceTeam {
                index: offer,
                id,
                specialist,
            } => {
                if !opening {
                    return Err(Error::refused(
                        "an opening is round zero's decision, and this round is not round zero",
                    ));
                }
                if self
                    .opening_side(side)
                    .is_some_and(StandaloneOpeningSide::has_chosen)
                {
                    return Err(Error::refused(format!(
                        "{} has already chosen its round zero advance team",
                        side.name()
                    )));
                }
                let offers = self
                    .opening_offers(side)
                    .ok_or_else(|| Error::refused("no opening offers present"))?;
                let dealt = usize::try_from(*offer)
                    .ok()
                    .and_then(|at| offers.get(at))
                    .ok_or_else(|| {
                        Error::refused(format!(
                            "offer {offer} is not one of the {} {} was dealt",
                            offers.len(),
                            side.name()
                        ))
                    })?;
                if dealt.team != *id || dealt.specialist != *specialist {
                    let held = serde_json::to_string(dealt).unwrap_or_default();
                    return Err(Error::refused(format!(
                        "offer {offer} holds {held}, and the decision names another"
                    )));
                }
                Ok(())
            }
            _ if opening => Err(Error::refused(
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
                Err(Error::refused(format!(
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
    ) -> Result<SideState> {
        self.allowed(side, decision)?;
        transition::check_operation(before, decision)
            .map_err(|unsettled| Error::refused(unsettled.to_string()))?;
        let mut placement = mechcore_document::landing::placement(side.red());
        let mut after = transition::step_placing(
            &self.catalog.economy,
            before,
            decision,
            self.offers(),
            &mut placement,
        )
        .map_err(|unsettled| Error::refused(unsettled.to_string()))?;
        mechcore_document::project::record_legacy_pose(before, &mut after);
        self.deployable(opened, side, &after)?;
        transition::check_place(before, decision)
            .map_err(|unsettled| Error::refused(unsettled.to_string()))?;
        Ok(after)
    }

    fn check_answer(
        &self,
        opened: &State,
        side: Side,
        decisions: &[Action],
        position: &SideState,
        either_conceded: bool,
    ) -> Result<()> {
        transition::check_reinforcement_finished(position.reinforce_choice, either_conceded)
            .map_err(|error| Error::refused(error.to_string()))?;
        if self.round() == 0 {
            if self
                .opening_side(side)
                .is_some_and(StandaloneOpeningSide::has_chosen)
            {
                if !decisions.is_empty() {
                    return Err(Error::refused(
                        "this side has already taken its round zero opening",
                    ));
                }
            } else {
                let [decision] = decisions else {
                    return Err(Error::refused(
                        "an opening is one decision, and this side has taken another number of them",
                    ));
                };
                let Action::ChooseAdvanceTeam { .. } = decision else {
                    return Err(Error::refused("round zero's decision is the opening"));
                };
            }
        } else {
            self.deployable(opened, side, position)?;
        }
        Ok(())
    }

    /// Parses and steps raw JSON `actions` for `side` without running
    /// cross-side end-of-sequence checks.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
    /// [`crate::error::ErrorKind::Usage`] for malformed action JSON, or
    /// [`crate::error::ErrorKind::Refused`] on rule violations. Per-step errors
    /// carry `details: {"side": ..., "action_index": <usize>}`.
    pub fn step_raw_side_actions(
        &self,
        side: Side,
        raw_actions: &[Value],
        cancel: &AtomicBool,
    ) -> Result<(Vec<Action>, SideState, Vec<String>)> {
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
                return Err(Error::cancelled("request cancelled"));
            }
            let step_err =
                |err: Error| err.with_details(json!({"side": side, "action_index": index}));
            let action = Action::read_in_round(value, round)
                .map_err(|e| step_err(Error::usage(e.to_string())))?;
            if actions.last() == Some(&Action::Concede) {
                return Err(step_err(Error::refused("concede ends the sequence")));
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

    /// Steps typed [`Action`]s for `side` without running cross-side
    /// end-of-sequence checks.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled or
    /// [`crate::error::ErrorKind::Refused`] on rule violations, with
    /// `details: {"side": ..., "action_index": <usize>}`.
    pub fn step_side_actions(
        &self,
        side: Side,
        actions: &[Action],
        cancel: &AtomicBool,
    ) -> Result<(SideState, Vec<String>)> {
        let round = self.round();
        let opened_state = self.round_state();
        let opened_side = match side {
            Side::Blue => &opened_state.blue,
            Side::Red => &opened_state.red,
        };
        let mut position = opened_side.clone();
        let mut history = InitializationHistory::default();
        let mut seen_concede = false;

        for (index, action) in actions.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::cancelled("request cancelled"));
            }
            let step_err =
                |err: Error| err.with_details(json!({"side": side, "action_index": index}));
            if seen_concede {
                return Err(step_err(Error::refused("concede ends the sequence")));
            }
            let next = self
                .apply_action(&opened_state, side, &position, action)
                .map_err(step_err)?;
            if round > 0 {
                history.record(&position, &next, action);
            }
            seen_concede = *action == Action::Concede;
            position = next;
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

        Ok((position, warnings))
    }

    /// Verifies end-of-sequence completeness for `side` given whether either
    /// side conceded.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] with
    /// `details: {"side": ...}` if required round-0 opening or reinforcement
    /// choices are missing or the resulting board fails placement compilation.
    pub fn finish_side_actions(
        &self,
        side: Side,
        actions: &[Action],
        position: &SideState,
        either_conceded: bool,
    ) -> Result<()> {
        let opened_state = self.round_state();
        self.check_answer(&opened_state, side, actions, position, either_conceded)
            .map_err(|err| err.with_details(json!({"side": side})))
    }

    /// Parses, steps, and validates raw JSON actions for `side` independently.
    ///
    /// # Errors
    ///
    /// Propagates parsing, step-level, or end-of-sequence validation errors.
    pub fn validate_raw_side_actions(
        &self,
        side: Side,
        raw_actions: &[Value],
    ) -> Result<(Vec<Action>, SideState, Vec<String>)> {
        let never_cancel = AtomicBool::new(false);
        let (actions, position, warnings) =
            self.step_raw_side_actions(side, raw_actions, &never_cancel)?;
        let conceded = actions.contains(&Action::Concede);
        self.finish_side_actions(side, &actions, &position, conceded)?;
        Ok((actions, position, warnings))
    }

    /// Applies optional per-side typed action sequences onto this immutable
    /// state, returning the updated [`StandaloneState`] and warnings.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled or
    /// [`crate::error::ErrorKind::Refused`] if the state is already terminal,
    /// both sides concede, or any action fails validation.
    pub fn act(&self, actions: ActActions<'_>, cancel: &AtomicBool) -> Result<ActResult> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("request cancelled"));
        }
        if self.state.is_terminal() {
            return Err(Error::refused(
                "state is already terminal (reactor_core <= 0)",
            ));
        }

        let mut warnings = Vec::new();
        let (blue_state, red_state, either_conceded) = match (actions.blue, actions.red) {
            (Some(blue_seq), Some(red_seq)) => {
                let (blue_state, blue_warn) =
                    self.step_side_actions(Side::Blue, blue_seq, cancel)?;
                let (red_state, red_warn) = self.step_side_actions(Side::Red, red_seq, cancel)?;
                warnings.extend(blue_warn);
                warnings.extend(red_warn);
                let blue_conceded = blue_seq.contains(&Action::Concede);
                let red_conceded = red_seq.contains(&Action::Concede);
                if blue_conceded && red_conceded {
                    return Err(Error::refused("a round ends on its first concession"));
                }
                let either = blue_conceded || red_conceded;
                self.finish_side_actions(Side::Blue, blue_seq, &blue_state, either)?;
                self.finish_side_actions(Side::Red, red_seq, &red_state, either)?;
                (Some(blue_state), Some(red_state), either)
            }
            (Some(blue_seq), None) => {
                let (blue_state, blue_warn) =
                    self.step_side_actions(Side::Blue, blue_seq, cancel)?;
                warnings.extend(blue_warn);
                let conceded = blue_seq.contains(&Action::Concede);
                self.finish_side_actions(Side::Blue, blue_seq, &blue_state, conceded)?;
                (Some(blue_state), None, conceded)
            }
            (None, Some(red_seq)) => {
                let (red_state, red_warn) = self.step_side_actions(Side::Red, red_seq, cancel)?;
                warnings.extend(red_warn);
                let conceded = red_seq.contains(&Action::Concede);
                self.finish_side_actions(Side::Red, red_seq, &red_state, conceded)?;
                (None, Some(red_state), conceded)
            }
            (None, None) => (None, None, false),
        };

        let next = self.with_updated_sides(blue_state, red_state, [true, true]);
        Ok(ActResult {
            state: next,
            warnings,
            either_conceded,
        })
    }

    /// Validates both sides' actions and projects the resulting deployment into
    /// a combat [`Layout`]. Returns `Ok(None)` when `round == 0` or either side
    /// concedes (no combat occurs).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] when `seed == Some(0)`,
    /// [`crate::error::ErrorKind::Cancelled`] if cancelled, or
    /// [`crate::error::ErrorKind::Refused`] on rule or projection failure.
    pub fn project_layout(
        &self,
        actions: &TurnActions,
        seed: Option<i32>,
        cancel: &AtomicBool,
    ) -> Result<Option<(Layout, Vec<String>)>> {
        if seed == Some(0) {
            return Err(Error::usage(
                "seed 0 is not valid for reproducible simulation",
            ));
        }
        if self.state.is_terminal() {
            return Err(Error::refused(
                "state is already terminal (reactor_core <= 0)",
            ));
        }

        let (blue_state, mut warnings) =
            self.step_side_actions(Side::Blue, &actions.blue, cancel)?;
        let (red_state, red_warnings) = self.step_side_actions(Side::Red, &actions.red, cancel)?;
        warnings.extend(red_warnings);

        let blue_conceded = actions.blue.contains(&Action::Concede);
        let red_conceded = actions.red.contains(&Action::Concede);
        if blue_conceded && red_conceded {
            return Err(Error::refused("a round ends on its first concession"));
        }
        let either_conceded = blue_conceded || red_conceded;
        self.finish_side_actions(Side::Blue, &actions.blue, &blue_state, either_conceded)?;
        self.finish_side_actions(Side::Red, &actions.red, &red_state, either_conceded)?;

        if self.round() == 0 || either_conceded {
            return Ok(None);
        }

        let opening = self.round_state();
        let deployed = State {
            blue: blue_state,
            red: red_state,
            ..State::default()
        };
        let layout = mechcore_document::project::project_standalone(
            &opening,
            &deployed,
            self.round(),
            self.state.effective_build(),
            self.state.map_id,
            Some(seed.unwrap_or(self.state.seed)),
        )
        .map_err(Error::refused)?;
        Ok(Some((layout, warnings)))
    }

    /// Statelessly advances this round-opening [`StateContext`] by one full
    /// round given both sides' [`TurnActions`].
    ///
    /// - On `round == 0`, predicts both sides' round-1 opening states and deals
    ///   the round-1 reinforcement checkpoint.
    /// - On `round >= 1`, validates and projects both sides' deployments, runs
    ///   battle simulation (capturing a [`MemoryRecording`] when requested),
    ///   settles reactor damage, experience, and standing objects, evaluates
    ///   win/draw limits, and deals the next round's reinforcement offers when
    ///   `reinforce` is enabled.
    /// - On concession, skips combat and immediately produces `result`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] for `seed == Some(0)`,
    /// [`crate::error::ErrorKind::Cancelled`] if cancelled,
    /// [`crate::error::ErrorKind::Refused`] if the state is terminal or not a
    /// round opening, actions are illegal, or reinforcement dealing lacks a
    /// required `map_id` / valid `random_state`, and
    /// [`crate::error::ErrorKind::Failed`] on simulation/settlement failures.
    pub fn advance(
        &self,
        actions: &TurnActions,
        options: AdvanceOptions,
        cancel: &AtomicBool,
    ) -> Result<StatelessAdvance> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("request cancelled"));
        }
        if options.seed == Some(0) {
            return Err(Error::usage(
                "seed 0 is not valid for reproducible simulation",
            ));
        }
        if self.state.is_terminal() {
            return Err(Error::refused(
                "state is already terminal (reactor_core <= 0)",
            ));
        }
        if !self.state.is_round_opening() {
            return Err(Error::refused(
                "advance requires a round-opening state, not a deployment intermediate state",
            ));
        }

        let round = self.round();
        let (blue_deployed, mut warnings) =
            self.step_side_actions(Side::Blue, &actions.blue, cancel)?;
        let (red_deployed, red_warnings) =
            self.step_side_actions(Side::Red, &actions.red, cancel)?;
        warnings.extend(red_warnings);

        let blue_conceded = actions.blue.contains(&Action::Concede);
        let red_conceded = actions.red.contains(&Action::Concede);
        if blue_conceded && red_conceded {
            return Err(Error::refused("a round ends on its first concession"));
        }
        let either_conceded = blue_conceded || red_conceded;
        self.finish_side_actions(Side::Blue, &actions.blue, &blue_deployed, either_conceded)?;
        self.finish_side_actions(Side::Red, &actions.red, &red_deployed, either_conceded)?;

        let opened = self.round_state();
        if either_conceded {
            return Ok(conceded_advance(round, &opened, blue_conceded, warnings));
        }

        let (fight, recording) = if round > 0 {
            self.simulate_advance_round(&opened, &blue_deployed, &red_deployed, options, cancel)?
        } else {
            (None, None)
        };
        let [blue_next, red_next] = self.settle_advance_sides(
            round,
            &opened,
            actions,
            &blue_deployed,
            &red_deployed,
            fight.as_ref(),
        )?;

        let effective_max_round = self.state.max_round.or_else(|| {
            self.state
                .map_id
                .and_then(|map_id| opening::max_round(map_id).ok())
        });
        let (result, stop_without_next) = evaluate_match_result(
            round,
            effective_max_round,
            blue_next.reactor_core,
            red_next.reactor_core,
        );
        if stop_without_next {
            return Ok(StatelessAdvance {
                round,
                next_state: None,
                fight,
                recording,
                result,
                warnings,
            });
        }

        let next_standalone = self.build_next_standalone_state(
            &opened,
            actions,
            round + 1,
            effective_max_round,
            blue_next,
            red_next,
        )?;
        Ok(StatelessAdvance {
            round,
            next_state: Some(next_standalone),
            fight,
            recording,
            result,
            warnings,
        })
    }

    fn simulate_advance_round(
        &self,
        opened: &State,
        blue_deployed: &SideState,
        red_deployed: &SideState,
        options: AdvanceOptions,
        cancel: &AtomicBool,
    ) -> Result<(Option<Fight>, Option<MemoryRecording>)> {
        let round = self.round();
        let deployed = State {
            blue: blue_deployed.clone(),
            red: red_deployed.clone(),
            ..State::default()
        };
        let layout = mechcore_document::project::project_standalone(
            opened,
            &deployed,
            round,
            self.state.effective_build(),
            self.state.map_id,
            Some(options.seed.unwrap_or(self.state.seed)),
        )
        .map_err(Error::refused)?;
        let (fought, rec) = simulate_round_fight(layout, round, options.capture_recording, cancel)?;
        Ok((Some(fought), rec))
    }

    fn settle_advance_sides(
        &self,
        round: i32,
        opened: &State,
        actions: &TurnActions,
        blue_deployed: &SideState,
        red_deployed: &SideState,
        fight: Option<&Fight>,
    ) -> Result<[SideState; 2]> {
        settle_round_sides(
            &self.catalog.economy,
            round,
            fight,
            |side| {
                let opened_side = state_of(opened, side);
                let side_actions = actions_of(actions, side);
                let stream = self
                    .opening_side(side)
                    .and_then(|s| s.seed)
                    .map(Stream::seeded);
                Ok((opened_side.clone(), side_actions.to_vec(), stream))
            },
            |side| {
                let deployed_side = match side {
                    Side::Blue => blue_deployed.clone(),
                    Side::Red => red_deployed.clone(),
                };
                let stream = Stream::from_state(state_of(opened, side).random_state).ok();
                Ok((deployed_side, stream))
            },
        )
    }

    fn build_next_standalone_state(
        &self,
        opened: &State,
        actions: &TurnActions,
        next_round: i32,
        effective_max_round: Option<i32>,
        blue_next: SideState,
        red_next: SideState,
    ) -> Result<StandaloneState> {
        let mut next_turn_state = State {
            random_state: [0; 4],
            reinforce_pool: PoolDelta::default(),
            reinforce_offers: None,
            blue: blue_next,
            red: red_next,
        };
        let has_random_state = self.deal_next_checkpoint(
            opened,
            actions,
            next_round,
            effective_max_round,
            &mut next_turn_state,
        )?;
        for side in [&mut next_turn_state.blue, &mut next_turn_state.red] {
            if side.tower_strengthen_levels.is_empty() {
                side.tower_strengthen_levels = vec![0; mechcore_document::layout::TOWER_COUNT];
            }
        }
        transition::open_allowances(&mut next_turn_state.blue);
        transition::open_allowances(&mut next_turn_state.red);

        let side_has_random_state = [
            next_turn_state.blue.random_state != [0; 4],
            next_turn_state.red.random_state != [0; 4],
        ];
        let tech_loadout = [
            self.state.tech_loadout(false).cloned(),
            self.state.tech_loadout(true).cloned(),
        ];
        let next_standalone = StandaloneState {
            build: self.state.build.clone(),
            reinforce: self.state.reinforce,
            max_round: self.state.max_round,
            map_id: self.state.map_id,
            seed: self.state.seed,
            round: next_round,
            body: StandaloneBody::Round(Box::new(StandaloneRound {
                state: next_turn_state,
                has_random_state,
                side_has_random_state,
                tech_loadout,
                explicit_shop: [false, false],
            })),
        };
        next_standalone.validate().map_err(Error::failed)?;
        Ok(next_standalone)
    }

    fn deal_next_checkpoint(
        &self,
        opened: &State,
        actions: &TurnActions,
        next_round: i32,
        effective_max_round: Option<i32>,
        next_turn_state: &mut State,
    ) -> Result<bool> {
        let reinforce = self.state.effective_reinforce();
        let Some(map_id) = self.state.map_id else {
            if reinforce {
                return Err(Error::refused(
                    "advancing a reinforced state requires map_id",
                ));
            }
            next_turn_state.set_reinforce_offers(None);
            return Ok(false);
        };
        let economy = &self.catalog.economy;
        let loadout_for = |red: bool| {
            self.state
                .tech_loadout(red)
                .cloned()
                .unwrap_or_else(|| economy.unit_technologies())
        };
        let stated_side = |red: bool| StatedSide {
            name: None,
            elo_score: None,
            opening: None,
            reactor_core: None,
            seed: None,
            offers: Vec::new(),
            constructions: Vec::new(),
            tech_loadout: loadout_for(red),
        };
        let mut turns = Vec::with_capacity(2);
        if next_round > 1 {
            turns.push(MatchTurn {
                round: next_round - 1,
                state: opened.clone(),
                actions: actions.clone(),
            });
        }
        turns.push(MatchTurn {
            round: next_round,
            state: next_turn_state.clone(),
            actions: TurnActions::default(),
        });
        let stated = Stated {
            has_opening: next_round == 1,
            build: self.state.effective_build().to_owned(),
            source: mechcore_document::r#match::Source::Simulator,
            reinforce,
            max_round: effective_max_round.unwrap_or(40),
            map_id,
            seed: self.state.seed,
            blue: stated_side(false),
            red: stated_side(true),
            turns,
            opening: TurnActions::default(),
            ends_on_actions: false,
            result: None,
        };
        let dealt = mechcore_document::reinforcement::deal_checkpoint(economy, &stated)
            .map_err(Error::refused)?;
        next_turn_state.set_reinforce_offers(dealt.offers);
        dealt.checkpoint.write_to(next_turn_state);
        Ok(true)
    }

    /// Returns a cloned [`StandaloneState`] with the supplied updated sides.
    #[must_use]
    pub fn with_updated_sides(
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

/// Rule configuration for a freshly dealt 1v1 match.
#[derive(Clone, Copy, Debug)]
pub struct MatchOptions {
    pub reinforce: bool,
    pub full_tech_loadout: bool,
    pub max_round: Option<i32>,
    pub base_core: Option<i32>,
}

impl Default for MatchOptions {
    fn default() -> Self {
        Self {
            reinforce: true,
            full_tech_loadout: false,
            max_round: None,
            base_core: None,
        }
    }
}

/// Output produced by [`MatchGame::advance_round`].
pub struct AdvanceResult {
    /// The round number that just completed (`0` for opening, `>= 1` for combat).
    pub round: i32,
    /// Settled fight document when a combat round was simulated (`None` on round 0 or concession).
    pub fight: Option<Fight>,
    /// In-memory combat recording when requested via `capture_recording: true`.
    pub recording: Option<MemoryRecording>,
    /// Final match result once the match has ended.
    pub result: Option<MatchResult>,
}

/// An in-memory 1v1 match driven round by round (shared by `mechcore arena`
/// and interactive desktop/PvE hosts).
#[derive(Clone)]
pub struct MatchGame {
    catalog: Arc<CompiledCatalog>,
    r#match: Match,
}

impl MatchGame {
    /// Deals a new match in memory using random or caller-supplied seed, map,
    /// and rule options.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when `seed <= 0`,
    /// `max_round < 1`, `base_core <= 0`, or the map is unsupported; returns
    /// [`crate::error::ErrorKind::Failed`] if embedded catalog/loadout loading fails.
    pub fn new_match(seed: Option<i32>, map: Option<i32>, options: MatchOptions) -> Result<Self> {
        let mut draw = seed.map_or_else(Draw::new, |s| Draw(u64::from(s.unsigned_abs())));
        let seed = seed.unwrap_or_else(|| draw.seed().max(1));
        if seed <= 0 {
            return Err(Error::refused("a match requires a positive match seed"));
        }
        dealt_game(seed, map, options, draw)
    }

    /// Loads a `kind: match` document from disk and reopens the requested round
    /// checkpoint in memory.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] on I/O error, or
    /// [`crate::error::ErrorKind::Refused`] if the file is not a current-build
    /// match, the round does not exist, overrides are invalid, or the checkpoint
    /// is already finished.
    pub fn load_match_file(
        path: &Path,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<Self> {
        let bytes = fs::read(path)
            .map_err(|error| Error::failed(format!("cannot read {}: {error}", path.display())))?;
        let document = mechcore_document::r#match::read(&bytes)
            .map_err(Error::refused)?
            .ok_or_else(|| Error::refused(format!("{} is not a match document", path.display())))?;
        Self::reopen_match(document, round, max_round, base_core)
    }

    /// Reopens an in-memory [`Match`] at `round` with optional `max_round` and
    /// `base_core` overrides.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when overrides are invalid,
    /// the build mismatches `GAME_VERSION`, `round` is absent, or the reopened
    /// round is already finished.
    pub fn reopen_match(
        mut document: Match,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<Self> {
        if let Some(max_round) = max_round {
            if max_round < 1 {
                return Err(Error::refused("match max_round must be >= 1"));
            }
            document.max_round = max_round;
        }
        if let Some(base_core) = base_core {
            if base_core <= 0 {
                return Err(Error::refused("match base_core must be > 0"));
            }
            if round != 0 || !document.has_opening {
                return Err(Error::refused(
                    "--base-core only applies when loading round 0",
                ));
            }
            document.blue.reactor_core = Some(base_core);
            document.red.reactor_core = Some(base_core);
        }
        reopen_document(document, round)
    }

    /// Sets both player names and clears historical Elo scores.
    pub fn set_player_names(&mut self, [blue, red]: [String; 2]) {
        self.r#match.blue.name = blue;
        self.r#match.red.name = red;
        self.r#match.blue.elo_score = None;
        self.r#match.red.elo_score = None;
    }

    /// Underlying [`Match`] document.
    #[must_use]
    pub const fn match_document(&self) -> &Match {
        &self.r#match
    }

    /// The round currently in progress (`0` during opening before round 1 opens).
    #[must_use]
    pub fn round(&self) -> i32 {
        self.r#match.turns.last().map_or(0, |turn| turn.round)
    }

    /// Whether the match has ended due to result, concession, or non-positive core.
    #[must_use]
    pub fn over(&self) -> bool {
        if self.r#match.result.is_some() {
            return true;
        }
        let Some(turn) = self.r#match.turns.last() else {
            return false;
        };
        let conceded = Side::BOTH
            .into_iter()
            .any(|side| actions_of(&turn.actions, side).contains(&Action::Concede));
        conceded
            || state_of(&turn.state, Side::Blue).reactor_core <= 0
            || state_of(&turn.state, Side::Red).reactor_core <= 0
    }

    /// Serializes the match document in canonical YAML form.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] on serialization failure.
    pub fn canonical_yaml(&self) -> Result<String> {
        mechcore_document::r#match::canonical_yaml(&self.r#match).map_err(Error::failed)
    }

    /// Extracts the immutable round opening as a [`StandaloneState`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] if extraction fails.
    pub fn standalone_opening(&self) -> Result<StandaloneState> {
        StandaloneState::from_match_round(&self.r#match, self.round()).map_err(Error::failed)
    }

    /// Builds the pure-JSON `solve` problem payload for the current round opening.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] on serialization failure.
    pub fn problem_json(&self, ref_id: Option<&str>) -> Result<Value> {
        problem_json(&self.r#match, self.round(), ref_id).map_err(Error::failed)
    }

    /// Publishes both sides' validated answers, settles the round, and opens
    /// the next round if ongoing.
    ///
    /// When `capture_recording` is `true` on a combat round, the fight is
    /// simulated once with [`mechcore_simulation::Record::Memory`] so both
    /// settlement [`Fight`] and playback [`MemoryRecording`] come from the same
    /// deterministic run.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled, or
    /// [`crate::error::ErrorKind::Failed`] (preserving simulator `sites` when
    /// available) if simulation or settlement fails.
    pub fn advance_round(
        &mut self,
        answers: TurnActions,
        capture_recording: bool,
        cancel: &AtomicBool,
    ) -> Result<AdvanceResult> {
        self.publish_answers(answers);
        let round = self.round();
        if self.over() {
            self.record_concession();
            return Ok(AdvanceResult {
                round,
                fight: None,
                recording: None,
                result: self.r#match.result.clone(),
            });
        }

        let (fight, recording) = if round > 0 {
            let (fought, rec) = self.fought_outcome(round, capture_recording, cancel)?;
            self.r#match.source = mechcore_document::r#match::Source::Simulator;
            (Some(fought), rec)
        } else {
            (None, None)
        };

        let [blue, red] = settle_round_sides(
            &self.catalog.economy,
            round,
            fight.as_ref(),
            |side| {
                let opened = self.opened(side);
                let actions = self.committed_actions(side);
                let stream = self.match_side(side).seed.map(Stream::seeded);
                Ok((opened, actions, stream))
            },
            |side| Ok((self.position(side)?, self.stream(side))),
        )?;
        if self.settle_round_result(round, &blue, &red) {
            return Ok(AdvanceResult {
                round,
                fight,
                recording,
                result: self.r#match.result.clone(),
            });
        }
        let dealt = self.deal().map_err(Error::failed)?;
        if let Some(opened) = self.r#match.turns.last_mut() {
            opened.state.set_reinforce_offers(dealt.offers);
            dealt.checkpoint.write_to(&mut opened.state);
        }
        Ok(AdvanceResult {
            round,
            fight,
            recording,
            result: self.r#match.result.clone(),
        })
    }

    fn publish_answers(&mut self, answers: TurnActions) {
        for (side, seq) in [(Side::Blue, answers.blue), (Side::Red, answers.red)] {
            if let Some(turn) = self.r#match.turns.last_mut() {
                *actions_of_mut(&mut turn.actions, side) = seq;
            } else if let Some(Action::ChooseAdvanceTeam { index, .. }) = seq.first() {
                match side {
                    Side::Blue => self.r#match.blue.opening.choose = Some(*index),
                    Side::Red => self.r#match.red.opening.choose = Some(*index),
                }
            }
        }
    }

    fn record_concession(&mut self) {
        if self.r#match.result.is_some() {
            return;
        }
        let Some(turn) = self.r#match.turns.last() else {
            return;
        };
        let winner = match (
            turn.actions.blue.contains(&Action::Concede),
            turn.actions.red.contains(&Action::Concede),
        ) {
            (true, false) => Winner::Red,
            (false, true) => Winner::Blue,
            _ => return,
        };
        self.r#match.result = Some(MatchResult {
            round: turn.round,
            winner,
            blue: FinalCore {
                reactor_core: turn.state.blue.reactor_core,
            },
            red: FinalCore {
                reactor_core: turn.state.red.reactor_core,
            },
        });
    }

    fn stream(&self, side: Side) -> Option<Stream> {
        self.r#match
            .turns
            .last()
            .and_then(|turn| Stream::from_state(state_of(&turn.state, side).random_state).ok())
    }

    fn deal(&self) -> std::result::Result<mechcore_document::reinforcement::Dealt, String> {
        let yaml = mechcore_document::r#match::canonical_yaml(&self.r#match)?;
        let stated = mechcore_document::opening::stated(yaml.as_bytes())?
            .ok_or("a match in progress is not a match document")?;
        mechcore_document::reinforcement::deal_checkpoint(&self.catalog.economy, &stated)
    }

    fn fought_outcome(
        &self,
        round: i32,
        capture_recording: bool,
        cancel: &AtomicBool,
    ) -> Result<(Fight, Option<MemoryRecording>)> {
        let actions = TurnActions {
            blue: self.committed_actions(Side::Blue),
            red: self.committed_actions(Side::Red),
        };
        let layout = self.fight_layout(&actions).map_err(Error::failed)?;
        simulate_round_fight(layout, round, capture_recording, cancel)
    }

    fn fight_layout(&self, actions: &TurnActions) -> std::result::Result<Layout, String> {
        let turn = self
            .r#match
            .turns
            .last()
            .ok_or("no deployment round to fight")?;
        let deployment = document::project_match(
            &self.catalog.economy,
            &turn.state,
            actions,
            turn.round,
            self.r#match.map_id,
            self.r#match.seed,
        )
        .map_err(|err| err.reason().to_owned())?;
        Ok(deployment.layout)
    }

    fn opened(&self, side: Side) -> SideState {
        if let Some(turn) = self.r#match.turns.last() {
            return state_of(&turn.state, side).clone();
        }
        transition::before_opening(
            self.match_side(side)
                .reactor_core
                .expect("round 0 opening has reactor_core"),
            self.match_side(side).constructions.clone(),
        )
    }

    fn match_side(&self, side: Side) -> &MatchSide {
        match side {
            Side::Blue => &self.r#match.blue,
            Side::Red => &self.r#match.red,
        }
    }

    fn settle_round_result(&mut self, round: i32, blue: &SideState, red: &SideState) -> bool {
        let (result, stop_without_next_turn) = evaluate_match_result(
            round,
            Some(self.r#match.max_round),
            blue.reactor_core,
            red.reactor_core,
        );
        if result.is_some() {
            self.r#match.result = result;
        }
        if stop_without_next_turn {
            return true;
        }
        self.r#match.turns.push(MatchTurn {
            round: round + 1,
            state: State {
                random_state: [0; 4],
                reinforce_pool: PoolDelta::default(),
                reinforce_offers: None,
                blue: blue.clone(),
                red: red.clone(),
            },
            actions: TurnActions::default(),
        });
        false
    }

    fn committed_actions(&self, side: Side) -> Vec<Action> {
        match self.r#match.turns.last() {
            Some(turn) => actions_of(&turn.actions, side).to_vec(),
            None => self.match_side(side).opening.action().into_iter().collect(),
        }
    }

    fn offers(&self) -> Option<&Offers> {
        self.r#match
            .turns
            .last()
            .and_then(|turn| turn.state.reinforce_offers.as_ref())
    }

    fn position(&self, side: Side) -> Result<SideState> {
        let actions = self.committed_actions(side);
        transition::deployed(
            &self.catalog.economy,
            &self.opened(side),
            &actions,
            side.red(),
            self.offers(),
        )
        .map_err(|unsettled| {
            Error::failed(format!(
                "a decision this match holds is not settled: {unsettled}"
            ))
        })
    }
}

fn dealt_game(
    seed: i32,
    map: Option<i32>,
    options: MatchOptions,
    mut draw: Draw,
) -> Result<MatchGame> {
    let catalog = Arc::clone(catalog::compiled()?);
    let economy = &catalog.economy;
    let maps = opening::maps().map_err(Error::failed)?;
    let map_id = match map {
        Some(map) => map,
        None => *draw.one(&maps),
    };
    let max_round = match options.max_round {
        Some(value) => value,
        None => opening::max_round(map_id).map_err(Error::refused)?,
    };
    if max_round < 1 {
        return Err(Error::refused(format!(
            "match max_round must be >= 1, not {max_round}"
        )));
    }
    let base_core = match options.base_core {
        Some(value) => value,
        None => opening::reactor_core(map_id, 0).map_err(Error::refused)?,
    };
    if base_core <= 0 {
        return Err(Error::refused(format!(
            "match base_core must be > 0, not {base_core}"
        )));
    }
    let dealt = opening::predict(economy, seed, map_id).map_err(Error::refused)?;
    let loadout = if options.full_tech_loadout {
        economy.unit_technologies()
    } else {
        mechcore_document::names::loadout::deserialize(yaml_serde::Deserializer::from_str(
            DEFAULT_LOADOUT_YAML,
        ))
        .map_err(|error| Error::failed(format!("cannot read the default loadout: {error}")))?
    };
    let mut side =
        |name: String, offers: &[OpeningOffer], constructions: &[StaticPlacement]| MatchSide {
            elo_score: None,
            name,
            opening: Opening {
                choose: None,
                offers: offers.to_vec(),
            },
            constructions: constructions.to_vec(),
            tech_loadout: loadout.clone(),
            reactor_core: Some(base_core),
            seed: Some(draw.seed()),
        };
    let r#match = Match {
        source: mechcore_document::r#match::Source::Simulator,
        reinforce: options.reinforce,
        max_round,
        result: None,
        has_opening: true,
        game_build: catalog::game_build().to_owned(),
        map_id,
        seed,
        blue: side(
            "blue".to_owned(),
            &dealt.deal.blue,
            &dealt.constructions.blue,
        ),
        red: side("red".to_owned(), &dealt.deal.red, &dealt.constructions.red),
        turns: Vec::new(),
    };
    Ok(MatchGame { catalog, r#match })
}

fn reopen_document(mut document: Match, round: i32) -> Result<MatchGame> {
    document.result = None;
    if round == 0 && document.has_opening {
        document.turns.clear();
        document.blue.opening.choose = None;
        document.red.opening.choose = None;
    } else {
        let index = document
            .turns
            .iter()
            .position(|turn| turn.round == round)
            .ok_or_else(|| Error::refused(format!("this match has no round {round}")))?;
        document.turns.truncate(index + 1);
        document.turns[index].actions = TurnActions::default();
    }
    catalog::require_current_build(Some(&document.game_build))?;
    let catalog = Arc::clone(catalog::compiled()?);
    let game = MatchGame {
        catalog,
        r#match: document,
    };
    let current_round = game.round();
    if game.over() {
        return Err(Error::refused(format!(
            "round {current_round} opens with a finished match"
        )));
    }
    Ok(game)
}

const fn state_of(state: &State, side: Side) -> &SideState {
    match side {
        Side::Blue => &state.blue,
        Side::Red => &state.red,
    }
}

fn conceded_advance(
    round: i32,
    opened: &State,
    blue_conceded: bool,
    warnings: Vec<String>,
) -> StatelessAdvance {
    let winner = if blue_conceded {
        Winner::Red
    } else {
        Winner::Blue
    };
    StatelessAdvance {
        round,
        next_state: None,
        fight: None,
        recording: None,
        result: Some(MatchResult {
            round,
            winner,
            blue: FinalCore {
                reactor_core: opened.blue.reactor_core,
            },
            red: FinalCore {
                reactor_core: opened.red.reactor_core,
            },
        }),
        warnings,
    }
}

fn simulate_round_fight(
    layout: Layout,
    round: i32,
    capture_recording: bool,
    cancel: &AtomicBool,
) -> Result<(Fight, Option<MemoryRecording>)> {
    let map_err = |err: Error| {
        if err.kind() == crate::error::ErrorKind::Cancelled {
            return err;
        }
        let sites = err.sites().to_vec();
        let reason = format!("round {round} is not settled: {}", err.reason());
        let mut out = Error::failed(reason);
        if !sites.is_empty() {
            out = out.with_sites(sites);
        }
        out
    };
    if capture_recording {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("request cancelled"));
        }
        let (_, recording) =
            simulate::simulate_recording(&layout, None, Parallelism::Serial).map_err(map_err)?;
        let fought = outcome::read(&recording)
            .and_then(outcome::Reading::fight)
            .map_err(map_err)?;
        Ok((fought, Some(recording)))
    } else {
        let fought = simulate::fight_outcome(layout, cancel).map_err(map_err)?;
        Ok((fought, None))
    }
}

fn settle_round_sides(
    economy: &mechcore_document::economy::Economy,
    round: i32,
    fight: Option<&Fight>,
    predict_input: impl Fn(Side) -> Result<(SideState, Vec<Action>, Option<Stream>)>,
    settle_input: impl Fn(Side) -> Result<(SideState, Option<Stream>)>,
) -> Result<[SideState; 2]> {
    let mut next_sides = Vec::with_capacity(2);
    for side in Side::BOTH {
        let unsettled = |unsettled| {
            Error::failed(format!(
                "round {round} {} is not settled: {unsettled}",
                side.name()
            ))
        };
        let next_side = match fight {
            None => {
                let (opened_side, side_actions, stream) = predict_input(side)?;
                transition::predict(
                    economy,
                    round,
                    &opened_side,
                    &side_actions,
                    side.red(),
                    None,
                    stream,
                )
                .map_err(unsettled)?
            }
            Some(fight) => {
                let (deployed_side, stream) = settle_input(side)?;
                let (layout_side, outcome_side) = match side {
                    Side::Blue => (&fight.blue, &fight.outcome.blue),
                    Side::Red => (&fight.red, &fight.outcome.red),
                };
                transition::settle(
                    economy,
                    round,
                    &deployed_side,
                    layout_side,
                    outcome_side,
                    side.red(),
                    stream,
                )
                .map_err(unsettled)?
            }
        };
        next_sides.push(next_side);
    }
    Ok([next_sides.remove(0), next_sides.remove(0)])
}

fn evaluate_match_result(
    round: i32,
    effective_max_round: Option<i32>,
    blue_core: i32,
    red_core: i32,
) -> (Option<MatchResult>, bool) {
    let core_winner = Winner::from_cores(blue_core, red_core);
    let at_limit = effective_max_round.is_some_and(|max| round >= max);
    let winner = core_winner.or_else(|| at_limit.then_some(Winner::Draw));
    let result = winner.map(|winner| MatchResult {
        round,
        winner,
        blue: FinalCore {
            reactor_core: blue_core,
        },
        red: FinalCore {
            reactor_core: red_core,
        },
    });
    (result, at_limit && core_winner.is_none())
}

fn actions_of(actions: &TurnActions, side: Side) -> &[Action] {
    match side {
        Side::Blue => &actions.blue,
        Side::Red => &actions.red,
    }
}

const fn actions_of_mut(actions: &mut TurnActions, side: Side) -> &mut Vec<Action> {
    match side {
        Side::Blue => &mut actions.blue,
        Side::Red => &mut actions.red,
    }
}

/// Deterministic PRNG used to draw map IDs and player seeds for new matches.
struct Draw(u64);

impl Draw {
    #[cfg(not(target_arch = "wasm32"))]
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
            });
        Self(nanos ^ (u64::from(std::process::id()) << 40))
    }

    #[cfg(target_arch = "wasm32")]
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(seq.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xd1b5_4a32_d192_ed03)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn one<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        let count = u64::try_from(from.len()).unwrap_or(1).max(1);
        let at = usize::try_from(self.next() % count).unwrap_or(0);
        &from[at]
    }

    fn seed(&mut self) -> i32 {
        i32::try_from(self.next() % u64::from(i32::MAX.unsigned_abs())).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_match_result_timeout_is_always_draw() {
        for (blue, red) in [(320, 1266), (402, 12), (500, 500)] {
            let (result, stop_without_next) = evaluate_match_result(13, Some(13), blue, red);
            let result = result.expect("round limit produces a match result");
            assert_eq!(result.round, 13);
            assert_eq!(result.winner, Winner::Draw);
            assert_eq!(result.blue.reactor_core, blue);
            assert_eq!(result.red.reactor_core, red);
            assert!(stop_without_next);
        }
    }

    #[test]
    fn evaluate_match_result_double_ko_is_always_draw() {
        for (round, blue, red) in [(8, 0, -200), (13, -300, -50), (5, 0, 0)] {
            let (result, stop_without_next) = evaluate_match_result(round, Some(13), blue, red);
            let result = result.expect("mutual knockout produces a match result");
            assert_eq!(result.round, round);
            assert_eq!(result.winner, Winner::Draw);
            assert!(!stop_without_next);
        }
    }

    #[test]
    fn evaluate_match_result_single_ko_and_ongoing() {
        let (blue_win, stop_blue) = evaluate_match_result(10, Some(13), 100, -50);
        assert_eq!(blue_win.expect("blue wins").winner, Winner::Blue);
        assert!(!stop_blue);

        let (red_win, stop_red) = evaluate_match_result(13, Some(13), 0, 50);
        assert_eq!(red_win.expect("red wins").winner, Winner::Red);
        assert!(!stop_red);

        let (ongoing, stop_ongoing) = evaluate_match_result(12, Some(13), 402, 12);
        assert!(ongoing.is_none());
        assert!(!stop_ongoing);
    }
}
