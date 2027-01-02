//! Transactional match operations over mode-owned decisions and checkpoints.
use crate::{
    Error, Layout, MechEngine, Result,
    perk_battle::{BattleTransition, PerkBattle},
};
use mechcore_mode::{MatchStream, ModeSnapshot, RoundTransition};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

fn refused(error: impl std::fmt::Display) -> Error {
    Error::refused(format!("{error:#}"))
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
        let battle = PerkBattle::from_engine(self.clone())?;
        let mode = self.script_catalog()?;
        let mut battles = 0;
        for (i, turn) in game.rounds.iter().enumerate() {
            let Some(deployed) = &turn.deployed else {
                break;
            };
            let round = turn.opening.board()["round"].clone();
            let step = battle.advance(mode, deployed, cancel)?;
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
    pub fn checkpoint(&self, doc: Value) -> Result<ModeSnapshot> {
        if doc["kind"] != "state" {
            return Err(refused("expected state"));
        }
        self.require_build(
            doc.get("build")
                .map(|v| v.as_str().ok_or_else(|| refused("invalid build")))
                .transpose()?,
        )?;
        self.script_catalog()?
            .decode_state(doc, None)
            .map_err(refused)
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
