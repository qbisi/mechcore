//! Each seat executes in isolation. Only validated snapshots escape a step.
use super::{ContextData, Json, ModeCatalog, ModeSnapshot, PRIMITIVES, SIDES, patch_board, plain};
use anyhow::{Context, Result, ensure};
use starlark::values::structs::AllocStruct;
use std::cell::Cell;

/// A completed deployment either opens exactly one round or returns its terminal result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoundTransition {
    Opened(ModeSnapshot),
    Finished(Json),
}

impl ModeCatalog {
    /// Resolve the scenario to a physical map before projecting a deployment.
    /// # Errors
    /// Rejects incomplete choices and malformed bindings. None skips combat.
    pub fn battle_map(&self, deployed: &ModeSnapshot) -> Result<Option<String>> {
        self.check_submission(deployed)?;
        self.opening_map(deployed)
    }

    /// Resolve a board before player submissions, including a pending reinforcement choice.
    /// # Errors
    /// Rejects invalid checkpoints and map bindings.
    pub fn opening_map(&self, deployed: &ModeSnapshot) -> Result<Option<String>> {
        let ctx = ContextData {
            board: &deployed.board,
            header: None,
            expanded: false,
        };
        let binding = self.state_call("battle_map", &ctx, &deployed.state, &Json::Null)?;
        if binding.is_null() {
            return Ok(None);
        }
        binding
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| Some(s.to_owned()))
            .context("expected physical map")
    }

    /// Apply the mode's outcome and open the next round atomically if play continues.
    /// # Errors
    /// Refuses incomplete decisions, malformed outcomes and invalid continuations.
    pub fn settle_round(&self, deployed: &ModeSnapshot, outcome: &Json) -> Result<RoundTransition> {
        self.check_submission(deployed)?;
        let round = deployed.board["round"].as_i64().context("missing round")?;
        let ctx = ContextData {
            board: &deployed.board,
            header: None,
            expanded: false,
        };
        let mut response = self.state_call("settle_round", &ctx, &deployed.state, outcome)?;
        let data = response
            .as_object_mut()
            .filter(|m| {
                m.len() == 1 || (m.len() == 2 && m.contains_key("state") && m.contains_key("board"))
            })
            .context("expected one settlement branch")?;
        if let Some(result) = data.remove("result") {
            ensure!(
                result["round"] == round && super::super::stream::valid_winner(&result["winner"]),
                "invalid terminal result"
            );
            return Ok(RoundTransition::Finished(result));
        }
        let state = data.remove("state").context("expected state or result")?;
        let settled = ModeSnapshot {
            state,
            board: deployed.board.clone(),
        };
        let next = i32::try_from(round + 1)?;
        Ok(RoundTransition::Opened(self.open_with_changes(
            &settled,
            next,
            &Json::Null,
            data.get("board"),
        )?))
    }

    fn check_deployment(&self, snapshot: &ModeSnapshot) -> Result<()> {
        ensure!(
            snapshot.board["kind"] == "state" && snapshot.board["mode"] == self.slug,
            "expected deployment snapshot"
        );
        self.validate_snapshot(
            &ContextData {
                board: &snapshot.board,
                header: None,
                expanded: false,
            },
            &snapshot.state,
        )
    }

    fn decision_call(
        &self,
        previous: &ModeSnapshot,
        side: &str,
        hook: &str,
        input: Option<&Json>,
        handler: bool,
    ) -> Result<Json> {
        let rules = self.frozen.get("rules")?;
        let catalog = self.frozen.get("catalog")?;
        let mut board = previous.board.clone();
        for key in SIDES {
            if key != side {
                board.as_object_mut().context("invalid board")?.remove(key);
            }
        }
        let script = if handler {
            &self.handlers
        } else {
            &self.script
        };
        script.invoke(
            hook,
            &(),
            |module| {
                let heap = module.frozen_heap();
                let mut fields = vec![
                    ("slot", heap.alloc(side).to_value()),
                    ("board", heap.alloc(&board).to_value()),
                    ("player", heap.alloc(&previous.state[side]).to_value()),
                    ("shared", heap.alloc(&previous.state["shared"]).to_value()),
                    ("rules", heap.alloc(rules).to_value()),
                    ("catalog", heap.alloc(catalog).to_value()),
                ];
                for key in ["round", "map", "seed"] {
                    fields.push((key, heap.alloc(&board[key]).to_value()));
                }
                for (name, value) in PRIMITIVES.iter() {
                    if handler || matches!(name, "fields" | "integer") {
                        fields.push((name, value.to_value()));
                    }
                }
                let mut args = vec![module.heap().alloc(AllocStruct(fields))];
                if let Some(data) = input {
                    args.push(heap.alloc(data).to_value());
                }
                args
            },
            |v| plain(v, 0, &Cell::new(0)),
        )
    }

    fn step(
        &self,
        previous: &ModeSnapshot,
        side: &str,
        raw: &Json,
        path: &str,
    ) -> Result<ModeSnapshot> {
        let (name, args) = self.operands(raw, path, false).context("action syntax")?;
        let result = self
            .decision_call(previous, side, &format!("apply_{name}"), Some(&args), true)
            .with_context(|| format!("rejected {name}"))?;
        let changes = result.as_object().context("expected action changes")?;
        let mut draft = previous.clone();
        for (key, value) in changes {
            match key.as_str() {
                "player" => draft.state[side] = value.clone(),
                "shared" => draft.state["shared"] = value.clone(),
                "board" => patch_board(
                    &mut draft.board,
                    side,
                    value.as_object().context("expected board patch")?,
                )?,
                _ => anyhow::bail!("illegal action change {key}"),
            }
        }
        self.check_deployment(&draft)?;
        Ok(draft)
    }

    /// Apply a single decision without requiring the sequence to be complete.
    /// # Errors
    /// Rejects invalid operands, refused decisions and invalid intermediate states.
    pub fn apply_action(
        &self,
        previous: &ModeSnapshot,
        side: &str,
        raw: &Json,
    ) -> Result<ModeSnapshot> {
        ensure!(SIDES.contains(&side), "unknown side {side}");
        self.check_deployment(previous)?;
        self.step(previous, side, raw, side)
            .with_context(|| format!("{side} decision"))
    }

    fn check_submission(&self, deployed: &ModeSnapshot) -> Result<()> {
        self.check_deployment(deployed)?;
        for side in SIDES {
            if self.finish_sequence(deployed, side)? {
                break;
            }
        }
        Ok(())
    }

    /// Validate one requested slot independently. True ends collection.
    /// # Errors
    /// Rejects unknown slots, invalid decisions and incomplete submissions.
    pub fn submit_slot(
        &self,
        start: &ModeSnapshot,
        side: &str,
        raw: &Json,
    ) -> Result<(ModeSnapshot, bool)> {
        ensure!(SIDES.contains(&side), "unknown slot {side}");
        self.check_deployment(start)?;
        self.sequence(start, side, raw)
    }

    fn sequence(
        &self,
        start: &ModeSnapshot,
        side: &str,
        raw: &Json,
    ) -> Result<(ModeSnapshot, bool)> {
        let mut current = start.clone();
        for (i, action) in raw
            .as_array()
            .with_context(|| format!("expected {side} actions"))?
            .iter()
            .enumerate()
        {
            let path = format!("{side}[{i}]");
            current = self.step(&current, side, action, &path).context(path)?;
        }
        let stop = self.finish_sequence(&current, side)?;
        Ok((current, stop))
    }

    fn finish_sequence(&self, current: &ModeSnapshot, side: &str) -> Result<bool> {
        if self.script.0.get_option("finish_actions")?.is_some() {
            let check = self
                .decision_call(current, side, "finish_actions", None, false)
                .with_context(|| format!("{side} sequence end"))?;
            if !check.is_null() {
                ensure!(
                    check == serde_json::json!({"stop":true}),
                    "invalid finish_actions response"
                );
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn merged(&self, start: &Json, blue: &Json, red: &Json) -> Result<Json> {
        if start == blue {
            return Ok(red.clone());
        }
        if start == red {
            return Ok(blue.clone());
        }
        self.script
            .invoke(
                "merge_shared",
                &(),
                |module| {
                    [start, blue, red]
                        .iter()
                        .map(|v| module.frozen_heap().alloc(*v).to_value())
                        .collect()
                },
                |v| plain(v, 0, &Cell::new(0)),
            )
            .context("merge simultaneous shared changes")
    }

    /// Run a complete two-seat action document from the same public checkpoint.
    /// # Errors
    /// Each invalid step is located in the original sequence. Nothing commits on failure.
    pub fn apply_actions(&self, start: &ModeSnapshot, document: &Json) -> Result<ModeSnapshot> {
        self.check_deployment(start)?;
        ensure!(
            document.as_object().is_some_and(|m| m.len() == 4)
                && document["kind"] == "action"
                && document["round"] == start.board["round"],
            "invalid action envelope or round"
        );
        let (mut blue, stop) = self.sequence(start, "blue", &document["blue"])?;
        if stop {
            ensure!(
                document["red"].as_array().is_some_and(Vec::is_empty),
                "expected empty unrequested red actions"
            );
            return Ok(blue);
        }
        let (mut red, _) = self.sequence(start, "red", &document["red"])?;
        blue.state["shared"] = self.merged(
            &start.state["shared"],
            &blue.state["shared"],
            &red.state["shared"],
        )?;
        blue.state["red"] = red.state["red"].take();
        blue.board["red"] = red.board["red"].take();
        self.check_deployment(&blue)?;
        Ok(blue)
    }

    fn move_key(
        &self,
        before: &ModeSnapshot,
        side: &str,
        raw: &Json,
    ) -> Option<(String, i64, String)> {
        let name = raw["type"].as_str()?;
        let (unit, position) = self.actions.get(name)?.movement()?;
        let id = raw[unit].as_i64()?;
        let origin = before.board[side]["units"]
            .as_array()?
            .iter()
            .find(|u| u["index"] == id && u["recovered"] != true)?
            .get("position")?;
        let region = |pos| {
            self.decision_call(before, side, "movement_region", Some(pos), false)
                .ok()
        };
        let from = region(origin)?;
        let to = region(&raw[position])?;
        if from != to {
            return None;
        }
        Some((name.to_owned(), id, from.as_str()?.to_owned()))
    }

    fn compact_sequence(&self, start: &ModeSnapshot, side: &str, raw: &Json) -> Result<Json> {
        let mut current = start.clone();
        let mut previous = None;
        let mut kept = vec![];
        let mut original = vec![];
        for (i, action) in raw
            .as_array()
            .context("expected actions")?
            .iter()
            .enumerate()
        {
            let key = self.move_key(&current, side, action);
            current = self.step(&current, side, action, &format!("{side}[{i}]"))?;
            if key.is_some() && previous == key {
                kept.pop();
            }
            previous = key;
            let canonical = self.canonical_action(action)?;
            kept.push(canonical.clone());
            original.push(canonical);
        }
        if kept.len() < original.len() {
            let candidate = Json::Array(kept);
            if self
                .sequence(start, side, &candidate)
                .is_ok_and(|(after, _)| after == current)
            {
                return Ok(candidate);
            }
        }
        Ok(Json::Array(original))
    }

    /// Normalize defaults and consecutive moves only after validating the original document.
    /// # Errors
    /// Returns the original decision error. Illegal or inequivalent shortcuts are discarded.
    pub fn normalize_actions(&self, start: &ModeSnapshot, document: &Json) -> Result<Json> {
        let expected = self.apply_actions(start, document)?;
        let mut output = document.clone();
        for side in SIDES {
            output[side] = self.compact_sequence(start, side, &document[side])?;
        }
        if self
            .apply_actions(start, &output)
            .is_ok_and(|after| after == expected)
        {
            Ok(output)
        } else {
            Ok(document.clone())
        }
    }
}
