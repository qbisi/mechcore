//! Transactional match operations over mode-owned decisions and checkpoints.
use crate::{
    Error, Layout, MechEngine, Result,
    perk_battle::{BattleTransition, PerkBattle},
};
use mechcore_mode::{MatchRound, MatchStream, ModeSnapshot, RoundTransition};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

fn refused(error: impl std::fmt::Display) -> Error {
    let reason = format!("{error:#}");
    for slot in ["blue", "red"] {
        if let Some(at) = reason
            .strip_prefix(&format!("{slot}["))
            .and_then(|r| r.split_once(']'))
            .and_then(|(v, _)| v.parse::<usize>().ok())
        {
            return Error::refused(reason).with_details(json!({"slot":slot,"action_index":at}));
        }
    }
    Error::refused(reason)
}

impl MechEngine {
    /// Decode a complete or truncated stream against the selected rules.
    /// # Errors
    /// Rejects incompatible builds, malformed segments and illegal decisions.
    pub fn read_stream(&self, bytes: &[u8]) -> Result<MatchStream> {
        self.require_build(
            mechcore_document::peek_build(bytes)
                .map_err(refused)?
                .as_deref(),
        )?;
        let game = self.script_catalog()?.read_match(bytes).map_err(refused)?;
        let map = game.header.board()["map"]
            .as_str()
            .ok_or_else(|| refused("missing map"))?;
        self.rules()
            .map(map)
            .ok_or_else(|| refused("unknown map"))?;
        Ok(game)
    }

    pub(crate) fn stream_layouts(
        &self,
        game: &MatchStream,
        round: Option<i32>,
    ) -> Result<Vec<Layout>> {
        let battle = PerkBattle::from_engine(self.clone())?;
        let mode = self.script_catalog()?;
        let mut layouts = vec![];
        for turn in &game.rounds {
            if let Some(state) = &turn.deployed
                && round.is_none_or(|r| state.board()["round"] == r)
                && let Some(layout) = battle.project(mode, state).map_err(refused)?
            {
                layouts.push(battle.compile(layout).map_err(refused)?);
            }
        }
        if layouts.is_empty() {
            return Err(refused("no completed deployment for requested round"));
        }
        Ok(layouts)
    }

    /// Replay the recorded decisions and verify each available successor and result.
    /// # Errors
    /// Reports the first invalid continuation, illegal battle or cancellation.
    pub fn verify_stream(&self, game: &MatchStream, cancel: &AtomicBool) -> Result<Value> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("cancelled before verification"));
        }
        let mode = self.script_catalog()?;
        let battle = PerkBattle::from_engine(self.clone())?;
        let mut battles = 0;
        for (i, turn) in game.rounds.iter().enumerate() {
            self.decision(turn.opening.clone(), true)?;
            if let Some(map) = mode.opening_map(&turn.opening).map_err(refused)? {
                let board = battle.project_board(&turn.opening, &map).map_err(refused)?;
                battle.compile(board).map_err(refused)?;
            }
            let Some(deployed) = &turn.deployed else {
                break;
            };
            let round = turn.opening.board()["round"].clone();
            let step = self.resolve(deployed, cancel)?;
            battles += usize::from(step.battle.is_some());
            let next = game.rounds.get(i + 1);
            match step.next {
                RoundTransition::Opened(expected) => {
                    if let Some(actual) = next {
                        if actual.opening != expected {
                            return Err(refused(format!(
                                "round {round}: successor differs from settlement"
                            )));
                        }
                    } else if game.result.is_some() {
                        return Err(refused("result before terminal round"));
                    }
                }
                RoundTransition::Finished(mut result) => {
                    if next.is_some() {
                        return Err(refused("state after terminal round"));
                    }
                    result["kind"] = json!("result");
                    if game.result.as_ref().is_some_and(|r| *r != result) {
                        return Err(refused("incorrect terminal result"));
                    }
                }
            }
        }
        Ok(json!({"rounds":game.rounds.len(),"battles":battles,"result":game.result}))
    }

    /// Restore a standalone checkpoint without invoking opening or consuming draws.
    /// # Errors
    /// Rejects incomplete state or a mismatched build, mode or map.
    pub fn checkpoint(&self, mut doc: Value) -> Result<ModeSnapshot> {
        if doc["kind"] != "state" {
            return Err(refused("expected state"));
        }
        self.require_build(
            doc.get("build")
                .map(|v| v.as_str().ok_or_else(|| refused("invalid build")))
                .transpose()?,
        )?;
        self.rules()
            .map(doc["map"].as_str().unwrap_or_default())
            .ok_or_else(|| refused("unknown map"))?;
        self.scope(|| mechcore_document::battle::checkpoint_tactics(&mut doc, false))
            .map_err(refused)?;
        self.script_catalog()?
            .decode_state(doc, None)
            .map_err(refused)
    }

    /// Encode an independent checkpoint with its effective build and scatter predictions.
    /// # Errors
    /// Rejects invalid state or tactic geometry.
    pub fn encode_checkpoint(&self, state: &ModeSnapshot, expanded: bool) -> Result<Value> {
        let mut doc = self
            .script_catalog()?
            .encode_state(state, None, expanded)
            .map_err(refused)?;
        if expanded && let Some(build) = self.rules().compat_build() {
            doc["build"] = json!(build);
        }
        self.scope(|| mechcore_document::battle::checkpoint_tactics(&mut doc, expanded))
            .map_err(refused)?;
        Ok(doc)
    }

    /// Apply both lists to independent copies of one opening.
    /// # Errors
    /// Rejects illegal or incomplete deployments.
    pub fn deploy(&self, state: &ModeSnapshot, lists: &Value) -> Result<ModeSnapshot> {
        let mut actions = lists.clone();
        if !actions.is_object() || actions.get("kind").is_some() || actions.get("round").is_some() {
            return Err(refused("expected slot action lists"));
        }
        actions["kind"] = json!("action");
        actions["round"] = state.board()["round"].clone();
        self.script_catalog()?
            .apply_actions(state, &actions)
            .map_err(refused)
    }

    /// Run exactly one completed decision phase from a checkpoint.
    /// # Errors
    /// Rejects invalid deployment, cancellation, combat or settlement.
    pub fn resolve(&self, state: &ModeSnapshot, cancel: &AtomicBool) -> Result<BattleTransition> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("cancelled before settlement"));
        }
        let step = PerkBattle::from_engine(self.clone())?.advance(
            self.script_catalog()?,
            state,
            cancel,
        )?;
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::cancelled("cancelled after settlement"));
        }
        Ok(step)
    }
}

fn pending(opening: ModeSnapshot) -> MatchRound {
    MatchRound {
        opening,
        actions: None,
        deployed: None,
    }
}

/// An immutable deployment checkpoint shared by bot and RPC clients.
pub struct Decision {
    engine: MechEngine,
    state: ModeSnapshot,
    round: i32,
}

impl Decision {
    fn check_syntax(&self, slot: &str, actions: &[Value]) -> Result<()> {
        let mode = self.engine.script_catalog()?;
        for (index, action) in actions.iter().enumerate() {
            mode.canonical_action(action).map_err(|e| {
                Error::usage(format!("{e:#}"))
                    .with_details(json!({"slot":slot,"action_index":index}))
            })?;
        }
        Ok(())
    }

    #[must_use]
    pub fn round(&self) -> i32 {
        self.round
    }

    /// # Errors
    /// Rejects an invalid submission or an unavailable mode.
    pub fn submit(&self, slot: &str, actions: &[Value]) -> Result<bool> {
        self.check_syntax(slot, actions)?;
        self.engine
            .script_catalog()?
            .submit_slot(&self.state, slot, &Value::Array(actions.to_vec()))
            .map(|(_, stop)| stop)
            .map_err(refused)
    }

    /// # Errors
    /// Fails if the mode has no replacement or if it returns invalid actions.
    pub fn adjudicate(&self, slot: &str, reason: &str) -> Result<Vec<Value>> {
        let raw = self
            .engine
            .script_catalog()?
            .decision_policy(&self.state, &json!({"slot":slot,"failure":reason}))
            .map_err(refused)?;
        let actions: Vec<Value> =
            serde_json::from_value(raw).map_err(|_| refused("mode has no adjudication"))?;
        self.submit(slot, &actions)?;
        Ok(actions)
    }

    /// # Errors
    /// Rejects illegal actions. Omitted lists are exempt from final validation.
    pub fn act(
        &self,
        blue: Option<&[Value]>,
        red: Option<&[Value]>,
        expanded: bool,
    ) -> Result<Value> {
        let mode = self.engine.script_catalog()?;
        self.check_syntax("blue", blue.unwrap_or_default())?;
        self.check_syntax("red", red.unwrap_or_default())?;
        let next = match (blue, red) {
            (Some(b), Some(r)) => self
                .engine
                .deploy(&self.state, &json!({"blue":b,"red":r}))?,
            (Some(a), None) | (None, Some(a)) => {
                mode.submit_slot(
                    &self.state,
                    if blue.is_some() { "blue" } else { "red" },
                    &json!(a),
                )
                .map_err(refused)?
                .0
            }
            _ => self.state.clone(),
        };
        self.engine.encode_checkpoint(&next, expanded)
    }

    /// # Errors
    /// Rejects an invalid deployment, projection or seed.
    pub fn layout(
        &self,
        blue: &[Value],
        red: &[Value],
        seed: Option<i32>,
    ) -> Result<Option<Layout>> {
        self.check_syntax("blue", blue)?;
        self.check_syntax("red", red)?;
        if seed == Some(0) {
            return Err(refused("invalid seed"));
        }
        let deployed = self
            .engine
            .deploy(&self.state, &json!({"blue":blue,"red":red}))?;
        let battle = PerkBattle::from_engine(self.engine.clone())?;
        let Some(mut layout) = battle
            .project(self.engine.script_catalog()?, &deployed)
            .map_err(refused)?
        else {
            return Ok(None);
        };
        if let Some(seed) = seed {
            layout["seed"] = json!(seed);
        }
        battle.compile(layout).map(Some).map_err(refused)
    }
}

impl MechEngine {
    /// # Errors
    /// Rejects invalid initialization or an unknown physical map.
    pub fn start_stream(
        &self,
        seed: i32,
        map: Option<&str>,
        options: &Value,
    ) -> Result<MatchStream> {
        let (header, opening) = self
            .script_catalog()?
            .create_match(seed, map, options)
            .map_err(refused)?;
        self.rules()
            .map(header.board()["map"].as_str().unwrap_or_default())
            .ok_or_else(|| refused("unknown map"))?;
        Ok(MatchStream {
            header,
            rounds: vec![pending(opening)],
            result: None,
        })
    }

    /// # Errors
    /// Rejects an absent or unplayable opening.
    pub fn resume_stream(&self, mut game: MatchStream, round: i32) -> Result<MatchStream> {
        let at = game
            .rounds
            .iter()
            .position(|r| r.opening.board()["round"] == round)
            .ok_or_else(|| refused(format!("no round {round}")))?;
        game.rounds.truncate(at + 1);
        game.rounds[at] = pending(game.rounds[at].opening.clone());
        game.result = None;
        self.decision(game.rounds[at].opening.clone(), true)?;
        Ok(game)
    }

    /// # Errors
    /// Rejects a malformed header.
    pub fn rename_players(&self, game: &mut MatchStream, names: [String; 2]) -> Result<()> {
        let mode = self.script_catalog()?;
        let mut header = mode
            .encode_state(&game.header, None, true)
            .map_err(refused)?;
        header["source"] = json!("simulator");
        for (slot, name) in ["blue", "red"].into_iter().zip(names) {
            header[slot]["name"] = json!(name);
            header[slot]
                .as_object_mut()
                .ok_or_else(|| refused("missing player"))?
                .remove("elo_score");
        }
        game.header = mode.decode_state(header, None).map_err(refused)?;
        Ok(())
    }

    /// # Errors
    /// Rejects a terminal or intermediate checkpoint when an opening is required.
    pub fn decision(&self, state: ModeSnapshot, opening: bool) -> Result<Decision> {
        if opening
            && self
                .script_catalog()?
                .decision_policy(&state, &json!({}))
                .map_err(refused)?
                != true
        {
            return Err(refused("expected playable round opening"));
        }
        let round = state.board()["round"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| refused("invalid decision round"))?;
        Ok(Decision {
            round,
            engine: self.clone(),
            state,
        })
    }

    /// # Errors
    /// Rejects invalid history or an unencodable state.
    pub fn problem(
        &self,
        decision: &Decision,
        history: Option<(&ModeSnapshot, &[MatchRound])>,
        id: &str,
    ) -> Result<Value> {
        let mut past = vec![];
        let mut problem = json!({"ref":id,"state":self.encode_checkpoint(&decision.state,true)?});
        let Some((header, turns)) = history else {
            return Ok(problem);
        };
        let mode = self.script_catalog()?;
        for turn in turns {
            let actions = turn
                .actions
                .as_ref()
                .ok_or_else(|| refused("incomplete history"))?;
            let actions = mode
                .encode_actions(&turn.opening, actions, true)
                .map_err(refused)?;
            let mut state = mode
                .encode_state(&turn.opening, Some(header), true)
                .map_err(refused)?;
            self.scope(|| mechcore_document::battle::checkpoint_tactics(&mut state, true))
                .map_err(refused)?;
            past.push(json!({"round":state["round"],"state":state,"actions":{"blue":actions["blue"],"red":actions["red"]}}));
        }
        if !past.is_empty() {
            problem["history"] = Value::Array(past);
        }
        Ok(problem)
    }

    /// Commit only after settlement succeeds.
    /// # Errors
    /// Rejects a closed stream, invalid actions, failed combat or cancellation.
    pub fn play(
        &self,
        game: &mut MatchStream,
        mut actions: Value,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let turn = game
            .rounds
            .last_mut()
            .filter(|t| t.actions.is_none() && game.result.is_none())
            .ok_or_else(|| refused("no pending round"))?;
        let deployed = self.deploy(&turn.opening, &actions)?;
        let step = self.resolve(&deployed, cancel)?;
        actions["kind"] = json!("action");
        actions["round"] = turn.opening.board()["round"].clone();
        turn.actions = Some(actions);
        turn.deployed = Some(deployed);
        match step.next {
            RoundTransition::Opened(state) => game.rounds.push(pending(state)),
            RoundTransition::Finished(mut result) => {
                result["kind"] = json!("result");
                game.result = Some(result);
            }
        }
        Ok(())
    }
}
