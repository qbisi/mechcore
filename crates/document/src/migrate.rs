//! Pure static cross-version document migration and old-build playback adaptation.
//!
//! `docs/spec/mechcore/migrate.md` defines the contract:
//! - [`migrate_layout`] / [`migrate_layout_with_report`] and
//!   [`migrate_match_turn`] / [`migrate_match_turn_with_report`] perform pure
//!   static migration of `layout` and `match` documents to the active
//!   the active pack's build without running combat simulation, applying
//!   `compat/aliases.yaml`, honoring retired reinforcement cards, projecting
//!   `reinforce_pool`, refreshing derived costs/bars, and topping up
//!   round-opening `supply` by the exact minimum shortfall when higher
//!   current-build prices would leave an otherwise legal round action sequence
//!   short of supply.
//! - [`migrate_fight_layout`] projects a historical `fight` document's starting
//!   layout read-only (dropping stale `outcome`/`asserts`/trajectory) for
//!   `convert` and playback hosts.
//! - [`adapt_match_all_rounds`] performs read-only in-memory multi-round
//!   adaptation for timeline playback (`mechcore-engine::timeline`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use yaml_serde::{Mapping, Value};

use crate::CompiledCatalog;
use crate::compile::compile_layout;
use crate::economy::Economy;
use crate::layout::{Experience, Layout, StaticPlacement};
use crate::r#match::{
    Action, Match, MatchFormat, MatchSide, Offers, Opening, OpeningOffer, PoolDelta, Source, State,
    Turn, TurnActions,
};
use crate::opening::{Stated, StatedOpening, StatedSide};
use mechcore_modpack::AliasesCatalog;

/// One entity rename applied from `compat/aliases.yaml` during migration.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct AppliedAlias {
    pub namespace: String,
    pub from: String,
    pub to: String,
}

/// One removed technology entry dropped from a side's `tech_loadout` during
/// migration.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DroppedTech {
    pub side: String,
    pub unit: String,
    pub tech: String,
}

/// Exact minimum round-opening `supply` shortfall added to each side when
/// migrating a match round whose actions remain otherwise legal under higher
/// target-build prices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SupplyTopUp {
    pub blue: i32,
    pub red: i32,
}

/// Structured diagnostics produced by migrating a `layout` or `match` document
/// to the active pack's build.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MigrationReport {
    pub source_build: Option<String>,
    pub target_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round: Option<i32>,
    pub aliases_applied: Vec<AppliedAlias>,
    pub retired_entities: Vec<String>,
    pub dropped_techs: Vec<DroppedTech>,
    pub supply_top_up: SupplyTopUp,
}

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

    fn check_retired_unit_card(&mut self, catalog: &CompiledCatalog, card_name: &str, round: i32) {
        if let Some(&id) = catalog
            .mode_refs
            .as_deref()
            .and_then(|refs| refs.unit_card_ids.get(&(card_name.to_owned(), round)))
            && catalog.is_retired_unit_card(id)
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

    fn finish(self, source_build: Option<String>, round: Option<i32>) -> MigrationReport {
        MigrationReport {
            source_build,
            target_build: crate::economy::this_build(),
            round,
            aliases_applied: self.aliases_applied.into_iter().collect(),
            retired_entities: self.retired_entities.into_iter().collect(),
            dropped_techs: self.dropped_techs.into_iter().collect(),
            supply_top_up: self.supply_top_up,
        }
    }
}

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

/// Returns whether an optional stated build equals the active pack's build
/// (an omitted build always targets the active build).
#[must_use]
pub fn is_current_build(stated: Option<&str>) -> bool {
    crate::compiled_catalog::with_active_rules(|rules| {
        stated.is_none_or(|build| build == rules.build)
    })
}

/// Migrates a `layout` YAML document against explicit static [`mechcore_modpack::CompiledRules`].
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn migrate_layout_with_report_in(
    rules: &std::sync::Arc<mechcore_modpack::CompiledRules>,
    bytes: &[u8],
) -> Result<(Layout, MigrationReport), String> {
    crate::compiled_catalog::scope_rules(rules, || migrate_layout_with_report(bytes))
}

/// Projects the starting [`Layout`] of a historical `fight` document against
/// explicit static [`mechcore_modpack::CompiledRules`].
///
/// # Errors
///
/// Refuses malformed fights, unmapped deleted entities, or starting layouts
/// that fail current-build compilation.
pub fn migrate_fight_layout_in(
    rules: &std::sync::Arc<mechcore_modpack::CompiledRules>,
    bytes: &[u8],
) -> Result<Layout, String> {
    crate::compiled_catalog::scope_rules(rules, || migrate_fight_layout(bytes))
}

/// Migrates a `layout` YAML document (from any build) to the active pack's build.
///
/// Applies `compat/aliases.yaml`, refreshes unit `exp` bars, updates `game_build`
/// to the active pack's build, and validates via the current layout parser and compiler.
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn migrate_layout(bytes: &[u8]) -> Result<Layout, String> {
    migrate_layout_with_report(bytes).map(|(layout, _)| layout)
}

/// Migrates a `layout` YAML document (from any build) to the active pack's build,
/// returning both the compiled [`Layout`] and a structured [`MigrationReport`].
///
/// # Errors
///
/// Refuses malformed documents, unmapped deleted entities, or layouts that fail
/// current-build compilation.
pub fn migrate_layout_with_report(bytes: &[u8]) -> Result<(Layout, MigrationReport), String> {
    let rules_arc = crate::compiled_catalog::active_rules()?;
    let aliases = &rules_arc.aliases;
    let mut value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid layout YAML: {error}"))?;
    let root = value
        .as_mapping_mut()
        .ok_or("layout document must be a YAML mapping")?;
    crate::layout::require_layout_kind(root.get("kind").and_then(Value::as_str))?;
    let source_build = root
        .get("game_build")
        .and_then(Value::as_str)
        .map(str::to_owned);
    root.insert(
        Value::String("game_build".into()),
        Value::String(crate::economy::this_build()),
    );
    let mut collector = ReportCollector::default();
    if let Some(sides) = root.get_mut("sides").and_then(Value::as_mapping_mut) {
        for (_, side_val) in sides.iter_mut() {
            if let Some(side_map) = side_val.as_mapping_mut() {
                rewrite_layout_side(side_map, aliases, &mut collector);
            }
        }
    }
    let layout: Layout = yaml_serde::from_value(value)
        .map_err(|error| format!("invalid migrated layout: {error}"))?;
    compile_layout(layout.clone())?;
    Ok((layout, collector.finish(source_build, None)))
}

/// Projects the starting [`Layout`] of a historical or current `fight` document
/// read-only to the active pack's build for `convert` and playback hosts.
///
/// Applies `compat/aliases.yaml` to starting entities, refreshes unit `exp`
/// bars, drops stale `outcome`/`asserts`/trajectory fields without running any
/// combat simulation, and compiles the resulting starting layout.
///
/// # Errors
///
/// Refuses malformed fights, unmapped deleted entities, or starting layouts
/// that fail current-build compilation.
pub fn migrate_fight_layout(bytes: &[u8]) -> Result<Layout, String> {
    let rules_arc = crate::compiled_catalog::active_rules()?;
    let aliases = &rules_arc.aliases;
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
    let seed = root
        .get("seed")
        .cloned()
        .ok_or("fight document is missing `seed`")?;
    let round = root
        .get("round")
        .cloned()
        .ok_or("fight document is missing `round`")?;
    let mut sides = root
        .get("sides")
        .cloned()
        .ok_or("fight document is missing `sides`")?;
    let mut collector = ReportCollector::default();
    if let Some(sides_map) = sides.as_mapping_mut() {
        for (_, side_val) in sides_map.iter_mut() {
            if let Some(side_map) = side_val.as_mapping_mut() {
                rewrite_layout_side(side_map, aliases, &mut collector);
            }
        }
    }
    let mut layout_map = Mapping::new();
    layout_map.insert(Value::String("kind".into()), Value::String("layout".into()));
    layout_map.insert(
        Value::String("game_build".into()),
        Value::String(crate::economy::this_build()),
    );
    if let Some(map_slug) = root.get("map") {
        layout_map.insert(Value::String("map".into()), map_slug.clone());
    }
    layout_map.insert(Value::String("seed".into()), seed);
    layout_map.insert(Value::String("round".into()), round);
    layout_map.insert(Value::String("sides".into()), sides);
    if let Some(structure_levels) = root.get("structure_levels") {
        layout_map.insert(
            Value::String("structure_levels".into()),
            structure_levels.clone(),
        );
    }

    let layout: Layout = yaml_serde::from_value(Value::Mapping(layout_map))
        .map_err(|error| format!("invalid migrated fight layout: {error}"))?;
    compile_layout(layout.clone())?;
    Ok(layout)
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

/// Extracts and migrates one playable round from a `match` stream into a
/// truncated active-pack `kind: match` document.
///
/// # Errors
///
/// Refuses non-match documents, Base64url `tech_loadout`, missing or terminal
/// target rounds, unmapped deleted entities, non-supply illegal actions, or
/// layouts that fail current-build compilation.
pub fn migrate_match_turn(bytes: &[u8], round: Option<i32>) -> Result<MigratedMatch, String> {
    migrate_match_turn_with_report(bytes, round).map(|(migrated, _)| migrated)
}

/// Extracts and migrates one playable round from a `match` stream into a
/// truncated active-pack `kind: match` document together with a structured
/// [`MigrationReport`].
///
/// When `round` is `None`, selects the last non-terminal round in the stream
/// (both `reactor_core > 0`, or round 0 if the match holds only the opening).
/// For `round >= 1` with an `action` segment, validates both sides' actions under
/// current rules, tops up round-opening `state.<side>.supply` by the exact minimum
/// shortfall if higher current-build prices cause `supply < 0`, normalizes the
/// actions, and compiles the projected fight layout. Preserves the source
/// match's original `source` (`game` or `simulator`).
///
/// # Errors
///
/// Refuses non-match documents, Base64url `tech_loadout`, missing or terminal
/// target rounds, unmapped deleted entities, non-supply illegal actions, or
/// layouts that fail current-build compilation.
pub fn migrate_match_turn_with_report(
    bytes: &[u8],
    round: Option<i32>,
) -> Result<(MigratedMatch, MigrationReport), String> {
    let catalog_arc = CompiledCatalog::active()?;
    let catalog = catalog_arc.as_ref();
    let aliases = &catalog.aliases;
    let stream = crate::r#match::segments(bytes)?.ok_or("expected a match document")?;
    let source_build = stream
        .header
        .get("build")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut collector = ReportCollector::default();
    let header = parse_migrated_header(&stream.header, catalog, aliases, &mut collector)?;

    let target_round = select_target_round(&stream, round)?;
    if target_round == 0 {
        let migrated = migrate_opening_turn(&stream, header, catalog, aliases, &mut collector)?;
        return Ok((migrated, collector.finish(source_build, Some(0))));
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
        migrate_round_segment(round_seg, &header, catalog, aliases, true, &mut collector)?;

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
    Ok((
        MigratedMatch { game, has_actions },
        collector.finish(source_build, Some(target_round)),
    ))
}

fn migrate_opening_turn(
    stream: &crate::r#match::Segments,
    header: MigratedHeader,
    catalog: &CompiledCatalog,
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
        catalog,
        aliases,
        collector,
    )?;
    let has_actions = stream.opening.is_some();
    let (blue_choose, red_choose) = match stream.opening.as_ref() {
        Some(actions_val) => parse_migrated_opening_actions(
            actions_val,
            &blue_open.offers,
            &red_open.offers,
            catalog,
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
    Ok(MigratedMatch { game, has_actions })
}

/// Read-only in-memory adaptation of every round of a historical `match` stream
/// into a [`Stated`] view for multi-round timeline playback
/// (`mechcore-engine::timeline::prepare_session`).
///
/// This function is strictly for in-memory playback adaptation and never writes
/// a multi-round migrated match document to disk. Each playable round is
/// independently adapted with `compat/aliases.yaml`, retired reinforcement cards, `reinforce_pool`
/// projection, and round-opening supply top-up; cross-round seed deal
/// verification is skipped by the playback caller for historical builds.
///
/// # Errors
///
/// Refuses malformed matches, Base64url `tech_loadout`, unmapped deleted
/// entities, or non-supply illegal actions.
pub fn adapt_match_all_rounds(bytes: &[u8]) -> Result<Stated, String> {
    let catalog_arc = CompiledCatalog::active()?;
    let catalog = catalog_arc.as_ref();
    let aliases = &catalog.aliases;
    let stream = crate::r#match::segments(bytes)?.ok_or("expected a match document")?;
    let mut collector = ReportCollector::default();
    let header = parse_migrated_header(&stream.header, catalog, aliases, &mut collector)?;

    let has_opening = stream.opening_state.is_some();
    if !has_opening && stream.rounds.is_empty() {
        return Err("match states no round 0 opening state or captured state".into());
    }

    let (blue_open, red_open) = match stream.opening_state.as_ref() {
        Some(val) => {
            let (b, r) = parse_migrated_opening_state(
                val,
                header.reinforce,
                catalog,
                aliases,
                &mut collector,
            )?;
            (Some(b), Some(r))
        }
        None => (None, None),
    };
    let (opening_actions, blue_opening, red_opening) = adapt_opening_actions(
        stream.opening.as_ref(),
        blue_open.as_ref(),
        red_open.as_ref(),
        catalog,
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
            migrate_round_segment(round_seg, &header, catalog, aliases, false, &mut collector)?;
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
        .map(|raw| crate::r#match::validate_raw_match_result(raw, header.max_round))
        .transpose()?;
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
        result,
    })
}

fn adapt_opening_actions(
    opening: Option<&Value>,
    blue_open: Option<&OpeningStateSideParsed>,
    red_open: Option<&OpeningStateSideParsed>,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(TurnActions, Option<StatedOpening>, Option<StatedOpening>), String> {
    let (Some(val), Some(bo), Some(ro)) = (opening, blue_open, red_open) else {
        return Ok((TurnActions::default(), None, None));
    };
    let (bc, rc) =
        parse_migrated_opening_actions(val, &bo.offers, &ro.offers, catalog, aliases, collector)?;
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
    catalog: &CompiledCatalog,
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
        None => crate::opening::max_round(map_id)?,
    };
    if max_round < 1 {
        return Err(format!("match max_round must be >= 1, not {max_round}"));
    }
    let blue = parse_migrated_header_side(
        map.get("blue").ok_or("match header is missing `blue`")?,
        "blue",
        catalog,
        aliases,
        collector,
    )?;
    let red = parse_migrated_header_side(
        map.get("red").ok_or("match header is missing `red`")?,
        "red",
        catalog,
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
    catalog: &CompiledCatalog,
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
        parse_migrated_tech_loadout(raw_loadout, side_name, catalog, aliases, collector)?;
    Ok(MigratedHeaderSide {
        name,
        elo_score,
        tech_loadout,
    })
}

fn parse_migrated_tech_loadout(
    raw: &Value,
    side_name: &str,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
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
                collector.record_alias("units", unit_raw, mapped_unit);
                let seq = tech_val.as_sequence().ok_or_else(|| {
                    format!("{side_name}.tech_loadout.{unit_raw} must be a list of tech names")
                })?;
                let Some(unit_entry) = catalog.units.get(mapped_unit) else {
                    for item in seq {
                        if let Some(tech_raw) = item.as_str() {
                            collector.record_dropped_tech(side_name, mapped_unit, tech_raw);
                        }
                    }
                    continue;
                };
                let Some(unit_techs) = catalog.names.technologies.get(&unit_entry.id) else {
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
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(OpeningStateSideParsed, OpeningStateSideParsed), String> {
    let map = raw
        .as_mapping()
        .ok_or("round 0 state segment must be a mapping")?;
    if !reinforce && map.contains_key("reinforce_pool") {
        return Err("round 0 states reinforce_pool while reinforcements are disabled".into());
    }
    let blue = parse_migrated_opening_side(
        map.get("blue").ok_or("round 0 state is missing `blue`")?,
        "blue",
        catalog,
        aliases,
        collector,
    )?;
    let red = parse_migrated_opening_side(
        map.get("red").ok_or("round 0 state is missing `red`")?,
        "red",
        catalog,
        aliases,
        collector,
    )?;
    Ok((blue, red))
}

fn parse_migrated_opening_side(
    raw: &Value,
    side_name: &str,
    catalog: &CompiledCatalog,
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
        let team_name = resolve_advance_team_alias(team_raw, aliases, catalog, collector);
        let specialist_name = aliases.officer(specialist_raw);
        collector.record_alias("officers", specialist_raw, specialist_name);
        let team = catalog
            .mode_refs
            .as_deref()
            .and_then(|refs| refs.teams.id(&team_name))
            .ok_or_else(|| {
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
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<(Option<i32>, Option<i32>), String> {
    let mut actions_val = raw.clone();
    rewrite_action_segment(&mut actions_val, 0, catalog, aliases, collector);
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

fn migrate_round_segment(
    round_seg: &crate::r#match::RoundSegments,
    header: &MigratedHeader,
    catalog: &CompiledCatalog,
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
        catalog,
        aliases,
        collector,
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
    let map = catalog.resolve_1v1_map(Some(header.map_id))?;
    state
        .check_reinforcement(true)
        .map_err(|error| format!("round {round}: {error}"))?;
    state
        .check_towers_for_map(Some(header.map_id), true)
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
            rewrite_action_segment(&mut rewritten, round, catalog, aliases, collector);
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

    let blue_deficit = validate_and_top_up_side(
        economy,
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
        economy,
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
    normalize: bool,
}

#[allow(clippy::too_many_arguments)]
fn validate_and_top_up_side(
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    round: i32,
    red: bool,
    side_name: &str,
    loadout: &BTreeMap<i32, Vec<i32>>,
    opened: &mut crate::r#match::SideState,
    side_actions: &mut Vec<Action>,
    ctx: Option<RoundActionCtx<'_>>,
) -> Result<i32, String> {
    let mut techs = opened.techs.clone();
    for &tech in &techs {
        validate_technology(economy, loadout, tech, &techs)
            .map_err(|error| format!("round {round} {side_name}: {error}"))?;
    }
    let Some(ctx) = ctx else {
        return Ok(0);
    };
    let mut cur = opened.clone();
    if ctx.offers.is_some() && cur.reinforce_choice.is_none() {
        cur.reinforce_choice = Some(Offers::UNANSWERED);
    }
    crate::transition::open_allowances(&mut cur);
    let mut placement = crate::landing::placement_on_map(map.clone(), red);
    let mut total_deficit = 0i32;

    for (idx, action) in side_actions.iter().enumerate() {
        if let Action::UpgradeTechnology { tech, .. } = action {
            techs.push(*tech);
            validate_technology(economy, loadout, *tech, &techs)
                .map_err(|error| format!("round {round} {side_name} action[{idx}]: {error}"))?;
        }
        let (next, deficit) = crate::transition::step_placing_with_supply_top_up_on_map(
            economy,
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
            map,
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

fn map_ordinary_card<'a>(aliases: &'a AliasesCatalog, name: &'a str) -> (&'static str, &'a str) {
    let mapped = aliases.officer(name);
    if mapped != name {
        return ("officers", mapped);
    }
    let mapped = aliases.equipment(name);
    if mapped != name {
        return ("equipments", mapped);
    }
    let mapped = aliases.commander_skill(name);
    if mapped != name {
        return ("commander_skills", mapped);
    }
    ("", name)
}

fn rewrite_layout_side(
    side: &mut Mapping,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    if let Some(modifiers) = side.get_mut("modifiers").and_then(Value::as_sequence_mut) {
        for item in modifiers {
            if let Some(name) = item.as_str() {
                let mapped = if aliases.specialist(name) != name {
                    let to = aliases.specialist(name);
                    collector.record_alias("specialists", name, to);
                    to
                } else if aliases.facility_upgrade(name) != name {
                    let to = aliases.facility_upgrade(name);
                    collector.record_alias("facility_upgrades", name, to);
                    to
                } else if aliases.facility_action(name) != name {
                    let to = aliases.facility_action(name);
                    collector.record_alias("facility_actions", name, to);
                    to
                } else {
                    name
                };
                if mapped != name {
                    *item = Value::String(mapped.to_owned());
                }
            }
        }
    }
    rewrite_techs_map(side, aliases, collector);
    if let Some(units) = side.get_mut("units").and_then(Value::as_sequence_mut) {
        for unit in units {
            if let Some(unit_map) = unit.as_mapping_mut() {
                rewrite_unit_entry(unit_map, aliases, collector);
            }
        }
    }
    if let Some(constructions) = side.get_mut("constructions") {
        rewrite_constructions_seq(constructions, aliases, collector);
    }
    if let Some(contraptions) = side.get_mut("contraptions") {
        rewrite_contraptions_seq(contraptions, aliases, collector);
    }
    if let Some(skills) = side.get_mut("tactics").and_then(Value::as_sequence_mut) {
        for skill in skills {
            if let Some(skill_map) = skill.as_mapping_mut() {
                rewrite_string_field(
                    skill_map,
                    "name",
                    "tactics",
                    aliases,
                    AliasesCatalog::power,
                    collector,
                );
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
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<Option<PoolDelta>, String> {
    let Some(root) = state_val.as_mapping_mut() else {
        return Ok(None);
    };

    // Project reinforce_pool onto current seed's initial ordinary pool (when reinforce: true).
    let projected_pool = if reinforce {
        match root.remove("reinforce_pool") {
            Some(pool_val) => Some(project_raw_reinforce_pool(
                &pool_val, seed, catalog, aliases, collector,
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
                rewrite_offer_entry(offer_map, round, catalog, aliases, collector);
            }
        }
    }

    for side in ["blue", "red"] {
        if let Some(side_map) = root.get_mut(side).and_then(Value::as_mapping_mut) {
            rewrite_state_side(side_map, aliases, collector);
        }
    }

    Ok(projected_pool)
}

fn project_raw_reinforce_pool(
    raw: &Value,
    seed: i32,
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) -> Result<PoolDelta, String> {
    let mut resolve_ids = |seq: &[Value]| -> Result<Vec<i32>, String> {
        let mut ids = Vec::with_capacity(seq.len());
        for item in seq {
            let name = item
                .as_str()
                .ok_or("reinforce_pool card entry must be a string")?;
            let (namespace, mapped) = map_ordinary_card(aliases, name);
            if !namespace.is_empty() {
                collector.record_alias(namespace, name, mapped);
            }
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
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let kind = offer.get("type").and_then(Value::as_str).map(str::to_owned);
    match kind.as_deref() {
        Some("officer") => {
            rewrite_string_field(
                offer,
                "name",
                "officers",
                aliases,
                AliasesCatalog::officer,
                collector,
            );
            if let Some(name) = offer.get("name").and_then(Value::as_str)
                && let Some(id) = catalog.names.officers.id(name)
                && let Some(cost) = catalog.economy.card(id)
            {
                offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
            }
        }
        Some("equipment") => {
            rewrite_string_field(
                offer,
                "name",
                "equipments",
                aliases,
                AliasesCatalog::equipment,
                collector,
            );
            if let Some(name) = offer.get("name").and_then(Value::as_str)
                && let Some(id) = catalog.names.equipment.id(name)
                && let Some(cost) = catalog.economy.card(id)
            {
                offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
            }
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
            if let Some(name) = offer.get("name").and_then(Value::as_str)
                && let Some(id) = catalog.names.commander_skills.id(name)
                && let Some(cost) = catalog.economy.card(id)
            {
                offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
            }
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
                collector.check_retired_unit_card(catalog, &canonical_name, round);
                offer.insert(
                    Value::String("name".into()),
                    Value::String(canonical_name.clone()),
                );
                if let Some(&id) = catalog
                    .mode_refs
                    .as_deref()
                    .and_then(|refs| refs.unit_card_ids.get(&(canonical_name, round)))
                    && let Some(cost) = catalog.economy.card(id)
                {
                    offer.insert(Value::String("cost".into()), Value::Number(cost.into()));
                }
            }
        }
        _ => {}
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "sequentially rewrites each named field of one side state"
)]
fn rewrite_state_side(
    side: &mut Mapping,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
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
    rewrite_string_seq(
        side,
        "officers",
        "officers",
        aliases,
        AliasesCatalog::officer,
        collector,
    );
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
                rewrite_unit_entry(unit_map, aliases, collector);
            }
        }
    }
    if let Some(constructions) = side.get_mut("constructions") {
        rewrite_constructions_seq(constructions, aliases, collector);
    }
    if let Some(contraptions) = side.get_mut("contraptions") {
        rewrite_contraptions_seq(contraptions, aliases, collector);
    }
}

fn rewrite_action_segment(
    actions_val: &mut Value,
    round: i32,
    catalog: &CompiledCatalog,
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
                rewrite_action_entry(map, round, catalog, aliases, collector);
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
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let action_type = map.get("type").and_then(Value::as_str).map(str::to_owned);
    match action_type.as_deref() {
        Some("choose_reinforce_item") => {
            rewrite_reinforce_action(map, round, catalog, aliases, collector);
        }
        Some("choose_advance_team") => {
            if let Some(Value::String(name)) = map.get_mut("name") {
                *name = resolve_advance_team_alias(name, aliases, catalog, collector);
            }
            rewrite_string_field(
                map,
                "specialist",
                "officers",
                aliases,
                AliasesCatalog::officer,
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
    catalog: &CompiledCatalog,
    aliases: &AliasesCatalog,
    collector: &mut ReportCollector,
) {
    let Some(Value::String(name)) = map.get_mut("name") else {
        return;
    };
    if name.starts_with("refund_") {
        return;
    }
    if crate::names::is_unit_card(name) {
        *name = rewrite_unit_card_name(name, aliases, collector);
        collector.check_retired_unit_card(catalog, name, round);
    } else {
        let (namespace, updated) = map_ordinary_card(aliases, name);
        if !namespace.is_empty() {
            collector.record_alias(namespace, name, updated);
            *name = updated.to_owned();
        }
    }
}

fn rewrite_unit_entry(
    unit_map: &mut Mapping,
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
    catalog: &CompiledCatalog,
    collector: &mut ReportCollector,
) -> String {
    let direct = aliases.advance_team(name);
    if direct != name {
        collector.record_alias("advance_teams", name, direct);
        return direct.to_owned();
    }
    if catalog
        .mode_refs
        .as_deref()
        .is_some_and(|refs| refs.teams.id(direct).is_some())
    {
        return direct.to_owned();
    }
    if let Some((a, b)) = name.split_once('-') {
        let mapped_a = aliases.unit(a);
        let mapped_b = aliases.unit(b);
        let candidate = format!("{mapped_a}-{mapped_b}");
        if catalog
            .mode_refs
            .as_deref()
            .is_some_and(|refs| refs.teams.id(&candidate).is_some())
        {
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

#[cfg(all(test, feature = "mechabellum-tests"))]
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
sides:
  south:
    team: blue
    modifiers: [aerial_specialist]
    units:
    - {{name: fang, index: 0, position: {{x: 5, y: -120}}, exp: 100/9999, equipments: [small_amplifying_core]}}
  north:
    team: red
    units:
    - {{name: marksman, index: 0, position: {{x: 0, y: -120}}, equipments: [secondary_heavy_armor]}}
"
        )
    }

    #[test]
    fn peek_build_detects_old_and_current_builds() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let old_layout = sample_old_layout();
        let stated = peek_build(old_layout.as_bytes()).unwrap();
        assert_eq!(stated.as_deref(), Some(OLD_BUILD));
        assert!(!is_current_build(stated.as_deref()));

        let implicit = "kind: layout\nround: 1\nsides:\n  south:\n    team: blue\n    units: []\n  north:\n    team: red\n    units: []\n";
        assert_eq!(peek_build(implicit.as_bytes()).unwrap(), None);
        assert!(is_current_build(None));
        assert!(is_current_build(Some(
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        )));
    }

    #[test]
    fn migrate_layout_applies_aliases_refreshes_exp_and_reports_diagnostics() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let (layout, report) = migrate_layout_with_report(sample_old_layout().as_bytes()).unwrap();
        assert_eq!(
            layout.game_build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let expected_equip = catalog.names.equipment.id("basic_amplifying_core").unwrap();
        let expected_red_equip = catalog.names.equipment.id("basic_heavy_armor").unwrap();
        let blue = layout.blue().unwrap();
        let red = layout.red().unwrap();
        assert_eq!(blue.modifiers, vec!["aerial_specialist".to_owned()]);
        assert_eq!(blue.units[0].equipments, vec![expected_equip]);
        assert_eq!(red.units[0].equipments, vec![expected_red_equip]);
        let expected_max = crate::experience::full("fang", 1).unwrap();
        assert_eq!(
            blue.units[0].exp,
            Some(Experience {
                current: 100,
                maximum: expected_max,
            })
        );

        assert_eq!(report.source_build.as_deref(), Some(OLD_BUILD));
        assert_eq!(
            report.target_build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
        assert_eq!(report.round, None);
        assert_eq!(report.supply_top_up, SupplyTopUp::default());
        assert_eq!(report.dropped_techs, [] as [DroppedTech; 0]);
        assert!(report.aliases_applied.contains(&AppliedAlias {
            namespace: "equipments".into(),
            from: "small_amplifying_core".into(),
            to: "basic_amplifying_core".into(),
        }));
        assert!(report.aliases_applied.contains(&AppliedAlias {
            namespace: "equipments".into(),
            from: "secondary_heavy_armor".into(),
            to: "basic_heavy_armor".into(),
        }));
    }

    #[test]
    fn migrate_fight_layout_projects_starting_layout_without_reading_outcome() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let old_fight = format!(
            "\
kind: fight
source: game
game_build: {OLD_BUILD}
seed: 7
round: 1
sides:
  south:
    team: blue
    modifiers: [aerial_specialist]
    units:
    - {{name: fang, index: 0, position: {{x: 5, y: -120}}, equipments: [small_amplifying_core]}}
  north:
    team: red
    units:
    - {{name: marksman, index: 0, position: {{x: 0, y: -120}}}}
outcome:
  blue:
    core_damage: 0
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
        let layout = migrate_fight_layout(old_fight.as_bytes()).unwrap();
        assert_eq!(
            layout.game_build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
        assert_eq!(layout.seed, Some(7));
        assert_eq!(layout.round, 1);
        let catalog = crate::CompiledCatalog::test_mechabellum();
        assert_eq!(
            layout.blue().unwrap().units[0].equipments,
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
    fn migrate_match_tops_up_supply_skips_terminal_round_and_populates_report() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        // Blue starts with 50 supply, buys a 100-cost fang (deficit 50) + fits aliased equipment.
        let actions = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}\n- {type: use_equipment, name: small_amplifying_core, index: 0}";
        let doc = old_match_stream(50, actions, true);
        let (migrated, report) = migrate_match_turn_with_report(doc.as_bytes(), None).unwrap();
        assert!(migrated.has_actions);
        assert_eq!(
            migrated.game.game_build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
        assert_eq!(migrated.game.source, Source::Game);
        assert_eq!(migrated.game.turns.len(), 1);
        assert_eq!(migrated.game.turns[0].round, 1);
        // Supply topped up by exact deficit (50 -> 100).
        assert_eq!(migrated.game.turns[0].state.blue.supply, 100);

        // Verify MigrationReport diagnostics.
        assert_eq!(report.source_build.as_deref(), Some(OLD_BUILD));
        assert_eq!(
            report.target_build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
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
            namespace: "officers".into(),
            from: "secondary_equipment_expert".into(),
            to: "basic_equipment_specialist".into(),
        }));

        // Round-trip through canonical YAML and strict match::read succeeds!
        let yaml = migrated.canonical_yaml_with(MatchFormat::Compact).unwrap();
        let reread = crate::r#match::read(yaml.as_bytes()).unwrap().unwrap();
        assert_eq!(reread.turns.len(), 1);
        assert_eq!(reread.source, Source::Game);
        assert_eq!(reread.turns[0].state.blue.supply, 100);
    }

    #[test]
    fn migrate_match_refuses_non_supply_illegal_action_and_terminal_round() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        // Buying 3 units in one round violates buys_remaining (2), not supply.
        let too_many_buys = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}\n- {type: buy_unit, name: fang, position: {x: -125, y: -120}}\n- {type: buy_unit, name: fang, position: {x: 65, y: -120}}";
        let doc = old_match_stream(500, too_many_buys, true);
        let err = migrate_match_turn(doc.as_bytes(), Some(1)).unwrap_err();
        assert!(err.contains("allowance"), "unexpected error: {err}");

        // Requesting terminal round 2 is refused.
        let doc_ok = old_match_stream(200, "[]", true);
        let term_err = migrate_match_turn(doc_ok.as_bytes(), Some(2)).unwrap_err();
        assert!(
            term_err.contains("terminal"),
            "unexpected error: {term_err}"
        );
    }

    #[test]
    fn migrate_match_refuses_base64_tech_loadout() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let doc = old_match_stream(200, "[]", false)
            .replace("tech_loadout: full", "tech_loadout: AAAAAAAAAAAAAAAAAAAA");
        let err = migrate_match_turn(doc.as_bytes(), Some(1)).unwrap_err();
        assert!(err.contains("tech_loadout"), "unexpected error: {err}");
    }

    #[test]
    fn migrate_match_honors_and_reports_retired_unit_reinforcement_card() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let retired_card = catalog
            .rules
            .primary_mode()
            .unwrap()
            .reinforcements
            .unit_cards
            .iter()
            .find(|c| c.retired && c.from_round == 4)
            .expect("unit_cards holds a retired round 4 unit card");
        let unit_name = retired_card.unit.as_str();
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
        let (migrated, report) = migrate_match_turn_with_report(doc.as_bytes(), Some(4)).unwrap();
        assert_eq!(report.retired_entities, vec![card_name.clone()]);
        let yaml = migrated.canonical_yaml_with(MatchFormat::Compact).unwrap();
        assert!(yaml.contains(&card_name));
        let reread = crate::r#match::read(yaml.as_bytes()).unwrap().unwrap();
        assert_eq!(reread.turns[0].round, 4);
    }

    #[test]
    fn adapt_match_all_rounds_adapts_every_round_in_memory() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let actions = "\n- {type: buy_unit, name: fang, position: {x: -65, y: -120}}";
        let doc = old_match_stream(50, actions, true);
        let stated = adapt_match_all_rounds(doc.as_bytes()).unwrap();
        assert_eq!(
            stated.build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
        assert_eq!(stated.turns.len(), 2);
        assert_eq!(stated.turns[0].state.blue.supply, 100);
        assert!(stated.result.is_some());
    }
}

#[cfg(test)]
mod static_migrate_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn static_layout_and_fight_migration_work_on_modeless_compiled_rules() {
        let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
        Arc::make_mut(&mut pack.rules).modes.clear();
        pack.aliases
            .units
            .insert("old_sniper".to_owned(), "sniper".to_owned());
        let rules = pack.try_compiled_rules().expect("modeless pack compiles");

        let old_layout = br"kind: layout
game_build: 0.9.0
round: 1
seed: 7
sides:
  south:
    team: blue
    units: [{name: old_sniper, index: 0, position: {x: 0, y: -120}}]
  north:
    team: red
    units: [{name: trooper, index: 0, position: {x: 5, y: -120}}]
";
        let (migrated, report) =
            migrate_layout_with_report_in(&rules, old_layout).expect("layout migrates statically");
        assert_eq!(migrated.game_build, rules.build);
        assert_eq!(migrated.blue().unwrap().units[0].type_name, "sniper");
        assert_eq!(report.source_build.as_deref(), Some("0.9.0"));
        assert_eq!(report.aliases_applied.len(), 1);

        let old_fight = br"kind: fight
game_build: 0.9.0
source: simulator
round: 1
seed: 7
sides:
  south:
    team: blue
    units: [{name: old_sniper, index: 0, position: {x: 0, y: -120}}]
  north:
    team: red
    units: [{name: trooper, index: 0, position: {x: 5, y: -120}}]
outcome:
  winner: blue
  blue: {damage: 0}
  red: {damage: 10}
";
        let projected =
            migrate_fight_layout_in(&rules, old_fight).expect("fight layout migrates statically");
        assert_eq!(projected.blue().unwrap().units[0].type_name, "sniper");
    }
}
