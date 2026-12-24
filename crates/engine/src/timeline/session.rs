//! Multi-input timeline session preparation and round computation.
//!
//! Turns any playable document (`layout`, `fight`, `match`, or `grbr`)
//! into a [`PreparedSession`] of [`RoundSpec`]s, then simulates each round's
//! [`Timeline`] on demand (with `S(0)` opening deployment diffs, rosters,
//! arsenals, tower cards, survivor score sources, and native MCFR skill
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
    simulate::{Parallelism, Record, SimulationOptions, simulate_with},
    timeline::{
        Arsenal, MARGIN, RosterEntry, ScoreSource, Timeline, arsenal, opening_from_match,
        timeline_with, tower_cards_with_opening, unit_roster_with,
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
pub fn prepare_session_with(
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
            prepare_grbr_session(simulation, title, &file_hash, bytes, round_filter)
        }
        DocumentKind::Mcfr => Err(Error::refused(
            "cannot build a playback timeline from an mcfr recording; simulate from layout, fight, match, or grbr",
        )),
        DocumentKind::State | DocumentKind::Action => Err(Error::refused(format!(
            "cannot build a playback timeline from a {} document",
            kind.name()
        ))),
    }
}

/// Prepares a [`PreparedSession`] from a recognized document kind, its path
/// (used for title fallback and layout relative context), and raw bytes.
///
/// Older-build `layout`, `fight`, and `match` documents are transparently
/// upgraded to `GAME_VERSION`. Offline `.mcfr` recordings are refused:
/// downstream playback computes timelines strictly by simulating `layout`,
/// `fight`, `match`, or `grbr` documents.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Usage`] if `seed` is passed for a
/// non-layout kind, [`crate::error::ErrorKind::Refused`] if the kind is not
/// playable, the document is invalid, or no playable round exists, and
/// [`crate::error::ErrorKind::Failed`] on internal errors.
pub fn prepare_session(
    kind: DocumentKind,
    input: &Path,
    bytes: &[u8],
    seed: Option<i32>,
    round_filter: Option<i32>,
) -> Result<PreparedSession> {
    let simulation =
        SimulationCatalog::embedded().map_err(|error| Error::failed(error.to_string()))?;
    prepare_session_with(simulation, kind, input, bytes, seed, round_filter)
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
fn prepare_grbr_session(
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
                key: spec_key("grbr-layout", file_hash, 0, round, None),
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
fn prepare_grbr_session(
    _simulation: &Arc<SimulationCatalog>,
    _title: String,
    _file_hash: &str,
    _bytes: &[u8],
    _round_filter: Option<i32>,
) -> Result<PreparedSession> {
    Err(Error::refused(
        "native GRBR replay support requires the `convert` Cargo feature",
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
        let rosters = match_rosters(catalog, &deployment, turn, &stated, &mut research_history)?;
        let sides = [deployment.state.blue.clone(), deployment.state.red.clone()];
        let arsenals = [arsenal(&sides[0]), arsenal(&sides[1])];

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
            let result = simulate_with(simulation, layout, Record::Memory, &options)?;
            let recording = result
                .recording
                .ok_or_else(|| Error::failed("the simulator kept no recording of the fight"))?;
            let (mut timeline, warnings) =
                timeline_from_recording_with(&simulation.document, &recording)?;
            if *layout_core_one {
                for core in &mut timeline.cores {
                    core.begin = Some(1);
                    core.maximum = Some(1);
                }
            }
            Ok(ComputedRound {
                producer: "simulator",
                seed: Some(result.seed),
                seed_source: Some(result.seed_source),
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
    let (_, recording) = crate::simulate::simulate_recording_with(
        simulation,
        deployment_layout,
        None,
        Parallelism::Serial,
        cancel,
    )?;
    let (mut timeline, warnings) = timeline_from_recording_with(catalog, &recording)?;
    let formation_ids: BTreeMap<(u32, i32), u64> = recording
        .identities()
        .formations
        .iter()
        .map(|f| ((f.team_id, f.placement_index), f.formation_id))
        .collect();
    timeline.opening = opening_from_match(
        catalog,
        [&turn.state.blue, &turn.state.red],
        &turn.actions,
        turn.state.reinforce_offers.as_ref(),
        &formation_ids,
    )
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
        core.name = header.name.clone().unwrap_or_else(|| core.name.clone());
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

/// Builds an enriched [`Timeline`] from any [`Recording`] against an explicit
/// [`CompiledCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] on build mismatch or
/// [`crate::error::ErrorKind::Failed`] when the recording cannot be read into a
/// timeline.
pub fn timeline_from_recording_with(
    catalog: &CompiledCatalog,
    recording: &dyn Recording,
) -> Result<(Timeline, Vec<String>)> {
    catalog
        .require_build(Some(recording.game_build()))
        .map_err(Error::refused)?;
    let mut timeline = timeline_with(catalog, recording)
        .map_err(|error| Error::failed(format!("cannot read the fight: {error}")))?;
    let mut warnings = Vec::new();
    let scores =
        deployed_levels(recording).and_then(|levels| score_sources(catalog, recording, &levels));
    match scores {
        Ok(sources) => timeline.score_sources = sources,
        Err(error) => warnings.push(format!(
            "cannot attribute settlement to survivors; showing team totals: {}",
            error.reason()
        )),
    }
    Ok((timeline, warnings))
}

/// Builds an enriched [`Timeline`] from any [`Recording`] (including deployed
/// levels and survivor score attribution). Returns non-fatal degradation
/// warnings alongside the timeline.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] on build mismatch or
/// [`crate::error::ErrorKind::Failed`] when the recording cannot be read into a
/// timeline.
pub fn timeline_from_recording(recording: &dyn Recording) -> Result<(Timeline, Vec<String>)> {
    let catalog = crate::catalog::compiled()?;
    timeline_from_recording_with(catalog, recording)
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
    let economy = &catalog.economy;
    let sides = [&deployment.state.blue, &deployment.state.red];
    let layouts = [&deployment.layout.blue, &deployment.layout.red];
    let loadouts = [&stated.blue.tech_loadout, &stated.red.tech_loadout];
    let mut rosters = std::array::from_fn(|seat| {
        unit_roster_with(
            catalog,
            layouts[seat],
            &sides[seat].unlocked_units,
            Some(loadouts[seat]),
        )
    });
    for seat in 0..2 {
        let (opening, actions) = if seat == 0 {
            (&turn.state.blue, &turn.actions.blue)
        } else {
            (&turn.state.red, &turn.actions.red)
        };
        remember_research_prices(
            economy,
            opening,
            actions,
            seat == 1,
            turn.state.reinforce_offers.as_ref(),
            &mut research_history[seat],
        )
        .map_err(Error::refused)?;
        for row in &mut rosters[seat] {
            row.investment_supply =
                unit_investment(catalog, sides[seat], &row.kind, &research_history[seat]);
            row.count_before = Some(
                opening
                    .active_units()
                    .filter(|unit| unit.type_name == row.kind)
                    .count(),
            );
            for tech in &mut row.techs {
                tech.activated_this_round = tech.active && !opening.techs.contains(&tech.id);
                tech.purchase_supply = if tech.active {
                    research_history[seat].get(&tech.id).copied()
                } else {
                    mechcore_document::transition::technology_price(economy, sides[seat], tech.id)
                };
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

/// Match by original unit ID so control and rebirth retain the deployment level.
fn deployed_levels(recording: &dyn Recording) -> Result<BTreeMap<u64, Option<i32>>> {
    recording
        .identities()
        .units
        .iter()
        .filter(|u| matches!(u.origin, mechcore_mcfr::UnitOrigin::Deployed { .. }))
        .map(|u| {
            i32::try_from(u.level)
                .map(|level| (u.unit_id, Some(level)))
                .map_err(|_| Error::refused("deployment level out of range"))
        })
        .collect()
}

/// Computes per-survivor reactor score contributions and checks that their sum
/// matches the recording's settled team totals.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when the terminal snapshot is
/// absent, a unit score cannot be evaluated, or the attributed sum disagrees
/// with recorded settlement.
fn score_sources(
    catalog: &CompiledCatalog,
    recording: &dyn Recording,
    levels: &BTreeMap<u64, Option<i32>>,
) -> Result<Vec<ScoreSource>> {
    use mechcore_document::reactor_damage::Survivor;
    let tick = recording.terminal_tick();
    let final_state = recording
        .state(tick)
        .map(std::borrow::Cow::into_owned)
        .map_err(|error| Error::refused(format!("recording has no tick {tick}: {error}")))?;
    let mut sources = Vec::new();
    for unit in final_state
        .live_units
        .iter()
        .filter(|u| u.active && u.life.current > 0)
    {
        let level = levels.get(&unit.unit_id);
        let value = catalog
            .reactor_damage_score(Survivor {
                unit_type: unit.unit_type_id,
                level: level.copied().flatten(),
                support: level.is_none(),
                reborn: unit.rebirth_count > 0,
                team_changed: unit.team_id != unit.original_team_id,
            })
            .map_err(Error::refused)?;
        if value > 0 {
            let cm = |v: i64| i64::try_from((i128::from(v) * 100 + (1 << 31)) >> 32).unwrap_or(0);
            sources.push(ScoreSource {
                unit: unit.unit_id,
                team: unit.team_id,
                score: value,
                x: cm(unit.position.x),
                y: cm(unit.position.y),
                z: cm(unit.position.z),
            });
        }
    }
    for team in [0, 1] {
        let total: i64 = sources
            .iter()
            .filter(|s| s.team == team)
            .map(|s| s.score)
            .sum();
        let recorded = i64::from(recording.settlement().teams[team as usize].score);
        if total != recorded {
            return Err(Error::refused(format!(
                "team {team} survivor scores total {total}, settlement records {recorded}"
            )));
        }
    }
    sources.sort_by_key(|s| s.unit);
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_document::r#match::{Action, Offers, ReinforceChoice, SideState};

    #[test]
    fn research_history_preserves_cost_before_later_discounts_and_across_rounds() {
        let economy = mechcore_document::economy::Economy::embedded().unwrap();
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
        let economy = mechcore_document::economy::Economy::embedded().unwrap();
        let opening = SideState {
            techs: vec![1109],
            ..SideState::default()
        };
        let mut history = BTreeMap::new();
        remember_research_prices(economy, &opening, &[], false, None, &mut history).unwrap();
        assert!(!history.contains_key(&1109));
    }
}
