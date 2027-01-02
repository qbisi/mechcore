//! Mode-bound, appendable streams. No speculative battle runs during formatting.
use super::{Json, ModeCatalog, ModeSnapshot};
use anyhow::{Context, Result, ensure};
use mechcore_document::r#match::write_values;
use serde::Deserialize;
use yaml_serde::Value as Yaml;

#[derive(Clone, Debug)]
pub struct MatchRound {
    pub opening: ModeSnapshot,
    pub actions: Option<Json>,
    pub deployed: Option<ModeSnapshot>,
}

#[derive(Clone, Debug)]
pub struct MatchStream {
    pub header: ModeSnapshot,
    pub rounds: Vec<MatchRound>,
    pub result: Option<Json>,
}

fn ordered(value: Json, order: &[&str]) -> Result<Yaml> {
    let Yaml::Mapping(mut fields) = Yaml::deserialize(value)? else {
        anyhow::bail!("expected mapping")
    };
    let mut result = yaml_serde::Mapping::new();
    for &key in order {
        if let Some(v) = fields.remove(key) {
            result.insert(key.into(), v);
        }
    }
    result.extend(fields);
    Ok(Yaml::Mapping(result))
}

impl ModeCatalog {
    /// Read a complete or truncated match. Validate decisions against their own opening.
    /// # Errors
    /// Rejects out-of-order segments, duplicate keys, invalid activations and results.
    pub fn read_match(&self, bytes: &[u8]) -> Result<MatchStream> {
        let mut input = yaml_serde::Deserializer::from_slice(bytes)
            .map(|d| -> Result<Json> { Ok(serde_json::to_value(Yaml::deserialize(d)?)?) });
        let mut root = input.next().context("missing header")??;
        ensure!(root["kind"] == "match", "expected match");
        for slot in ["blue", "red"] {
            let fields = root[slot].as_object_mut().context("missing player")?;
            fields.entry("name").or_insert_with(|| Json::from(slot));
        }
        let header = self.decode_state(root, None)?;
        let mut game = MatchStream {
            header,
            rounds: vec![],
            result: None,
        };
        let mut previous = None;
        for (at, part) in input.enumerate() {
            ensure!(game.result.is_none(), "segment after result");
            let doc = part?;
            let round = doc["round"].as_i64().context("missing round")?;
            match doc["kind"].as_str() {
                Some("state") => {
                    ensure!(
                        previous.is_none_or(|r: i64| round == r + 1)
                            && game.rounds.last().is_none_or(|r| r.actions.is_some()),
                        "unexpected state at segment {}",
                        at + 2
                    );
                    let opening = self
                        .decode_state(doc, Some(&game.header))
                        .with_context(|| format!("round {round} opening"))?;
                    game.rounds.push(MatchRound {
                        opening,
                        actions: None,
                        deployed: None,
                    });
                    previous = Some(round);
                }
                Some("action") => {
                    let turn = game.rounds.last_mut().context("missing opening")?;
                    ensure!(turn.actions.is_none(), "duplicate action segment");
                    turn.deployed = Some(
                        self.apply_actions(&turn.opening, &doc)
                            .with_context(|| format!("round {round}"))?,
                    );
                    turn.actions = Some(doc);
                }
                Some("result") => {
                    ensure!(
                        previous == Some(round)
                            && game.rounds.last().is_some_and(|r| r.actions.is_some()),
                        "result without matching actions"
                    );
                    ensure!(valid_winner(&doc["winner"]), "invalid winner");
                    game.result = Some(doc);
                }
                _ => anyhow::bail!("invalid segment {}", at + 2),
            }
        }
        Ok(game)
    }

    /// Normalize only replay-equivalent moves, then materialize registered defaults on request.
    /// # Errors
    /// Rejects invalid decisions and operands.
    pub fn encode_actions(
        &self,
        opening: &ModeSnapshot,
        actions: &Json,
        expanded: bool,
    ) -> Result<Json> {
        let mut doc = self.normalize_actions(opening, actions)?;
        if expanded {
            for slot in ["blue", "red"] {
                for action in doc[slot].as_array_mut().context("expected actions")? {
                    let (_, mut args) = self.operands(action, slot, false)?;
                    args["type"] = action["type"].clone();
                    *action = args;
                }
            }
        }
        Ok(doc)
    }

    /// Emit canonical YAML, preserving checkpoints and validating all shortcuts.
    /// # Errors
    /// Rejects lossy checkpoint encodings and invalid decisions.
    pub fn write_match(&self, game: &MatchStream, expanded: bool) -> Result<String> {
        let mut parts = vec![ordered(
            self.encode_state(&game.header, None, expanded)?,
            &[
                "kind",
                "mode",
                "build",
                "source",
                "map",
                "seed",
                "mode_state",
                "blue",
                "red",
            ],
        )?];
        for turn in &game.rounds {
            parts.push(ordered(
                self.encode_state(&turn.opening, Some(&game.header), expanded)?,
                &["kind", "round", "mode_state", "blue", "red"],
            )?);
            if let Some(actions) = &turn.actions {
                let mut doc = self.encode_actions(&turn.opening, actions, expanded)?;
                let registry = self.actions()?;
                let mut part = ordered(doc.clone(), &["kind", "round", "blue", "red"])?;
                for slot in ["blue", "red"] {
                    let list = doc[slot].as_array_mut().context("expected actions")?;
                    let mut result = vec![];
                    for action in list {
                        let name = action["type"].as_str().context("missing type")?;
                        let mut keys = vec!["type"];
                        keys.extend(
                            registry[name]["order"]
                                .as_array()
                                .context("missing operand order")?
                                .iter()
                                .filter_map(Json::as_str),
                        );
                        result.push(ordered(action.take(), &keys)?);
                    }
                    part[slot] = Yaml::Sequence(result);
                }
                parts.push(part);
            }
        }
        if let Some(result) = &game.result {
            parts.push(ordered(
                result.clone(),
                &["kind", "round", "winner", "blue", "red"],
            )?);
        }
        write_values(&parts).map_err(anyhow::Error::msg)
    }
}

pub(super) fn valid_winner(value: &Json) -> bool {
    value.as_array().is_some_and(|w| {
        w.len() <= 1 && w.iter().all(|v| matches!(v.as_str(), Some("blue" | "red")))
    })
}
