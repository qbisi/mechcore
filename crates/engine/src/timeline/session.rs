//! Multi-input timeline session preparation and round computation.
//!
//! Turns any playable document (`layout`, `fight`, `match`, or external replay)
//! into a [`PreparedSession`] of [`RoundSpec`]s, then simulates each round's
//! [`Timeline`] on demand (with `S(0)` opening deployment diffs, rosters,
//! arsenals, tower cards, survivor score sources, and MCFR skill
//! resolutions) without any HTML, web asset, or `.mcfr` archive dependencies.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

use mechcore_document::{CompiledCatalog, Layout};
use mechcore_mcfr::Recording;
use mechcore_simulation::SimulationCatalog;

use crate::{
    document::DocumentKind,
    error::{Error, Result},
    simulate::{Parallelism, SimulationOptions},
    state::StateContext,
    timeline::{
        Arsenal, MARGIN, RosterEntry, Timeline, TimelineBuilder, arsenal, opening_from_match,
        tower_cards_with_opening, unit_roster_with,
    },
};

/// A prepared playback session covering one or more playable rounds.
pub struct PreparedSession {
    pub title: String,
    pub producer: &'static str,
    pub single_round: bool,
    pub specs: Vec<RoundSpec>,
    pub warnings: Vec<String>,
}

/// One playable round inside a [`PreparedSession`].
pub struct RoundSpec {
    pub round: i32,
    /// Stable content-addressed cache key (`blake3` hex).
    pub key: String,
    source: RoundSource,
}

impl RoundSpec {
    /// Pre-computed per-side rosters when this round originates from a `match`.
    #[must_use]
    pub fn match_rosters(&self) -> Option<&[Vec<RosterEntry>; 2]> {
        match &self.source {
            RoundSource::MatchRound(data) => Some(&data.rosters),
            RoundSource::Layout { .. } => None,
        }
    }

    /// Pre-computed per-side arsenals when this round originates from a `match`.
    #[must_use]
    pub fn match_arsenals(&self) -> Option<&[Arsenal; 2]> {
        match &self.source {
            RoundSource::MatchRound(data) => Some(&data.arsenals),
            RoundSource::Layout { .. } => None,
        }
    }
}

struct MatchRoundData {
    simulation: Arc<SimulationCatalog>,
    stated: Arc<mechcore_document::opening::Stated>,
    turn_index: usize,
    deployment_layout: Layout,
    sides: [mechcore_document::r#match::SideState; 2],
    rosters: [Vec<RosterEntry>; 2],
    arsenals: [Arsenal; 2],
}

enum RoundSource {
    Layout {
        simulation: Arc<SimulationCatalog>,
        layout: Box<Layout>,
        seed: Option<i32>,
        allow_generated_seed: bool,
        layout_core_one: bool,
    },
    MatchRound(Box<MatchRoundData>),
}

/// A computed round timeline with provenance metadata and non-fatal warnings.
pub struct ComputedRound {
    pub producer: &'static str,
    pub seed: Option<i32>,
    pub seed_source: Option<&'static str>,
    pub timeline: Timeline,
    pub warnings: Vec<String>,
}

fn single_round_session(
    title: String,
    producer: &'static str,
    round: i32,
    key: String,
    source: RoundSource,
) -> PreparedSession {
    PreparedSession {
        title,
        producer,
        single_round: true,
        specs: vec![RoundSpec { round, key, source }],
        warnings: Vec::new(),
    }
}

/// Prepares a [`PreparedSession`] against an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Usage`] if `seed` is passed for a
/// non-layout kind, [`crate::error::ErrorKind::Refused`] if the kind is not
/// playable, the document is invalid, or no playable round exists, and
/// [`crate::error::ErrorKind::Failed`] on internal errors.
pub(crate) fn prepare_session_with(
    simulation: &Arc<SimulationCatalog>,
    kind: DocumentKind,
    input: &Path,
    bytes: &[u8],
    seed: Option<i32>,
    round_filter: Option<i32>,
) -> Result<PreparedSession> {
    if seed.is_some() && kind != DocumentKind::Layout {
        return Err(Error::usage(format!(
            "--seed belongs to a layout; a {} states its own",
            kind.name()
        )));
    }
    let title = input.file_stem().map_or_else(
        || {
            if kind == DocumentKind::Match {
                "match".to_owned()
            } else {
                "fight".to_owned()
            }
        },
        |stem| stem.to_string_lossy().into_owned(),
    );
    let file_hash = blake3::hash(bytes).to_hex();
    let catalog = &simulation.document;

    match kind {
        DocumentKind::Layout => prepare_layout_session(simulation, title, &file_hash, bytes, seed),
        DocumentKind::Fight => prepare_fight_session(simulation, title, &file_hash, bytes),
        DocumentKind::Match => {
            let stated_build =
                mechcore_document::migrate::peek_build(bytes).map_err(Error::refused)?;
            if catalog.is_current_build(stated_build.as_deref()) {
                let stated = catalog
                    .stated_match(bytes)
                    .map_err(Error::refused)?
                    .ok_or_else(|| Error::refused("the document holds no match"))?;
                prepare_match_session(simulation, title, &file_hash, stated, round_filter, true)
            } else {
                let stated = catalog
                    .adapt_match_all_rounds(bytes)
                    .map_err(Error::refused)?;
                prepare_match_session(simulation, title, &file_hash, stated, round_filter, false)
            }
        }
        DocumentKind::Grbr => {
            prepare_replay_session(simulation, title, &file_hash, bytes, round_filter)
        }
        DocumentKind::Mcfr => Err(Error::refused(
            "cannot build a playback timeline from an mcfr recording; simulate from layout, fight, match, or external replay",
        )),
        DocumentKind::State | DocumentKind::Action => Err(Error::refused(format!(
            "cannot build a playback timeline from a {} document",
            kind.name()
        ))),
    }
}

fn prepare_layout_session(
    simulation: &Arc<SimulationCatalog>,
    title: String,
    file_hash: &str,
    bytes: &[u8],
    seed: Option<i32>,
) -> Result<PreparedSession> {
    let catalog = &simulation.document;
    let stated_build = mechcore_document::migrate::peek_build(bytes).map_err(Error::refused)?;
    let layout = if catalog.is_current_build(stated_build.as_deref()) {
        catalog.parse_layout_yaml(bytes).map_err(Error::refused)?
    } else {
        catalog
            .migrate_layout_with_report(bytes)
            .map(|(layout, _)| layout)
            .map_err(Error::refused)?
    };
    let round = layout.round;
    Ok(single_round_session(
        title,
        "simulator",
        round,
        spec_key("layout", file_hash, 0, round, seed),
        RoundSource::Layout {
            simulation: Arc::clone(simulation),
            layout: Box::new(layout),
            seed,
            allow_generated_seed: true,
            layout_core_one: true,
        },
    ))
}

fn prepare_fight_session(
    simulation: &Arc<SimulationCatalog>,
    title: String,
    file_hash: &str,
    bytes: &[u8],
) -> Result<PreparedSession> {
    let catalog = &simulation.document;
    let stated_build = mechcore_document::migrate::peek_build(bytes).map_err(Error::refused)?;
    let layout = if catalog.is_current_build(stated_build.as_deref()) {
        let fight = catalog.parse_fight_yaml(bytes).map_err(Error::refused)?;
        mechcore_document::fight::project(&fight)
    } else {
        catalog
            .migrate_fight_layout(bytes)
            .map_err(Error::refused)?
    };
    let round = layout.round;
    Ok(single_round_session(
        title,
        "simulator",
        round,
        spec_key("fight", file_hash, 0, round, None),
        RoundSource::Layout {
            simulation: Arc::clone(simulation),
            layout: Box::new(layout),
            seed: None,
            allow_generated_seed: false,
            layout_core_one: true,
        },
    ))
}

#[cfg(feature = "convert")]
fn prepare_replay_session(
    simulation: &Arc<SimulationCatalog>,
    title: String,
    file_hash: &str,
    bytes: &[u8],
    round_filter: Option<i32>,
) -> Result<PreparedSession> {
    let catalog = &simulation.document;
    let selected = CompiledCatalog::scope(catalog, || {
        mechcore_document::record::select_round(bytes, round_filter)
    })
    .map_err(Error::refused)?;
    if selected.synthetic {
        let layout = CompiledCatalog::scope(catalog, || {
            mechcore_document::layout_replay::read(bytes, selected.round)
        })
        .map_err(Error::refused)?;
        let round = layout.round;
        return Ok(PreparedSession {
            title,
            producer: "simulator",
            single_round: true,
            specs: vec![RoundSpec {
                round,
                key: spec_key("replay-layout", file_hash, 0, round, None),
                source: RoundSource::Layout {
                    simulation: Arc::clone(simulation),
                    layout: Box::new(layout),
                    seed: None,
                    allow_generated_seed: false,
                    layout_core_one: true,
                },
            }],
            warnings: Vec::new(),
        });
    }
    let converted = CompiledCatalog::scope(catalog, || {
        mechcore_document::convert::document(&catalog.economy, bytes)
    })
    .map_err(Error::refused)?;
    prepare_match_session(
        simulation,
        title,
        file_hash,
        converted.stated,
        round_filter,
        true,
    )
}

#[cfg(not(feature = "convert"))]
fn prepare_replay_session(
    _simulation: &Arc<SimulationCatalog>,
    _title: String,
    _file_hash: &str,
    _bytes: &[u8],
    _round_filter: Option<i32>,
) -> Result<PreparedSession> {
    Err(Error::refused(
        "external replay support requires the `convert` Cargo feature",
    ))
}

fn prepare_match_session(
    simulation: &Arc<SimulationCatalog>,
    title: String,
    file_hash: &str,
    stated: mechcore_document::opening::Stated,
    round_filter: Option<i32>,
    verify_deal: bool,
) -> Result<PreparedSession> {
    let catalog = &simulation.document;
    catalog
        .require_build(Some(&stated.build))
        .map_err(Error::refused)?;
    let economy = &catalog.economy;
    if verify_deal {
        CompiledCatalog::scope(catalog, || {
            mechcore_document::opening::verify(economy, &stated).and_then(|opening| {
                mechcore_document::reinforcement::verify(economy, &stated, &opening)
            })
        })
        .map_err(Error::refused)?;
    }

    let stated = Arc::new(stated);
    let mut specs = Vec::new();
    let mut warnings = Vec::new();
    let mut research_history = [BTreeMap::new(), BTreeMap::new()];
    let mut matched_unplayable_round = false;

    for (turn_index, turn) in stated.turns.iter().enumerate() {
        let is_trailing_opening = turn_index + 1 == stated.turns.len() && !stated.ends_on_actions;
        let conceded = turn
            .actions
            .blue
            .iter()
            .chain(&turn.actions.red)
            .any(|action| matches!(action, mechcore_document::r#match::Action::Concede));
        if is_trailing_opening || conceded {
            if round_filter == Some(turn.round) {
                matched_unplayable_round = true;
            }
            continue;
        }

        let deployment = CompiledCatalog::scope(catalog, || {
            mechcore_document::project::deployment(
                economy,
                &turn.state,
                &turn.actions,
                turn.round,
                stated.map_id,
                stated.seed,
            )
        })
        .map_err(Error::refused)?;
        warnings.extend(deployment.warnings.iter().cloned());
        let (rosters, sides, arsenals) = CompiledCatalog::scope(catalog, || {
            let rosters =
                match_rosters(catalog, &deployment, turn, &stated, &mut research_history)?;
            let sides = [deployment.state.blue.clone(), deployment.state.red.clone()];
            let arsenals = [arsenal(catalog, &sides[0]), arsenal(catalog, &sides[1])];
            Ok::<_, Error>((rosters, sides, arsenals))
        })?;

        if round_filter.is_some_and(|target| target != turn.round) {
            continue;
        }
        specs.push(RoundSpec {
            round: turn.round,
            key: spec_key("match", file_hash, turn_index, turn.round, None),
            source: RoundSource::MatchRound(Box::new(MatchRoundData {
                simulation: Arc::clone(simulation),
                stated: Arc::clone(&stated),
                turn_index,
                deployment_layout: deployment.layout,
                sides,
                rosters,
                arsenals,
            })),
        });
    }

    if specs.is_empty() {
        if let Some(target) = round_filter {
            return Err(Error::refused(if matched_unplayable_round {
                format!("round {target} holds no completed deployment to convert")
            } else {
                format!(
                    "this match holds no round {target}; it holds {} of them",
                    stated.turns.len()
                )
            }));
        }
        return Err(Error::refused(
            "this match holds no completed deployment to play",
        ));
    }

    Ok(PreparedSession {
        title,
        producer: "simulator",
        single_round: round_filter.is_some(),
        specs,
        warnings,
    })
}

fn spec_key(
    domain: &str,
    file_hash: &str,
    turn_index: usize,
    round: i32,
    seed: Option<i32>,
) -> String {
    let seed_tag = seed.map_or_else(|| "none".to_owned(), |value| value.to_string());
    blake3::hash(format!("{domain}:{file_hash}:{turn_index}:{round}:{seed_tag}").as_bytes())
        .to_hex()
        .to_string()
}

/// Computes the complete [`Timeline`] for one [`RoundSpec`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] if reading or simulating the
/// round is refused by rules or unmodeled mechanics, or
/// [`crate::error::ErrorKind::Failed`] on internal errors.
pub fn compute_round(spec: &RoundSpec) -> Result<ComputedRound> {
    let never_cancel = AtomicBool::new(false);
    compute_round_cancellable(spec, &never_cancel)
}

/// Computes the complete [`Timeline`] for one [`RoundSpec`] with cooperative
/// cancellation polled between simulation ticks.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] if reading or simulating the round is
/// refused by rules or unmodeled mechanics, or
/// [`crate::error::ErrorKind::Failed`] on internal errors.
pub fn compute_round_cancellable(spec: &RoundSpec, cancel: &AtomicBool) -> Result<ComputedRound> {
    match &spec.source {
        RoundSource::Layout {
            simulation,
            layout,
            seed,
            allow_generated_seed,
            layout_core_one,
        } => {
            let mut options = SimulationOptions::default()
                .with_seed(*seed)
                .with_parallelism(Parallelism::Serial)
                .with_cancel(cancel);
            if *allow_generated_seed {
                options = options.allow_generated_seed();
            }
            let mut warnings = Vec::new();
            let builder = TimelineBuilder::new(&simulation.document).with_warnings(&mut warnings);
            let streamed =
                mechcore_simulation::simulate_into_pipelined(simulation, layout, &options, builder)
                    .map_err(|error| Error::from_simulation(&error))?;
            let mut timeline = streamed
                .output
                .ok_or_else(|| Error::failed("timeline builder stopped simulation early"))?;
            if *layout_core_one {
                for core in &mut timeline.cores {
                    core.begin = Some(1);
                    core.maximum = Some(1);
                }
            }
            Ok(ComputedRound {
                producer: "simulator",
                seed: Some(streamed.seed),
                seed_source: Some(streamed.seed_source),
                timeline,
                warnings,
            })
        }
        RoundSource::MatchRound(data) => {
            let (timeline, warnings) = compute_match_round(
                &data.simulation,
                &data.stated.turns[data.turn_index],
                &data.stated,
                &data.deployment_layout,
                [&data.sides[0], &data.sides[1]],
                data.rosters.clone(),
                data.arsenals.clone(),
                cancel,
            )?;
            Ok(ComputedRound {
                producer: "simulator",
                seed: Some(data.stated.seed),
                seed_source: Some("match"),
                timeline,
                warnings,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_match_round(
    simulation: &SimulationCatalog,
    turn: &mechcore_document::r#match::Turn,
    stated: &mechcore_document::opening::Stated,
    deployment_layout: &Layout,
    sides: [&mechcore_document::r#match::SideState; 2],
    rosters: [Vec<RosterEntry>; 2],
    arsenals: [Arsenal; 2],
    cancel: &AtomicBool,
) -> Result<(Timeline, Vec<String>)> {
    let catalog = &simulation.document;
    let economy = &catalog.economy;
    catalog
        .require_build(Some(&stated.build))
        .map_err(Error::refused)?;
    let options = SimulationOptions::default()
        .with_parallelism(Parallelism::Serial)
        .with_cancel(cancel);
    let mut warnings = Vec::new();
    let builder = TimelineBuilder::new(catalog).with_warnings(&mut warnings);
    let streamed = mechcore_simulation::simulate_into_pipelined(
        simulation,
        deployment_layout,
        &options,
        builder,
    )
    .map_err(|error| Error::from_simulation(&error))?;
    let mut timeline = streamed
        .output
        .ok_or_else(|| Error::failed("timeline builder stopped simulation early"))?;
    let formation_ids: BTreeMap<(u32, i32), u64> = timeline
        .formations
        .iter()
        .map(|f| ((f.team, f.placement_index), f.formation_id))
        .collect();
    timeline.opening = CompiledCatalog::scope(catalog, || {
        opening_from_match(
            catalog,
            [&turn.state.blue, &turn.state.red],
            &turn.actions,
            turn.state.reinforce_offers.as_ref(),
            &formation_ids,
        )
    })
    .map_err(|error| {
        Error::failed(format!(
            "cannot project round {}'s opening state: {error}",
            turn.round
        ))
    })?;
    let (open_x, open_z) = timeline.opening.reach();
    timeline.field.half_width = timeline.field.half_width.max(open_x + MARGIN);
    timeline.field.half_depth = timeline.field.half_depth.max(open_z + MARGIN);
    timeline.rosters = rosters;
    timeline.arsenals = arsenals;
    let opening_sides = [&turn.state.blue, &turn.state.red];
    for ((core, open_side), state) in timeline.cores.iter_mut().zip(opening_sides).zip(sides) {
        core.tower_cards = tower_cards_with_opening(
            catalog,
            &state.energy_tower_skills,
            &state.blueprints,
            Some(&open_side.energy_tower_skills),
            Some(&open_side.blueprints),
        );
    }
    for (seat, (header, state)) in [
        (&stated.blue, &turn.state.blue),
        (&stated.red, &turn.state.red),
    ]
    .into_iter()
    .enumerate()
    {
        let core = &mut timeline.cores[seat];
        core.begin = Some(state.reactor_core);
        core.supply = sides[seat].supply;
        core.maximum = header.opening.as_ref().and_then(|opening| {
            let base = header.reactor_core?;
            let team = economy.advance_team(opening.taken.team)?;
            let specialist = economy.advance_team(opening.taken.specialist)?;
            Some(base + team.reactor_core + specialist.reactor_core)
        });
    }
    Ok((timeline, warnings))
}

/// Computes a single-round [`Timeline`] directly from a standalone [`Layout`].
///
/// # Errors
///
/// Propagates cancellation, build mismatch, layout validation, or simulation
/// refusal errors.
pub(crate) fn timeline_from_layout_with(
    simulation: &SimulationCatalog,
    layout: &Layout,
    seed: Option<i32>,
    parallelism: Parallelism,
    cancel: &AtomicBool,
) -> Result<ComputedRound> {
    simulation
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;
    let options = SimulationOptions::default()
        .with_seed(seed)
        .with_parallelism(parallelism)
        .with_cancel(cancel)
        .allow_generated_seed();
    let mut warnings = Vec::new();
    let builder = TimelineBuilder::new(&simulation.document).with_warnings(&mut warnings);
    let streamed =
        mechcore_simulation::simulate_into_pipelined(simulation, layout, &options, builder)
            .map_err(|error| Error::from_simulation(&error))?;
    let mut timeline = streamed
        .output
        .ok_or_else(|| Error::failed("timeline builder stopped simulation early"))?;
    for core in &mut timeline.cores {
        core.begin = Some(1);
        core.maximum = Some(1);
    }
    Ok(ComputedRound {
        producer: "simulator",
        seed: Some(streamed.seed),
        seed_source: Some(streamed.seed_source),
        timeline,
        warnings,
    })
}

/// Computes a single-round [`Timeline`] directly from a round-opening
/// [`StateContext`], validated [`TurnActions`], closing deployed side states,
/// and projected combat [`Layout`].
///
/// # Errors
///
/// Propagates cancellation, build mismatch, simulation refusal, or opening
/// projection errors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn timeline_from_state_with(
    simulation: &SimulationCatalog,
    ctx: &StateContext,
    actions: &mechcore_document::r#match::TurnActions,
    deployed_sides: [&mechcore_document::r#match::SideState; 2],
    layout: &Layout,
    seed: i32,
    seed_source: &'static str,
    parallelism: Parallelism,
    cancel: &AtomicBool,
) -> Result<ComputedRound> {
    let catalog = &simulation.document;
    catalog
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;
    let opening_state = ctx.round_state();
    let opening_sides = [&opening_state.blue, &opening_state.red];
    let loadouts = match &ctx.state.body {
        mechcore_document::standalone::StandaloneBody::Round(round) => [
            round.tech_loadout[0].as_ref(),
            round.tech_loadout[1].as_ref(),
        ],
        mechcore_document::standalone::StandaloneBody::Opening(_) => [None, None],
    };
    let mut research_history = [BTreeMap::new(), BTreeMap::new()];
    let (rosters, arsenals) = CompiledCatalog::scope(catalog, || {
        let rosters = side_rosters(
            catalog,
            [&layout.blue, &layout.red],
            opening_sides,
            deployed_sides,
            actions,
            ctx.offers(),
            loadouts,
            &mut research_history,
        )?;
        let arsenals = [
            arsenal(catalog, deployed_sides[0]),
            arsenal(catalog, deployed_sides[1]),
        ];
        Ok::<_, Error>((rosters, arsenals))
    })?;

    let options = SimulationOptions::default()
        .with_seed(Some(seed))
        .with_parallelism(parallelism)
        .with_cancel(cancel);
    let mut warnings = Vec::new();
    let builder = TimelineBuilder::new(catalog).with_warnings(&mut warnings);
    let streamed =
        mechcore_simulation::simulate_into_pipelined(simulation, layout, &options, builder)
            .map_err(|error| Error::from_simulation(&error))?;
    let mut timeline = streamed
        .output
        .ok_or_else(|| Error::failed("timeline builder stopped simulation early"))?;
    let formation_ids: BTreeMap<(u32, i32), u64> = timeline
        .formations
        .iter()
        .map(|f| ((f.team, f.placement_index), f.formation_id))
        .collect();
    timeline.opening = CompiledCatalog::scope(catalog, || {
        opening_from_match(
            catalog,
            opening_sides,
            actions,
            ctx.offers(),
            &formation_ids,
        )
    })
    .map_err(|error| {
        Error::failed(format!(
            "cannot project round {}'s opening state: {error}",
            ctx.round()
        ))
    })?;
    let (open_x, open_z) = timeline.opening.reach();
    timeline.field.half_width = timeline.field.half_width.max(open_x + MARGIN);
    timeline.field.half_depth = timeline.field.half_depth.max(open_z + MARGIN);
    timeline.rosters = rosters;
    timeline.arsenals = arsenals;
    for ((core, open_side), state) in timeline
        .cores
        .iter_mut()
        .zip(opening_sides)
        .zip(deployed_sides)
    {
        core.tower_cards = tower_cards_with_opening(
            catalog,
            &state.energy_tower_skills,
            &state.blueprints,
            Some(&open_side.energy_tower_skills),
            Some(&open_side.blueprints),
        );
        core.begin = Some(open_side.reactor_core);
        core.supply = state.supply;
        core.maximum = None;
    }
    Ok(ComputedRound {
        producer: "simulator",
        seed: Some(streamed.seed),
        seed_source: Some(seed_source),
        timeline,
        warnings,
    })
}

/// Builds an enriched [`Timeline`] from any [`Recording`] against an explicit
/// [`CompiledCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] on build mismatch or
/// [`crate::error::ErrorKind::Failed`] when the recording cannot be read into a
/// timeline.
pub(crate) fn timeline_from_recording_with(
    catalog: &CompiledCatalog,
    recording: &dyn Recording,
) -> Result<(Timeline, Vec<String>)> {
    catalog
        .require_build(Some(recording.game_build()))
        .map_err(Error::refused)?;
    let mut warnings = Vec::new();
    let builder = TimelineBuilder::new(catalog).with_warnings(&mut warnings);
    let timeline = mechcore_mcfr::replay_recording_into(recording, builder)
        .map_err(|error| Error::failed(format!("cannot read the fight: {error}")))?
        .ok_or_else(|| Error::failed("timeline builder stopped replay early"))?;
    Ok((timeline, warnings))
}

/// Computes per-side match rosters with opening formation deltas, investment
/// totals, and historical technology purchase prices.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when replaying deployment
/// actions for historical prices fails.
fn match_rosters(
    catalog: &mechcore_document::CompiledCatalog,
    deployment: &mechcore_document::project::Deployment,
    turn: &mechcore_document::r#match::Turn,
    stated: &mechcore_document::opening::Stated,
    research_history: &mut [BTreeMap<i32, i32>; 2],
) -> Result<[Vec<RosterEntry>; 2]> {
    side_rosters(
        catalog,
        [&deployment.layout.blue, &deployment.layout.red],
        [&turn.state.blue, &turn.state.red],
        [&deployment.state.blue, &deployment.state.red],
        &turn.actions,
        turn.state.reinforce_offers.as_ref(),
        [
            Some(&stated.blue.tech_loadout),
            Some(&stated.red.tech_loadout),
        ],
        research_history,
    )
}

#[allow(clippy::too_many_arguments)]
fn side_rosters(
    catalog: &mechcore_document::CompiledCatalog,
    layouts: [&mechcore_document::layout::Side; 2],
    opening_sides: [&mechcore_document::r#match::SideState; 2],
    deployed_sides: [&mechcore_document::r#match::SideState; 2],
    actions: &mechcore_document::r#match::TurnActions,
    offers: Option<&mechcore_document::r#match::Offers>,
    loadouts: [Option<&BTreeMap<i32, Vec<i32>>>; 2],
    research_history: &mut [BTreeMap<i32, i32>; 2],
) -> Result<[Vec<RosterEntry>; 2]> {
    let economy = &catalog.economy;
    let mut rosters = std::array::from_fn(|seat| {
        unit_roster_with(
            catalog,
            layouts[seat],
            &deployed_sides[seat].unlocked_units,
            loadouts[seat],
        )
    });
    for seat in 0..2 {
        let (opening, side_actions) = if seat == 0 {
            (opening_sides[0], &actions.blue)
        } else {
            (opening_sides[1], &actions.red)
        };
        remember_research_prices(
            economy,
            opening,
            side_actions,
            seat == 1,
            offers,
            &mut research_history[seat],
        )
        .map_err(Error::refused)?;
        for row in &mut rosters[seat] {
            row.investment_supply = unit_investment(
                catalog,
                deployed_sides[seat],
                &row.kind,
                &research_history[seat],
            );
            row.count_before = Some(
                opening
                    .active_units()
                    .filter(|unit| unit.type_name == row.kind)
                    .count(),
            );
            for tech in &mut row.techs {
                let tech_id = catalog
                    .raw
                    .technologies
                    .get(&row.kind)
                    .and_then(|map| map.get(&tech.key))
                    .map(|spec| spec.id);
                tech.activated_this_round =
                    tech.active && tech_id.is_some_and(|id| !opening.techs.contains(&id));
                tech.purchase_supply = tech_id.and_then(|id| {
                    if tech.active {
                        research_history[seat].get(&id).copied()
                    } else {
                        mechcore_document::transition::technology_price(
                            economy,
                            deployed_sides[seat],
                            id,
                        )
                    }
                });
            }
        }
    }
    Ok(rosters)
}

fn unit_investment(
    catalog: &CompiledCatalog,
    state: &mechcore_document::r#match::SideState,
    kind: &str,
    research_history: &BTreeMap<i32, i32>,
) -> i64 {
    let formations: i64 = state
        .active_units()
        .filter(|unit| unit.type_name == kind)
        .filter_map(|unit| unit.value)
        .map(i64::from)
        .sum();
    let technologies: i64 = state
        .techs
        .iter()
        .filter(|id| {
            catalog
                .technology_owner(**id)
                .and_then(|unit_id| catalog.unit_type_from_id(unit_id))
                .is_some_and(|(name, _)| name == kind)
        })
        .filter_map(|id| research_history.get(id))
        .copied()
        .map(i64::from)
        .sum();
    formations + technologies
}

/// Replays deployment decisions in recorded order to capture exact historical
/// technology purchase prices before any later discounts apply.
///
/// # Errors
///
/// Returns an error string if any decision transition is rejected by the economy.
fn remember_research_prices(
    economy: &mechcore_document::economy::Economy,
    opening: &mechcore_document::r#match::SideState,
    actions: &[mechcore_document::r#match::Action],
    red: bool,
    offers: Option<&mechcore_document::r#match::Offers>,
    history: &mut BTreeMap<i32, i32>,
) -> std::result::Result<(), String> {
    history.retain(|id, _| opening.techs.contains(id));
    let mut state = opening.clone();
    for action in actions {
        let next = mechcore_document::transition::deployed(
            economy,
            &state,
            std::slice::from_ref(action),
            red,
            offers,
        )
        .map_err(|error| error.to_string())?;
        if let mechcore_document::r#match::Action::UpgradeTechnology { tech, .. } = action {
            history.insert(*tech, state.supply - next.supply);
        }
        state = next;
    }
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "mechabellum-tests")]
mod tests {
    use super::*;
    use mechcore_document::r#match::{Action, Offers, ReinforceChoice, SideState};

    #[test]
    fn research_history_preserves_cost_before_later_discounts_and_across_rounds() {
        let catalog = CompiledCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(catalog);
        let economy = &catalog.economy;
        let opening = SideState {
            supply: 5000,
            ..SideState::default()
        };
        let early = [Action::UpgradeTechnology {
            unit: 5,
            tech: 1109,
        }];
        let mut history = BTreeMap::new();
        remember_research_prices(economy, &opening, &early, false, None, &mut history).unwrap();
        let after_research =
            mechcore_document::transition::deployed(economy, &opening, &early, false, None)
                .unwrap();
        let next_opening = SideState {
            reinforce_choice: Some(Offers::UNANSWERED),
            ..after_research
        };
        let offers = Offers {
            dealt: vec![20003],
            refund: 50,
        };
        let actions = [
            Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(20003),
            },
            Action::UpgradeTechnology { unit: 5, tech: 905 },
        ];
        remember_research_prices(
            economy,
            &next_opening,
            &actions,
            false,
            Some(&offers),
            &mut history,
        )
        .unwrap();
        let next = mechcore_document::transition::deployed(
            economy,
            &next_opening,
            &actions,
            false,
            Some(&offers),
        )
        .unwrap();
        assert_eq!(
            mechcore_document::transition::technology_price(economy, &next, 3005),
            Some(550)
        );
        remember_research_prices(economy, &next, &[], false, None, &mut history).unwrap();
        assert_eq!(history[&1109], 150);
        assert_eq!(history[&905], 350);
    }

    #[test]
    fn an_existing_technology_without_history_has_no_invented_purchase_price() {
        let catalog = CompiledCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(catalog);
        let economy = &catalog.economy;
        let opening = SideState {
            techs: vec![1109],
            ..SideState::default()
        };
        let mut history = BTreeMap::new();
        remember_research_prices(economy, &opening, &[], false, None, &mut history).unwrap();
        assert!(!history.contains_key(&1109));
    }
}
