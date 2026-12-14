//! Cross-version document upgrade and old-build syntactic formatting.
//!
//! `docs/spec/mechcore/upgrade.md` defines the contract:
//! - [`format_syntactic_layout`], [`format_syntactic_fight`], and
//!   [`format_syntactic_match`] format historical-build YAML documents in
//!   canonical spelling without consulting the current catalog.
//! - [`upgrade_layout`], [`upgrade_fight_input`], [`upgrade_match_turn`], and
//!   [`upgrade_match_stated_all_rounds`] migrate documents from earlier game
//!   builds to the active `GAME_VERSION`, applying `catalogs/aliases.json`,
//!   honoring `catalogs/retired.json`, projecting `reinforce_pool`, refreshing
//!   derived costs/bars, and topping up round-opening `supply` by the exact
//!   minimum shortfall when higher current-build prices would leave an
//!   otherwise legal round action sequence short of supply.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use yaml_serde::{Mapping, Value};

use crate::CompiledCatalog;
use crate::build_catalog::AliasesCatalog;
use crate::compile::compile_layout;
use crate::economy::Economy;
use crate::fight::Assert;
use crate::layout::{Experience, Layout, StaticPlacement};
use crate::r#match::{
    Action, Match, MatchFormat, MatchSide, Offers, Opening, OpeningOffer, PoolDelta, Source, State,
    Turn, TurnActions,
};
use crate::opening::{Stated, StatedOpening, StatedSide};

/// Reads the first YAML document's `kind` and explicit build field (`build`
/// for `match`, `game_build` for `layout`/`fight`/`state`).
///
/// # Errors
///
/// Returns an error if the bytes do not begin with a readable YAML mapping.
pub fn peek_build(bytes: &[u8]) -> Result<Option<String>, String> {
    let mut docs = yaml_serde::Deserializer::from_slice(bytes);
    let Some(first) = docs.next() else {
        return Ok(None);
    };
    let value = Value::deserialize(first).map_err(|error| format!("invalid YAML: {error}"))?;
    let Some(map) = value.as_mapping() else {
        return Ok(None);
    };
    let kind = map.get("kind").and_then(Value::as_str);
    let key = if kind == Some("match") {
        "build"
    } else {
        "game_build"
    };
    Ok(map.get(key).and_then(Value::as_str).map(str::to_owned))
}

/// Returns whether an optional stated build equals the active `GAME_VERSION`
/// (an omitted build always targets the active build).
#[must_use]
pub fn is_current_build(stated: Option<&str>) -> bool {
    stated.is_none_or(|build| build == crate::economy::game_build())
}

/// Pure syntactic YAML formatter for historical-build `layout` documents.
///
/// Preserves `game_build`, historical entity names, and values verbatim without
/// consulting the current catalog.
///
/// # Errors
///
/// Returns an error if the document is not valid YAML or does not state `kind: layout`.
pub fn format_syntactic_layout(bytes: &[u8]) -> Result<String, String> {
    let value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid layout YAML: {error}"))?;
    if value.get("kind").and_then(Value::as_str) != Some("layout") {
        return Err("expected a layout document".into());
    }
    crate::spelling::document(&value)
}

/// Pure syntactic YAML formatter for historical-build `fight` documents.
///
/// Preserves `game_build`, historical entity names, `outcome`, and trajectory
/// verbatim, while formatting `asserts[].sql` through `format_sql`.
///
/// # Errors
///
/// Returns an error if the document is not valid YAML, does not state `kind: fight`,
/// or `format_sql` fails on an assert query.
pub fn format_syntactic_fight<F>(bytes: &[u8], mut format_sql: F) -> Result<String, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid fight YAML: {error}"))?;
    if value.get("kind").and_then(Value::as_str) != Some("fight") {
        return Err("expected a fight document".into());
    }
    if let Some(asserts) = value
        .as_mapping_mut()
        .and_then(|map| map.get_mut("asserts"))
        .and_then(Value::as_sequence_mut)
    {
        for (index, item) in asserts.iter_mut().enumerate() {
            if let Some(sql_value) = item
                .as_mapping()
                .and_then(|map| map.get("sql"))
                .and_then(Value::as_str)
            {
                let formatted = format_sql(sql_value)
                    .map_err(|error| format!("assert[{index}] SQL: {error}"))?;
                if let Some(map) = item.as_mapping_mut() {
                    map.insert(Value::String("sql".into()), Value::String(formatted));
                }
            }
        }
    }
    crate::spelling::fight(&value)
}

/// Pure syntactic YAML formatter for historical-build `match` streams.
///
/// Preserves `build`, historical entity names, and every segment verbatim.
///
/// # Errors
///
/// Returns an error if any segment is invalid YAML or the stream does not begin
/// with `kind: match`.
pub fn format_syntactic_match(bytes: &[u8]) -> Result<String, String> {
    let mut formatted = Vec::new();
    for (index, doc) in yaml_serde::Deserializer::from_slice(bytes).enumerate() {
        let value = Value::deserialize(doc)
            .map_err(|error| format!("match segment {} is not YAML: {error}", index + 1))?;
        if index == 0 && value.get("kind").and_then(Value::as_str) != Some("match") {
            return Err("expected a match document".into());
        }
        formatted.push(crate::spelling::document(&value)?);
    }
    if formatted.is_empty() {
        return Err("expected a match document".into());
    }
    Ok(formatted.join("---\n"))
}

/// Upgrades a `layout` YAML document (from any build) to the current `GAME_VERSION`.
///
/// Applies `catalogs/aliases.json`, refreshes unit `exp` bars, updates `game_build`
/// to `GAME_VERSION`, and validates via the current layout parser and compiler.
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn upgrade_layout(bytes: &[u8]) -> Result<Layout, String> {
    let aliases = CompiledCatalog::aliases()?;
    let mut value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid layout YAML: {error}"))?;
    let root = value
        .as_mapping_mut()
        .ok_or("layout document must be a YAML mapping")?;
    crate::layout::require_layout_kind(root.get("kind").and_then(Value::as_str))?;
    root.insert(
        Value::String("game_build".into()),
        Value::String(crate::economy::this_build()),
    );
    for side in ["blue", "red"] {
        if let Some(side_map) = root.get_mut(side).and_then(Value::as_mapping_mut) {
            rewrite_layout_side(side_map, aliases);
        }
    }
    let layout: Layout = yaml_serde::from_value(value)
        .map_err(|error| format!("invalid upgraded layout: {error}"))?;
    compile_layout(layout.clone())?;
    Ok(layout)
}

/// Upgraded inputs extracted from a historical or current `fight` document, ready
/// for simulator recomputation and SQL assertion verification.
#[derive(Clone, Debug)]
pub struct FightUpgradeInput {
    pub layout: Layout,
    pub has_trajectory: bool,
    pub outcome_was_expanded: bool,
    pub asserts: Vec<Assert>,
}

/// Upgrades the starting layout and metadata of a `fight` document to `GAME_VERSION`,
/// ignoring stale `outcome` entity names so the caller can recompute `outcome` with
/// the current simulator and re-verify `asserts`.
///
/// # Errors
///
/// Refuses malformed fights, mismatched `ticks`/`hash` pairing, unmapped deleted
/// entities, or starting layouts that fail current-build compilation.
pub fn upgrade_fight_input(bytes: &[u8]) -> Result<FightUpgradeInput, String> {
    let aliases = CompiledCatalog::aliases()?;
    let value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid fight YAML: {error}"))?;
    let root = value
        .as_mapping()
        .ok_or("fight document must be a YAML mapping")?;
    match root.get("kind").and_then(Value::as_str) {
        Some("fight") => {}
        Some(other) => return Err(format!("expected a fight document, found kind {other:?}")),
        None => {
            return Err(
                "document does not name its kind: a fight starts with `kind: fight`".into(),
            );
        }
    }
    let has_ticks = root.contains_key("ticks");
    let has_hash = root.contains_key("hash");
    if has_ticks != has_hash {
        return Err("a fight states ticks and hash together, or neither".into());
    }
    let has_trajectory = has_ticks;
    let outcome_was_expanded = root.get("outcome").is_some_and(raw_outcome_is_expanded);
    let asserts = match root.get("asserts") {
        Some(raw) => yaml_serde::from_value::<Vec<Assert>>(raw.clone())
            .map_err(|error| format!("invalid fight asserts: {error}"))?,
        None => Vec::new(),
    };
    let seed = root
        .get("seed")
        .cloned()
        .ok_or("fight document is missing `seed`")?;
    let round = root
        .get("round")
        .cloned()
        .ok_or("fight document is missing `round`")?;
    let mut blue = root
        .get("blue")
        .cloned()
        .ok_or("fight document is missing `blue`")?;
    let mut red = root
        .get("red")
        .cloned()
        .ok_or("fight document is missing `red`")?;
    if let Some(map) = blue.as_mapping_mut() {
        rewrite_layout_side(map, aliases);
    }
    if let Some(map) = red.as_mapping_mut() {
        rewrite_layout_side(map, aliases);
    }
    let mut layout_map = Mapping::new();
    layout_map.insert(Value::String("kind".into()), Value::String("layout".into()));
    layout_map.insert(
        Value::String("game_build".into()),
        Value::String(crate::economy::this_build()),
    );
    if let Some(map_id) = root.get("map_id") {
        layout_map.insert(Value::String("map_id".into()), map_id.clone());
    }
    layout_map.insert(Value::String("seed".into()), seed);
    layout_map.insert(Value::String("round".into()), round);
    layout_map.insert(Value::String("blue".into()), blue);
    layout_map.insert(Value::String("red".into()), red);

    let layout: Layout = yaml_serde::from_value(Value::Mapping(layout_map))
        .map_err(|error| format!("invalid upgraded fight layout: {error}"))?;
    compile_layout(layout.clone())?;
    Ok(FightUpgradeInput {
        layout,
        has_trajectory,
        outcome_was_expanded,
        asserts,
    })
}

/// One upgraded truncated `match` document holding a single playable round
/// (`round == 0` opening or `round >= 1` deployment) and whether the source
/// match carried an `action` segment for that round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradedMatch {
    pub game: Match,
    pub has_actions: bool,
}

impl UpgradedMatch {
    /// Serializes the upgraded truncated match to canonical YAML (compact or expanded),
    /// omitting the trailing `action` segment only when the source round had none.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn canonical_yaml_with(&self, format: MatchFormat) -> Result<String, String> {
        let mut values = crate::r#match::segment_values_with(&self.game, format)?;
        if !self.has_actions
            && values
                .last()
                .and_then(|value| value.get("kind"))
                .and_then(Value::as_str)
                == Some("action")
        {
            values.pop();
        }
        values
            .iter()
            .map(crate::spelling::document)
            .collect::<Result<Vec<_>, _>>()
            .map(|segments| segments.join("---\n"))
    }
}

/// Extracts and upgrades one playable round from a `match` stream into a truncated
/// `GAME_VERSION` `kind: match` document.
///
/// When `round` is `None`, selects the last non-terminal round in the stream
/// (both `reactor_core > 0`, or round 0 if the match holds only the opening).
/// For `round >= 1` with an `action` segment, validates both sides' actions under
/// current rules, tops up round-opening `state.<side>.supply` by the exact minimum
/// shortfall if higher current-build prices cause `supply < 0`, normalizes the
/// actions, and compiles the projected fight layout.
///
/// # Errors
///
/// Refuses non-match documents, Base64url `tech_loadout`, missing or terminal
/// target rounds, unmapped deleted entities, non-supply illegal actions, or
/// layouts that fail current-build compilation.
pub fn upgrade_match_turn(bytes: &[u8], round: Option<i32>) -> Result<UpgradedMatch, String> {
    let catalog = CompiledCatalog::embedded()?;
    let aliases = CompiledCatalog::aliases()?;
    let stream = crate::r#match::segments(bytes)?.ok_or("expected a match document")?;
    let header = parse_upgraded_header(&stream.header, catalog, aliases)?;

    let target_round = select_target_round(&stream, round)?;
    if target_round == 0 {
        return upgrade_opening_turn(&stream, header, catalog, aliases);
    }

    let round_seg = stream
        .rounds
        .iter()
        .find(|entry| entry.round == target_round)
        .ok_or_else(|| format!("match holds no round {target_round}"))?;
    if is_terminal_state(&round_seg.state) {
        return Err(format!(
            "round {target_round} is terminal (a reactor core is <= 0) and cannot be upgraded as a playable round"
        ));
    }

    let (mut turn, has_actions) =
        upgrade_round_segment(round_seg, &header, catalog, aliases, true)?;

    // Validate the resulting layout projection under current build rules.
    let layout = if has_actions {
        crate::project::deployment(
            &catalog.economy,
            &turn.state,
            &turn.actions,
            turn.round,
            header.map_id,
            header.seed,
        )?
        .layout
    } else {
        crate::project::project(
            &turn.state,
            &turn.state,
            turn.round,
            header.map_id,
            header.seed,
        )?
    };
    compile_layout(layout)?;

    // Clear transient runtime-only opening choice/allowances before returning Match
    // (canonical_yaml writes State cleanly regardless, but keeping State tidy matches read()).
    turn.state.open_reinforcement();
    crate::transition::open_allowances(&mut turn.state.blue);
    crate::transition::open_allowances(&mut turn.state.red);

    let make_side = |side: UpgradedHeaderSide, fallback: &str| MatchSide {
        name: side.name.unwrap_or_else(|| fallback.to_owned()),
        elo_score: side.elo_score,
        opening: Opening {
            choose: None,
            offers: Vec::new(),
        },
        constructions: Vec::new(),
        tech_loadout: side.tech_loadout,
        reactor_core: None,
        seed: None,
    };
    let game = Match {
        has_opening: false,
        game_build: crate::economy::this_build(),
        source: header.source,
        reinforce: header.reinforce,
        max_round: header.max_round,
        map_id: header.map_id,
        seed: header.seed,
        blue: make_side(header.blue, "blue"),
        red: make_side(header.red, "red"),
        turns: vec![turn],
        result: None,
    };
    Ok(UpgradedMatch { game, has_actions })
}

fn upgrade_opening_turn(
    stream: &crate::r#match::Segments,
    header: UpgradedHeader,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) -> Result<UpgradedMatch, String> {
    let opening_state_val = stream
        .opening_state
        .as_ref()
        .ok_or("match holds no round 0 opening state")?;
    let (blue_open, red_open) =
        parse_upgraded_opening_state(opening_state_val, header.reinforce, catalog, aliases)?;
    let has_actions = stream.opening.is_some();
    let (blue_choose, red_choose) = match stream.opening.as_ref() {
        Some(actions_val) => parse_upgraded_opening_actions(
            actions_val,
            &blue_open.offers,
            &red_open.offers,
            catalog,
            aliases,
        )?,
        None => (None, None),
    };
    let make_side = |side: UpgradedHeaderSide,
                     open: OpeningStateSideParsed,
                     choose: Option<i32>,
                     fallback: &str| MatchSide {
        name: side.name.unwrap_or_else(|| fallback.to_owned()),
        elo_score: side.elo_score,
        opening: Opening {
            choose,
            offers: open.offers,
        },
        constructions: open.constructions,
        tech_loadout: side.tech_loadout,
        reactor_core: Some(open.reactor_core),
        seed: open.seed,
    };
    let game = Match {
        has_opening: true,
        game_build: crate::economy::this_build(),
        source: header.source,
        reinforce: header.reinforce,
        max_round: header.max_round,
        map_id: header.map_id,
        seed: header.seed,
        blue: make_side(header.blue, blue_open, blue_choose, "blue"),
        red: make_side(header.red, red_open, red_choose, "red"),
        turns: Vec::new(),
        result: None,
    };
    Ok(UpgradedMatch { game, has_actions })
}

/// Upgrades every round of a historical `match` stream into a [`Stated`] view
/// suitable for multi-round timeline playback (`mechcore-engine::prepare_session`).
///
/// Each playable round is independently upgraded with `aliases.json`,
/// `retired.json`, `reinforce_pool` projection, and round-opening supply top-up.
/// Cross-round seed deal verification is intentionally omitted by callers for
/// historical builds.
///
/// # Errors
///
/// Refuses malformed matches, Base64url `tech_loadout`, unmapped deleted entities,
/// or non-supply illegal actions.
pub fn upgrade_match_stated_all_rounds(bytes: &[u8]) -> Result<Stated, String> {
    let catalog = CompiledCatalog::embedded()?;
    let aliases = CompiledCatalog::aliases()?;
    let stream = crate::r#match::segments(bytes)?.ok_or("expected a match document")?;
    let header = parse_upgraded_header(&stream.header, catalog, aliases)?;

    let has_opening = stream.opening_state.is_some();
    if !has_opening && stream.rounds.is_empty() {
        return Err("match states no round 0 opening state or captured state".into());
    }

    let (blue_open, red_open) = match stream.opening_state.as_ref() {
        Some(val) => {
            let (b, r) = parse_upgraded_opening_state(val, header.reinforce, catalog, aliases)?;
            (Some(b), Some(r))
        }
        None => (None, None),
    };
    let (opening_actions, blue_opening, red_opening) = match (
        stream.opening.as_ref(),
        blue_open.as_ref(),
        red_open.as_ref(),
    ) {
        (Some(val), Some(bo), Some(ro)) => {
            let (bc, rc) =
                parse_upgraded_opening_actions(val, &bo.offers, &ro.offers, catalog, aliases)?;
            let mut turn_actions = TurnActions::default();
            let b_stated = bc.map(|choose| {
                let taken = bo.offers[usize::try_from(choose).unwrap_or(0)];
                turn_actions.blue.push(Action::ChooseAdvanceTeam {
                    index: choose,
                    id: taken.team,
                    specialist: taken.specialist,
                });
                StatedOpening { choose, taken }
            });
            let r_stated = rc.map(|choose| {
                let taken = ro.offers[usize::try_from(choose).unwrap_or(0)];
                turn_actions.red.push(Action::ChooseAdvanceTeam {
                    index: choose,
                    id: taken.team,
                    specialist: taken.specialist,
                });
                StatedOpening { choose, taken }
            });
            (turn_actions, b_stated, r_stated)
        }
        _ => (TurnActions::default(), None, None),
    };

    let ends_on_actions = stream
        .rounds
        .last()
        .is_some_and(|round| round.actions.is_some());

    let mut turns = Vec::with_capacity(stream.rounds.len());
    for round_seg in &stream.rounds {
        let (turn, _) = upgrade_round_segment(round_seg, &header, catalog, aliases, false)?;
        turns.push(turn);
    }

    let make_side = |head: UpgradedHeaderSide,
                     open: Option<OpeningStateSideParsed>,
                     opening: Option<StatedOpening>| {
        let (reactor_core, seed, offers, constructions) = match open {
            Some(o) => (Some(o.reactor_core), o.seed, o.offers, o.constructions),
            None => (None, None, Vec::new(), Vec::new()),
        };
        StatedSide {
            name: head.name,
            elo_score: head.elo_score,
            opening,
            reactor_core,
            seed,
            offers,
            constructions,
            tech_loadout: head.tech_loadout,
        }
    };

    Ok(Stated {
        has_opening,
        build: crate::economy::this_build(),
        source: header.source,
        reinforce: header.reinforce,
        max_round: header.max_round,
        map_id: header.map_id,
        seed: header.seed,
        blue: make_side(header.blue, blue_open, blue_opening),
        red: make_side(header.red, red_open, red_opening),
        turns,
        opening: opening_actions,
        ends_on_actions,
        result: stream.result,
    })
}

// ============================================================================
// Match upgrade helpers
// ============================================================================

struct UpgradedHeader {
    source: Source,
    reinforce: bool,
    max_round: i32,
    map_id: i32,
    seed: i32,
    blue: UpgradedHeaderSide,
    red: UpgradedHeaderSide,
}

struct UpgradedHeaderSide {
    name: Option<String>,
    elo_score: Option<i32>,
    tech_loadout: BTreeMap<i32, Vec<i32>>,
}

struct OpeningStateSideParsed {
    reactor_core: i32,
    seed: Option<i32>,
    offers: Vec<OpeningOffer>,
    constructions: Vec<StaticPlacement>,
}

fn select_target_round(
    stream: &crate::r#match::Segments,
    requested: Option<i32>,
) -> Result<i32, String> {
    if let Some(target) = requested {
        if target < 0 {
            return Err(format!("invalid round {target}"));
        }
        if target == 0 {
            if stream.opening_state.is_some() {
                return Ok(0);
            }
            return Err("match holds no round 0 opening state".into());
        }
        let Some(found) = stream.rounds.iter().find(|round| round.round == target) else {
            return Err(format!("match holds no round {target}"));
        };
        if is_terminal_state(&found.state) {
            return Err(format!(
                "round {target} is terminal (a reactor core is <= 0) and cannot be upgraded"
            ));
        }
        return Ok(target);
    }

    if let Some(last_playable) = stream
        .rounds
        .iter()
        .rev()
        .find(|round| !is_terminal_state(&round.state))
    {
        return Ok(last_playable.round);
    }
    if stream.opening_state.is_some() {
        return Ok(0);
    }
    Err("match holds no non-terminal round to upgrade".into())
}

fn is_terminal_state(state: &Value) -> bool {
    ["blue", "red"].into_iter().any(|side| {
        state
            .get(side)
            .and_then(|s| s.get("reactor_core"))
            .and_then(Value::as_i64)
            .is_some_and(|core| core <= 0)
    })
}

fn parse_upgraded_header(
    raw: &Value,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
) -> Result<UpgradedHeader, String> {
    let map = raw
        .as_mapping()
        .ok_or("match header must be a YAML mapping")?;
    let source: Source = yaml_serde::from_value(
        map.get("source")
            .cloned()
            .ok_or("match header is missing `source`")?,
    )
    .map_err(|error| format!("match header source: {error}"))?;
    let reinforce = match map.get("reinforce") {
        Some(val) => val
            .as_bool()
            .ok_or("match header `reinforce` must be a boolean")?,
        None => true,
    };
    let map_id = map
        .get("map_id")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or("match header is missing integer `map_id`")?;
    let seed = map
        .get("seed")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or("match header is missing integer `seed`")?;
    let max_round = match map.get("max_round") {
        Some(val) => val
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("match header `max_round` must be an integer")?,
        None => crate::opening::max_round(map_id)?,
    };
    if max_round < 1 {
        return Err(format!("match max_round must be >= 1, not {max_round}"));
    }
    let blue = parse_upgraded_header_side(
        map.get("blue").ok_or("match header is missing `blue`")?,
        "blue",
        catalog,
        aliases,
    )?;
    let red = parse_upgraded_header_side(
        map.get("red").ok_or("match header is missing `red`")?,
        "red",
        catalog,
        aliases,
    )?;
    Ok(UpgradedHeader {
        source,
        reinforce,
        max_round,
        map_id,
        seed,
        blue,
        red,
    })
}

fn parse_upgraded_header_side(
    raw: &Value,
    side_name: &str,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
) -> Result<UpgradedHeaderSide, String> {
    let map = raw
        .as_mapping()
        .ok_or_else(|| format!("match header `{side_name}` must be a mapping"))?;
    let name = match map.get("name") {
        Some(val) => Some(
            val.as_str()
                .ok_or_else(|| format!("match header `{side_name}.name` must be a string"))?
                .to_owned(),
        ),
        None => None,
    };
    let elo_score = match map.get("elo_score") {
        Some(val) => Some(
            val.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| {
                    format!("match header `{side_name}.elo_score` must be an integer")
                })?,
        ),
        None => None,
    };
    let raw_loadout = map
        .get("tech_loadout")
        .ok_or_else(|| format!("match header `{side_name}` is missing `tech_loadout`"))?;
    let tech_loadout = parse_upgraded_tech_loadout(raw_loadout, side_name, catalog, aliases)?;
    Ok(UpgradedHeaderSide {
        name,
        elo_score,
        tech_loadout,
    })
}

fn parse_upgraded_tech_loadout(
    raw: &Value,
    side_name: &str,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
) -> Result<BTreeMap<i32, Vec<i32>>, String> {
    match raw {
        Value::String(text) if text == "full" => Ok(catalog.economy.unit_technologies()),
        Value::String(other) => Err(format!(
            "{side_name}.tech_loadout must be \"full\" or a {{unit: [tech, ...]}} mapping, got {other:?}"
        )),
        Value::Mapping(entries) => {
            let mut result: BTreeMap<i32, BTreeSet<i32>> = BTreeMap::new();
            for (unit_key, tech_val) in entries {
                let unit_raw = unit_key
                    .as_str()
                    .ok_or_else(|| format!("{side_name}.tech_loadout unit key must be a string"))?;
                let mapped_unit = aliases.unit(unit_raw);
                let Some(unit_entry) = catalog.units.get(mapped_unit) else {
                    continue;
                };
                let Some(unit_techs) = catalog.names.technologies.get(&unit_entry.id) else {
                    continue;
                };
                let seq = tech_val.as_sequence().ok_or_else(|| {
                    format!("{side_name}.tech_loadout.{unit_raw} must be a list of tech names")
                })?;
                let bucket = result.entry(unit_entry.id).or_default();
                for item in seq {
                    let tech_raw = item.as_str().ok_or_else(|| {
                        format!("{side_name}.tech_loadout.{unit_raw} entries must be strings")
                    })?;
                    let mapped_tech = aliases.technology(mapped_unit, tech_raw);
                    if let Some(tech_id) = unit_techs.id(mapped_tech) {
                        bucket.insert(tech_id);
                    }
                }
            }
            Ok(result
                .into_iter()
                .map(|(unit, techs)| (unit, techs.into_iter().collect()))
                .collect())
        }
        _ => Err(format!(
            "{side_name}.tech_loadout must be \"full\" or a {{unit: [tech, ...]}} mapping"
        )),
    }
}

fn parse_upgraded_opening_state(
    raw: &Value,
    reinforce: bool,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) -> Result<(OpeningStateSideParsed, OpeningStateSideParsed), String> {
    let map = raw
        .as_mapping()
        .ok_or("round 0 state segment must be a mapping")?;
    if !reinforce && map.contains_key("reinforce_pool") {
        return Err("round 0 states reinforce_pool while reinforcements are disabled".into());
    }
    let blue = parse_upgraded_opening_side(
        map.get("blue").ok_or("round 0 state is missing `blue`")?,
        "blue",
        catalog,
        aliases,
    )?;
    let red = parse_upgraded_opening_side(
        map.get("red").ok_or("round 0 state is missing `red`")?,
        "red",
        catalog,
        aliases,
    )?;
    Ok((blue, red))
}

fn parse_upgraded_opening_side(
    raw: &Value,
    side_name: &str,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) -> Result<OpeningStateSideParsed, String> {
    let map = raw
        .as_mapping()
        .ok_or_else(|| format!("round 0 state `{side_name}` must be a mapping"))?;
    let reactor_core = map
        .get("reactor_core")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| format!("round 0 `{side_name}` is missing `reactor_core`"))?;
    if reactor_core <= 0 {
        return Err(format!(
            "{side_name} round 0 reactor_core must be > 0, not {reactor_core}"
        ));
    }
    let seed = match map.get("seed") {
        Some(val) => Some(
            val.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| format!("round 0 `{side_name}.seed` must be an integer"))?,
        ),
        None => None,
    };
    let raw_offers = map
        .get("offers")
        .and_then(Value::as_sequence)
        .ok_or_else(|| format!("round 0 `{side_name}` is missing `offers`"))?;
    let mut offers = Vec::with_capacity(raw_offers.len());
    for (idx, item) in raw_offers.iter().enumerate() {
        let offer_map = item
            .as_mapping()
            .ok_or_else(|| format!("round 0 `{side_name}.offers[{idx}]` must be a mapping"))?;
        let team_raw = offer_map
            .get("team")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("round 0 `{side_name}.offers[{idx}]` is missing `team`"))?;
        let specialist_raw = offer_map
            .get("specialist")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                format!("round 0 `{side_name}.offers[{idx}]` is missing `specialist`")
            })?;
        let team_name = resolve_advance_team_alias(team_raw, aliases, catalog);
        let specialist_name = aliases.officer(specialist_raw);
        let team = catalog.names.teams.id(&team_name).ok_or_else(|| {
            format!("round 0 `{side_name}.offers[{idx}]`: unknown opening team {team_name:?}")
        })?;
        let specialist = catalog.names.officers.id(specialist_name).ok_or_else(|| {
            format!("round 0 `{side_name}.offers[{idx}]`: unknown specialist {specialist_name:?}")
        })?;
        let offer = OpeningOffer { team, specialist };
        // Ensure current catalog knows both sides' core_modify.
        let _ = offer.core_modify()?;
        offers.push(offer);
    }
    let mut constructions_val = map
        .get("constructions")
        .cloned()
        .unwrap_or_else(|| Value::Sequence(Vec::new()));
    rewrite_constructions_seq(&mut constructions_val, aliases);
    let constructions: Vec<StaticPlacement> = yaml_serde::from_value(constructions_val)
        .map_err(|error| format!("round 0 `{side_name}.constructions`: {error}"))?;
    Ok(OpeningStateSideParsed {
        reactor_core,
        seed,
        offers,
        constructions,
    })
}

fn parse_upgraded_opening_actions(
    raw: &Value,
    blue_offers: &[OpeningOffer],
    red_offers: &[OpeningOffer],
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) -> Result<(Option<i32>, Option<i32>), String> {
    let mut actions_val = raw.clone();
    rewrite_action_segment(&mut actions_val, catalog, aliases);
    let actions: TurnActions = crate::r#match::payload(actions_val)
        .map_err(|error| format!("round 0 actions are not readable: {error}"))?;
    let check_side =
        |choices: &[Action], offers: &[OpeningOffer], side: &str| -> Result<Option<i32>, String> {
            let [choice] = choices else {
                if choices.is_empty() {
                    return Ok(None);
                }
                return Err(format!(
                    "{side} takes {} decisions in round 0, and the opening is one",
                    choices.len()
                ));
            };
            let Action::ChooseAdvanceTeam {
                index,
                id,
                specialist,
            } = choice
            else {
                return Err(format!("{side} opening is not choose_advance_team"));
            };
            let taken = OpeningOffer {
                team: *id,
                specialist: *specialist,
            };
            let dealt = usize::try_from(*index)
                .ok()
                .and_then(|at| offers.get(at))
                .ok_or_else(|| {
                    format!(
                        "{side} opening offer {index} is not one of the {} dealt",
                        offers.len()
                    )
                })?;
            if *dealt != taken {
                return Err(format!(
                    "{side} opening offer {index} holds {dealt:?}, and the decision names {taken:?}"
                ));
            }
            Ok(Some(*index))
        };
    Ok((
        check_side(&actions.blue, blue_offers, "blue")?,
        check_side(&actions.red, red_offers, "red")?,
    ))
}

fn upgrade_round_segment(
    round_seg: &crate::r#match::RoundSegments,
    header: &UpgradedHeader,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
    normalize_actions: bool,
) -> Result<(Turn, bool), String> {
    let round = round_seg.round;
    let mut state_val = round_seg.state.clone();
    let projected_pool = rewrite_round_state_segment(
        &mut state_val,
        round,
        header.seed,
        header.reinforce,
        catalog,
        aliases,
    )?;
    let mut state: State =
        crate::r#match::read_round_state(state_val, header.seed, header.reinforce)
            .map_err(|error| format!("round {round} state is not readable: {error}"))?;
    if let Some(delta) = projected_pool {
        state.reinforce_pool = delta;
    }
    if !header.reinforce && (state.reinforce_offers.is_some() || !state.reinforce_pool.is_empty()) {
        return Err(format!(
            "round {round} states reinforcements while they are disabled"
        ));
    }
    state
        .check_reinforcement(true)
        .map_err(|error| format!("round {round}: {error}"))?;
    state
        .check_towers(true)
        .map_err(|error| format!("round {round}: {error}"))?;
    state
        .blue
        .check_board(true)
        .map_err(|error| format!("round {round} blue: {error}"))?;
    state
        .red
        .check_board(true)
        .map_err(|error| format!("round {round} red: {error}"))?;
    state.open_reinforcement();
    crate::transition::open_allowances(&mut state.blue);
    crate::transition::open_allowances(&mut state.red);

    let has_actions = round_seg.actions.is_some();
    let mut actions = match round_seg.actions.as_ref() {
        Some(raw_actions) => {
            let mut rewritten = raw_actions.clone();
            rewrite_action_segment(&mut rewritten, catalog, aliases);
            crate::r#match::payload(rewritten)
                .map_err(|error| format!("round {round} actions are not readable: {error}"))?
        }
        None => TurnActions::default(),
    };

    let economy = &catalog.economy;
    let offers = state.reinforce_offers.clone();
    let conceded =
        actions.blue.contains(&Action::Concede) || actions.red.contains(&Action::Concede);
    let actions_finished =
        has_actions && (!actions.blue.is_empty() || !actions.red.is_empty() || conceded);

    let action_ctx = has_actions.then_some(RoundActionCtx {
        offers: offers.as_ref(),
        finished: actions_finished,
        conceded,
        normalize: normalize_actions,
    });

    for (red, side_name, loadout, opened, side_actions) in [
        (
            false,
            "blue",
            &header.blue.tech_loadout,
            &mut state.blue,
            &mut actions.blue,
        ),
        (
            true,
            "red",
            &header.red.tech_loadout,
            &mut state.red,
            &mut actions.red,
        ),
    ] {
        validate_and_top_up_side(
            economy,
            round,
            red,
            side_name,
            loadout,
            opened,
            side_actions,
            action_ctx,
        )?;
    }

    Ok((
        Turn {
            round,
            state,
            actions,
        },
        has_actions,
    ))
}

#[derive(Clone, Copy)]
struct RoundActionCtx<'a> {
    offers: Option<&'a Offers>,
    finished: bool,
    conceded: bool,
    normalize: bool,
}

#[allow(clippy::too_many_arguments)]
fn validate_and_top_up_side(
    economy: &Economy,
    round: i32,
    red: bool,
    side_name: &str,
    loadout: &BTreeMap<i32, Vec<i32>>,
    opened: &mut crate::r#match::SideState,
    side_actions: &mut Vec<Action>,
    ctx: Option<RoundActionCtx<'_>>,
) -> Result<(), String> {
    let mut techs = opened.techs.clone();
    for &tech in &techs {
        validate_technology(economy, loadout, tech, &techs)
            .map_err(|error| format!("round {round} {side_name}: {error}"))?;
    }
    let Some(ctx) = ctx else {
        return Ok(());
    };
    let mut cur = opened.clone();
    if ctx.offers.is_some() && cur.reinforce_choice.is_none() {
        cur.reinforce_choice = Some(Offers::UNANSWERED);
    }
    crate::transition::open_allowances(&mut cur);
    let mut placement = crate::landing::placement(red);
    let mut total_deficit = 0i32;

    for (idx, action) in side_actions.iter().enumerate() {
        if let Action::UpgradeTechnology { tech, .. } = action {
            techs.push(*tech);
            validate_technology(economy, loadout, *tech, &techs)
                .map_err(|error| format!("round {round} {side_name} action[{idx}]: {error}"))?;
        }
        let (next, deficit) = crate::transition::step_placing_with_supply_top_up(
            economy,
            &cur,
            action,
            ctx.offers,
            &mut placement,
        )
        .map_err(|error| format!("round {round} {side_name} action[{idx}]: {action:?}: {error}"))?;
        total_deficit = total_deficit
            .checked_add(deficit)
            .ok_or_else(|| format!("round {round} {side_name}: supply top-up overflow"))?;
        cur = next;
    }
    if ctx.finished {
        crate::transition::check_reinforcement_finished(cur.reinforce_choice, ctx.conceded)
            .map_err(|error| format!("round {round} {side_name}: {error}"))?;
    }
    if total_deficit > 0 {
        opened.supply = opened
            .supply
            .checked_add(total_deficit)
            .ok_or_else(|| format!("round {round} {side_name}: supply overflow"))?;
    }
    if ctx.normalize {
        *side_actions = crate::normalize::normalize_turn_side(
            economy,
            round,
            opened,
            side_actions,
            ctx.offers,
            red,
        )?;
    }
    Ok(())
}

fn validate_technology(
    economy: &Economy,
    loadout: &BTreeMap<i32, Vec<i32>>,
    tech: i32,
    held: &[i32],
) -> Result<(), String> {
    let unit = economy
        .technology_owner(tech)
        .ok_or("unknown research technology")?;
    if !loadout.get(&unit).is_some_and(|row| row.contains(&tech)) {
        return Err(format!("technology {tech} is outside its unit loadout"));
    }
    if held
        .iter()
        .filter(|id| economy.technology_owner(**id) == Some(unit))
        .count()
        > crate::r#match::research_limit(unit)
    {
        return Err(format!("unit {unit} exceeds its technology research limit"));
    }
    Ok(())
}

// ============================================================================
// Raw YAML value rewriting (aliases, exp refresh, offers refresh, pool projection)
// ============================================================================

fn raw_outcome_is_expanded(outcome: &Value) -> bool {
    let Some(map) = outcome.as_mapping() else {
        return false;
    };
    ["blue", "red"].into_iter().any(|side_key| {
        let Some(side) = map.get(side_key).and_then(Value::as_mapping) else {
            return false;
        };
        for expanded_key in [
            "score",
            "dynamic_score",
            "turned_score",
            "summons",
            "towers",
            "constructions",
        ] {
            if side.contains_key(expanded_key) {
                return true;
            }
        }
        let has_item_key = |field: &str, key: &str| {
            side.get(field)
                .and_then(Value::as_sequence)
                .is_some_and(|seq| {
                    seq.iter()
                        .any(|item| item.as_mapping().is_some_and(|m| m.contains_key(key)))
                })
        };
        has_item_key("units", "alive")
            || has_item_key("shields", "energy")
            || has_item_key("interceptors", "hp")
            || has_item_key("missiles", "status")
    })
}

fn rewrite_layout_side(side: &mut Mapping, aliases: &'static AliasesCatalog) {
    rewrite_string_seq(side, "officers", |s| aliases.officer(s));
    rewrite_techs_map(side, aliases);
    rewrite_string_seq(side, "blueprints", |s| aliases.blueprint(s));
    rewrite_string_seq(side, "energy_tower_skills", |s| {
        aliases.energy_tower_skill(s)
    });
    if let Some(units) = side.get_mut("units").and_then(Value::as_sequence_mut) {
        for unit in units {
            if let Some(unit_map) = unit.as_mapping_mut() {
                rewrite_unit_entry(unit_map, aliases);
            }
        }
    }
    if let Some(constructions) = side.get_mut("constructions") {
        rewrite_constructions_seq(constructions, aliases);
    }
    if let Some(contraptions) = side.get_mut("contraptions") {
        rewrite_contraptions_seq(contraptions, aliases);
    }
    if let Some(skills) = side
        .get_mut("battle_skills")
        .and_then(Value::as_sequence_mut)
    {
        for skill in skills {
            if let Some(skill_map) = skill.as_mapping_mut() {
                rewrite_string_field(skill_map, "name", |s| aliases.commander_skill(s));
                // Strip any expanded sub_effects from historical builds so current
                // rules regenerate them cleanly when --expanded is requested.
                skill_map.remove("sub_effects");
                if let Some(standing) = skill_map
                    .get_mut("standing")
                    .and_then(Value::as_mapping_mut)
                {
                    standing.remove("sub_effects");
                }
            }
        }
    }
}

fn rewrite_round_state_segment(
    state_val: &mut Value,
    round: i32,
    seed: i32,
    reinforce: bool,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) -> Result<Option<PoolDelta>, String> {
    let Some(root) = state_val.as_mapping_mut() else {
        return Ok(None);
    };

    // Project reinforce_pool onto current seed's initial ordinary pool (when reinforce: true).
    let projected_pool = if reinforce {
        match root.remove("reinforce_pool") {
            Some(pool_val) => Some(project_raw_reinforce_pool(
                &pool_val, seed, catalog, aliases,
            )?),
            None => None,
        }
    } else {
        None
    };

    // Rewrite reinforce_offers names & refresh prices against current catalog + retired.json.
    if let Some(offers) = root
        .get_mut("reinforce_offers")
        .and_then(Value::as_sequence_mut)
    {
        for offer in offers {
            if let Some(offer_map) = offer.as_mapping_mut() {
                rewrite_offer_entry(offer_map, round, catalog, aliases);
            }
        }
    }

    for side in ["blue", "red"] {
        if let Some(side_map) = root.get_mut(side).and_then(Value::as_mapping_mut) {
            rewrite_state_side(side_map, aliases);
        }
    }

    Ok(projected_pool)
}

fn project_raw_reinforce_pool(
    raw: &Value,
    seed: i32,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
) -> Result<PoolDelta, String> {
    let resolve_ids = |seq: &[Value]| -> Result<Vec<i32>, String> {
        let mut ids = Vec::with_capacity(seq.len());
        for item in seq {
            let name = item
                .as_str()
                .ok_or("reinforce_pool card entry must be a string")?;
            let mapped = aliases.ordinary_card(name);
            if let Some(id) = ordinary_card_id(catalog, mapped) {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    match raw {
        Value::Sequence(seq) => {
            let members = resolve_ids(seq)?;
            crate::reinforcement::project_pool_members(seed, &members)
        }
        Value::Mapping(map) => {
            let removed = match map.get("removed") {
                Some(Value::Sequence(seq)) => resolve_ids(seq)?,
                Some(_) => return Err("reinforce_pool.removed must be a sequence".into()),
                None => Vec::new(),
            };
            let added = match map.get("added") {
                Some(Value::Sequence(seq)) => resolve_ids(seq)?,
                Some(_) => return Err("reinforce_pool.added must be a sequence".into()),
                None => Vec::new(),
            };
            crate::reinforcement::project_pool_delta(seed, &removed, &added)
        }
        _ => Err("reinforce_pool must be a {removed, added} mapping or card list".into()),
    }
}

fn ordinary_card_id(catalog: &CompiledCatalog, name: &str) -> Option<i32> {
    catalog
        .names
        .officers
        .id(name)
        .or_else(|| catalog.names.commander_skills.id(name))
        .or_else(|| catalog.names.equipment.id(name))
}

fn rewrite_offer_entry(
    offer: &mut Mapping,
    round: i32,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) {
    let kind = offer.get("type").and_then(Value::as_str).map(str::to_owned);
    match kind.as_deref() {
        Some("officer") => {
            rewrite_string_field(offer, "name", |s| aliases.officer(s));
            if let Some(name) = offer.get("name").and_then(Value::as_str)
                && let Some(id) = catalog.names.officers.id(name)
                && let Some(cost) = catalog.economy.card(id)
            {
                offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
            }
        }
        Some("equipment") => {
            rewrite_string_field(offer, "name", |s| aliases.equipment(s));
            if let Some(name) = offer.get("name").and_then(Value::as_str)
                && let Some(id) = catalog.names.equipment.id(name)
                && let Some(cost) = catalog.economy.card(id)
            {
                offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
            }
        }
        Some("commander_skill") => {
            rewrite_string_field(offer, "name", |s| aliases.commander_skill(s));
            if let Some(name) = offer.get("name").and_then(Value::as_str)
                && let Some(id) = catalog.names.commander_skills.id(name)
                && let Some(cost) = catalog.economy.card(id)
            {
                offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
            }
        }
        Some("unit") => {
            rewrite_string_field(offer, "unit", |s| aliases.unit(s));
            if let Some(mapped_unit) = offer.get("unit").and_then(Value::as_str).map(str::to_owned)
                && let Some(squads) = offer.get("squads").and_then(Value::as_i64)
                && let Some(level) = offer.get("level").and_then(Value::as_i64)
            {
                let canonical_name = format!("{mapped_unit}_{squads}x_lv{level}");
                offer.insert(
                    Value::String("name".into()),
                    Value::String(canonical_name.clone()),
                );
                if let Some(&id) = catalog.names.unit_card_ids.get(&(canonical_name, round))
                    && let Some(cost) = catalog.economy.card(id)
                {
                    offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
                }
            }
        }
        _ => {}
    }
}

fn rewrite_state_side(side: &mut Mapping, aliases: &'static AliasesCatalog) {
    rewrite_string_seq(side, "unlocked_units", |s| aliases.unit(s));
    rewrite_string_seq(side, "blueprints", |s| aliases.blueprint(s));
    rewrite_string_seq(side, "energy_tower_skills", |s| {
        aliases.energy_tower_skill(s)
    });
    rewrite_string_seq(side, "equipments", |s| aliases.equipment(s));
    rewrite_string_seq(side, "officers", |s| aliases.officer(s));
    rewrite_techs_map(side, aliases);
    if let Some(skills) = side
        .get_mut("battle_skills")
        .and_then(Value::as_sequence_mut)
    {
        for skill in skills {
            if let Some(skill_map) = skill.as_mapping_mut() {
                rewrite_string_field(skill_map, "name", |s| aliases.commander_skill(s));
                if let Some(release) = skill_map.get_mut("release").and_then(Value::as_mapping_mut)
                {
                    release.remove("sub_effects");
                }
                if let Some(standing) = skill_map
                    .get_mut("standing")
                    .and_then(Value::as_sequence_mut)
                {
                    for item in standing {
                        if let Some(m) = item.as_mapping_mut() {
                            m.remove("sub_effects");
                        }
                    }
                }
            }
        }
    }
    if let Some(units) = side.get_mut("units").and_then(Value::as_sequence_mut) {
        for unit in units {
            if let Some(unit_map) = unit.as_mapping_mut() {
                rewrite_unit_entry(unit_map, aliases);
            }
        }
    }
    if let Some(constructions) = side.get_mut("constructions") {
        rewrite_constructions_seq(constructions, aliases);
    }
    if let Some(contraptions) = side.get_mut("contraptions") {
        rewrite_contraptions_seq(contraptions, aliases);
    }
}

fn rewrite_action_segment(
    actions_val: &mut Value,
    catalog: &CompiledCatalog,
    aliases: &'static AliasesCatalog,
) {
    let Some(root) = actions_val.as_mapping_mut() else {
        return;
    };
    for side in ["blue", "red"] {
        let Some(actions) = root.get_mut(side).and_then(Value::as_sequence_mut) else {
            continue;
        };
        for action in actions {
            let Some(map) = action.as_mapping_mut() else {
                continue;
            };
            let action_type = map.get("type").and_then(Value::as_str).map(str::to_owned);
            match action_type.as_deref() {
                Some("choose_reinforce_item") => {
                    if let Some(Value::String(name)) = map.get_mut("name")
                        && !name.starts_with("refund_")
                    {
                        if crate::names::is_unit_card(name) {
                            *name = rewrite_unit_card_name(name, aliases);
                        } else {
                            let updated = aliases.ordinary_card(name);
                            if updated != name.as_str() {
                                *name = updated.to_owned();
                            }
                        }
                    }
                }
                Some("choose_advance_team") => {
                    if let Some(Value::String(name)) = map.get_mut("name") {
                        *name = resolve_advance_team_alias(name, aliases, catalog);
                    }
                    rewrite_string_field(map, "specialist", |s| aliases.officer(s));
                }
                Some("buy_unit" | "unlock_unit") => {
                    rewrite_string_field(map, "name", |s| aliases.unit(s));
                }
                Some("upgrade_technology") => {
                    rewrite_string_field(map, "unit", |s| aliases.unit(s));
                    if let Some(mapped_unit) =
                        map.get("unit").and_then(Value::as_str).map(str::to_owned)
                    {
                        rewrite_string_field(map, "tech", |s| aliases.technology(&mapped_unit, s));
                    }
                }
                Some("active_blueprint") => {
                    rewrite_string_field(map, "name", |s| aliases.blueprint(s));
                }
                Some("active_energy_tower_skill") => {
                    rewrite_string_field(map, "name", |s| aliases.energy_tower_skill(s));
                }
                Some("use_equipment") => {
                    rewrite_string_field(map, "name", |s| aliases.equipment(s));
                }
                Some("release_commander_skill") => {
                    rewrite_string_field(map, "name", |s| aliases.commander_skill(s));
                }
                Some("release_contraption") => {
                    rewrite_string_field(map, "name", |s| aliases.contraption(s));
                }
                _ => {}
            }
        }
    }
}

fn rewrite_unit_entry(unit_map: &mut Mapping, aliases: &'static AliasesCatalog) {
    rewrite_string_field(unit_map, "name", |s| aliases.unit(s));
    rewrite_string_seq(unit_map, "equipments", |s| aliases.equipment(s));
    if let Some(mapped_unit) = unit_map
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        refresh_unit_exp(unit_map, &mapped_unit);
    }
}

fn refresh_unit_exp(unit_map: &mut Mapping, mapped_unit: &str) {
    let level = unit_map
        .get("level")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(1);
    let Some(exp_text) = unit_map.get("exp").and_then(Value::as_str) else {
        return;
    };
    let Ok(parsed) = exp_text.parse::<Experience>() else {
        return;
    };
    match crate::experience::full(mapped_unit, level) {
        Some(new_max) => {
            let new_current = if parsed.maximum > 0 && parsed.current >= parsed.maximum {
                new_max
            } else {
                parsed.current.clamp(0, new_max)
            };
            if new_current == 0 {
                unit_map.remove("exp");
            } else {
                unit_map.insert(
                    Value::String("exp".into()),
                    Value::String(format!("{new_current}/{new_max}")),
                );
            }
        }
        None => {
            unit_map.remove("exp");
        }
    }
}

fn rewrite_unit_card_name(name: &str, aliases: &AliasesCatalog) -> String {
    if let Some((front, level)) = name.rsplit_once("_lv")
        && let Some((unit, squads)) = front.rsplit_once('_')
    {
        let mapped_unit = aliases.unit(unit);
        if mapped_unit != unit {
            return format!("{mapped_unit}_{squads}_lv{level}");
        }
    }
    name.to_owned()
}

fn resolve_advance_team_alias(
    name: &str,
    aliases: &AliasesCatalog,
    catalog: &CompiledCatalog,
) -> String {
    let direct = aliases.advance_team(name);
    if direct != name || catalog.names.teams.id(direct).is_some() {
        return direct.to_owned();
    }
    if let Some((a, b)) = name.split_once('-') {
        let candidate = format!("{}-{}", aliases.unit(a), aliases.unit(b));
        if catalog.names.teams.id(&candidate).is_some() {
            return candidate;
        }
    }
    name.to_owned()
}

fn rewrite_constructions_seq(val: &mut Value, aliases: &'static AliasesCatalog) {
    if let Some(seq) = val.as_sequence_mut() {
        for item in seq {
            if let Some(map) = item.as_mapping_mut() {
                rewrite_string_field(map, "name", |s| aliases.construction(s));
            }
        }
    }
}

fn rewrite_contraptions_seq(val: &mut Value, aliases: &'static AliasesCatalog) {
    if let Some(seq) = val.as_sequence_mut() {
        for item in seq {
            if let Some(map) = item.as_mapping_mut() {
                rewrite_string_field(map, "name", |s| aliases.contraption(s));
            }
        }
    }
}

fn rewrite_techs_map(side: &mut Mapping, aliases: &AliasesCatalog) {
    let Some(Value::Mapping(map)) = side.get_mut("techs") else {
        return;
    };
    let old = std::mem::take(map);
    for (unit_key, tech_val) in old {
        let Some(unit_raw) = unit_key.as_str() else {
            map.insert(unit_key, tech_val);
            continue;
        };
        let mapped_unit = aliases.unit(unit_raw).to_owned();
        let mut next_techs = match tech_val {
            Value::Sequence(items) => items
                .into_iter()
                .map(|item| match item {
                    Value::String(text) => {
                        Value::String(aliases.technology(&mapped_unit, &text).to_owned())
                    }
                    other => other,
                })
                .collect::<Vec<_>>(),
            other => {
                map.insert(Value::String(mapped_unit), other);
                continue;
            }
        };
        let key = Value::String(mapped_unit);
        if let Some(Value::Sequence(existing)) = map.get_mut(&key) {
            existing.append(&mut next_techs);
        } else {
            map.insert(key, Value::Sequence(next_techs));
        }
    }
}

fn rewrite_string_field(map: &mut Mapping, key: &str, rename: impl FnOnce(&str) -> &str) {
    if let Some(Value::String(current)) = map.get_mut(key) {
        let updated = rename(current);
        if updated != current.as_str() {
            *current = updated.to_owned();
        }
    }
}

fn rewrite_string_seq(map: &mut Mapping, key: &str, rename: impl Fn(&str) -> &str) {
    if let Some(Value::Sequence(seq)) = map.get_mut(key) {
        for item in seq {
            if let Value::String(text) = item {
                let updated = rename(text);
                if updated != text.as_str() {
                    *text = updated.to_owned();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD_BUILD: &str = "0.0.0.0.1";

    fn sample_old_layout() -> String {
        format!(
            "\
kind: layout
game_build: {OLD_BUILD}
seed: 7
round: 2
blue:
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, position: {{x: 5, y: -120}}, exp: 100/9999, equipments: [small_amplifying_core]}}
red:
  officers: [mass_production_heavy_armor]
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: -120}}, equipments: [secondary_heavy_armor]}}
"
        )
    }

    #[test]
    fn peek_build_detects_old_and_current_builds() {
        let old_layout = sample_old_layout();
        let stated = peek_build(old_layout.as_bytes()).unwrap();
        assert_eq!(stated.as_deref(), Some(OLD_BUILD));
        assert!(!is_current_build(stated.as_deref()));

        let implicit = "kind: layout\nround: 1\nblue:\n  units: []\nred:\n  units: []\n";
        assert_eq!(peek_build(implicit.as_bytes()).unwrap(), None);
        assert!(is_current_build(None));
        assert!(is_current_build(Some(crate::economy::game_build())));
    }

    #[test]
    fn syntactic_formatters_preserve_old_build_and_names() {
        let old_layout = sample_old_layout();
        let formatted = format_syntactic_layout(old_layout.as_bytes()).unwrap();
        assert!(formatted.contains(OLD_BUILD));
        assert!(formatted.contains("small_amplifying_core"));
        assert!(formatted.contains("secondary_equipment_expert"));

        let old_fight = format!(
            "\
kind: fight
source: game
game_build: {OLD_BUILD}
seed: 7
round: 1
blue:
  units:
  - {{name: fang, index: 0, position: {{x: 0, y: -120}}, equipments: [small_amplifying_core]}}
red:
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: 120}}}}
outcome:
  blue: {{core_damage: 0}}
  red: {{core_damage: 100}}
asserts:
- sql: select 1
  rows:
  - [1]
"
        );
        let formatted_fight =
            format_syntactic_fight(old_fight.as_bytes(), |sql| Ok(sql.to_uppercase())).unwrap();
        assert!(formatted_fight.contains(OLD_BUILD));
        assert!(formatted_fight.contains("small_amplifying_core"));
        assert!(formatted_fight.contains("SELECT 1"));
    }

    #[test]
    fn upgrade_layout_applies_aliases_and_refreshes_exp_bar() {
        let layout = upgrade_layout(sample_old_layout().as_bytes()).unwrap();
        assert_eq!(layout.game_build, crate::economy::game_build());
        let catalog = CompiledCatalog::embedded().unwrap();
        let expected_officer = catalog
            .names
            .officers
            .id("basic_equipment_specialist")
            .unwrap();
        let expected_equip = catalog.names.equipment.id("basic_amplifying_core").unwrap();
        assert_eq!(layout.blue.officers, vec![expected_officer]);
        assert_eq!(layout.blue.units[0].equipments, vec![expected_equip]);
        let expected_max = crate::experience::full("fang", 1).unwrap();
        assert_eq!(
            layout.blue.units[0].exp,
            Some(Experience {
                current: 100,
                maximum: expected_max,
            })
        );
    }

    #[test]
    fn upgrade_fight_input_maps_aliases_and_detects_expanded_outcome() {
        let old_fight = format!(
            "\
kind: fight
source: game
game_build: {OLD_BUILD}
seed: 7
round: 1
blue:
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, position: {{x: 5, y: -120}}, equipments: [small_amplifying_core]}}
red:
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: -120}}}}
outcome:
  blue:
    core_damage: 0
    score: 100
    dynamic_score: 0
    turned_score: 0
  red:
    core_damage: 100
asserts:
- sql: SELECT 1
  rows:
  - [1]
ticks: 42
hash: 25:0000000000000000000000000000000000000000000000000000000000000000
"
        );
        let input = upgrade_fight_input(old_fight.as_bytes()).unwrap();
        assert!(input.has_trajectory);
        assert!(input.outcome_was_expanded);
        assert_eq!(input.asserts.len(), 1);
        assert_eq!(input.layout.game_build, crate::economy::game_build());
        let catalog = CompiledCatalog::embedded().unwrap();
        assert_eq!(
            input.layout.blue.units[0].equipments,
            vec![catalog.names.equipment.id("basic_amplifying_core").unwrap()]
        );
    }

    fn old_match_stream(
        round1_blue_supply: i32,
        round1_blue_actions: &str,
        include_terminal_round: bool,
    ) -> String {
        let mut doc = format!(
            "\
kind: match
build: {OLD_BUILD}
source: game
reinforce: true
max_round: 10
map_id: 1021
seed: 12345
blue:
  name: BluePlayer
  tech_loadout:
    fang: [range_enhancement, removed_fake_tech]
    marksman: [range_enhancement]
red:
  name: RedPlayer
  tech_loadout: full
---
kind: state
round: 1
random_state: [1, 2, 3, 4]
reinforce_pool: {{removed: [secondary_equipment_expert, nonexistent_retired_card], added: [mass_production_heavy_armor]}}
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 2000
  supply: {round1_blue_supply}
  unlocked_units: [fang, marksman]
  tower_strengthen_levels: [0, 0]
  equipments: [small_amplifying_core]
  next_index: {{unit: 1, contraption: 0}}
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, value: 100, position: {{x: 5, y: -120}}}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 2000
  supply: 400
  unlocked_units: [fang, marksman]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 1, contraption: 0}}
  officers: []
  units:
  - {{name: marksman, index: 0, value: 100, position: {{x: 0, y: -120}}}}
---
kind: action
round: 1
blue: {round1_blue_actions}
red: []
"
        );
        if include_terminal_round {
            doc.push_str(
                "\
---
kind: state
round: 2
random_state: [1, 2, 3, 4]
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 0
  supply: 400
  unlocked_units: [fang]
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 1, contraption: 0}
  officers: []
  units:
  - {name: fang, index: 0, value: 100, position: {x: 5, y: -120}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 1500
  supply: 400
  unlocked_units: [marksman]
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 1, contraption: 0}
  officers: []
  units:
  - {name: marksman, index: 0, value: 100, position: {x: 0, y: -120}}
---
kind: result
round: 1
winner: red
blue: {reactor_core: 0}
red: {reactor_core: 1500}
",
            );
        }
        doc
    }

    #[test]
    fn upgrade_match_tops_up_supply_and_skips_terminal_round() {
        // Blue starts with 50 supply, buys a 100-cost fang (deficit 50) + fits aliased equipment.
        let actions = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}\n- {type: use_equipment, name: small_amplifying_core, index: 0}";
        let doc = old_match_stream(50, actions, true);
        let upgraded = upgrade_match_turn(doc.as_bytes(), None).unwrap();
        assert!(upgraded.has_actions);
        assert_eq!(upgraded.game.game_build, crate::economy::game_build());
        assert_eq!(upgraded.game.turns.len(), 1);
        assert_eq!(upgraded.game.turns[0].round, 1);
        // Supply topped up by exact deficit (50 -> 100).
        assert_eq!(upgraded.game.turns[0].state.blue.supply, 100);
        // Round-trip through canonical YAML and strict match::read succeeds!
        let yaml = upgraded.canonical_yaml_with(MatchFormat::Compact).unwrap();
        let reread = crate::r#match::read(yaml.as_bytes()).unwrap().unwrap();
        assert_eq!(reread.turns.len(), 1);
        assert_eq!(reread.turns[0].state.blue.supply, 100);
    }

    #[test]
    fn upgrade_match_refuses_non_supply_illegal_action_and_terminal_round() {
        // Buying 3 units in one round violates buys_remaining (2), not supply.
        let too_many_buys = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}\n- {type: buy_unit, name: fang, position: {x: -125, y: -120}}\n- {type: buy_unit, name: fang, position: {x: 65, y: -120}}";
        let doc = old_match_stream(500, too_many_buys, true);
        let err = upgrade_match_turn(doc.as_bytes(), Some(1)).unwrap_err();
        assert!(err.contains("allowance"), "unexpected error: {err}");

        // Requesting terminal round 2 is refused.
        let doc_ok = old_match_stream(200, "[]", true);
        let term_err = upgrade_match_turn(doc_ok.as_bytes(), Some(2)).unwrap_err();
        assert!(
            term_err.contains("terminal"),
            "unexpected error: {term_err}"
        );
    }

    #[test]
    fn upgrade_match_refuses_base64_tech_loadout() {
        let doc = old_match_stream(200, "[]", false)
            .replace("tech_loadout: full", "tech_loadout: AAAAAAAAAAAAAAAAAAAA");
        let err = upgrade_match_turn(doc.as_bytes(), Some(1)).unwrap_err();
        assert!(err.contains("tech_loadout"), "unexpected error: {err}");
    }

    #[test]
    fn upgrade_match_honors_retired_unit_reinforcement_card() {
        let catalog = CompiledCatalog::embedded().unwrap();
        let retired_card = catalog
            .raw
            .unit_reinforcements
            .iter()
            .find(|c| c.retired && c.from_round == 4)
            .expect("retired.json holds a round 4 unit card");
        let (unit_name, _) = catalog.unit_type_from_id(retired_card.unit).unwrap();
        let card_name = format!(
            "{unit_name}_{}x_lv{}",
            retired_card.squads, retired_card.level
        );
        // Build a 1-round stream starting at round 4 with that retired card offered and chosen!
        let doc = format!(
            "\
kind: match
build: {OLD_BUILD}
source: game
reinforce: true
max_round: 10
map_id: 1021
seed: 12345
blue:
  name: BluePlayer
  tech_loadout: full
red:
  name: RedPlayer
  tech_loadout: full
---
kind: state
round: 4
random_state: [1, 2, 3, 4]
reinforce_offers:
- {{type: unit, name: {card_name}, unit: {unit_name}, level: {}, squads: {}, cost: 999}}
- {{type: supply, name: refund_50, cost: -50}}
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 1800
  supply: 100
  unlocked_units: [fang, marksman]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 1, contraption: 0}}
  officers: []
  units:
  - {{name: fang, index: 0, value: 100, position: {{x: 5, y: -120}}}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 1800
  supply: 400
  unlocked_units: [fang, marksman]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 1, contraption: 0}}
  officers: []
  units:
  - {{name: marksman, index: 0, value: 100, position: {{x: 0, y: -120}}}}
---
kind: action
round: 4
blue:
- {{type: choose_reinforce_item, index: 0, name: {card_name}}}
red:
- {{type: choose_reinforce_item, index: 1, name: refund_50}}
",
            retired_card.level, retired_card.squads
        );
        let upgraded = upgrade_match_turn(doc.as_bytes(), Some(4)).unwrap();
        let yaml = upgraded.canonical_yaml_with(MatchFormat::Compact).unwrap();
        assert!(yaml.contains(&card_name));
        let reread = crate::r#match::read(yaml.as_bytes()).unwrap().unwrap();
        assert_eq!(reread.turns[0].round, 4);
    }
}
