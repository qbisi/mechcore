//! `verify`: checks each file against the contract its own kind defines.
//!
//! A layout is checked by the shared static compiler. A match is checked
//! against its seed by predicting each opening and fighting rounds with
//! a following state or a declared result. A recording is checked by
//! simulating its embedded layout again. A fight document is checked by
//! fighting its projection with its seed, as `convert --to fight` does, and
//! comparing the result it states with the one the simulator arrives at.

use std::{
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use mechcore_document::fight::FightDifference;
use mechcore_engine::MechEngine;
use serde::Serialize;
use serde_json::Value;

use crate::cli::{Args, Failure, Outcome, ProfileSpec};
use crate::kind::{Kind, KindExt};

/// Checks each named file.
///
/// Paths come from the arguments, or from standard input one per line when
/// there are none, so a batch is a pipe rather than a flag:
///
/// ```text
/// mechcore verify layout.yaml
/// find work/replay/matches -name '*.yaml' | mechcore verify
/// ```
///
/// One report per input goes to standard output, one JSON object per line, a
/// refusal included. Standard error carries only what stops the run, so a file
/// that cannot be read is a report like any other and the rest of a batch still
/// runs. The exit code says whether every input was valid.
///
/// # Errors
///
/// Returns an error when no input is named at all or when the list of paths
/// cannot be read.
pub(crate) fn run(mut arguments: Args, profile: &ProfileSpec) -> Outcome {
    if arguments.flag("--worker")? {
        arguments.finish()?;
        let engine = profile.load_required("verify")?;
        return worker(&engine);
    }
    if arguments.flag("--candidate")? {
        let recordings = match (
            arguments.value("--game-recording")?,
            arguments.value("--simulator-recording")?,
        ) {
            (Some(game), Some(simulator)) => Some((PathBuf::from(game), PathBuf::from(simulator))),
            (None, None) => None,
            _ => {
                return Err(Failure::usage(
                    "--candidate takes both --game-recording and --simulator-recording together",
                ));
            }
        };
        let path = arguments.path("one fight document")?;
        arguments.finish()?;
        let engine = profile.load_required("verify")?;
        let report = candidate(&engine, &path, recordings)
            .unwrap_or_else(|error| Report::refused(&path, error.message));
        write_report(&report)?;
        return Ok(report.valid.into());
    }
    let paths = inputs(&mut arguments)?;
    arguments.finish()?;
    let engine = profile.load_required("verify")?;
    let mut valid = true;
    for path in paths {
        let report = check(&engine, &path);
        valid &= report.valid;
        write_report(&report)?;
    }
    Ok(valid.into())
}

fn write_report(report: &Report) -> Result<(), Failure> {
    println!(
        "{}",
        serde_json::to_string(report)
            .map_err(|error| Failure::failed(format!("cannot write the report: {error}")))?
    );
    Ok(())
}

/// Checks one file.
///
/// A file that cannot be read or is of a kind `verify` does not take is a
/// report like any other, so a batch goes on past it.
pub(crate) fn check(engine: &Arc<MechEngine>, path: &Path) -> Report {
    read(path)
        .and_then(|(kind, bytes)| check_input(engine, path, kind, &bytes))
        .unwrap_or_else(|error| Report::refused(path, error))
}

/// The paths to check: the arguments, or standard input one per line.
///
/// An empty argument list with a terminal on standard input is a mistake rather
/// than an empty batch, so it is refused instead of succeeding over nothing.
fn inputs(arguments: &mut Args) -> Result<Vec<PathBuf>, Failure> {
    let named: Vec<PathBuf> = arguments
        .operands()?
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if !named.is_empty() {
        return Ok(named);
    }
    if std::io::stdin().is_terminal() {
        return Err(Failure::usage(
            "expected <file>... after `verify`, or paths on standard input",
        ));
    }
    let mut piped = String::new();
    std::io::stdin()
        .read_to_string(&mut piped)
        .map_err(|error| {
            Failure::failed(format!("cannot read paths from standard input: {error}"))
        })?;
    Ok(piped
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect())
}

fn check_input(
    engine: &Arc<MechEngine>,
    path: &Path,
    kind: Kind,
    bytes: &[u8],
) -> Result<Report, String> {
    match kind {
        Kind::Match => {
            let stated = engine
                .stated_match(bytes)
                .map_err(|err| err.reason().to_owned())?
                .ok_or("the document names itself a match and holds no match stream")?;
            verify_match(engine, path, &stated)
        }
        Kind::Mcfr => verify_recording(engine, path),
        Kind::Fight => verify_fight(engine, path, bytes),
        Kind::Layout => verify_layout(engine, path, bytes),
        _ => unreachable!("read requires a verifiable kind"),
    }
}

/// Reads a file `verify` takes, and its kind.
fn read(path: &Path) -> Result<(Kind, Vec<u8>), String> {
    let (kind, bytes) = Kind::read(path).map_err(|failure| failure.reason().to_owned())?;
    kind.require("verify")
        .map_err(|failure| failure.reason().to_owned())?;
    Ok((kind, bytes))
}

fn verify_layout(engine: &Arc<MechEngine>, path: &Path, bytes: &[u8]) -> Result<Report, String> {
    let layout = mechcore_document::parse_layout_yaml_with(engine.rules(), bytes)?;
    let plan = mechcore_document::compile_layout_with(engine.rules(), layout)?;
    Ok(Report {
        schema: SCHEMA,
        valid: true,
        kind: "layout",
        path: path.display().to_string(),
        error: None,
        detail: serde_json::json!({
            "seed": plan.seed,
            "map": plan.map,
            "round": plan.round,
            "unit_count": plan.unit_count(),
            "construction_count": plan.construction_count(),
            "contraption_count": plan.contraption_count(),
            "standing_shield_count": plan.standing_shield_count(),
            "standing_oil_count": plan.standing_oil_count(),
        }),
    })
}

/// Simulates a recording's own layout again, and compares the two.
///
/// Agreement requires both the result hash and the identity manifest.
fn verify_recording(engine: &Arc<MechEngine>, path: &Path) -> Result<Report, String> {
    let recording = engine
        .open_recording(path)
        .map_err(|error| format!("cannot open {}: {}", path.display(), error.reason()))?;
    let never_cancel = std::sync::atomic::AtomicBool::new(false);
    let comparison = engine
        .compare_recording(&recording, &never_cancel)
        .map_err(|error| error.reason().to_owned())?;
    Ok(Report {
        schema: SCHEMA,
        valid: comparison.equal,
        kind: "mcfr",
        path: path.display().to_string(),
        error: (!comparison.equal).then(|| {
            if let Some(tick) = comparison.first_divergence {
                format!("the simulation parts from the recording at tick {tick}")
            } else if comparison.identities_equal == Some(false) {
                "the simulation's identity manifest differs from the recording's".to_owned()
            } else {
                "the simulation's result hash differs from the recording's".to_owned()
            }
        }),
        detail: serde_json::json!({ "comparison": comparison }),
    })
}

/// Fights a fight document's projection with its seed, and compares the
/// result the document states with the one the simulator arrives at.
///
/// The simulator's document is written onto the same projection, so the
/// layout fields agree by construction and every difference is a result
/// field and its trajectory. `source`, who fought it, is not compared.
///
/// A document names no tick of its fight, only the hash of all of them, so a
/// hash that differs says the trajectories part and not where: the recording
/// the document was read from answers that under `verify <mcfr>`.
fn verify_fight(engine: &Arc<MechEngine>, path: &Path, bytes: &[u8]) -> Result<Report, String> {
    let document = mechcore_document::parse_fight_yaml_with(engine.rules(), bytes)?.normalized();
    let report = |error: Option<String>, differences: Vec<FightDifference>| Report {
        schema: SCHEMA,
        valid: error.is_none(),
        kind: "fight",
        path: path.display().to_string(),
        error,
        detail: serde_json::json!({
            "source": document.source.as_str(),
            "seed": document.seed,
            "round": document.round,
            "compared": compared_parts(&document),
            "differences": differences,
        }),
    };
    let layout = mechcore_document::fight::project(&document);
    // An assert asks the recording, so a document with one has the simulator
    // write its recording where the query can open it.
    let staged = tempfile::Builder::new()
        .prefix("mechcore-verify-")
        .tempdir()
        .map_err(|error| format!("cannot stage the recording: {error}"))?;
    let recording = staged.path().join("fight.mcfr");
    let expanded = document.outcome.is_expanded();
    let options = mechcore_engine::SimulationOptions::default();
    let fought = if document.asserts.is_empty() {
        crate::convert::fought(
            engine,
            |record| engine.simulate_fight(&layout, record, &options),
            expanded,
        )
    } else {
        engine
            .simulate_fight(&layout, mechcore_engine::Record::File(&recording), &options)
            .map_err(Failure::from)
            .and_then(|_| {
                if expanded {
                    engine.recording_fight_expanded(&recording)
                } else {
                    engine.recording_fight(&recording)
                }
                .map_err(Failure::from)
            })
    };
    let simulated = match fought {
        Ok(simulated) => simulated.normalized(),
        Err(refused) => {
            return Ok(report(
                Some(format!(
                    "the simulator does not fight it: {}",
                    refused.reason()
                )),
                Vec::new(),
            ));
        }
    };
    let actual = mechcore_document::Fight {
        source: document.source,
        trajectory: document
            .trajectory
            .as_ref()
            .and(simulated.trajectory.clone()),
        asserts: answered(engine, &document.asserts, &recording)?,
        ..simulated
    };
    let (error, differences) = engine
        .scope(|| mechcore_document::fight::compare(&document, &actual, "the simulator's fight"))?;
    Ok(report(error, differences))
}

/// What a fight document states and so what `verify` compares: its outcome,
/// its asserts when it makes any, and its trajectory when it states one. A
/// document without a trajectory is held to the rest alone, so the fight it
/// is compared with is too.
fn compared_parts(document: &mechcore_document::Fight) -> Vec<&'static str> {
    std::iter::once("outcome")
        .chain((!document.asserts.is_empty()).then_some("asserts"))
        .chain(document.trajectory.is_some().then_some("trajectory"))
        .collect()
}

/// A document's asserts as `recording` answers them: each query, and the
/// rows the recording gives it.
fn answered(
    engine: &Arc<MechEngine>,
    asserts: &[mechcore_document::fight::Assert],
    recording: &Path,
) -> Result<Vec<mechcore_document::fight::Assert>, String> {
    if asserts.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(feature = "query")]
    {
        let mut queries = crate::query::Assertions::new(Some(Arc::clone(engine)));
        asserts
            .iter()
            .map(|assert| {
                Ok(mechcore_document::fight::Assert {
                    sql: assert.sql.clone(),
                    rows: Some(
                        queries
                            .rows(recording, &assert.sql)
                            .map_err(|failure| failure.reason().to_owned())?,
                    ),
                })
            })
            .collect()
    }
    #[cfg(not(feature = "query"))]
    {
        let _ = (engine, recording);
        Err("verifying fight SQL asserts requires the `query` Cargo feature".into())
    }
}

struct PairError {
    message: String,
    divergence: Option<Value>,
}
impl From<&str> for PairError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl From<String> for PairError {
    fn from(message: String) -> Self {
        Self {
            message,
            divergence: None,
        }
    }
}
impl PairError {
    fn mismatch(message: &str, field: &str, first_tick: Option<u32>) -> Self {
        Self {
            message: message.into(),
            divergence: Some(serde_json::json!({"field":field,"first_tick":first_tick})),
        }
    }
}

/// A batch can check a template and identify its queries before acquiring
/// the game. The same check runs again when the two recordings are ready.
fn candidate(
    engine: &Arc<MechEngine>,
    path: &Path,
    recordings: Option<(PathBuf, PathBuf)>,
) -> Result<Report, PairError> {
    let (kind, bytes) = read(path)?;
    if kind != Kind::Fight {
        return Err("--candidate requires a fight document".into());
    }
    let mut document =
        mechcore_document::parse_fight_yaml_with(engine.rules(), &bytes)?.normalized();
    if document.source != mechcore_document::fight::Source::Game {
        return Err("--candidate requires source: game".into());
    }
    if document.game_build != engine.game_build() {
        return Err("the fight is for a different game build".into());
    }
    let sql: Vec<_> = document.asserts.iter().map(|a| &a.sql).collect();
    let queries = serde_json::to_vec(&sql).map_err(|error| error.to_string())?;
    let mut report = Report {
        schema: SCHEMA,
        valid: true,
        kind: "fight",
        path: path.display().to_string(),
        error: None,
        detail: serde_json::json!({
            "source": document.source,
            "template": {
                "mcfr_format": mechcore_mcfr::MCFR_FORMAT,
                "hash_profile": mechcore_mcfr::HASH_PROFILE,
                "game_build": document.game_build,
                "sql_blake3": blake3::hash(&queries).to_hex().as_str(),
            }
        }),
    };
    if let Some((game, simulator)) = recordings {
        let recorded = checked_recordings(engine, &document, &game, &simulator)?;
        let format = if document.outcome.is_expanded() {
            mechcore_document::r#match::MatchFormat::Expanded
        } else {
            mechcore_document::r#match::MatchFormat::Compact
        };
        let yaml = engine.scope(|| {
            mechcore_document::fight::render_preserving_header(&bytes, recorded.clone(), format)
        })?;
        if mechcore_document::parse_fight_yaml_with(engine.rules(), yaml.as_bytes())?.normalized()
            != recorded
        {
            return Err("the candidate changed when written as YAML".into());
        }
        // Different profiles never yield comparable hashes. All other
        // changes, including a hash change within a profile, need review.
        if let (Some(previous), Some(next)) = (&mut document.trajectory, &recorded.trajectory)
            && previous.hash.profile != next.hash.profile
        {
            previous.hash.clone_from(&next.hash);
        }
        let (_, differences) = engine.scope(|| {
            mechcore_document::fight::compare(&document, &recorded, "the game's fight")
        })?;
        report.detail["differences"] = serde_json::json!(differences);
        report.detail["candidate"] = Value::String(yaml);
    }
    Ok(report)
}

fn checked_recordings(
    engine: &Arc<MechEngine>,
    document: &mechcore_document::Fight,
    game_path: &Path,
    simulator_path: &Path,
) -> Result<mechcore_document::Fight, PairError> {
    let layout = mechcore_document::fight::project(document);
    let (game, simulator) = checked_pair(engine, &layout, game_path, simulator_path)?;
    let read_fight = |reader: &mechcore_mcfr::McfrReader, path: &Path| {
        let mut fight = if document.outcome.is_expanded() {
            engine
                .read_outcome_expanded(reader)
                .and_then(crate::outcome::Reading::fight_expanded)
        } else {
            engine
                .read_outcome(reader)
                .and_then(crate::outcome::Reading::fight)
        }
        .map_err(|failure| failure.reason().to_owned())?
        .normalized();
        fight.map.clone_from(&document.map);
        fight.asserts = answered(engine, &document.asserts, path)?;
        Ok::<_, String>(fight)
    };
    let recorded = read_fight(&game, game_path)?;
    let simulated = read_fight(&simulator, simulator_path)?;
    if recorded.outcome != simulated.outcome
        || recorded.trajectory != simulated.trajectory
        || recorded.asserts != simulated.asserts
    {
        let field = if recorded.outcome != simulated.outcome {
            "outcome"
        } else if recorded.trajectory != simulated.trajectory {
            "trajectory"
        } else {
            "asserts"
        };
        return Err(PairError::mismatch(
            "the recordings give different outcomes, trajectories or assertion rows",
            field,
            None,
        ));
    }
    for (index, (before, after)) in document.asserts.iter().zip(&recorded.asserts).enumerate() {
        if after.rows.as_ref().is_some_and(Vec::is_empty)
            && !before.rows.as_ref().is_some_and(Vec::is_empty)
        {
            return Err(format!("asserts[{index}] unexpectedly returned no rows").into());
        }
    }
    Ok(recorded)
}

/// Checks opening layouts and every reinforcement draw using seeded setup,
/// then measures how much of each next opening the transition predicts, and
/// fights the rounds in order, holding each result to the next opening.
/// Choices must name predicted offers; the source replay authenticates them.
///
/// A match verifies only when every leaf outside the fight is predicted and
/// agrees: a field no rule predicts yet fails it as surely as a wrong one.
fn verify_match(
    engine: &Arc<MechEngine>,
    path: &Path,
    stated: &mechcore_document::r#match::Stated,
) -> Result<Report, String> {
    let mode = engine.mode().map_err(|err| err.reason().to_owned())?;
    mode.rules.require_build(Some(&stated.build))?;
    let checked = mechcore_engine::mode::opening::verify(mode, stated).and_then(|opening| {
        mechcore_engine::mode::reinforcement::verify(mode, stated, &opening)
            .map(|reinforcements| (opening, reinforcements))
    });
    let coverage = mechcore_engine::coverage::measure(
        mode,
        stated,
        match &checked {
            Ok((_, reinforcements)) => Ok(reinforcements),
            Err(error) => Err(error.as_str()),
        },
    );
    // Every round, projected from where it opens and from where it deploys,
    // has to be a layout the compiler takes: a match is what fights are run
    // from, so a round that cannot become one is not a match this build reads.
    let projected = checked
        .as_ref()
        .ok()
        .map(|_| mechcore_engine::mode::project::every_round(mode, stated));
    // Every round's fight, each from the position the match states for it,
    // so a round that does not agree does not keep the rounds after it from
    // being fought.
    let fights = checked.as_ref().ok().map(|_| {
        let options = mechcore_engine::SimulationOptions::default();
        mechcore_engine::coverage::fights(mode, stated, |layout| {
            crate::convert::fought(
                engine,
                |record| engine.simulate_fight(layout, record, &options),
                false,
            )
            .map_err(|failure| failure.reason().to_owned())
        })
    });
    if let Some(fights) = &fights {
        for round in &fights.rounds {
            if let mechcore_engine::coverage::Fought::Warning { warnings, .. } = round {
                for warning in warnings {
                    eprintln!("warning: {warning}");
                }
            }
        }
    }
    let error = match &checked {
        Err(error) => Some(error.clone()),
        Ok(_) if matches!(projected, Some(Err(_))) => projected.clone().and_then(Result::err),
        Ok(_) if !coverage.complete() => Some(format!(
            "transitions are not fully predicted: {} leaves unequal, {} unimplemented",
            coverage.total.unequal, coverage.total.unimplemented
        )),
        Ok(_) => fights.as_ref().and_then(|fights| {
            use mechcore_engine::coverage::Fought;
            fights.first_stop().map(|stopped| match stopped {
                Fought::Equal { .. } | Fought::Warning { .. } => {
                    unreachable!("a passing round does not stop a match")
                }
                Fought::NotProjected { round, reason } => {
                    format!("round {round} is not fought: {reason}")
                }
                Fought::Unsupported { round, reason } => {
                    format!("the simulator does not fight round {round}: {reason}")
                }
                Fought::Differs { round, differences } => format!(
                    "round {round}'s fight is not what the match says it decided: {}",
                    differences
                        .iter()
                        .map(|difference| format!("{} {}", difference.side, difference.path))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            })
        }),
    };
    let found = checked.as_ref().ok();
    Ok(Report {
        schema: SCHEMA,
        valid: error.is_none(),
        kind: "match",
        path: path.display().to_string(),
        error,
        detail: engine.scope(|| {
            serde_json::json!({
                "seed": stated.seed,
                "openings": 2,
                "map_id": stated.map_id,
                "prediction": found.map(|(opening, _)| opening),
                "reinforcement_rounds": found.map(|(_, checked)| checked.rounds.len()),
                "reinforcement_offers_checked": found.map(|(_, checked)| checked.offers_checked),
                "projected_layouts": projected.and_then(Result::ok),
                "reinforcements": found.map(|(_, checked)| &checked.rounds),
                "coverage": coverage,
                "fights": fights,
            })
        }),
    })
}

const SCHEMA: &str = "mechcore.verify-result";

/// What checking one file found.
#[derive(Serialize)]
pub(crate) struct Report {
    schema: &'static str,
    pub(crate) valid: bool,
    /// Which contract the file was checked against, or `unreadable` when it
    /// named none this build checks.
    kind: &'static str,
    pub(crate) path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(flatten)]
    detail: Value,
}

impl Report {
    fn refused(path: &Path, error: String) -> Self {
        Self {
            schema: SCHEMA,
            valid: false,
            kind: "unreadable",
            path: path.display().to_string(),
            error: Some(error),
            detail: Value::Null,
        }
    }
}

fn checked_pair(
    engine: &Arc<MechEngine>,
    layout: &mechcore_document::Layout,
    game_path: &Path,
    simulator_path: &Path,
) -> Result<(mechcore_mcfr::McfrReader, mechcore_mcfr::McfrReader), PairError> {
    use mechcore_mcfr::Producer;
    let open = |path: &Path, producer: Producer| {
        let reader = engine
            .open_recording(path)
            .map_err(|failure| failure.reason().to_owned())?;
        if reader.game_build() != engine.game_build() {
            return Err(format!("{} has the wrong game build", path.display()));
        }
        if reader.producer() != producer {
            return Err(format!(
                "{} must have producer {}",
                path.display(),
                producer.as_str()
            ));
        }
        let mut embedded = reader.layout().clone();
        let mut expected = layout.clone();
        let default_map = engine.rules().default_physical_map().to_owned();
        for layout in [&mut embedded, &mut expected] {
            layout.map.get_or_insert_with(|| default_map.clone());
        }
        if let Some(diff) = engine
            .scope(|| mechcore_document::diff::layout_differences(expected, embedded))?
            .first()
        {
            return Err(format!(
                "{} differs from the fight's layout in {}",
                path.display(),
                diff.path
            ));
        }
        Ok(reader)
    };
    let game = open(game_path, Producer::Game)?;
    let simulator = open(simulator_path, Producer::Simulator)?;
    if game.context() != simulator.context()
        || Some(game.context().match_seed) != layout.seed
        || Some(game.context().combat_round) != u32::try_from(layout.round).ok()
    {
        return Err("the recordings and the fight disagree on context".into());
    }
    if game.identities() != simulator.identities() {
        return Err(PairError::mismatch(
            "the recordings have different identity manifests",
            "identities",
            None,
        ));
    }
    if game.hashes() != simulator.hashes() {
        let first = game
            .first_divergence(&simulator)
            .map_err(|e| e.to_string())?;
        return Err(PairError::mismatch(
            "the recordings have different content hashes",
            "content",
            first,
        ));
    }
    Ok((game, simulator))
}

// One request and response per line. Reuse the exact same provenance and
// serialization checks as single-document verification.
#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Job {
    Simulate {
        input: PathBuf,
        output: PathBuf,
    },
    Compare {
        input: PathBuf,
        game: PathBuf,
        simulator: PathBuf,
    },
}

fn execute(engine: &Arc<MechEngine>, job: Job) -> Result<Value, PairError> {
    match job {
        Job::Simulate { input, output } => {
            let (kind, bytes) = read(&input)?;
            if !matches!(kind, Kind::Fight | Kind::Layout) || output.exists() {
                return Err("expected a fight or layout and a fresh output path".into());
            }
            let layout = engine
                .layout_from_document(kind, &bytes, None)
                .map_err(|err| err.reason().to_owned())?
                .layout;
            engine
                .simulate_fight(
                    &layout,
                    mechcore_engine::Record::File(&output),
                    &mechcore_engine::SimulationOptions::default(),
                )
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({"valid":true}))
        }
        Job::Compare {
            input,
            game,
            simulator,
        } => {
            if let (Kind::Layout, bytes) = read(&input)? {
                let layout = mechcore_document::parse_layout_yaml_with(engine.rules(), &bytes)?;
                checked_pair(engine, &layout, &game, &simulator)?;
                return Ok(serde_json::json!({"valid":true,"kind":"layout","differences":[]}));
            }
            Ok(candidate(engine, &input, Some((game, simulator)))?.detail)
        }
    }
}

fn worker(engine: &Arc<MechEngine>) -> Outcome {
    use std::io::{BufRead, Write};
    let mut out = std::io::stdout().lock();
    let failure = |e: std::io::Error| Failure::failed(e.to_string());
    writeln!(
        out,
        "{}",
        serde_json::json!({"build":engine.game_build(),"protocol":1})
    )
    .map_err(failure)?;
    out.flush().map_err(failure)?;
    for line in std::io::stdin().lock().lines() {
        let result = serde_json::from_str(&line.map_err(failure)?)
            .map_err(|e| PairError::from(e.to_string()))
            .and_then(|job| execute(engine, job))
            .unwrap_or_else(
                |error| serde_json::json!({"error":error.message,"divergence":error.divergence}),
            );
        writeln!(out, "{result}").map_err(failure)?;
        out.flush().map_err(failure)?;
    }
    Ok(true.into())
}
