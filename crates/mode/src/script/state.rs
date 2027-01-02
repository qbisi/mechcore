//! Document envelopes and isolated calls to mode-defined persistence hooks.
use super::{ModeCatalog, plain};
use crate::opening::Stream;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value as Json, json};
use starlark::{
    environment::{Globals, GlobalsBuilder},
    starlark_module,
    values::{Value, list_or_tuple::UnpackListOrTuple, structs::AllocStruct},
};
use std::{cell::Cell, sync::LazyLock};

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

const SIDES: [&str; 2] = ["blue", "red"];
const LOCATIONS: [&str; 3] = ["shared", "blue", "red"];

#[starlark_module]
fn primitives(builder: &mut GlobalsBuilder) {
    fn fields<'v>(
        data: Value<'v>,
        allowed: Value<'v>,
        path: &str,
    ) -> anyhow::Result<starlark::values::none::NoneType> {
        let dict = starlark::values::dict::DictRef::from_value(data)
            .with_context(|| format!("{path}: expected mapping"))?;
        for (key, _) in dict.iter() {
            let field = key
                .unpack_str()
                .with_context(|| format!("{path}: expected string key"))?;
            ensure!(
                allowed.is_in(key).map_err(starlark::Error::into_anyhow)?,
                "{path}.{field}: unexpected field"
            );
        }
        Ok(starlark::values::none::NoneType)
    }
    fn integer(value: Value, path: &str, low: i32, high: i32) -> anyhow::Result<i32> {
        value
            .unpack_i32()
            .filter(|v| (low..=high).contains(v))
            .with_context(|| format!("{path}: expected integer in {low}..={high}"))
    }
    fn land(
        red: bool,
        bounds: UnpackListOrTuple<i32>,
        occupied: UnpackListOrTuple<UnpackListOrTuple<i32>>,
        width: i32,
        depth: i32,
    ) -> anyhow::Result<(i32, i32)> {
        use crate::landing::{Rect, nearest_landing};
        let world = |rect: Rect| if red { rect.turned() } else { rect };
        let [x, y, w, h]: [i32; 4] = bounds
            .items
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid region"))?;
        ensure!(
            width > 0
                && depth > 0
                && width <= w
                && depth <= h
                && w <= 2000
                && h <= 2000
                && occupied.items.len() <= 2048,
            "invalid landing extent"
        );
        let (x, y) = (i64::from(x), i64::from(y));
        let bound = world(Rect {
            min: (x, y),
            max: (x + i64::from(w), y + i64::from(h)),
        });
        let mut taken = Vec::new();
        for rect in occupied.items {
            let [x, y, w, h]: [i32; 4] = rect
                .items
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid occupant"))?;
            ensure!(w > 0 && h > 0, "invalid footprint");
            taken.push(world(Rect::around(
                (x.into(), y.into()),
                (w.into(), h.into()),
            )));
        }
        let p = nearest_landing(bound, &taken, (width.into(), depth.into()), red)
            .context("no free landing")?;
        Ok((p.x, p.y))
    }
    fn seeded(seed: i32) -> anyhow::Result<Vec<u64>> {
        ensure!(seed > 0, "expected positive seed");
        Ok(Stream::seeded(seed).state().to_vec())
    }
    fn seeded_indices(
        seed: i32,
        bounds: UnpackListOrTuple<i32>,
    ) -> anyhow::Result<(Vec<i32>, Vec<u64>)> {
        ensure!(
            seed > 0 && bounds.items.len() <= 4096,
            "invalid seeded selection"
        );
        let mut stream = Stream::seeded(seed);
        let mut picks = Vec::new();
        for bound in bounds.items {
            ensure!(bound > 0, "empty random selection");
            picks.push(i32::try_from(stream.pick(0, usize::try_from(bound)?))?);
        }
        Ok((picks, stream.state().to_vec()))
    }
    fn draw(words: UnpackListOrTuple<u64>, bound: i32) -> anyhow::Result<(i32, Vec<u64>)> {
        ensure!(bound > 0, "expected positive draw bound");
        let state = words
            .items
            .try_into()
            .map_err(|_| anyhow::anyhow!("expected four stream words"))?;
        let mut stream = Stream::from_state(state).map_err(anyhow::Error::msg)?;
        let index = i32::try_from(stream.pick(0, usize::try_from(bound)?))?;
        Ok((index, stream.state().to_vec()))
    }
}
static PRIMITIVES: LazyLock<Globals> =
    LazyLock::new(|| GlobalsBuilder::new().with(primitives).build());

/// A complete normalized snapshot. Header display fields never enter a round.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModeSnapshot {
    board: Json,
    state: Json,
}

impl ModeSnapshot {
    #[must_use]
    pub fn board(&self) -> &Json {
        &self.board
    }
    #[must_use]
    pub fn mode_state(&self) -> &Json {
        &self.state
    }
}

fn split(mut doc: Json) -> Result<(Json, Json)> {
    let mut data = json!({});
    for key in LOCATIONS {
        let node = if key == "shared" {
            &mut doc
        } else {
            &mut doc[key]
        };
        let entry = node
            .as_object_mut()
            .with_context(|| format!("expected {key} mapping"))?
            .remove("mode_state")
            .unwrap_or_else(|| json!({}));
        ensure!(entry.is_object(), "{key}.mode_state: expected mapping");
        data[key] = entry;
    }
    Ok((doc, data))
}

fn check_envelope(board: &Json) -> Result<()> {
    let header = board["kind"] == "match";
    for key in board.as_object().context("expected document")?.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "kind" | "build" | "seed" | "mode" | "map_id" | "blue" | "red"
            ) || (header && key == "source")
                || (!header && key == "round"),
            "unknown document field {key}"
        );
    }
    for side in SIDES {
        let part = board[side].as_object().context("expected side")?;
        for key in part.keys() {
            let allowed = if header {
                matches!(key.as_str(), "name" | "elo_score")
            } else {
                matches!(
                    key.as_str(),
                    "supply"
                        | "next_index"
                        | "perks"
                        | "units"
                        | "constructions"
                        | "contraptions"
                        | "tactics"
                )
            };
            ensure!(allowed, "unknown {side}.{key}");
        }
        for (list, counter) in [
            ("units", "unit"),
            ("contraptions", "contraption"),
            ("constructions", ""),
        ] {
            let Some(items) = part.get(list) else {
                continue;
            };
            let mut seen = std::collections::BTreeSet::new();
            for item in items
                .as_array()
                .with_context(|| format!("expected {side}.{list} list"))?
            {
                ensure!(
                    item.get("perks").is_none(),
                    "unexpected {side}.{list} instance perks"
                );
                let id = item["index"]
                    .as_u64()
                    .with_context(|| format!("invalid {side}.{list} index"))?;
                ensure!(
                    seen.insert(id) && i32::try_from(id).is_ok(),
                    "invalid or duplicate {side}.{list} index"
                );
                if !counter.is_empty() {
                    ensure!(
                        board[side]["next_index"][counter]
                            .as_u64()
                            .is_some_and(|n| n > id),
                        "{side}.next_index.{counter} exhausted"
                    );
                }
            }
        }
    }
    Ok(())
}

fn check_parts(data: &Json) -> Result<()> {
    ensure!(
        data.as_object().is_some_and(|m| m.len() == 3)
            && LOCATIONS.iter().all(|k| data[*k].is_object()),
        "expected exactly shared, blue and red mappings"
    );
    Ok(())
}

fn join(mut doc: Json, data: &Json) -> Result<Json> {
    check_parts(data)?;
    for key in LOCATIONS {
        let node = if key == "shared" {
            &mut doc
        } else {
            &mut doc[key]
        };
        if data[key] != json!({}) {
            node["mode_state"] = data[key].clone();
        }
    }
    Ok(doc)
}

struct ContextData<'a> {
    board: &'a Json,
    header: Option<&'a ModeSnapshot>,
    expanded: bool,
}

impl ContextData<'_> {
    fn kind(&self) -> &'static str {
        if self.board["kind"] == "match" {
            "match_header"
        } else if self.header.is_some() {
            "match_round"
        } else {
            "standalone"
        }
    }
}

impl ModeCatalog {
    fn state_call(
        &self,
        hook: &str,
        ctx: &ContextData,
        input: &Json,
        options: &Json,
    ) -> Result<Json> {
        let catalog = self.frozen.get("catalog")?;
        let rules = self.frozen.get("rules")?;
        self.script
            .invoke(
                hook,
                &(),
                |module| {
                    let heap = module.frozen_heap();
                    let mut fields = vec![
                        ("kind", heap.alloc(ctx.kind()).to_value()),
                        ("expanded", Value::new_bool(ctx.expanded)),
                        (
                            "header",
                            heap.alloc(ctx.header.map_or(&Json::Null, ModeSnapshot::mode_state))
                                .to_value(),
                        ),
                        ("board", heap.alloc(ctx.board).to_value()),
                        ("catalog", heap.alloc(catalog).to_value()),
                        ("rules", heap.alloc(rules).to_value()),
                        ("options", heap.alloc(options).to_value()),
                    ];
                    for key in ["round", "seed", "map_id"] {
                        fields.push((key, heap.alloc(&ctx.board[key]).to_value()));
                    }
                    for (name, value) in PRIMITIVES.iter() {
                        if !matches!(name, "draw" | "land") || hook == "open_round" {
                            fields.push((name, value.to_value()));
                        }
                    }
                    vec![
                        module.heap().alloc(AllocStruct(fields)),
                        heap.alloc(input).to_value(),
                    ]
                },
                |v| {
                    if hook == "validate_state" {
                        ensure!(v.is_none(), "validate_state must return None");
                    }
                    plain(v, 0, &Cell::new(0))
                },
            )
            .with_context(|| format!("{} {hook}", ctx.kind()))
    }

    fn validate_snapshot(&self, ctx: &ContextData, state: &Json) -> Result<()> {
        check_envelope(ctx.board)?;
        check_parts(state)?;
        ensure!(ctx.board["mode"] == self.slug, "mode mismatch");
        self.state_call("validate_state", ctx, state, &Json::Null)?;
        Ok(())
    }

    /// Decode a Match header, a segment with a decoded header, or a standalone State.
    /// # Errors
    /// Rejects conflicting envelopes or failed mode validation.
    pub fn decode_state(&self, doc: Json, header: Option<&ModeSnapshot>) -> Result<ModeSnapshot> {
        ensure!(doc.is_object(), "expected document mapping");
        let (mut board, data) = split(doc)?;
        check_envelope(&board)?;
        match board["kind"].as_str() {
            Some("match") => ensure!(
                header.is_none() && board.get("round").is_none(),
                "invalid match header"
            ),
            Some("state") => {
                ensure!(
                    board["round"]
                        .as_u64()
                        .is_some_and(|n| i32::try_from(n).is_ok()),
                    "invalid round"
                );
                if let Some(h) = header {
                    ensure!(
                        h.board["kind"] == "match" && h.board["mode"] == self.slug,
                        "expected matching header"
                    );
                    for k in ["mode", "map_id", "seed", "build"] {
                        ensure!(board.get(k).is_none(), "match_round redeclares {k}");
                        if let Some(v) = h.board.get(k) {
                            board[k] = v.clone();
                        }
                    }
                }
            }
            _ => bail!("expected kind match or state"),
        }
        ensure!(board["mode"] == self.slug, "mode mismatch");
        ensure!(
            board["seed"]
                .as_i64()
                .is_some_and(|v| v != 0 && i32::try_from(v).is_ok()),
            "invalid seed"
        );
        ensure!(board["map_id"].as_i64().is_some(), "invalid map_id");
        let ctx = ContextData {
            board: &board,
            header,
            expanded: false,
        };
        let state = self.state_call("decode_state", &ctx, &data, &Json::Null)?;
        self.validate_snapshot(&ctx, &state)?;
        Ok(ModeSnapshot { board, state })
    }

    /// Encode a snapshot. Pass the header only to write a match segment.
    /// # Errors
    /// Fails if the mode would lose any resolved state on re-read.
    pub fn encode_state(
        &self,
        snapshot: &ModeSnapshot,
        header: Option<&ModeSnapshot>,
        expanded: bool,
    ) -> Result<Json> {
        let ctx = ContextData {
            board: &snapshot.board,
            header,
            expanded,
        };
        self.validate_snapshot(&ctx, &snapshot.state)?;
        let data = self.state_call("encode_state", &ctx, &snapshot.state, &Json::Null)?;
        let mut doc = join(snapshot.board.clone(), &data)?;
        if header.is_some() {
            for key in ["mode", "map_id", "seed", "build"] {
                doc.as_object_mut().context("invalid envelope")?.remove(key);
            }
        }
        ensure!(
            self.decode_state(doc.clone(), header)? == *snapshot,
            "lossy mode_state encoding"
        );
        Ok(doc)
    }

    /// Apply an opening to a settled snapshot, using isolated data and stream copies.
    /// # Errors
    /// Any failed hook or invalid result discards both players' changes.
    pub fn open_round(
        &self,
        previous: &ModeSnapshot,
        round: i32,
        options: &Json,
    ) -> Result<ModeSnapshot> {
        ensure!(
            previous.board["kind"] == "state" && previous.board["mode"] == self.slug,
            "expected state for this mode"
        );
        ensure!(
            previous.board["round"].as_i64() == Some(i64::from(round) - 1),
            "opening must advance exactly one round"
        );
        self.validate_snapshot(
            &ContextData {
                board: &previous.board,
                header: None,
                expanded: false,
            },
            &previous.state,
        )?;
        let mut board = previous.board.clone();
        board["round"] = json!(round);
        let ctx = ContextData {
            board: &board,
            header: None,
            expanded: false,
        };
        let mut result = self.state_call("open_round", &ctx, &previous.state, options)?;
        let changes = result.as_object_mut().context("invalid opening result")?;
        let state = changes.remove("state").context("opening missing state")?;
        ensure!(changes.len() == 2, "expected changes for blue and red");
        for side in SIDES {
            let patch = changes
                .get(side)
                .and_then(Json::as_object)
                .context("expected board patch")?;
            for (key, value) in patch {
                let valid = match key.as_str() {
                    "supply" => value.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
                    "units" | "tactics" => value
                        .as_array()
                        .is_some_and(|a| a.iter().all(Json::is_object)),
                    "perks" => value.as_object().is_some_and(|m| {
                        m.values()
                            .all(|v| v.as_array().is_some_and(|a| a.iter().all(Json::is_string)))
                    }),
                    "next_index" => value.as_object().is_some_and(|m| {
                        m.len() == 2
                            && ["unit", "contraption"].iter().all(|k| {
                                value[*k].as_u64().is_some_and(|n| {
                                    i32::try_from(n).is_ok()
                                        && n >= board[side]["next_index"][*k].as_u64().unwrap_or(0)
                                })
                            })
                    }),
                    _ => bail!("illegal opening field {key}"),
                };
                ensure!(valid, "{side}.{key}: invalid opening change");
                board[side][key] = value.clone();
            }
        }
        self.validate_snapshot(
            &ContextData {
                board: &board,
                header: None,
                expanded: false,
            },
            &state,
        )?;
        Ok(ModeSnapshot { board, state })
    }
}
