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
    Fight, Layout,
    layout::StaticPlacement,
    r#match::{
        Action, FinalCore, Match, MatchResult, MatchSide, Offers, Opening, OpeningOffer, PoolDelta,
        SideState, State, Stated, StatedSide, Turn as MatchTurn, TurnActions, Winner,
    },
    standalone::{StandaloneBody, StandaloneOpeningSide, StandaloneRound, StandaloneState},
};
use mechcore_mcfr::MemoryRecording;
use mechcore_simulation::{Parallelism, SimulationCatalog};
use serde_json::{Value, json};

use crate::{
    error::{Error, Result},
    mode::{
        StandardMode,
        opening::{self, Stream},
        project, reinforcement,
        rules::{SideDeployer, evaluate_match_result},
        transition,
    },
    outcome,
    side::Side,
    simulate,
};

/// Pre-parsed immutable standalone state context for stateless deployment
/// validation, state transitions, and layout projection.
#[derive(Clone)]
pub struct StateContext {
    pub state: StandaloneState,
    simulation: Arc<SimulationCatalog>,
    mode: Arc<StandardMode>,
}

/// Optional per-side action sequences supplied to [`StateContext::act`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ActActions<'a> {
    pub blue: Option<&'a [Action]>,
    pub red: Option<&'a [Action]>,
}

/// Optional per-side raw JSON action sequences supplied to [`StateContext::act_raw`].
#[derive(Clone, Copy, Debug, Default)]
pub struct RawActActions<'a> {
    pub blue: Option<&'a [Value]>,
    pub red: Option<&'a [Value]>,
}

/// Result of applying validated actions onto a [`StateContext`].
#[derive(Clone, Debug)]
pub struct ActResult {
    pub state: StandaloneState,
    pub warnings: Vec<String>,
    pub either_conceded: bool,
}

/// Validated combat deployment ready for simulation or timeline projection.
#[derive(Clone, Debug)]
pub struct PreparedFight {
    pub actions: TurnActions,
    pub deployed: State,
    pub layout: Layout,
    pub seed: i32,
    pub warnings: Vec<String>,
}

/// Result of preparing a standalone state and both sides' actions for combat.
#[derive(Clone, Debug)]
pub enum PreparedCombat {
    /// No combat occurs (round 0 opening or either side conceded).
    NoFight {
        conceded: bool,
        warnings: Vec<String>,
    },
    /// Combat layout and post-deployment state are ready to simulate.
    Fight(Box<PreparedFight>),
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
impl StateContext {
    /// Builds a context from an already-parsed [`StandaloneState`] against an
    /// explicit [`SimulationCatalog`] and [`StandardMode`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on build mismatch.
    pub fn from_standalone_in_mode(
        simulation: Arc<SimulationCatalog>,
        mode: Arc<StandardMode>,
        state: StandaloneState,
    ) -> Result<Self> {
        mode.rules
            .require_build(state.build.as_deref())
            .map_err(Error::refused)?;
        Ok(Self {
            state,
            simulation,
            mode,
        })
    }

    /// Builds a context from an already-parsed [`StandaloneState`] against an
    /// explicit [`SimulationCatalog`], compiling its single unambiguous mode.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] on missing/ambiguous mode
    /// or build mismatch.
    pub fn from_standalone_with(
        simulation: Arc<SimulationCatalog>,
        state: StandaloneState,
    ) -> Result<Self> {
        let mode = StandardMode::from_compiled_rules(Arc::clone(&simulation.document.static_rules))
            .map(Arc::new)
            .map_err(Error::refused)?;
        Self::from_standalone_in_mode(simulation, mode, state)
    }

    /// Parses a JSON `kind: state` object against an explicit [`SimulationCatalog`]
    /// and [`StandardMode`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] if `value` is not a JSON
    /// object, or [`crate::error::ErrorKind::Refused`] if parsing or build
    /// verification fails.
    pub fn from_json_state_in_mode(
        simulation: Arc<SimulationCatalog>,
        mode: Arc<StandardMode>,
        value: &Value,
    ) -> Result<Self> {
        if !value.is_object() {
            return Err(Error::usage("context.state must be a JSON object"));
        }
        let state = mode
            .parse_standalone_state_json(value)
            .map_err(Error::refused)?;
        Self::from_standalone_in_mode(simulation, mode, state)
    }

    /// Parses a JSON `kind: state` object against an explicit [`SimulationCatalog`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] if `value` is not a JSON
    /// object, or [`crate::error::ErrorKind::Refused`] if mode, parsing, or
    /// build verification fails.
    pub fn from_json_state_with(simulation: Arc<SimulationCatalog>, value: &Value) -> Result<Self> {
        let mode = StandardMode::from_compiled_rules(Arc::clone(&simulation.document.static_rules))
            .map(Arc::new)
            .map_err(Error::refused)?;
        Self::from_json_state_in_mode(simulation, mode, value)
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
                        transition::open_allowances(&self.mode, &mut base);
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

    /// Creates a single-side [`SideDeployer`] bound to `side`'s opening state,
    /// offers, loadout, and round-0 opening metadata.
    #[must_use]
    pub fn side_deployer(&self, side: Side) -> SideDeployer<'_> {
        let opened_state = self.round_state();
        let opened_side = match side {
            Side::Blue => opened_state.blue.clone(),
            Side::Red => opened_state.red.clone(),
        };
        let mut deployer = SideDeployer::new(&self.mode, self.round(), side.red(), opened_side)
            .with_map_id(self.state.map_id)
            .with_offers(self.offers())
            .with_loadout(self.state.tech_loadout(side.red()));
        if let Some(opening) = self.opening_side(side) {
            deployer = deployer.with_opening_offers(&opening.offers, opening.has_chosen());
        }
        deployer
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
        let (actions, deployer) = self.run_raw_side_deployer(side, raw_actions, cancel)?;
        let warnings = deployer.warnings();
        Ok((actions, deployer.into_state(), warnings))
    }

    fn run_raw_side_deployer(
        &self,
        side: Side,
        raw_actions: &[Value],
        cancel: &AtomicBool,
    ) -> Result<(Vec<Action>, SideDeployer<'_>)> {
        let round = self.round();
        let mut deployer = self.side_deployer(side);
        let mut actions = Vec::with_capacity(raw_actions.len());

        for (index, value) in raw_actions.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::cancelled("request cancelled"));
            }
            let step_err =
                |err: Error| err.with_details(json!({"side": side, "action_index": index}));
            let action = self
                .mode
                .scope(|| Action::read_in_round(value, round))
                .map_err(|e| step_err(Error::usage(e)))?;
            deployer
                .step(&action)
                .map_err(|reason| step_err(Error::refused(reason)))?;
            actions.push(action);
        }

        Ok((actions, deployer))
    }

    fn run_side_deployer(
        &self,
        side: Side,
        actions: &[Action],
        cancel: &AtomicBool,
    ) -> Result<SideDeployer<'_>> {
        let mut deployer = self.side_deployer(side);
        for (index, action) in actions.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::cancelled("request cancelled"));
            }
            deployer.step(action).map_err(|reason| {
                Error::refused(reason).with_details(json!({"side": side, "action_index": index}))
            })?;
        }
        Ok(deployer)
    }

    fn finish_single_deployer(
        side: Side,
        deployer: SideDeployer<'_>,
    ) -> Result<(SideState, Vec<String>, bool)> {
        let conceded = deployer.conceded();
        deployer
            .finish(conceded)
            .map_err(|reason| Error::refused(reason).with_details(json!({"side": side})))?;
        let warnings = deployer.warnings();
        Ok((deployer.into_state(), warnings, conceded))
    }

    fn finish_both_deployers(
        blue: SideDeployer<'_>,
        red: SideDeployer<'_>,
    ) -> Result<(SideState, SideState, Vec<String>, bool, bool)> {
        if blue.conceded() && red.conceded() {
            return Err(Error::refused("a round ends on its first concession"));
        }
        let blue_conceded = blue.conceded();
        let either_conceded = blue_conceded || red.conceded();
        blue.finish(either_conceded)
            .map_err(|reason| Error::refused(reason).with_details(json!({"side": Side::Blue})))?;
        red.finish(either_conceded)
            .map_err(|reason| Error::refused(reason).with_details(json!({"side": Side::Red})))?;
        let mut warnings = blue.warnings();
        warnings.extend(red.warnings());
        Ok((
            blue.into_state(),
            red.into_state(),
            warnings,
            blue_conceded,
            either_conceded,
        ))
    }

    fn deploy_both_sides(
        &self,
        blue_actions: &[Action],
        red_actions: &[Action],
        cancel: &AtomicBool,
    ) -> Result<(SideState, SideState, Vec<String>, bool, bool)> {
        let blue = self.run_side_deployer(Side::Blue, blue_actions, cancel)?;
        let red = self.run_side_deployer(Side::Red, red_actions, cancel)?;
        Self::finish_both_deployers(blue, red)
    }

    fn deploy_both_raw_sides(
        &self,
        blue_raw: &[Value],
        red_raw: &[Value],
        cancel: &AtomicBool,
    ) -> Result<(TurnActions, SideState, SideState, Vec<String>, bool)> {
        let (blue_actions, blue) = self.run_raw_side_deployer(Side::Blue, blue_raw, cancel)?;
        let (red_actions, red) = self.run_raw_side_deployer(Side::Red, red_raw, cancel)?;
        let (blue_state, red_state, warnings, _, either_conceded) =
            Self::finish_both_deployers(blue, red)?;
        Ok((
            TurnActions {
                blue: blue_actions,
                red: red_actions,
            },
            blue_state,
            red_state,
            warnings,
            either_conceded,
        ))
    }

    fn project_deployed_layout(
        &self,
        opening: &State,
        deployed: &State,
        seed: i32,
    ) -> Result<Layout> {
        project::project_standalone(
            &self.mode,
            opening,
            deployed,
            self.round(),
            self.state.effective_build_in_rules(&self.mode.rules),
            self.state.map_id,
            Some(seed),
        )
        .map_err(Error::refused)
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
        let deployer = self.run_side_deployer(side, actions, cancel)?;
        let warnings = deployer.warnings();
        Ok((deployer.into_state(), warnings))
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
        let with_side = |err: Error| err.with_details(json!({"side": side}));
        transition::check_reinforcement_finished(position.reinforce_choice, either_conceded)
            .map_err(|error| with_side(Error::refused(error.to_string())))?;
        if self.round() == 0 {
            if self
                .opening_side(side)
                .is_some_and(StandaloneOpeningSide::has_chosen)
            {
                if !actions.is_empty() {
                    return Err(with_side(Error::refused(
                        "this side has already taken its round zero opening",
                    )));
                }
            } else {
                let [decision] = actions else {
                    return Err(with_side(Error::refused(
                        "an opening is one decision, and this side has taken another number of them",
                    )));
                };
                let Action::ChooseAdvanceTeam { .. } = decision else {
                    return Err(with_side(Error::refused(
                        "round zero's decision is the opening",
                    )));
                };
            }
        } else {
            self.side_deployer(side)
                .finish_position(position, either_conceded)
                .map_err(|reason| with_side(Error::refused(reason)))?;
        }
        Ok(())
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

        let (blue_state, red_state, warnings, either_conceded) = match (actions.blue, actions.red) {
            (Some(blue_seq), Some(red_seq)) => {
                let (blue_state, red_state, warnings, _, either) =
                    self.deploy_both_sides(blue_seq, red_seq, cancel)?;
                (Some(blue_state), Some(red_state), warnings, either)
            }
            (Some(blue_seq), None) => {
                let deployer = self.run_side_deployer(Side::Blue, blue_seq, cancel)?;
                let (state, warnings, conceded) =
                    Self::finish_single_deployer(Side::Blue, deployer)?;
                (Some(state), None, warnings, conceded)
            }
            (None, Some(red_seq)) => {
                let deployer = self.run_side_deployer(Side::Red, red_seq, cancel)?;
                let (state, warnings, conceded) =
                    Self::finish_single_deployer(Side::Red, deployer)?;
                (None, Some(state), warnings, conceded)
            }
            (None, None) => (None, None, Vec::new(), false),
        };

        let next = self.with_updated_sides(blue_state, red_state, [true, true]);
        Ok(ActResult {
            state: next,
            warnings,
            either_conceded,
        })
    }

    /// Applies optional per-side raw JSON action sequences onto this immutable
    /// state, returning the updated [`StandaloneState`] and warnings.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
    /// [`crate::error::ErrorKind::Usage`] for malformed action JSON, or
    /// [`crate::error::ErrorKind::Refused`] if the state is already terminal,
    /// both sides concede, or any action fails validation. Per-step errors carry
    /// `details: {"side": ..., "action_index": <usize>}` and finish errors carry
    /// `details: {"side": ...}`.
    pub fn act_raw(&self, actions: RawActActions<'_>, cancel: &AtomicBool) -> Result<ActResult> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("request cancelled"));
        }
        if self.state.is_terminal() {
            return Err(Error::refused(
                "state is already terminal (reactor_core <= 0)",
            ));
        }

        let (blue_state, red_state, warnings, either_conceded) = match (actions.blue, actions.red) {
            (Some(blue_raw), Some(red_raw)) => {
                let (_, blue_state, red_state, warnings, either) =
                    self.deploy_both_raw_sides(blue_raw, red_raw, cancel)?;
                (Some(blue_state), Some(red_state), warnings, either)
            }
            (Some(blue_raw), None) => {
                let (_, deployer) = self.run_raw_side_deployer(Side::Blue, blue_raw, cancel)?;
                let (state, warnings, conceded) =
                    Self::finish_single_deployer(Side::Blue, deployer)?;
                (Some(state), None, warnings, conceded)
            }
            (None, Some(red_raw)) => {
                let (_, deployer) = self.run_raw_side_deployer(Side::Red, red_raw, cancel)?;
                let (state, warnings, conceded) =
                    Self::finish_single_deployer(Side::Red, deployer)?;
                (None, Some(state), warnings, conceded)
            }
            (None, None) => (None, None, Vec::new(), false),
        };

        let next = self.with_updated_sides(blue_state, red_state, [true, true]);
        Ok(ActResult {
            state: next,
            warnings,
            either_conceded,
        })
    }

    /// Parses and validates both sides' raw JSON actions and projects the
    /// resulting deployment into a combat [`Layout`], returning the parsed
    /// [`TurnActions`], deployed [`State`], resolved seed, and projected
    /// [`Layout`].
    ///
    /// Returns [`PreparedCombat::NoFight`] when `round == 0` or either side
    /// concedes (no combat occurs).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
    /// [`crate::error::ErrorKind::Usage`] when `seed == Some(0)` or an action
    /// is malformed JSON, or [`crate::error::ErrorKind::Refused`] if the state
    /// is terminal, both sides concede, or rule validation / projection fails.
    pub fn prepare_combat_raw(
        &self,
        blue_raw: &[Value],
        red_raw: &[Value],
        seed: Option<i32>,
        cancel: &AtomicBool,
    ) -> Result<PreparedCombat> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("request cancelled"));
        }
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

        let (actions, blue_state, red_state, warnings, either_conceded) =
            self.deploy_both_raw_sides(blue_raw, red_raw, cancel)?;

        if self.round() == 0 || either_conceded {
            return Ok(PreparedCombat::NoFight {
                conceded: either_conceded,
                warnings,
            });
        }

        let effective_seed = seed.unwrap_or(self.state.seed);
        let opening = self.round_state();
        let deployed = State {
            blue: blue_state,
            red: red_state,
            ..State::default()
        };
        let layout = self.project_deployed_layout(&opening, &deployed, effective_seed)?;

        Ok(PreparedCombat::Fight(Box::new(PreparedFight {
            actions,
            deployed,
            layout,
            seed: effective_seed,
            warnings,
        })))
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

        let (blue_state, red_state, warnings, _, either_conceded) =
            self.deploy_both_sides(&actions.blue, &actions.red, cancel)?;

        if self.round() == 0 || either_conceded {
            return Ok(None);
        }

        let opening = self.round_state();
        let deployed = State {
            blue: blue_state,
            red: red_state,
            ..State::default()
        };
        let layout =
            self.project_deployed_layout(&opening, &deployed, seed.unwrap_or(self.state.seed))?;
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
        if !self.mode.standalone_is_round_opening(&self.state) {
            return Err(Error::refused(
                "advance requires a round-opening state, not a deployment intermediate state",
            ));
        }

        let round = self.round();
        let (blue_deployed, red_deployed, warnings, blue_conceded, either_conceded) =
            self.deploy_both_sides(&actions.blue, &actions.red, cancel)?;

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
                .and_then(|map_id| self.mode.opening_max_round(map_id).ok())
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
        let layout = self.project_deployed_layout(
            opened,
            &deployed,
            options.seed.unwrap_or(self.state.seed),
        )?;
        let (fought, rec) = simulate_round_fight(
            &self.simulation,
            layout,
            round,
            options.capture_recording,
            cancel,
        )?;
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
            &self.mode,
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
        transition::open_allowances(&self.mode, &mut next_turn_state.blue);
        transition::open_allowances(&self.mode, &mut next_turn_state.red);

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
        self.mode
            .validate_standalone_state(&next_standalone)
            .map_err(Error::failed)?;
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
        let loadout_for = |red: bool| {
            self.state
                .tech_loadout(red)
                .cloned()
                .unwrap_or_else(|| self.mode.economy.unit_technologies())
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
            build: self
                .state
                .effective_build_in_rules(&self.mode.rules)
                .to_owned(),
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
        let dealt = reinforcement::deal_checkpoint(&self.mode, &stated).map_err(Error::refused)?;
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
    simulation: Arc<SimulationCatalog>,
    mode: Arc<StandardMode>,
    r#match: Match,
}

impl MatchGame {
    /// Deals a new match in memory against an explicit [`SimulationCatalog`]
    /// and [`StandardMode`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when `seed <= 0`,
    /// `max_round < 1`, `base_core <= 0`, or the map is unsupported.
    pub fn new_match_in_mode(
        simulation: Arc<SimulationCatalog>,
        mode: Arc<StandardMode>,
        seed: Option<i32>,
        map: Option<i32>,
        options: MatchOptions,
    ) -> Result<Self> {
        let mut draw = seed.map_or_else(Draw::new, |s| Draw(u64::from(s.unsigned_abs())));
        let seed = seed.unwrap_or_else(|| draw.seed().max(1));
        if seed <= 0 {
            return Err(Error::refused("a match requires a positive match seed"));
        }
        dealt_game(simulation, mode, seed, map, options, draw)
    }

    /// Deals a new match in memory against an explicit [`SimulationCatalog`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when mode compilation fails
    /// or `seed <= 0`, `max_round < 1`, `base_core <= 0`, or the map is unsupported.
    pub fn new_match_with(
        simulation: Arc<SimulationCatalog>,
        seed: Option<i32>,
        map: Option<i32>,
        options: MatchOptions,
    ) -> Result<Self> {
        let mode = StandardMode::from_compiled_rules(Arc::clone(&simulation.document.static_rules))
            .map(Arc::new)
            .map_err(Error::refused)?;
        Self::new_match_in_mode(simulation, mode, seed, map, options)
    }

    /// Loads a `kind: match` document from disk and reopens `round` against an
    /// explicit [`SimulationCatalog`] and [`StandardMode`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] on I/O error, or
    /// [`crate::error::ErrorKind::Refused`] if the file is not a valid match
    /// for this pack, the round does not exist, overrides are invalid, or the
    /// checkpoint is already finished.
    pub fn load_match_file_in_mode(
        simulation: Arc<SimulationCatalog>,
        mode: Arc<StandardMode>,
        path: &Path,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<Self> {
        let bytes = fs::read(path)
            .map_err(|error| Error::failed(format!("cannot read {}: {error}", path.display())))?;
        let document = mode
            .parse_match_yaml(&bytes)
            .map_err(Error::refused)?
            .ok_or_else(|| Error::refused(format!("{} is not a match document", path.display())))?;
        Self::reopen_match_in_mode(simulation, mode, document, round, max_round, base_core)
    }

    /// Loads a `kind: match` document from disk and reopens `round` against an
    /// explicit [`SimulationCatalog`].
    ///
    /// # Errors
    ///
    /// Propagates mode, I/O, or reopen validation errors.
    pub fn load_match_file_with(
        simulation: Arc<SimulationCatalog>,
        path: &Path,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<Self> {
        let mode = StandardMode::from_compiled_rules(Arc::clone(&simulation.document.static_rules))
            .map(Arc::new)
            .map_err(Error::refused)?;
        Self::load_match_file_in_mode(simulation, mode, path, round, max_round, base_core)
    }

    /// Reopens an in-memory [`Match`] at `round` against an explicit
    /// [`SimulationCatalog`] and [`StandardMode`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Refused`] when overrides are invalid,
    /// the build mismatches the pack, `round` is absent, or the reopened
    /// round is already finished.
    pub fn reopen_match_in_mode(
        simulation: Arc<SimulationCatalog>,
        mode: Arc<StandardMode>,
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
        reopen_document(simulation, mode, document, round)
    }

    /// Reopens an in-memory [`Match`] at `round` against an explicit
    /// [`SimulationCatalog`].
    ///
    /// # Errors
    ///
    /// Propagates mode or reopen validation errors.
    pub fn reopen_match_with(
        simulation: Arc<SimulationCatalog>,
        document: Match,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<Self> {
        let mode = StandardMode::from_compiled_rules(Arc::clone(&simulation.document.static_rules))
            .map(Arc::new)
            .map_err(Error::refused)?;
        Self::reopen_match_in_mode(simulation, mode, document, round, max_round, base_core)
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
        self.mode
            .canonical_match_yaml(&self.r#match)
            .map_err(Error::failed)
    }

    /// Extracts the immutable round opening as a [`StandaloneState`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] if extraction fails.
    pub fn standalone_opening(&self) -> Result<StandaloneState> {
        self.mode
            .standalone_from_match_round(&self.r#match, self.round())
            .map_err(Error::failed)
    }

    /// Builds the pure-JSON `solve` problem payload for the current round opening.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Failed`] on serialization failure.
    pub fn problem_json(&self, ref_id: Option<&str>) -> Result<Value> {
        self.mode
            .match_problem_json(&self.r#match, self.round(), ref_id)
            .map_err(Error::failed)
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
            &self.mode,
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

    fn deal(&self) -> std::result::Result<reinforcement::Dealt, String> {
        let yaml = self.mode.canonical_match_yaml(&self.r#match)?;
        let stated = self
            .mode
            .stated_match(yaml.as_bytes())?
            .ok_or("a match in progress is not a match document")?;
        reinforcement::deal_checkpoint(&self.mode, &stated)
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
        simulate_round_fight(&self.simulation, layout, round, capture_recording, cancel)
    }

    fn fight_layout(&self, actions: &TurnActions) -> std::result::Result<Layout, String> {
        let turn = self
            .r#match
            .turns
            .last()
            .ok_or("no deployment round to fight")?;
        let deployment = project::deployment(
            &self.mode,
            &turn.state,
            actions,
            turn.round,
            self.r#match.map_id,
            self.r#match.seed,
        )?;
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
        let map = self
            .mode
            .resolve_1v1_map(Some(self.r#match.map_id))
            .map_err(Error::failed)?;
        transition::deployed_on_map(
            &self.mode,
            &map,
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
    simulation: Arc<SimulationCatalog>,
    mode: Arc<StandardMode>,
    seed: i32,
    map: Option<i32>,
    options: MatchOptions,
    mut draw: Draw,
) -> Result<MatchGame> {
    let maps = mode.opening_maps();
    if maps.is_empty() {
        return Err(Error::refused(format!(
            "pack {:?} defines no supported opening maps",
            mode.rules.pack_id
        )));
    }
    let map_id = match map {
        Some(map) => map,
        None => *draw.one(&maps),
    };
    let max_round = match options.max_round {
        Some(value) => value,
        None => mode.opening_max_round(map_id).map_err(Error::refused)?,
    };
    if max_round < 1 {
        return Err(Error::refused(format!(
            "match max_round must be >= 1, not {max_round}"
        )));
    }
    let base_core = match options.base_core {
        Some(value) => value,
        None => mode
            .opening_reactor_core(map_id, 0)
            .map_err(Error::refused)?,
    };
    if base_core <= 0 {
        return Err(Error::refused(format!(
            "match base_core must be > 0, not {base_core}"
        )));
    }
    let dealt = opening::predict(&mode, seed, map_id).map_err(Error::refused)?;
    let loadout = if options.full_tech_loadout {
        mode.economy.unit_technologies()
    } else {
        mode.economy
            .unit_technologies()
            .into_iter()
            .map(|(unit, mut techs)| {
                techs.truncate(mode.rules.research_limit(unit));
                (unit, techs)
            })
            .collect()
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
        game_build: mode.rules.build.clone(),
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
    Ok(MatchGame {
        simulation,
        mode,
        r#match,
    })
}

fn reopen_document(
    simulation: Arc<SimulationCatalog>,
    mode: Arc<StandardMode>,
    mut document: Match,
    round: i32,
) -> Result<MatchGame> {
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
    mode.rules
        .require_build(Some(&document.game_build))
        .map_err(Error::refused)?;
    let game = MatchGame {
        simulation,
        mode,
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
    simulation: &SimulationCatalog,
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
        let (_, recording) = simulate::simulate_recording_with(
            simulation,
            &layout,
            None,
            Parallelism::Serial,
            cancel,
        )
        .map_err(map_err)?;
        let fought = outcome::read_with(&simulation.document, &recording)
            .and_then(outcome::Reading::fight)
            .map_err(map_err)?;
        Ok((fought, Some(recording)))
    } else {
        let fought = simulate::fight_outcome_with(simulation, layout, cancel).map_err(map_err)?;
        Ok((fought, None))
    }
}

fn settle_round_sides(
    mode: &StandardMode,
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
                    mode,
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
                    Side::Blue => (fight.blue().map_err(Error::failed)?, &fight.outcome.blue),
                    Side::Red => (fight.red().map_err(Error::failed)?, &fight.outcome.red),
                };
                transition::settle(
                    mode,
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
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
            });
        Self(nanos ^ (u64::from(std::process::id()) << 40))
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
    use std::sync::OnceLock;

    use super::*;
    use crate::error::ErrorKind;

    fn reference_simulation() -> &'static Arc<SimulationCatalog> {
        static SIM: OnceLock<Arc<SimulationCatalog>> = OnceLock::new();
        SIM.get_or_init(|| {
            Arc::new(
                SimulationCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
                    .expect("sandbox simulation compiles"),
            )
        })
    }

    fn reference_round_zero_ctx() -> StateContext {
        let sim = Arc::clone(reference_simulation());
        let mode = StandardMode::from_compiled_rules(Arc::clone(&sim.document.static_rules))
            .map(Arc::new)
            .expect("sandbox standard mode");
        let team = mode.mode_ids.starters["vanguard_squad"];
        let blue_spec = mode.rules.ids.specialists["supply_officer"];
        let red_spec = mode.rules.ids.specialists["elite_sniper_officer"];
        let state = StandaloneState {
            build: Some("1.0.0".to_owned()),
            reinforce: Some(false),
            max_round: Some(40),
            map_id: Some(mode.default_map_id()),
            seed: 42,
            round: 0,
            body: StandaloneBody::Opening(Box::new(
                mechcore_document::standalone::StandaloneOpening {
                    blue: StandaloneOpeningSide {
                        reactor_core: 4000,
                        supply: Some(0),
                        seed: Some(101),
                        offers: vec![OpeningOffer {
                            team,
                            specialist: blue_spec,
                        }],
                        constructions: Vec::new(),
                        officers: vec![blue_spec],
                        shop: None,
                        reinforce_chosen: Some(false),
                        tech_loadout: None,
                    },
                    red: StandaloneOpeningSide {
                        reactor_core: 4000,
                        supply: Some(0),
                        seed: Some(102),
                        offers: vec![OpeningOffer {
                            team,
                            specialist: red_spec,
                        }],
                        constructions: Vec::new(),
                        officers: vec![red_spec],
                        shop: None,
                        reinforce_chosen: Some(false),
                        tech_loadout: None,
                    },
                },
            )),
        };
        StateContext::from_standalone_in_mode(sim, mode, state).expect("round 0 state context")
    }

    fn reference_round_one_ctx() -> StateContext {
        let sim = Arc::clone(reference_simulation());
        let mode = StandardMode::from_compiled_rules(Arc::clone(&sim.document.static_rules))
            .map(Arc::new)
            .expect("sandbox standard mode");
        let map_id = mode.default_map_id();
        let doc = json!({
            "kind": "state",
            "build": "1.0.0",
            "round": 1,
            "seed": 42,
            "map_id": map_id,
            "blue": {
                "reactor_core": 4000,
                "supply": 500,
                "next_index": {"unit": 1, "contraption": 0},
                "unlocked_units": ["sniper", "trooper"],
                "units": [
                    {"name": "sniper", "index": 0, "value": 200, "position": {"x": 0, "y": -50}}
                ]
            },
            "red": {
                "reactor_core": 4000,
                "supply": 500,
                "next_index": {"unit": 1, "contraption": 0},
                "unlocked_units": ["sniper", "trooper"],
                "units": [
                    {"name": "trooper", "index": 0, "value": 100, "position": {"x": 5, "y": -50}}
                ]
            }
        });
        StateContext::from_json_state_with(sim, &doc).expect("round 1 state context")
    }

    #[test]
    fn act_raw_matches_typed_act_for_both_and_single_sides() {
        let cancel = AtomicBool::new(false);
        let r1_ctx = reference_round_one_ctx();
        let catalog = &reference_simulation().document;
        let sniper_id = catalog.unit_id_from_type("sniper").unwrap();
        let trooper_id = catalog.unit_id_from_type("trooper").unwrap();

        let blue_raw = [json!({
            "type": "buy_unit",
            "name": "sniper",
            "position": {"x": 60, "y": -50},
        })];
        let red_raw = [json!({
            "type": "buy_unit",
            "name": "trooper",
            "position": {"x": -65, "y": -50},
        })];
        let blue_typed = [Action::BuyUnit {
            unit: sniper_id,
            position: Some(mechcore_document::layout::Position { x: 60, y: -50 }),
            rotated: false,
        }];
        let red_typed = [Action::BuyUnit {
            unit: trooper_id,
            position: Some(mechcore_document::layout::Position { x: -65, y: -50 }),
            rotated: false,
        }];

        for (raw_actions, typed_actions) in [
            (
                RawActActions {
                    blue: Some(&blue_raw),
                    red: Some(&red_raw),
                },
                ActActions {
                    blue: Some(&blue_typed),
                    red: Some(&red_typed),
                },
            ),
            (
                RawActActions {
                    blue: Some(&blue_raw),
                    red: None,
                },
                ActActions {
                    blue: Some(&blue_typed),
                    red: None,
                },
            ),
            (
                RawActActions {
                    blue: None,
                    red: Some(&red_raw),
                },
                ActActions {
                    blue: None,
                    red: Some(&red_typed),
                },
            ),
        ] {
            let raw_res = r1_ctx.act_raw(raw_actions, &cancel).unwrap();
            let typed_res = r1_ctx.act(typed_actions, &cancel).unwrap();
            assert_eq!(raw_res.state, typed_res.state);
            assert!(!raw_res.either_conceded);
        }
    }

    #[test]
    fn act_raw_reports_malformed_json_and_cancellation() {
        let cancel = AtomicBool::new(false);
        let r1_ctx = reference_round_one_ctx();

        let bad_json = [json!({"type": "not_a_real_action"})];
        let err = r1_ctx
            .act_raw(
                RawActActions {
                    blue: Some(&bad_json),
                    red: None,
                },
                &cancel,
            )
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(
            err.details(),
            Some(&json!({"side": "blue", "action_index": 0}))
        );

        let cancelled = AtomicBool::new(true);
        let cancel_err = r1_ctx
            .act_raw(RawActActions::default(), &cancelled)
            .unwrap_err();
        assert_eq!(cancel_err.kind(), ErrorKind::Cancelled);
    }

    #[test]
    fn act_raw_and_prepare_combat_raw_enforce_concession_and_terminal_rules() {
        let cancel = AtomicBool::new(false);
        let r1_ctx = reference_round_one_ctx();
        let concede = [json!({"type": "concede"})];

        // Single concession succeeds and marks either_conceded.
        let single_concede = r1_ctx
            .act_raw(
                RawActActions {
                    blue: Some(&concede),
                    red: Some(&[]),
                },
                &cancel,
            )
            .expect("single concession succeeds");
        assert!(single_concede.either_conceded);

        // Double concession is refused with canonical message.
        let double_err = r1_ctx
            .act_raw(
                RawActActions {
                    blue: Some(&concede),
                    red: Some(&concede),
                },
                &cancel,
            )
            .unwrap_err();
        assert_eq!(double_err.kind(), ErrorKind::Refused);
        assert_eq!(double_err.reason(), "a round ends on its first concession");

        // Terminal state is refused.
        let mut terminal_state = r1_ctx.state.clone();
        if let StandaloneBody::Round(ref mut round) = terminal_state.body {
            round.state.blue.reactor_core = 0;
        }
        let terminal_ctx =
            StateContext::from_standalone_with(Arc::clone(reference_simulation()), terminal_state)
                .unwrap();
        assert_eq!(
            terminal_ctx
                .act_raw(RawActActions::default(), &cancel)
                .unwrap_err()
                .kind(),
            ErrorKind::Refused
        );
        assert_eq!(
            terminal_ctx
                .prepare_combat_raw(&[], &[], None, &cancel)
                .unwrap_err()
                .kind(),
            ErrorKind::Refused
        );
    }

    #[test]
    fn prepare_combat_raw_handles_round_zero_concession_seed_and_layout_projection() {
        let cancel = AtomicBool::new(false);

        // Round 0 yields NoFight { conceded: false }.
        let r0_ctx = reference_round_zero_ctx();
        match r0_ctx
            .prepare_combat_raw(&[], &[], None, &cancel)
            .expect("round 0 prepare_combat_raw")
        {
            PreparedCombat::NoFight { conceded, .. } => assert!(!conceded),
            PreparedCombat::Fight(_) => panic!("round 0 must not produce a fight"),
        }

        // Round 1 concession yields NoFight { conceded: true }.
        let r1_ctx = reference_round_one_ctx();
        let concede = [json!({"type": "concede"})];
        match r1_ctx
            .prepare_combat_raw(&[], &concede, None, &cancel)
            .expect("round 1 concession prepare_combat_raw")
        {
            PreparedCombat::NoFight { conceded, .. } => assert!(conceded),
            PreparedCombat::Fight(_) => panic!("conceded round must not produce a fight"),
        }

        // Seed 0 is rejected as Usage.
        let seed0_err = r1_ctx
            .prepare_combat_raw(&[], &[], Some(0), &cancel)
            .unwrap_err();
        assert_eq!(seed0_err.kind(), ErrorKind::Usage);

        // Normal round 1 with a buy_unit action projects layout matching project_layout.
        let buy_blue = [json!({
            "type": "buy_unit",
            "name": "sniper",
            "position": {"x": 60, "y": -50},
        })];
        let prepared = match r1_ctx
            .prepare_combat_raw(&buy_blue, &[], Some(777), &cancel)
            .expect("round 1 fight prepare_combat_raw")
        {
            PreparedCombat::Fight(f) => f,
            PreparedCombat::NoFight { .. } => panic!("round 1 should produce a fight"),
        };
        assert_eq!(prepared.seed, 777);
        assert_eq!(prepared.layout.seed, Some(777));
        assert_eq!(prepared.actions.blue.len(), 1);
        assert_eq!(prepared.actions.red.len(), 0);
        assert_eq!(prepared.deployed.blue.units.len(), 2);
        assert!(prepared.deployed.blue.supply < r1_ctx.round_state().blue.supply);
        let (expected_layout, _) = r1_ctx
            .project_layout(&prepared.actions, Some(777), &cancel)
            .unwrap()
            .expect("project_layout produces layout");
        assert_eq!(prepared.layout, expected_layout);
    }
}
