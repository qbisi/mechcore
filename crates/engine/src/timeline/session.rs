//! Single-round `Layout`-driven timeline session preparation and execution.
//!
//! Projects playable documents (`layout`, `fight`, `match`, or external replay)
//! into per-round [`Layout`] [`RoundSpec`]s and runs each round directly
//! through `mechcore_simulation::simulate_annotated_into_pipelined` into
//! [`TimelineBuilder`], producing pure `S(0)`-based v3 [`Timeline`]s.

use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

use mechcore_document::Layout;
use mechcore_simulation::SimulationCatalog;

use crate::{
    document::DocumentKind,
    error::{Error, Result},
    simulate::{Parallelism, SimulationOptions},
    timeline::{Timeline, TimelineBuilder},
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
    simulation: Arc<SimulationCatalog>,
    layout: Box<Layout>,
    seed: Option<i32>,
    seed_source_override: Option<&'static str>,
    allow_generated_seed: bool,
}

/// A computed round timeline with provenance metadata and non-fatal warnings.
pub struct ComputedRound {
    pub producer: &'static str,
    pub seed: Option<i32>,
    pub seed_source: Option<&'static str>,
    pub timeline: Timeline,
    pub warnings: Vec<String>,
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
                prepare_match_session(simulation, title, &file_hash, &stated, round_filter, true)
            } else {
                let stated = catalog
                    .adapt_match_all_rounds(bytes)
                    .map_err(Error::refused)?;
                prepare_match_session(simulation, title, &file_hash, &stated, round_filter, false)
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
    Ok(PreparedSession {
        title,
        producer: "simulator",
        single_round: true,
        specs: vec![RoundSpec {
            round,
            key: spec_key("layout", file_hash, 0, round, seed),
            simulation: Arc::clone(simulation),
            layout: Box::new(layout),
            seed,
            seed_source_override: None,
            allow_generated_seed: true,
        }],
        warnings: Vec::new(),
    })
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
    Ok(PreparedSession {
        title,
        producer: "simulator",
        single_round: true,
        specs: vec![RoundSpec {
            round,
            key: spec_key("fight", file_hash, 0, round, None),
            simulation: Arc::clone(simulation),
            layout: Box::new(layout),
            seed: None,
            seed_source_override: None,
            allow_generated_seed: false,
        }],
        warnings: Vec::new(),
    })
}

#[cfg(feature = "convert")]
fn prepare_replay_session(
    simulation: &Arc<SimulationCatalog>,
    title: String,
    file_hash: &str,
    bytes: &[u8],
    round_filter: Option<i32>,
) -> Result<PreparedSession> {
    use mechcore_document::CompiledCatalog;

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
                simulation: Arc::clone(simulation),
                layout: Box::new(layout),
                seed: None,
                seed_source_override: None,
                allow_generated_seed: false,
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
        &converted.stated,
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
    stated: &mechcore_document::opening::Stated,
    round_filter: Option<i32>,
    verify_deal: bool,
) -> Result<PreparedSession> {
    use mechcore_document::CompiledCatalog;

    let catalog = &simulation.document;
    catalog
        .require_build(Some(&stated.build))
        .map_err(Error::refused)?;
    let economy = &catalog.economy;
    if verify_deal {
        CompiledCatalog::scope(catalog, || {
            mechcore_document::opening::verify(economy, stated).and_then(|opening| {
                mechcore_document::reinforcement::verify(economy, stated, &opening)
            })
        })
        .map_err(Error::refused)?;
    }

    let mut specs = Vec::new();
    let mut warnings = Vec::new();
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

        if round_filter.is_some_and(|target| target != turn.round) {
            continue;
        }
        specs.push(RoundSpec {
            round: turn.round,
            key: spec_key("match", file_hash, turn_index, turn.round, None),
            simulation: Arc::clone(simulation),
            layout: Box::new(deployment.layout),
            seed: Some(stated.seed),
            seed_source_override: Some("match"),
            allow_generated_seed: false,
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
/// Returns [`crate::error::ErrorKind::Refused`] if simulating the round is
/// refused by rules or unmodeled mechanics, or [`crate::error::ErrorKind::Failed`]
/// on internal errors.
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
/// [`crate::error::ErrorKind::Refused`] if simulating the round is refused by
/// rules or unmodeled mechanics, or [`crate::error::ErrorKind::Failed`] on
/// internal errors.
pub fn compute_round_cancellable(spec: &RoundSpec, cancel: &AtomicBool) -> Result<ComputedRound> {
    let mut options = SimulationOptions::default()
        .with_seed(spec.seed)
        .with_parallelism(Parallelism::Serial)
        .with_cancel(cancel);
    if spec.allow_generated_seed {
        options = options.allow_generated_seed();
    }
    let mut computed = simulate_timeline(&spec.simulation, &spec.layout, &options)?;
    if let Some(source) = spec.seed_source_override {
        computed.seed_source = Some(source);
    }
    Ok(computed)
}

fn simulate_timeline(
    simulation: &SimulationCatalog,
    layout: &Layout,
    options: &SimulationOptions<'_>,
) -> Result<ComputedRound> {
    let mut warnings = Vec::new();
    let builder = TimelineBuilder::new(&simulation.document, layout.clone().normalized())
        .with_warnings(&mut warnings);
    let streamed = mechcore_simulation::simulate_annotated_into_pipelined(
        simulation, layout, options, builder,
    )
    .map_err(|error| Error::from_simulation(&error))?;
    let timeline = streamed
        .output
        .ok_or_else(|| Error::failed("timeline builder stopped simulation early"))?;
    Ok(ComputedRound {
        producer: "simulator",
        seed: Some(streamed.seed),
        seed_source: Some(streamed.seed_source),
        timeline,
        warnings,
    })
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
    simulate_timeline(simulation, layout, &options)
}
