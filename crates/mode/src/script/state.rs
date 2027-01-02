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

#[path = "deployment.rs"]
mod deployment;
pub use deployment::RoundTransition;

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
    fn area<'v>(
        deployment: Value<'v>,
        points: Value<'v>,
        bounds: Value<'v>,
        enemies: Value<'v>,
    ) -> anyhow::Result<Json> {
        use mechcore_modpack::{
            Rect,
            tactics::{BattleSkillSpec, project_battle_skill_positions},
            types::Position,
        };
        let size = Cell::new(0);
        let decode = |v| plain(v, 0, &size);
        let raw = decode(deployment)?;
        let dimensions = raw["shape"].as_object().context("missing shape")?;
        ensure!(
            dimensions
                .iter()
                .all(|(k, v)| k == "type" || v.as_u64().is_some_and(|v| (1..=4096).contains(&v))),
            "invalid shape dimensions"
        );
        let spec = BattleSkillSpec::from_deployment(0, serde_json::from_value(raw)?);
        ensure!(
            spec.positions > 0
                && spec.positions <= 256
                && spec
                    .tower_exclusion_radius
                    .is_none_or(|r| (0..=4096).contains(&r)),
            "invalid tactic geometry"
        );
        let input: Vec<Position> = serde_json::from_value(decode(points)?)?;
        let [min_x, min_y, max_x, max_y]: [i64; 4] = serde_json::from_value(decode(bounds)?)?;
        let towers: Vec<(i64, i64)> = serde_json::from_value(decode(enemies)?)?;
        let safe = |n: i64| n.unsigned_abs() <= 8192;
        ensure!(
            input.iter().all(|p| safe(p.x.into()) && safe(p.y.into()))
                && towers.iter().all(|&(x, y)| safe(x) && safe(y))
                && [min_x, min_y, max_x, max_y].into_iter().all(safe)
                && min_x < max_x
                && min_y < max_y,
            "invalid area coordinates"
        );
        let rect = Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        };
        mechcore_document::compile::validate_battle_skill_position_count("area", input.len(), spec)
            .map_err(anyhow::Error::msg)?;
        let projected = project_battle_skill_positions(&input, spec.shape);
        mechcore_document::compile::validate_tactic_geometry(
            "player",
            "area",
            &projected,
            spec,
            rect,
            &towers,
            mechcore_modpack::maps::protection_range(rect, &towers),
        )
        .map_err(anyhow::Error::msg)?;
        Ok(serde_json::to_value(projected)?)
    }
    fn land(
        slot: &str,
        bounds: UnpackListOrTuple<i32>,
        occupied: UnpackListOrTuple<UnpackListOrTuple<i32>>,
        width: i32,
        depth: i32,
    ) -> anyhow::Result<(i32, i32)> {
        use crate::landing::{Rect, nearest_landing};
        ensure!(SIDES.contains(&slot), "unknown landing slot");
        let red = slot == "red";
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

fn check_recovered(unit: &Json, side: &str, index: u64) -> Result<()> {
    let Some(flag) = unit.get("recovered") else {
        return Ok(());
    };
    ensure!(
        flag.is_boolean(),
        "{side}.units[{index}].recovered must be boolean"
    );
    if flag == true {
        for key in unit.as_object().context("expected formation")?.keys() {
            ensure!(
                matches!(
                    key.as_str(),
                    "name" | "index" | "value" | "level" | "source" | "recovered"
                ),
                "{side}.units[{index}] recovered formation cannot carry {key}"
            );
        }
    }
    Ok(())
}

fn check_envelope(board: &Json) -> Result<()> {
    let header = board["kind"] == "match";
    if header {
        if let Some(source) = board.get("source") {
            ensure!(
                matches!(source.as_str(), Some("game" | "simulator")),
                "invalid match source"
            );
        }
        for slot in SIDES {
            ensure!(
                board[slot].get("name").is_none_or(Json::is_string)
                    && board[slot]
                        .get("elo_score")
                        .is_none_or(|n| n.as_i64().is_some_and(|v| i32::try_from(v).is_ok())),
                "invalid {slot} metadata"
            );
        }
    }
    for key in board.as_object().context("expected document")?.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "kind" | "build" | "seed" | "mode" | "map" | "blue" | "red"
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
                if list == "units" {
                    check_recovered(item, side, id)?;
                }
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
                    for key in ["round", "seed", "map"] {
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

    /// Ask the selected mode for decision eligibility or a replacement submission.
    /// # Errors
    /// Rejects invalid checkpoints and failed policy hooks.
    pub fn decision_policy(&self, snapshot: &ModeSnapshot, request: &Json) -> Result<Json> {
        let ctx = ContextData {
            board: &snapshot.board,
            header: None,
            expanded: false,
        };
        self.validate_snapshot(&ctx, &snapshot.state)?;
        self.state_call("decision_policy", &ctx, &snapshot.state, request)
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
                    for k in ["mode", "map", "seed", "build"] {
                        ensure!(board.get(k).is_none(), "match_round redeclares {k}");
                        if let Some(v) = h.board.get(k) {
                            board[k] = v.clone();
                        }
                    }
                }
            }
            _ => bail!("expected kind match or state"),
        }
        if let Some(build) = &self.build {
            ensure!(
                board.get("build").is_none_or(|b| b == build),
                "build mismatch"
            );
            board["build"] = Json::from(build.clone());
        }
        ensure!(board["mode"] == self.slug, "mode mismatch");
        ensure!(
            board["seed"]
                .as_i64()
                .is_some_and(|v| v != 0 && i32::try_from(v).is_ok()),
            "invalid seed"
        );
        ensure!(
            board["map"].as_str().is_some_and(|name| !name.is_empty()),
            "invalid map"
        );
        let ctx = ContextData {
            board: &board,
            header,
            expanded: false,
        };
        let state = self.state_call("decode_state", &ctx, &data, &Json::Null)?;
        self.validate_snapshot(&ctx, &state)?;
        Ok(ModeSnapshot { board, state })
    }

    /// Let the mode select a physical map, resolve creation options and deal round zero.
    /// # Errors
    /// Rejects invalid seeds, map substitutions, malformed configuration or openings.
    pub fn create_match(
        &self,
        seed: i32,
        map: Option<&str>,
        options: &Json,
    ) -> Result<(ModeSnapshot, ModeSnapshot)> {
        ensure!(
            seed > 0 && options.is_object(),
            "expected positive seed and mapping options"
        );
        let input = json!({"kind":"match","mode":self.slug,"seed":seed,"map":map});
        let ctx = ContextData {
            board: &input,
            header: None,
            expanded: false,
        };
        let mut header = self.state_call("create_match", &ctx, options, &Json::Null)?;
        ensure!(
            header.is_object() && map.is_none_or(|slug| header["map"] == slug),
            "invalid selected map"
        );
        for key in ["kind", "mode", "seed"] {
            ensure!(header.get(key).is_none(), "mode provided reserved {key}");
            header[key] = input[key].clone();
        }
        let header = self.decode_state(header, None)?;
        let ctx = ContextData {
            board: &header.board,
            header: None,
            expanded: false,
        };
        let opening = self.state_call(
            "initial_state",
            &ctx,
            &header.state,
            &json!({"random_map":map.is_none()}),
        )?;
        ensure!(opening["round"] == 0, "expected round zero");
        let snapshot = self.decode_state(opening, Some(&header))?;
        Ok((header, snapshot))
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
            for key in ["mode", "map", "seed", "build"] {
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
        self.open_with_changes(previous, round, options, None)
    }

    fn open_with_changes(
        &self,
        previous: &ModeSnapshot,
        round: i32,
        options: &Json,
        changes: Option<&Json>,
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
        // Releases are still needed to charge cooldowns. Replace combat objects
        // only after validating the original panel, before the opening grants.
        if let Some(changes) = changes {
            ensure!(
                changes.as_object().is_some_and(|m| m.len() == 2),
                "expected two settlement patches"
            );
            for side in SIDES {
                patch_board(
                    &mut board,
                    side,
                    changes[side]
                        .as_object()
                        .context("missing settlement side")?,
                )?;
            }
            check_envelope(&board)?;
        }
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
            patch_board(&mut board, side, patch)?;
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

// Existing IDs may disappear, but a previously consumed ID cannot be allocated again.
fn check_allocations(old: &Json, patch: &serde_json::Map<String, Json>) -> Result<()> {
    for (list, counter) in [("units", "unit"), ("contraptions", "contraption")] {
        let Some(items) = patch.get(list) else {
            continue;
        };
        let mut next = old["next_index"][counter].as_u64().unwrap_or(0);
        let previous = next;
        let known = old[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|obj| Some((obj["index"].as_u64()?, obj)))
            .collect::<std::collections::BTreeMap<_, _>>();
        for item in items.as_array().context("expected instance list")? {
            let id = item["index"].as_u64().context("missing instance index")?;
            if id < previous {
                let prior = known.get(&id).context("reused instance index")?;
                ensure!(
                    prior["name"] == item["name"] && (prior["recovered"] != true || prior == &item),
                    "changed instance identity or recovered tombstone"
                );
            } else {
                ensure!(id == next, "nonconsecutive new instance index");
                next += 1;
            }
        }
        let alloc = patch.get("next_index").unwrap_or(&old["next_index"]);
        ensure!(
            alloc[counter].as_u64().unwrap_or(0) == next,
            "{list} allocator mismatch"
        );
    }
    Ok(())
}

fn patch_board(board: &mut Json, side: &str, patch: &serde_json::Map<String, Json>) -> Result<()> {
    check_allocations(&board[side], patch)?;
    for (key, value) in patch {
        let valid = match key.as_str() {
            "supply" => value.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
            "units" | "tactics" | "contraptions" | "constructions" => value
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
            _ => bail!("illegal board field {key}"),
        };
        ensure!(valid, "{side}.{key}: invalid board change");
        board[side][key] = value.clone();
    }
    Ok(())
}
