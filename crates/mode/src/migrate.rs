//! Pure static cross-version match migration and old-build playback adaptation.
//!
//! `docs/spec/mechcore/migrate.md` defines the contract:
//! - [`migrate_match_turn`] / [`migrate_match_turn_with_report`] perform pure
//!   static migration of `match` documents to the active pack's build without
//!   running combat simulation, applying `compat/aliases.yaml`, honoring
//!   retired reinforcement cards, projecting `reinforce_pool`, refreshing
//!   derived costs/bars, and topping up round-opening `supply` by the exact
//!   minimum shortfall when higher current-build prices would leave an
//!   otherwise legal round action sequence short of supply.
//! - [`adapt_match_all_rounds`] performs read-only in-memory multi-round
//!   adaptation for timeline playback (`mechcore-engine::timeline`).

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::compile_layout_with;
use mechcore_document::layout::{Experience, StaticPlacement};
use mechcore_document::r#match::{
    Action, Match, MatchFormat, MatchSide, Offers, Opening, OpeningOffer, PoolDelta, RoundSegments,
    Segments, SideState, Source, State, Stated, StatedOpening, StatedSide, Turn, TurnActions,
    payload, segments, validate_raw_match_result,
};
use mechcore_document::migrate::{AppliedAlias, DroppedTech, MigrationReport, SupplyTopUp};
use mechcore_document::names::is_unit_card;
use mechcore_document::spelling;
use mechcore_document::territory::Standard1v1Map;
use mechcore_modpack::{AliasesCatalog, CompiledRules};
use yaml_serde::{Mapping, Value};

use super::StandardMode;
use super::codec::{check_side_board, read_round_state, segment_values_with};
use super::{landing, normalize, opening, project, reinforcement, transition};

#[derive(Default)]
struct ReportCollector {
    aliases_applied: BTreeSet<AppliedAlias>,
    retired_entities: BTreeSet<String>,
    dropped_techs: BTreeSet<DroppedTech>,
    supply_top_up: SupplyTopUp,
}

impl ReportCollector {
    fn record_alias(&mut self, namespace: &str, from: &str, to: &str) {
        if from != to {
            self.aliases_applied.insert(AppliedAlias {
                namespace: namespace.to_owned(),
                from: from.to_owned(),
                to: to.to_owned(),
            });
        }
    }

    fn record_retired(&mut self, name: &str) {
        self.retired_entities.insert(name.to_owned());
    }

    fn check_retired_unit_card(&mut self, mode: &StandardMode, card_name: &str, round: i32) {
        if let Some(&id) = mode
            .name_refs
            .unit_card_ids
            .get(&(card_name.to_owned(), round))
            && mode.is_retired_unit_card(id)
        {
            self.record_retired(card_name);
        }
    }

    fn record_dropped_tech(&mut self, side: &str, unit: &str, tech: &str) {
        self.dropped_techs.insert(DroppedTech {
            side: side.to_owned(),
            unit: unit.to_owned(),
            tech: tech.to_owned(),
        });
    }

    fn finish(
        self,
        rules: &CompiledRules,
        source_build: Option<String>,
        round: Option<i32>,
    ) -> MigrationReport {
        MigrationReport {
            source_build,
            target_build: rules.build_or_empty().to_owned(),
            round,
            aliases_applied: self.aliases_applied.into_iter().collect(),
            retired_entities: self.retired_entities.into_iter().collect(),
            dropped_techs: self.dropped_techs.into_iter().collect(),
            supply_top_up: self.supply_top_up,
        }
    }
}

/// One migrated truncated `match` document holding a single playable round
/// (`round == 0` opening or `round >= 1` deployment) and whether the source
/// match carried an `action` segment for that round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigratedMatch {
    pub game: Match,
    pub has_actions: bool,
}

impl MigratedMatch {
    /// Serializes the migrated truncated match to canonical YAML (compact or expanded),
    /// omitting the trailing `action` segment only when the source round had none.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn canonical_yaml_with(
        &self,
        mode: &StandardMode,
        format: MatchFormat,
    ) -> Result<String, String> {
        let mut values = segment_values_with(mode, &self.game, format)?;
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
            .map(spelling::document)
            .collect::<Result<Vec<_>, _>>()
            .map(|segments| segments.join("---\n"))
    }
}

/// Extracts and migrates one playable round from a `match` stream into a
/// truncated active-pack `kind: match` document.
///
/// # Errors
///
/// Refuses non-match documents, Base64url `tech_loadout`, missing or terminal
/// target rounds, unmapped deleted entities, non-supply illegal actions, or
/// layouts that fail current-build compilation.
pub fn migrate_match_turn(
    mode: &StandardMode,
    bytes: &[u8],
    round: Option<i32>,
) -> Result<MigratedMatch, String> {
    migrate_match_turn_with_report(mode, bytes, round).map(|(migrated, _)| migrated)
}

/// Extracts and migrates one playable round from a `match` stream into a
/// truncated active-pack `kind: match` document together with a structured
/// [`MigrationReport`].
///
/// # Errors
///
/// Refuses non-match documents, Base64url `tech_loadout`, missing or terminal
/// target rounds, unmapped deleted entities, non-supply illegal actions, or
/// layouts that fail current-build compilation.
pub fn migrate_match_turn_with_report(
    mode: &StandardMode,
    bytes: &[u8],
    round: Option<i32>,
) -> Result<(MigratedMatch, MigrationReport), String> {
    let aliases = &mode.rules.aliases;
    let stream = segments(bytes)?.ok_or("expected a match document")?;
    let source_build = stream
        .header
        .get("build")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut collector = ReportCollector::default();
    let header = parse_migrated_header(&stream.header, mode, aliases, &mut collector)?;

    let target_round = select_target_round(&stream, round)?;
    if target_round == 0 {
        let migrated = migrate_opening_turn(&stream, header, mode, aliases, &mut collector)?;
        return Ok((
            migrated,
            collector.finish(&mode.rules, source_build, Some(0)),
        ));
    }

    let round_seg = stream
        .rounds
        .iter()
        .find(|entry| entry.round == target_round)
        .ok_or_else(|| format!("match holds no round {target_round}"))?;
    if is_terminal_state(&round_seg.state) {
        return Err(format!(
            "round {target_round} is terminal (a reactor core is <= 0) and cannot be migrated as a playable round"
        ));
    }

    let (mut turn, has_actions) =
        migrate_round_segment(round_seg, &header, mode, aliases, true, &mut collector)?;

    // Validate the resulting layout projection under current build rules.
    let layout = if has_actions {
        project::deployment(
            mode,
            &turn.state,
            &turn.actions,
            turn.round,
            header.map_id,
            header.seed,
        )?
        .layout
    } else {
        project::project(
            mode,
            &turn.state,
            &turn.state,
            turn.round,
            header.map_id,
            header.seed,
        )?
    };
    compile_layout_with(&mode.rules, layout)?;

    // Clear transient runtime-only opening choice/allowances before returning Match
    // (canonical_yaml writes State cleanly regardless, but keeping State tidy matches read()).
    turn.state.open_reinforcement();
    transition::open_allowances(mode, &mut turn.state.blue);
    transition::open_allowances(mode, &mut turn.state.red);

    let make_side = |side: MigratedHeaderSide, fallback: &str| MatchSide {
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
        game_build: mode.rules.build_or_empty().to_owned(),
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
    Ok((
        MigratedMatch { game, has_actions },
        collector.finish(&mode.rules, source_build, Some(target_round)),
    ))
}

fn migrate_opening_turn(
    stream: &Segments,
    header: MigratedHeader,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<MigratedMatch, String> {
    let opening_state_val = stream
        .opening_state
        .as_ref()
        .ok_or("match holds no round 0 opening state")?;
    let (blue_open, red_open) = parse_migrated_opening_state(
        opening_state_val,
        header.reinforce,
        mode,
        aliases,
        collector,
    )?;
    let has_actions = stream.opening.is_some();
    let (blue_choose, red_choose) = match stream.opening.as_ref() {
        Some(actions_val) => parse_migrated_opening_actions(
            actions_val,
            &blue_open.offers,
            &red_open.offers,
            mode,
            aliases,
            collector,
        )?,
        None => (None, None),
    };
    let make_side = |side: MigratedHeaderSide,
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
        game_build: mode.rules.build_or_empty().to_owned(),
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
    Ok(MigratedMatch { game, has_actions })
}

/// Read-only in-memory adaptation of every round of a historical `match` stream
/// into a [`Stated`] view for multi-round timeline playback.
///
/// # Errors
///
/// Refuses malformed matches, Base64url `tech_loadout`, unmapped deleted
/// entities, or non-supply illegal actions.
pub fn adapt_match_all_rounds(mode: &StandardMode, bytes: &[u8]) -> Result<Stated, String> {
    let aliases = &mode.rules.aliases;
    let stream = segments(bytes)?.ok_or("expected a match document")?;
    let mut collector = ReportCollector::default();
    let header = parse_migrated_header(&stream.header, mode, aliases, &mut collector)?;

    let has_opening = stream.opening_state.is_some();
    if !has_opening && stream.rounds.is_empty() {
        return Err("match states no round 0 opening state or captured state".into());
    }

    let (blue_open, red_open) = match stream.opening_state.as_ref() {
        Some(val) => {
            let (b, r) =
                parse_migrated_opening_state(val, header.reinforce, mode, aliases, &mut collector)?;
            (Some(b), Some(r))
        }
        None => (None, None),
    };
    let (opening_actions, blue_opening, red_opening) = adapt_opening_actions(
        stream.opening.as_ref(),
        blue_open.as_ref(),
        red_open.as_ref(),
        mode,
        aliases,
        &mut collector,
    )?;

    let ends_on_actions = stream
        .rounds
        .last()
        .is_some_and(|round| round.actions.is_some());

    let mut turns = Vec::with_capacity(stream.rounds.len());
    for round_seg in &stream.rounds {
        let (turn, _) =
            migrate_round_segment(round_seg, &header, mode, aliases, false, &mut collector)?;
        turns.push(turn);
    }

    let make_side = |head: MigratedHeaderSide,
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

    let result = stream
        .result
        .as_ref()
        .map(|raw| validate_raw_match_result(raw, header.max_round))
        .transpose()?;
    Ok(Stated {
        has_opening,
        build: mode.rules.build_or_empty().to_owned(),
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
        result,
    })
}

fn adapt_opening_actions(
    opening: Option<&Value>,
    blue_open: Option<&OpeningStateSideParsed>,
    red_open: Option<&OpeningStateSideParsed>,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(TurnActions, Option<StatedOpening>, Option<StatedOpening>), String> {
    let (Some(val), Some(bo), Some(ro)) = (opening, blue_open, red_open) else {
        return Ok((TurnActions::default(), None, None));
    };
    let (bc, rc) =
        parse_migrated_opening_actions(val, &bo.offers, &ro.offers, mode, aliases, collector)?;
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
    Ok((turn_actions, b_stated, r_stated))
}

// ============================================================================
// Match migration helpers
// ============================================================================

struct MigratedHeader {
    source: Source,
    reinforce: bool,
    max_round: i32,
    map_id: i32,
    seed: i32,
    blue: MigratedHeaderSide,
    red: MigratedHeaderSide,
}

struct MigratedHeaderSide {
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

fn select_target_round(stream: &Segments, requested: Option<i32>) -> Result<i32, String> {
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
                "round {target} is terminal (a reactor core is <= 0) and cannot be migrated"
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
    Err("match holds no non-terminal round to migrate".into())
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

fn parse_migrated_header(
    raw: &Value,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<MigratedHeader, String> {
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
        None => opening::max_round(mode, map_id)?,
    };
    if max_round < 1 {
        return Err(format!("match max_round must be >= 1, not {max_round}"));
    }
    let blue = parse_migrated_header_side(
        map.get("blue").ok_or("match header is missing `blue`")?,
        "blue",
        mode,
        aliases,
        collector,
    )?;
    let red = parse_migrated_header_side(
        map.get("red").ok_or("match header is missing `red`")?,
        "red",
        mode,
        aliases,
        collector,
    )?;
    Ok(MigratedHeader {
        source,
        reinforce,
        max_round,
        map_id,
        seed,
        blue,
        red,
    })
}

fn parse_migrated_header_side(
    raw: &Value,
    side_name: &str,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<MigratedHeaderSide, String> {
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
    let tech_loadout =
        parse_migrated_tech_loadout(raw_loadout, side_name, mode, aliases, collector)?;
    Ok(MigratedHeaderSide {
        name,
        elo_score,
        tech_loadout,
    })
}

fn parse_migrated_tech_loadout(
    raw: &Value,
    side_name: &str,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<BTreeMap<i32, Vec<i32>>, String> {
    match raw {
        Value::String(text) if text == "full" => Ok(mode.economy.unit_technologies()),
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
                collector.record_alias("units", unit_raw, mapped_unit);
                let seq = tech_val.as_sequence().ok_or_else(|| {
                    format!("{side_name}.tech_loadout.{unit_raw} must be a list of tech names")
                })?;
                let Some(unit_entry) = mode.rules.units.get(mapped_unit) else {
                    for item in seq {
                        if let Some(tech_raw) = item.as_str() {
                            collector.record_dropped_tech(side_name, mapped_unit, tech_raw);
                        }
                    }
                    continue;
                };
                let Some(unit_techs) = mode.rules.names.technologies.get(&unit_entry.id) else {
                    for item in seq {
                        if let Some(tech_raw) = item.as_str() {
                            collector.record_dropped_tech(side_name, mapped_unit, tech_raw);
                        }
                    }
                    continue;
                };
                let bucket = result.entry(unit_entry.id).or_default();
                for item in seq {
                    let tech_raw = item.as_str().ok_or_else(|| {
                        format!("{side_name}.tech_loadout.{unit_raw} entries must be strings")
                    })?;
                    let mapped_tech = aliases.technology(mapped_unit, tech_raw);
                    collector.record_alias("technologies", tech_raw, mapped_tech);
                    if let Some(tech_id) = unit_techs.id(mapped_tech) {
                        bucket.insert(tech_id);
                    } else {
                        collector.record_dropped_tech(side_name, mapped_unit, mapped_tech);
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

fn parse_migrated_opening_state(
    raw: &Value,
    reinforce: bool,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(OpeningStateSideParsed, OpeningStateSideParsed), String> {
    let map = raw
        .as_mapping()
        .ok_or("round 0 state segment must be a mapping")?;
    let mut opening = map.clone();
    let mut private = migrate_private(&mut opening, reinforce)?;
    // Opening membership is regenerated from the destination seed and catalog.
    if private.remove("pool").is_some_and(|v| !v.is_sequence()) || !private.is_empty() {
        return Err("round 0 only allows an expanded initial pool".into());
    }
    let blue = parse_migrated_opening_side(
        map.get("blue").ok_or("round 0 state is missing `blue`")?,
        "blue",
        mode,
        aliases,
        collector,
    )?;
    let red = parse_migrated_opening_side(
        map.get("red").ok_or("round 0 state is missing `red`")?,
        "red",
        mode,
        aliases,
        collector,
    )?;
    Ok((blue, red))
}

fn parse_migrated_opening_side(
    raw: &Value,
    side_name: &str,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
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
        let team_name = resolve_advance_team_alias(team_raw, aliases, mode, collector);
        let specialist_name = aliases.perk(specialist_raw);
        collector.record_alias("perks", specialist_raw, specialist_name);
        let team = mode.name_refs.teams.id(&team_name).ok_or_else(|| {
            format!("round 0 `{side_name}.offers[{idx}]`: unknown opening team {team_name:?}")
        })?;
        let specialist = mode
            .rules
            .names
            .perks
            .id(specialist_name)
            .ok_or_else(|| {
                format!(
                    "round 0 `{side_name}.offers[{idx}]`: unknown opening specialist perk {specialist_name:?}"
                )
            })?;
        let offer = OpeningOffer { team, specialist };
        // Ensure current mode knows both sides' core_modify.
        let _ = mode.name_refs.opening_core_modify(team, specialist)?;
        offers.push(offer);
    }
    let mut constructions_val = map
        .get("constructions")
        .cloned()
        .unwrap_or_else(|| Value::Sequence(Vec::new()));
    rewrite_constructions_seq(&mut constructions_val, aliases, collector);
    let constructions: Vec<StaticPlacement> = yaml_serde::from_value(constructions_val)
        .map_err(|error| format!("round 0 `{side_name}.constructions`: {error}"))?;
    Ok(OpeningStateSideParsed {
        reactor_core,
        seed,
        offers,
        constructions,
    })
}

fn parse_migrated_opening_actions(
    raw: &Value,
    blue_offers: &[OpeningOffer],
    red_offers: &[OpeningOffer],
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(Option<i32>, Option<i32>), String> {
    let mut actions_val = raw.clone();
    rewrite_action_segment(&mut actions_val, 0, mode, aliases, collector);
    let actions: TurnActions = mode
        .scope(|| payload(actions_val))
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

fn migrate_round_segment(
    round_seg: &RoundSegments,
    header: &MigratedHeader,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    normalize_actions: bool,
    collector: &mut ReportCollector,
) -> Result<(Turn, bool), String> {
    let round = round_seg.round;
    let mut state_val = round_seg.state.clone();
    let projected_pool = rewrite_round_state_segment(
        &mut state_val,
        round,
        header.seed,
        header.reinforce,
        mode,
        aliases,
        collector,
    )?;
    let mut state: State = read_round_state(mode, state_val, header.seed, header.reinforce)
        .map_err(|error| format!("round {round} state is not readable: {error}"))?;
    if let Some(delta) = projected_pool {
        state.reinforce_pool = delta;
    }
    if !header.reinforce && (state.reinforce_offers.is_some() || !state.reinforce_pool.is_empty()) {
        return Err(format!(
            "round {round} states reinforcements while they are disabled"
        ));
    }
    let map = mode.resolve_1v1_map(Some(header.map_id))?;
    state
        .check_towers_for_bound_map(Some(&map), true)
        .map_err(|error| format!("round {round}: {error}"))?;
    check_side_board(mode, &state.blue, true)
        .map_err(|error| format!("round {round} blue: {error}"))?;
    check_side_board(mode, &state.red, true)
        .map_err(|error| format!("round {round} red: {error}"))?;
    transition::open_allowances(mode, &mut state.blue);
    transition::open_allowances(mode, &mut state.red);

    let has_actions = round_seg.actions.is_some();
    let mut actions = match round_seg.actions.as_ref() {
        Some(raw_actions) => {
            let mut rewritten = raw_actions.clone();
            rewrite_action_segment(&mut rewritten, round, mode, aliases, collector);
            mode.scope(|| payload(rewritten))
                .map_err(|error| format!("round {round} actions are not readable: {error}"))?
        }
        None => TurnActions::default(),
    };

    let offers = state.reinforce_offers.clone();
    let conceded =
        actions.blue.contains(&Action::Concede) || actions.red.contains(&Action::Concede);
    let actions_finished =
        has_actions && (!actions.blue.is_empty() || !actions.red.is_empty() || conceded);

    let action_ctx = has_actions.then_some(RoundActionCtx {
        offers: offers.as_ref(),
        finished: actions_finished,
        conceded,
        map_id: header.map_id,
        normalize: normalize_actions,
    });

    let blue_deficit = validate_and_top_up_side(
        mode,
        &map,
        round,
        false,
        "blue",
        &header.blue.tech_loadout,
        &mut state.blue,
        &mut actions.blue,
        action_ctx,
    )?;
    let red_deficit = validate_and_top_up_side(
        mode,
        &map,
        round,
        true,
        "red",
        &header.red.tech_loadout,
        &mut state.red,
        &mut actions.red,
        action_ctx,
    )?;
    collector.supply_top_up.blue = blue_deficit;
    collector.supply_top_up.red = red_deficit;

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
    map_id: i32,
    normalize: bool,
}

#[allow(clippy::too_many_arguments)]
fn validate_and_top_up_side(
    mode: &StandardMode,
    map: &Standard1v1Map,
    round: i32,
    red: bool,
    side_name: &str,
    loadout: &BTreeMap<i32, Vec<i32>>,
    opened: &mut SideState,
    side_actions: &mut Vec<Action>,
    ctx: Option<RoundActionCtx<'_>>,
) -> Result<i32, String> {
    let mut techs = opened.techs.clone();
    for &tech in &techs {
        validate_technology(mode, loadout, tech, &techs)
            .map_err(|error| format!("round {round} {side_name}: {error}"))?;
    }
    let Some(ctx) = ctx else {
        return Ok(0);
    };
    let mut cur = opened.clone();
    if ctx.offers.is_some() && cur.reinforce_choice.is_none() {
        cur.reinforce_choice = Some(Offers::UNANSWERED);
    }
    transition::open_allowances(mode, &mut cur);
    let mut placement = landing::placement_on_map(&mode.rules, map.clone(), red);
    let mut total_deficit = 0i32;

    for (idx, action) in side_actions.iter().enumerate() {
        if let Action::UpgradeTechnology { tech, .. } = action {
            techs.push(*tech);
            validate_technology(mode, loadout, *tech, &techs)
                .map_err(|error| format!("round {round} {side_name} action[{idx}]: {error}"))?;
        }
        let (next, deficit) = transition::step_placing_with_supply_top_up_on_map(
            mode,
            map,
            red,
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
        transition::check_reinforcement_finished(cur.reinforce_choice, ctx.conceded)
            .map_err(|error| format!("round {round} {side_name}: {error}"))?;
    }
    if total_deficit > 0 {
        opened.supply = opened
            .supply
            .checked_add(total_deficit)
            .ok_or_else(|| format!("round {round} {side_name}: supply overflow"))?;
    }
    if ctx.normalize {
        *side_actions = normalize::normalize_turn_side(
            mode,
            Some(ctx.map_id),
            round,
            opened,
            side_actions,
            ctx.offers,
            red,
        )?;
    }
    Ok(total_deficit)
}

fn validate_technology(
    mode: &StandardMode,
    loadout: &BTreeMap<i32, Vec<i32>>,
    tech: i32,
    held: &[i32],
) -> Result<(), String> {
    let unit = mode
        .economy
        .technology_owner(tech)
        .ok_or("unknown research technology")?;
    if !loadout.get(&unit).is_some_and(|row| row.contains(&tech)) {
        return Err(format!("technology {tech} is outside its unit loadout"));
    }
    if held
        .iter()
        .filter(|id| mode.economy.technology_owner(**id) == Some(unit))
        .count()
        > mode.research_limit(unit)
    {
        return Err(format!("unit {unit} exceeds its technology research limit"));
    }
    Ok(())
}

// ============================================================================
// Raw YAML value rewriting (entity-name translation vs field-shape migration)
// ============================================================================

enum ResolvedOfficerEntity {
    Perk(String),
    Variant {
        unit: String,
        variant: String,
        full_ref: String,
    },
    Unknown(String),
}

/// Pure entity-name translation for a perk or unit-variant reference
/// (`<perk>` or `<unit>.<variant>`), separated from structural
/// field-position changes (`officers` -> `perks` / `variants`).
fn resolve_perk_or_variant_entity(
    raw: &str,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> ResolvedOfficerEntity {
    let mapped = aliases.perk(raw);
    if mapped != raw {
        collector.record_alias("perks", raw, mapped);
    }

    if let Some((unit_raw, var_raw)) = mechcore_modpack::pack_rules::parse_variant_ref(mapped) {
        let mapped_unit = aliases.unit(unit_raw);
        if mapped_unit != unit_raw {
            collector.record_alias("units", unit_raw, mapped_unit);
        }
        let mapped_var = aliases.variant(mapped_unit, var_raw);
        if mapped_var != var_raw {
            collector.record_alias("variants", var_raw, mapped_var);
        }
        let full_ref = mechcore_modpack::pack_rules::format_variant_ref(mapped_unit, mapped_var);
        if let Some((unit_key, variant_key, _)) = rules.rules.variant_by_ref(&full_ref) {
            return ResolvedOfficerEntity::Variant {
                unit: unit_key.to_owned(),
                variant: variant_key.to_owned(),
                full_ref,
            };
        }
        return ResolvedOfficerEntity::Unknown(full_ref);
    }

    if rules.rules.perks.contains_key(mapped) {
        return ResolvedOfficerEntity::Perk(mapped.to_owned());
    }
    ResolvedOfficerEntity::Unknown(mapped.to_owned())
}

fn map_ordinary_card_name(
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    name: &str,
    collector: &mut ReportCollector,
) -> String {
    match resolve_perk_or_variant_entity(name, rules, aliases, collector) {
        ResolvedOfficerEntity::Perk(mapped) => return mapped,
        ResolvedOfficerEntity::Variant { full_ref, .. } => return full_ref,
        ResolvedOfficerEntity::Unknown(_) => {}
    }
    let mapped_eq = aliases.equipment(name);
    if mapped_eq != name {
        collector.record_alias("equipments", name, mapped_eq);
        return mapped_eq.to_owned();
    }
    let mapped_skill = aliases.commander_skill(name);
    if mapped_skill != name {
        collector.record_alias("commander_skills", name, mapped_skill);
        return mapped_skill.to_owned();
    }
    name.to_owned()
}
// Normalize historical names only at the explicit migration boundary.
fn migrate_private(root: &mut Mapping, enabled: bool) -> Result<Mapping, String> {
    let mut shared = match root.remove("mode_state") {
        None => Mapping::new(),
        Some(Value::Mapping(m)) => m,
        _ => return Err("mode_state must be a mapping".into()),
    };
    let mut private = match shared.remove("reinforce") {
        None => Mapping::new(),
        Some(Value::Mapping(m)) if enabled => m,
        _ => return Err("invalid or disabled mode_state.reinforce".into()),
    };
    if !shared.is_empty() {
        return Err("unknown field in mode_state".into());
    }
    for (old, new) in [("reinforce_pool", "pool"), ("reinforce_offers", "offers")] {
        if let Some(value) = root.remove(old) {
            if !enabled {
                return Err(format!("{old} while reinforcements are disabled"));
            }
            if private.insert(new.into(), value).is_some() {
                return Err(format!("duplicate mode_state.reinforce.{new}"));
            }
        }
    }
    Ok(private)
}

fn rewrite_round_state_segment(
    state_val: &mut Value,
    round: i32,
    seed: i32,
    reinforce: bool,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<Option<PoolDelta>, String> {
    let Some(root) = state_val.as_mapping_mut() else {
        return Ok(None);
    };

    let mut private = migrate_private(root, reinforce)?;
    let projected_pool = if reinforce {
        match private.remove("pool") {
            Some(pool_val) => Some(project_raw_reinforce_pool(
                &pool_val, seed, mode, aliases, collector,
            )?),
            None => None,
        }
    } else {
        None
    };

    // Rewrite reinforce_offers names, types (`officer` -> `perk`/`variant`), & prices.
    if let Some(offers) = private.get_mut("offers").and_then(Value::as_sequence_mut) {
        for (idx, offer) in offers.iter_mut().enumerate() {
            if let Some(offer_map) = offer.as_mapping_mut() {
                rewrite_offer_entry(
                    &format!("round {round} mode_state.reinforce.offers[{idx}]"),
                    offer_map,
                    round,
                    mode,
                    aliases,
                    collector,
                )?;
            }
        }
    }
    if !private.is_empty() {
        let mut shared = Mapping::new();
        shared.insert("reinforce".into(), Value::Mapping(private));
        root.insert("mode_state".into(), Value::Mapping(shared));
    }
    for side in ["blue", "red"] {
        if let Some(side_map) = root.get_mut(side).and_then(Value::as_mapping_mut) {
            rewrite_state_side(
                &format!("round {round} {side}"),
                side_map,
                &mode.rules,
                aliases,
                collector,
            )?;
        }
    }

    Ok(projected_pool)
}

fn project_raw_reinforce_pool(
    raw: &Value,
    seed: i32,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<PoolDelta, String> {
    let mut resolve_ids = |seq: &[Value]| -> Result<Vec<i32>, String> {
        let mut ids = Vec::with_capacity(seq.len());
        for item in seq {
            let name = item
                .as_str()
                .ok_or("reinforce_pool card entry must be a string")?;
            let mapped = map_ordinary_card_name(&mode.rules, aliases, name, collector);
            if let Some(id) = ordinary_card_id(&mode.rules, &mapped) {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    match raw {
        Value::Sequence(seq) => {
            let members = resolve_ids(seq)?;
            reinforcement::project_pool_members(mode, seed, &members)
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
            reinforcement::project_pool_delta(mode, seed, &removed, &added)
        }
        _ => Err("reinforce_pool must be a {removed, added} mapping or card list".into()),
    }
}

fn ordinary_card_id(rules: &CompiledRules, name: &str) -> Option<i32> {
    rules
        .names
        .officers
        .id(name)
        .or_else(|| rules.names.commander_skills.id(name))
        .or_else(|| rules.names.equipment.id(name))
}

fn rewrite_offer_entry(
    path: &str,
    offer: &mut Mapping,
    round: i32,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let kind = offer.get("type").and_then(Value::as_str).map(str::to_owned);
    match kind.as_deref() {
        Some("officer" | "perk" | "variant") => rewrite_officer_like_offer(
            path,
            kind.as_deref().unwrap_or(""),
            offer,
            mode,
            aliases,
            collector,
        )?,
        Some("equipment") => {
            rewrite_string_field(
                offer,
                "name",
                "equipments",
                aliases,
                AliasesCatalog::equipment,
                collector,
            );
            refresh_offer_cost(offer, mode, |name| mode.rules.names.equipment.id(name));
        }
        Some("commander_skill") => {
            rewrite_string_field(
                offer,
                "name",
                "commander_skills",
                aliases,
                AliasesCatalog::commander_skill,
                collector,
            );
            refresh_offer_cost(offer, mode, |name| {
                mode.rules.names.commander_skills.id(name)
            });
        }
        Some("unit") => {
            rewrite_string_field(
                offer,
                "unit",
                "units",
                aliases,
                AliasesCatalog::unit,
                collector,
            );
            if let Some(mapped_unit) = offer.get("unit").and_then(Value::as_str).map(str::to_owned)
                && let Some(squads) = offer.get("squads").and_then(Value::as_i64)
                && let Some(level) = offer.get("level").and_then(Value::as_i64)
            {
                let canonical_name = format!("{mapped_unit}_{squads}x_lv{level}");
                collector.check_retired_unit_card(mode, &canonical_name, round);
                offer.insert(
                    Value::String("name".into()),
                    Value::String(canonical_name.clone()),
                );
                if let Some(&id) = mode.name_refs.unit_card_ids.get(&(canonical_name, round))
                    && let Some(cost) = mode.economy.card(id)
                {
                    offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn refresh_offer_cost(
    offer: &mut Mapping,
    mode: &StandardMode,
    lookup_id: impl FnOnce(&str) -> Option<i32>,
) {
    if let Some(name) = offer.get("name").and_then(Value::as_str)
        && let Some(id) = lookup_id(name)
        && let Some(cost) = mode.economy.card(id)
    {
        offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
    }
}

fn rewrite_officer_like_offer(
    path: &str,
    kind: &str,
    offer: &mut Mapping,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let raw_name = offer
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{path}: {kind} offer is missing `name`"))?
        .to_owned();
    match (
        kind,
        resolve_perk_or_variant_entity(&raw_name, &mode.rules, aliases, collector),
    ) {
        ("officer" | "perk", ResolvedOfficerEntity::Perk(slug)) => {
            offer.insert(Value::String("type".into()), Value::String("perk".into()));
            offer.insert(Value::String("name".into()), Value::String(slug));
            refresh_offer_cost(offer, mode, |name| mode.rules.names.perks.id(name));
            Ok(())
        }
        ("officer" | "variant", ResolvedOfficerEntity::Variant { full_ref, .. }) => {
            offer.insert(
                Value::String("type".into()),
                Value::String("variant".into()),
            );
            offer.insert(Value::String("name".into()), Value::String(full_ref));
            refresh_offer_cost(offer, mode, |name| mode.rules.names.officers.id(name));
            Ok(())
        }
        ("perk", ResolvedOfficerEntity::Variant { full_ref, .. }) => Err(format!(
            "{path}: perk offer names unit variant {full_ref:?}; expected type `variant`"
        )),
        ("variant", ResolvedOfficerEntity::Perk(slug)) => Err(format!(
            "{path}: variant offer names global perk {slug:?}; expected type `perk`"
        )),
        (_, ResolvedOfficerEntity::Unknown(name)) => Err(format!(
            "{path}: cannot migrate unknown or retired {kind} offer {name:?}"
        )),
        _ => unreachable!("caller restricts kind to officer, perk, or variant"),
    }
}

fn rewrite_state_side(
    path: &str,
    side: &mut Mapping,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    rewrite_string_seq(
        side,
        "unlocked_units",
        "units",
        aliases,
        AliasesCatalog::unit,
        collector,
    );
    rewrite_string_seq(
        side,
        "blueprints",
        "blueprints",
        aliases,
        AliasesCatalog::blueprint,
        collector,
    );
    rewrite_string_seq(
        side,
        "energy_tower_skills",
        "energy_tower_skills",
        aliases,
        AliasesCatalog::energy_tower_skill,
        collector,
    );
    rewrite_string_seq(
        side,
        "equipments",
        "equipments",
        aliases,
        AliasesCatalog::equipment,
        collector,
    );
    migrate_side_perks_and_variants(path, side, rules, aliases, collector)?;
    rewrite_techs_map(side, aliases, collector);
    if let Some(skills) = side
        .get_mut("battle_skills")
        .and_then(Value::as_sequence_mut)
    {
        for skill in skills {
            if let Some(skill_map) = skill.as_mapping_mut() {
                rewrite_string_field(
                    skill_map,
                    "name",
                    "commander_skills",
                    aliases,
                    AliasesCatalog::commander_skill,
                    collector,
                );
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
                rewrite_unit_entry(unit_map, rules, aliases, collector);
            }
        }
    }
    if let Some(constructions) = side.get_mut("constructions") {
        rewrite_constructions_seq(constructions, aliases, collector);
    }
    if let Some(contraptions) = side.get_mut("contraptions") {
        rewrite_contraptions_seq(contraptions, aliases, collector);
    }
    Ok(())
}

/// Migrates a side's legacy `officers` list into `perks` + `variants`, or
/// alias-rewrites modern `perks` + `variants`, refusing conflicts and
/// unmappable identities with concrete field paths.
fn migrate_side_perks_and_variants(
    path: &str,
    side: &mut Mapping,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let has_legacy = side.contains_key("officers");
    let has_new = side.contains_key("perks") || side.contains_key("variants");
    if has_legacy && has_new {
        return Err(format!(
            "{path}: conflicting legacy `officers` field alongside `perks`/`variants`"
        ));
    }
    if let Some(raw_officers) = side.remove("officers") {
        return split_legacy_officers_into_side(
            path,
            side,
            raw_officers,
            rules,
            aliases,
            collector,
        );
    }
    if let Some(raw_perks) = side.get_mut("perks") {
        rewrite_side_perks(path, raw_perks, rules, aliases, collector)?;
    }
    if let Some(raw_variants) = side.get_mut("variants") {
        rewrite_side_variants(path, raw_variants, aliases, collector)?;
    }
    Ok(())
}

fn split_legacy_officers_into_side(
    path: &str,
    side: &mut Mapping,
    raw_officers: Value,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let Value::Sequence(items) = raw_officers else {
        return Err(format!("{path}.officers must be a sequence"));
    };
    let mut perks = Vec::new();
    let mut variants = Mapping::new();
    for (idx, item) in items.into_iter().enumerate() {
        let Some(raw) = item.as_str() else {
            return Err(format!("{path}.officers[{idx}] must be a string"));
        };
        match resolve_perk_or_variant_entity(raw, rules, aliases, collector) {
            ResolvedOfficerEntity::Perk(slug) => perks.push(Value::String(slug)),
            ResolvedOfficerEntity::Variant {
                unit,
                variant,
                full_ref,
            } => {
                let list = variants
                    .entry(Value::String(unit))
                    .or_insert_with(|| Value::Sequence(Vec::new()));
                let seq = list.as_sequence_mut().expect("inserted sequence");
                let val = Value::String(variant);
                if seq.contains(&val) {
                    return Err(format!(
                        "{path}.officers[{idx}]: duplicate unit variant {full_ref:?}"
                    ));
                }
                seq.push(val);
            }
            ResolvedOfficerEntity::Unknown(name) => {
                return Err(format!(
                    "{path}.officers[{idx}]: cannot migrate unknown or retired officer {name:?}"
                ));
            }
        }
    }
    if !perks.is_empty() {
        side.insert(Value::String("perks".into()), Value::Sequence(perks));
    }
    if !variants.is_empty() {
        side.insert(Value::String("variants".into()), Value::Mapping(variants));
    }
    Ok(())
}

fn rewrite_side_perks(
    path: &str,
    raw_perks: &mut Value,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let Some(seq) = raw_perks.as_sequence_mut() else {
        return Err(format!("{path}.perks must be a sequence"));
    };
    for (idx, item) in seq.iter_mut().enumerate() {
        let Some(raw) = item.as_str() else {
            return Err(format!("{path}.perks[{idx}] must be a string"));
        };
        match resolve_perk_or_variant_entity(raw, rules, aliases, collector) {
            ResolvedOfficerEntity::Perk(slug) => *item = Value::String(slug),
            ResolvedOfficerEntity::Variant { full_ref, .. } => {
                return Err(format!(
                    "{path}.perks[{idx}]: {full_ref:?} is a unit variant; declare it under `variants`"
                ));
            }
            ResolvedOfficerEntity::Unknown(name) => {
                return Err(format!(
                    "{path}.perks[{idx}]: cannot migrate unknown perk {name:?}"
                ));
            }
        }
    }
    Ok(())
}

fn rewrite_side_variants(
    path: &str,
    raw_variants: &mut Value,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(), String> {
    let Some(map) = raw_variants.as_mapping_mut() else {
        return Err(format!(
            "{path}.variants must be a {{unit: [variant, ...]}} mapping"
        ));
    };
    let old = std::mem::take(map);
    for (unit_key, var_val) in old {
        let Some(unit_raw) = unit_key.as_str() else {
            map.insert(unit_key, var_val);
            continue;
        };
        let mapped_unit = aliases.unit(unit_raw).to_owned();
        collector.record_alias("units", unit_raw, &mapped_unit);
        let Value::Sequence(items) = var_val else {
            return Err(format!("{path}.variants.{mapped_unit} must be a sequence"));
        };
        let mut next_vars = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            let Value::String(text) = item else {
                return Err(format!(
                    "{path}.variants.{mapped_unit}[{idx}] must be a string"
                ));
            };
            let mapped = aliases.variant(&mapped_unit, &text).to_owned();
            collector.record_alias("variants", &text, &mapped);
            let val = Value::String(mapped.clone());
            if next_vars.contains(&val) {
                return Err(format!(
                    "{path}.variants.{mapped_unit}[{idx}]: duplicate variant {mapped:?}"
                ));
            }
            next_vars.push(val);
        }
        let key = Value::String(mapped_unit.clone());
        if let Some(Value::Sequence(existing)) = map.get_mut(&key) {
            for val in next_vars {
                if existing.contains(&val) {
                    return Err(format!(
                        "{path}.variants.{mapped_unit}: duplicate variant {:?} after alias resolution",
                        val.as_str().unwrap_or("?")
                    ));
                }
                existing.push(val);
            }
        } else {
            map.insert(key, Value::Sequence(next_vars));
        }
    }
    Ok(())
}

fn rewrite_action_segment(
    actions_val: &mut Value,
    round: i32,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let Some(root) = actions_val.as_mapping_mut() else {
        return;
    };
    for side in ["blue", "red"] {
        let Some(actions) = root.get_mut(side).and_then(Value::as_sequence_mut) else {
            continue;
        };
        for action in actions {
            if let Some(map) = action.as_mapping_mut() {
                rewrite_action_entry(map, round, mode, aliases, collector);
            }
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "dispatches alias rewrites across all action variants"
)]
fn rewrite_action_entry(
    map: &mut Mapping,
    round: i32,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let action_type = map.get("type").and_then(Value::as_str).map(str::to_owned);
    match action_type.as_deref() {
        Some("choose_reinforce_item") => {
            rewrite_reinforce_action(map, round, mode, aliases, collector);
        }
        Some("choose_advance_team") => {
            if let Some(Value::String(name)) = map.get_mut("name") {
                *name = resolve_advance_team_alias(name, aliases, mode, collector);
            }
            rewrite_string_field(
                map,
                "specialist",
                "perks",
                aliases,
                AliasesCatalog::perk,
                collector,
            );
        }
        Some("buy_unit" | "unlock_unit") => {
            rewrite_string_field(
                map,
                "name",
                "units",
                aliases,
                AliasesCatalog::unit,
                collector,
            );
        }
        Some("upgrade_technology") => {
            rewrite_string_field(
                map,
                "unit",
                "units",
                aliases,
                AliasesCatalog::unit,
                collector,
            );
            if let Some(mapped_unit) = map.get("unit").and_then(Value::as_str).map(str::to_owned)
                && let Some(Value::String(current)) = map.get_mut("tech")
            {
                let updated = aliases.technology(&mapped_unit, current);
                if updated != current.as_str() {
                    collector.record_alias("technologies", current, updated);
                    *current = updated.to_owned();
                }
            }
        }
        Some("active_blueprint") => {
            rewrite_string_field(
                map,
                "name",
                "blueprints",
                aliases,
                AliasesCatalog::blueprint,
                collector,
            );
        }
        Some("active_energy_tower_skill") => {
            rewrite_string_field(
                map,
                "name",
                "energy_tower_skills",
                aliases,
                AliasesCatalog::energy_tower_skill,
                collector,
            );
        }
        Some("use_equipment") => {
            rewrite_string_field(
                map,
                "name",
                "equipments",
                aliases,
                AliasesCatalog::equipment,
                collector,
            );
        }
        Some("release_commander_skill") => {
            rewrite_string_field(
                map,
                "name",
                "commander_skills",
                aliases,
                AliasesCatalog::commander_skill,
                collector,
            );
        }
        Some("release_contraption") => {
            rewrite_string_field(
                map,
                "name",
                "contraptions",
                aliases,
                AliasesCatalog::contraption,
                collector,
            );
        }
        _ => {}
    }
}

fn rewrite_reinforce_action(
    map: &mut Mapping,
    round: i32,
    mode: &StandardMode,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let Some(Value::String(name)) = map.get_mut("name") else {
        return;
    };
    if name.starts_with("refund_") {
        return;
    }
    if is_unit_card(name) {
        *name = rewrite_unit_card_name(name, aliases, collector);
        collector.check_retired_unit_card(mode, name, round);
    } else {
        let updated = map_ordinary_card_name(&mode.rules, aliases, name, collector);
        if updated != *name {
            *name = updated;
        }
    }
}

fn rewrite_unit_entry(
    unit_map: &mut Mapping,
    rules: &CompiledRules,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    rewrite_string_field(
        unit_map,
        "name",
        "units",
        aliases,
        AliasesCatalog::unit,
        collector,
    );
    rewrite_string_seq(
        unit_map,
        "equipments",
        "equipments",
        aliases,
        AliasesCatalog::equipment,
        collector,
    );
    if let Some(mapped_unit) = unit_map
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        refresh_unit_exp(unit_map, rules, &mapped_unit);
    }
}

fn refresh_unit_exp(unit_map: &mut Mapping, rules: &CompiledRules, mapped_unit: &str) {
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
    match rules.experience_full(mapped_unit, level) {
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

fn rewrite_unit_card_name(
    name: &str,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> String {
    if let Some((front, level)) = name.rsplit_once("_lv")
        && let Some((unit, squads)) = front.rsplit_once('_')
    {
        let mapped_unit = aliases.unit(unit);
        if mapped_unit != unit {
            collector.record_alias("units", unit, mapped_unit);
            return format!("{mapped_unit}_{squads}_lv{level}");
        }
    }
    name.to_owned()
}

fn resolve_advance_team_alias(
    name: &str,
    aliases: &AliasesCatalog,
    mode: &StandardMode,
    collector: &mut ReportCollector,
) -> String {
    let direct = aliases.advance_team(name);
    if direct != name {
        collector.record_alias("advance_teams", name, direct);
        return direct.to_owned();
    }
    if mode.name_refs.teams.id(direct).is_some() {
        return direct.to_owned();
    }
    if let Some((a, b)) = name.split_once('-') {
        let mapped_a = aliases.unit(a);
        let mapped_b = aliases.unit(b);
        let candidate = format!("{mapped_a}-{mapped_b}");
        if mode.name_refs.teams.id(&candidate).is_some() {
            collector.record_alias("units", a, mapped_a);
            collector.record_alias("units", b, mapped_b);
            return candidate;
        }
    }
    name.to_owned()
}

fn rewrite_constructions_seq(
    val: &mut Value,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    if let Some(seq) = val.as_sequence_mut() {
        for item in seq {
            if let Some(map) = item.as_mapping_mut() {
                rewrite_string_field(
                    map,
                    "name",
                    "constructions",
                    aliases,
                    AliasesCatalog::construction,
                    collector,
                );
            }
        }
    }
}

fn rewrite_contraptions_seq(
    val: &mut Value,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    if let Some(seq) = val.as_sequence_mut() {
        for item in seq {
            if let Some(map) = item.as_mapping_mut() {
                rewrite_string_field(
                    map,
                    "name",
                    "contraptions",
                    aliases,
                    AliasesCatalog::contraption,
                    collector,
                );
            }
        }
    }
}

fn rewrite_techs_map(
    side: &mut Mapping,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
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
        collector.record_alias("units", unit_raw, &mapped_unit);
        let mut next_techs = match tech_val {
            Value::Sequence(items) => items
                .into_iter()
                .map(|item| match item {
                    Value::String(text) => {
                        let mapped = aliases.technology(&mapped_unit, &text).to_owned();
                        collector.record_alias("technologies", &text, &mapped);
                        Value::String(mapped)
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

fn rewrite_string_field(
    map: &mut Mapping,
    key: &str,
    namespace: &str,
    aliases: &AliasesCatalog,
    rename: for<'a> fn(&'a AliasesCatalog, &'a str) -> &'a str,
    collector: &mut ReportCollector,
) {
    if let Some(Value::String(current)) = map.get_mut(key) {
        let updated = rename(aliases, current);
        if updated != current.as_str() {
            collector.record_alias(namespace, current, updated);
            *current = updated.to_owned();
        }
    }
}

fn rewrite_string_seq(
    map: &mut Mapping,
    key: &str,
    namespace: &str,
    aliases: &AliasesCatalog,
    rename: for<'a> fn(&'a AliasesCatalog, &'a str) -> &'a str,
    collector: &mut ReportCollector,
) {
    if let Some(Value::Sequence(seq)) = map.get_mut(key) {
        for item in seq {
            if let Value::String(text) = item {
                let updated = rename(aliases, text);
                if updated != text.as_str() {
                    collector.record_alias(namespace, text, updated);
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
    fn migrate_match_tops_up_supply_skips_terminal_round_and_populates_report() {
        let mode = StandardMode::test_mechabellum();
        let actions = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}\n- {type: use_equipment, name: small_amplifying_core, index: 0}";
        let doc = old_match_stream(50, actions, true);
        let (migrated, report) =
            migrate_match_turn_with_report(mode, doc.as_bytes(), None).unwrap();
        assert!(migrated.has_actions);
        assert_eq!(migrated.game.game_build, mode.rules.build_or_empty());
        assert_eq!(migrated.game.source, Source::Game);
        assert_eq!(migrated.game.turns.len(), 1);
        assert_eq!(migrated.game.turns[0].round, 1);
        assert_eq!(migrated.game.turns[0].state.blue.supply, 100);
        assert!(matches!(
            migrated.game.turns[0].actions.blue.as_slice(),
            [
                Action::BuyUnit {
                    position: Some(mechcore_document::Position { x: -65, y: -120 }),
                    ..
                },
                Action::UseEquipment { index: 0, .. }
            ]
        ));

        assert_eq!(report.source_build.as_deref(), Some(OLD_BUILD));
        assert_eq!(report.target_build, mode.rules.build_or_empty());
        assert_eq!(report.round, Some(1));
        assert_eq!(report.supply_top_up, SupplyTopUp { blue: 50, red: 0 });
        assert_eq!(
            report.dropped_techs,
            vec![DroppedTech {
                side: "blue".into(),
                unit: "fang".into(),
                tech: "removed_fake_tech".into(),
            }]
        );
        assert!(report.aliases_applied.contains(&AppliedAlias {
            namespace: "equipments".into(),
            from: "small_amplifying_core".into(),
            to: "basic_amplifying_core".into(),
        }));
        assert!(report.aliases_applied.contains(&AppliedAlias {
            namespace: "perks".into(),
            from: "secondary_equipment_expert".into(),
            to: "basic_equipment_specialist".into(),
        }));

        let yaml = migrated
            .canonical_yaml_with(mode, MatchFormat::Compact)
            .unwrap();
        let reread = mode.parse_match_yaml(yaml.as_bytes()).unwrap().unwrap();
        assert_eq!(reread.turns.len(), 1);
        assert_eq!(reread.source, Source::Game);
        assert_eq!(reread.turns[0].state.blue.supply, 100);
    }

    #[test]
    fn migrate_match_refuses_non_supply_illegal_action_and_terminal_round() {
        let mode = StandardMode::test_mechabellum();
        let too_many_buys = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}\n- {type: buy_unit, name: fang, position: {x: -125, y: -120}}\n- {type: buy_unit, name: fang, position: {x: 65, y: -120}}";
        let doc = old_match_stream(500, too_many_buys, true);
        let err = migrate_match_turn(mode, doc.as_bytes(), Some(1)).unwrap_err();
        assert!(err.contains("allowance"), "unexpected error: {err}");

        let doc_ok = old_match_stream(200, "[]", true);
        let term_err = migrate_match_turn(mode, doc_ok.as_bytes(), Some(2)).unwrap_err();
        assert!(
            term_err.contains("terminal"),
            "unexpected error: {term_err}"
        );
    }

    #[test]
    fn migrate_match_refuses_base64_tech_loadout() {
        let mode = StandardMode::test_mechabellum();
        let doc = old_match_stream(200, "[]", false)
            .replace("tech_loadout: full", "tech_loadout: AAAAAAAAAAAAAAAAAAAA");
        let err = migrate_match_turn(mode, doc.as_bytes(), Some(1)).unwrap_err();
        assert!(err.contains("tech_loadout"), "unexpected error: {err}");
    }

    #[test]
    fn migrate_match_honors_and_reports_retired_unit_reinforcement_card() {
        let mode = StandardMode::test_mechabellum();
        let (unit_name, level, squads) = mode
            .name_refs
            .offer_cards
            .iter()
            .find_map(|(&id, entry)| {
                if !mode.is_retired_unit_card(id) {
                    return None;
                }
                let reinf = mode.economy.unit_reinforcement(id)?;
                if reinf.from_round != 4 {
                    return None;
                }
                match entry {
                    mechcore_document::OfferCardRef::Unit {
                        unit,
                        level,
                        squads,
                        ..
                    } => Some((unit.as_str(), *level, *squads)),
                    _ => None,
                }
            })
            .expect("mode holds a retired round 4 unit card");
        let card_name = format!("{unit_name}_{squads}x_lv{level}");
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
- {{type: unit, name: {card_name}, unit: {unit_name}, level: {level}, squads: {squads}, cost: 999}}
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
"
        );
        let (migrated, report) =
            migrate_match_turn_with_report(mode, doc.as_bytes(), Some(4)).unwrap();
        assert_eq!(report.retired_entities, vec![card_name.clone()]);
        let yaml = migrated
            .canonical_yaml_with(mode, MatchFormat::Compact)
            .unwrap();
        assert!(yaml.contains(&card_name));
        let reread = mode.parse_match_yaml(yaml.as_bytes()).unwrap().unwrap();
        assert_eq!(reread.turns[0].round, 4);
    }

    #[test]
    fn adapt_match_all_rounds_adapts_every_round_in_memory() {
        let mode = StandardMode::test_mechabellum();
        let actions = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}";
        let doc = old_match_stream(50, actions, true);
        let stated = adapt_match_all_rounds(mode, doc.as_bytes()).unwrap();
        assert_eq!(stated.build, mode.rules.build_or_empty());
        assert_eq!(stated.turns.len(), 2);
        assert_eq!(stated.turns[0].state.blue.supply, 100);
        assert!(stated.result.is_some());
    }
}
