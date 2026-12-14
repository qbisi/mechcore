//! `convert`: derives a file of another kind from one of these.
//!
//! A conversion projects recorded content, transcodes it into another format,
//! or computes facts by running the fight. [`crate::kind`] names the pairs
//! and their categories; only computations take a backend.
//!
//! The input is read, never written, and an existing destination is refused
//! unless the caller says to replace it: a conversion that silently replaced a
//! file would make a document's provenance unrecoverable.

use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicUsize},
};

use serde::Serialize;
use serde_json::Value;

use crate::cli::{Args, Failure, Format, Outcome, Verdict};
use crate::kind::{Conversion, Kind};
use mechcore_simulation::{Parallelism, Record, SimulationInput};

/// How many unequal leaves to name before counting the rest.
const FAILURES_SHOWN: usize = 5;

/// One conversion and the options explicitly supplied by its caller.
pub(crate) struct Request {
    pub(crate) input: PathBuf,
    pub(crate) to: Kind,
    pub(crate) output: Option<PathBuf>,
    pub(crate) seed: Option<i32>,
    pub(crate) round: Option<i32>,
    /// Whether an existing output is replaced rather than refused.
    pub(crate) force: bool,
    /// Whether to write output documents (`match`, `layout`, `fight`) in expanded form.
    pub(crate) expanded: bool,
    /// Who fights a computation into a recording.
    pub(crate) backend: Option<Backend>,
    /// Limit on simulator compute workers for one fight.
    parallel: Option<NonZeroUsize>,
    /// The instrument channels the game records into it.
    pub(crate) instrument: Vec<mechcore_protocol::InstrumentChannel>,
}

/// Who fights a file into a recording: the simulator this binary carries, or
/// the game, headless, through the Adapter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Backend {
    #[default]
    Simulator,
    Game,
}

impl Backend {
    /// The backend `--backend` names.
    ///
    /// # Errors
    ///
    /// Returns a usage failure for a name that is no backend.
    pub(crate) fn parse(name: &str) -> Result<Self, Failure> {
        match name {
            "simulator" => Ok(Self::Simulator),
            "game" => Ok(Self::Game),
            other => Err(Failure::usage(format!(
                "no backend is called {other:?}; the backends are simulator and game"
            ))),
        }
    }
}

/// What a conversion answers.
pub(crate) enum Answer {
    /// A report of what was written or computed, with its text rendering when
    /// it has one.
    Report { value: Value, text: Option<String> },
    /// The document itself, for a projection asked for without a destination.
    Document(String),
}

/// Reads `convert <in> --to <kind> [<out>]` off a command line.
///
/// # Errors
///
/// Returns a usage failure for a command the contract does not define, and
/// whatever the conversion refuses.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let format = arguments.format()?;
    let force = arguments.flag("--force")?;
    let expanded = arguments.flag("--expanded")?;
    let seed = arguments.parsed::<i32>("--seed", "a signed 32-bit integer")?;
    let round = arguments.parsed::<i32>("--round", "a round number")?;
    let parallel =
        arguments.parsed::<NonZeroUsize>("--parallel", "a positive number of worker threads")?;
    let backend = arguments
        .value("--backend")?
        .map(|name| Backend::parse(&name))
        .transpose()?;
    let instrument = crate::game::instrument(&mut arguments)?;
    let level = crate::acquire::level(&mut arguments)?;
    let profile = arguments.value("--profile")?.map(PathBuf::from);
    let to = arguments
        .value("--to")?
        .ok_or_else(|| Failure::usage("expected --to <kind>: the kind to convert to"))?;
    let to = parse_kind(&to)?;
    let input = arguments.path("a file to convert")?;
    let output = if arguments.is_empty() {
        None
    } else {
        Some(arguments.path("the file to write")?)
    };
    arguments.finish()?;
    let request = Request {
        input,
        to,
        output,
        seed,
        round,
        force,
        expanded,
        backend,
        parallel,
        instrument,
    };
    let (from, bytes) = Kind::read(&request.input)?;
    validate(&request, from)?;
    if backend == Some(Backend::Game) {
        if profile.is_some() {
            return Err(Failure::usage(
                "--profile samples this binary's own conversion; the game's is not sampled",
            ));
        }
        return in_game(&request, from, &bytes, level, format);
    }
    let mut answer = crate::profile::sampled(profile.as_deref(), force, || {
        convert(&request, from, &bytes)
    })?;
    if let (Some(profile), Answer::Report { value, .. }) = (&profile, &mut answer)
        && let Some(fields) = value.as_object_mut()
    {
        fields.insert(
            "flamegraph".to_owned(),
            Value::String(profile.display().to_string()),
        );
    }
    match answer {
        Answer::Document(text) => print!("{text}"),
        Answer::Report {
            text: Some(text), ..
        } if format == Format::Text => println!("{text}"),
        Answer::Report { value, .. } => crate::cli::emit(&value, format)?,
    }
    Ok(Verdict::Yes)
}

/// The kind `--to` names.
///
/// # Errors
///
/// Returns a usage failure for a name that is no kind.
pub(crate) fn parse_kind(name: &str) -> Result<Kind, Failure> {
    Kind::parse(name).ok_or_else(|| {
        Failure::usage(format!(
            "no file is of kind {name:?}; the kinds are {}",
            Kind::ALL.map(Kind::name).join(", ")
        ))
    })
}

/// Validate the category and options before preparing input or acquiring a game.
fn validate(request: &Request, from: Kind) -> Result<(), Failure> {
    let how = from.conversion(request.to).ok_or_else(|| {
        let reaches = from
            .conversions()
            .iter()
            .map(|(kind, _)| kind.name())
            .collect::<Vec<_>>();
        Failure::refused(if reaches.is_empty() {
            format!("a {} file converts to nothing", from.name())
        } else {
            format!(
                "a {} file does not convert to {}; it converts to {}",
                from.name(),
                request.to.name(),
                reaches.join(", ")
            )
        })
    })?;
    if request.expanded && !matches!(request.to, Kind::Match | Kind::Layout | Kind::Fight) {
        return Err(Failure::usage(
            "--expanded only applies when converting to match, layout or fight",
        ));
    }
    if request.backend.is_some() && request.to == Kind::Html {
        return Err(Failure::usage(
            "--to html runs locally; --backend does not apply to it",
        ));
    }
    if request.backend.is_some() && how != Conversion::Computation {
        return Err(Failure::usage(
            "--backend belongs to a computation; this conversion runs no fight",
        ));
    }
    if request.parallel.is_some()
        && (how != Conversion::Computation
            || !matches!(request.to, Kind::Mcfr | Kind::Fight)
            || request.backend == Some(Backend::Game))
    {
        return Err(Failure::usage(
            "--parallel applies only when the simulator computes a fight or mcfr",
        ));
    }
    if !request.instrument.is_empty() && request.backend != Some(Backend::Game) {
        return Err(Failure::usage(
            "--instrument records what the game did; it takes --backend game",
        ));
    }
    if request.seed.is_some() && from != Kind::Layout {
        return Err(Failure::usage(format!(
            "--seed belongs to a layout; a {} states its own",
            from.name()
        )));
    }
    let takes_round = matches!(
        (from, request.to),
        (
            Kind::Match | Kind::Grbr,
            Kind::Layout | Kind::Fight | Kind::Mcfr | Kind::Html
        )
    );
    if request.round.is_some() && !takes_round {
        return Err(Failure::usage(
            "--round selects one GRBR or match round for layout, fight, mcfr or html",
        ));
    }
    if request.output.is_none()
        && (matches!(request.to, Kind::Grbr | Kind::Match | Kind::Html)
            || request.backend == Some(Backend::Game))
    {
        return Err(Failure::usage(format!(
            "converting to {}{} writes a file; name it after the input",
            request.to.name(),
            if request.backend == Some(Backend::Game) {
                " with the game"
            } else {
                ""
            }
        )));
    }
    if let Some(output) = request.output.as_deref().filter(|output| output.exists()) {
        if !request.force {
            return Err(Failure::refused(format!(
                "{} already exists; pass --force to replace it",
                output.display()
            )));
        }
        if !output.is_file() {
            return Err(Failure::refused(format!(
                "{} exists and is not a file",
                output.display()
            )));
        }
    }
    Ok(())
}

/// Each execution consumes the same layout projection. The native game replay
/// path is prepared separately, without translating its actions into a match.
fn convert(request: &Request, from: Kind, bytes: &[u8]) -> Result<Answer, Failure> {
    let output = request.output.as_deref();
    match (from, request.to) {
        (Kind::Grbr, Kind::Match) => {
            replay_to_match(bytes, output.unwrap_or(Path::new("")), request.expanded)
        }
        (Kind::Match, Kind::Grbr) => match_to_replay(bytes, output.unwrap_or(Path::new(""))),
        (_, Kind::Grbr) => {
            let layout = projected(request, from, bytes)?;
            layout_to_replay(layout, request.seed, output.unwrap_or(Path::new("")))
        }
        (_, Kind::Html) => crate::play::convert_html(request, from, bytes),
        (_, Kind::Layout) => {
            written_layout(projected(request, from, bytes)?, output, request.expanded)
        }
        (Kind::Mcfr, Kind::Fight) => written(
            if request.expanded {
                crate::outcome::fight_expanded(&request.input)?
            } else {
                crate::outcome::fight(&request.input)?
            },
            output,
            request.expanded,
        ),
        (_, Kind::Mcfr | Kind::Fight) => {
            let current_layout = from == Kind::Layout
                && mechcore_document::upgrade::peek_build(bytes).is_ok_and(|stated| {
                    mechcore_document::upgrade::is_current_build(stated.as_deref())
                });
            let input = if current_layout {
                SimulationInput::from_yaml(&request.input, bytes)
                    .map_err(|error| Failure::unsimulated(&error))?
            } else {
                SimulationInput::from_projection(&request.input, projected(request, from, bytes)?)
                    .map_err(|error| Failure::failed(error.to_string()))?
            };
            compute(request, input)
        }
        _ => unreachable!("every pair the kind table names is converted here"),
    }
}

/// Give a single conversion its own pool only when requested. The kernels
/// use the same work thresholds as RPC, with just one active fight.
fn compute(request: &Request, input: SimulationInput<'_>) -> Result<Answer, Failure> {
    let run = |parallelism| {
        let simulate = |record: Record<'_>| input.run(record, request.seed, parallelism);
        let output = request.output.as_deref();
        if request.to == Kind::Mcfr {
            recording(simulate, output)
        } else {
            written(
                fought(simulate, request.expanded)?,
                output,
                request.expanded,
            )
        }
    };
    let Some(limit) = request.parallel.filter(|n| n.get() > 1) else {
        return run(Parallelism::Serial);
    };
    let max_threads = limit
        .min(std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
        .get();
    if max_threads == 1 {
        return run(Parallelism::Serial);
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(max_threads)
        .thread_name(|index| format!("mechcore-convert-{index}"))
        .build()
        .map_err(|error| Failure::failed(format!("cannot start conversion workers: {error}")))?;
    pool.install(|| {
        run(Parallelism::Adaptive {
            active_jobs: Arc::new(AtomicUsize::new(1)),
            max_threads,
        })
    })
}

/// The common boundary between multi-round documents, completed fights and
/// the input to one execution. MCFR layout extraction never reads settlement.
fn projected(
    request: &Request,
    from: Kind,
    bytes: &[u8],
) -> Result<mechcore_document::Layout, Failure> {
    match from {
        Kind::Layout => {
            let stated = mechcore_document::upgrade::peek_build(bytes).map_err(Failure::refused)?;
            if mechcore_document::upgrade::is_current_build(stated.as_deref()) {
                mechcore_document::parse_yaml(bytes).map_err(Failure::refused)
            } else {
                mechcore_document::upgrade::upgrade_layout(bytes).map_err(Failure::refused)
            }
        }
        Kind::Fight => {
            let stated = mechcore_document::upgrade::peek_build(bytes).map_err(Failure::refused)?;
            if mechcore_document::upgrade::is_current_build(stated.as_deref()) {
                mechcore_document::fight::parse_yaml(bytes)
                    .map(|fight| mechcore_document::fight::project(&fight))
                    .map_err(Failure::refused)
            } else {
                mechcore_document::upgrade::upgrade_fight_input(bytes)
                    .map(|input| input.layout)
                    .map_err(Failure::refused)
            }
        }
        Kind::Mcfr => Ok(crate::outcome::open(&request.input)?.layout().clone()),
        Kind::Match => match_layout(bytes, request.round),
        Kind::Grbr => {
            let selected = mechcore_document::record::select_round(bytes, request.round)
                .map_err(Failure::refused)?;
            if selected.synthetic {
                mechcore_document::layout_replay::read(bytes, selected.round)
                    .map_err(Failure::refused)
            } else {
                let catalog =
                    mechcore_document::CompiledCatalog::embedded().map_err(Failure::failed)?;
                let converted = mechcore_document::convert::document(&catalog.economy, bytes)
                    .map_err(Failure::refused)?;
                match_layout(converted.yaml.as_bytes(), Some(selected.round))
            }
        }
        _ => unreachable!("only battle inputs have a layout projection"),
    }
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), Failure> {
    std::fs::write(path, bytes)
        .map_err(|error| Failure::failed(format!("cannot write {}: {error}", path.display())))
}

fn report<T: Serialize>(value: &T, text: Option<String>) -> Result<Answer, Failure> {
    Ok(Answer::Report {
        value: serde_json::to_value(value)
            .map_err(|error| Failure::failed(format!("cannot write the result: {error}")))?,
        text,
    })
}

/// What a replay was written as, and how much of it the rules predict.
#[derive(Serialize)]
struct MatchReport {
    schema: &'static str,
    r#match: String,
    map_id: i32,
    seed: i32,
    rounds: usize,
    actions: usize,
    coverage: mechcore_document::coverage::Counts,
    #[serde(skip_serializing_if = "Option::is_none")]
    reinforcement_deal: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unequal: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    further_unequal: Option<usize>,
}

/// Reads a native replay and writes the match document it records.
fn replay_to_match(grbr: &[u8], destination: &Path, expanded: bool) -> Result<Answer, Failure> {
    let catalog = mechcore_document::CompiledCatalog::embedded().map_err(Failure::failed)?;
    let economy = &catalog.economy;
    // The document is measured as it was written, the way `verify` reads it.
    let mechcore_document::convert::Converted {
        r#match,
        yaml,
        stated,
    } = mechcore_document::convert::document(economy, grbr).map_err(Failure::refused)?;
    let deal = mechcore_document::opening::verify(economy, &stated)
        .and_then(|opening| mechcore_document::reinforcement::verify(economy, &stated, &opening));
    let coverage = mechcore_document::coverage::measure(
        economy,
        &stated,
        deal.as_ref().map_err(String::as_str),
    );
    let written_yaml = if expanded {
        mechcore_document::normalize::match_yaml_with(
            yaml.as_bytes(),
            mechcore_document::r#match::MatchFormat::Expanded,
        )
        .map_err(Failure::failed)?
    } else {
        yaml
    };
    write(destination, &written_yaml)?;

    let converted = MatchReport {
        schema: "mechcore.replay-convert-result",
        r#match: destination.display().to_string(),
        map_id: r#match.map_id,
        seed: r#match.seed,
        rounds: r#match.turns.len(),
        actions: r#match
            .turns
            .iter()
            .map(|turn| turn.actions.blue.len() + turn.actions.red.len())
            .sum(),
        coverage: coverage.total,
        reinforcement_deal: deal.err(),
        unequal: coverage
            .unequal
            .iter()
            .take(FAILURES_SHOWN)
            .map(|difference| {
                format!(
                    "round {} {} {}: predicted {} and holds {}",
                    difference.round,
                    difference.side,
                    difference.path,
                    difference.predicted.as_deref().unwrap_or("nothing"),
                    difference.recorded.as_deref().unwrap_or("nothing")
                )
            })
            .collect(),
        further_unequal: coverage
            .unequal
            .len()
            .checked_sub(FAILURES_SHOWN)
            .filter(|further| *further > 0),
    };
    let text = match_text(&converted);
    report(&converted, Some(text))
}

/// The same report, as a person reads it.
fn match_text(report: &MatchReport) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "{} map {} seed {} rounds {} actions {}",
        report.r#match, report.map_id, report.seed, report.rounds, report.actions
    );
    let counts = &report.coverage;
    let _ = write!(
        text,
        "\n  transitions: {} leaves equal, {} unequal, {} unimplemented, {} the fight's",
        counts.equal, counts.unequal, counts.unimplemented, counts.fight
    );
    if let Some(error) = &report.reinforcement_deal {
        let _ = write!(text, "\n    reinforcement deal: {error}");
    }
    for difference in &report.unequal {
        let _ = write!(text, "\n    {difference}");
    }
    if let Some(further) = report.further_unequal {
        let _ = write!(text, "\n    and {further} more");
    }
    text
}

/// What a match was written as.
#[derive(Serialize)]
struct MatchReplayReport {
    schema: &'static str,
    replay: String,
    map_id: i32,
    seed: i32,
    rounds: usize,
}

/// Writes a match back as the replay it converts from.
fn match_to_replay(bytes: &[u8], destination: &Path) -> Result<Answer, Failure> {
    let stated = mechcore_document::opening::stated(bytes)
        .map_err(Failure::refused)?
        .ok_or_else(|| Failure::refused("the document names itself a match and holds none"))?;
    mechcore_document::economy::require_current_build(Some(&stated.build))
        .map_err(Failure::refused)?;
    let catalog = mechcore_document::CompiledCatalog::embedded().map_err(Failure::failed)?;
    let replay =
        mechcore_document::match_replay::match_replay(&catalog.economy, &stated, &stated.build)
            .map_err(Failure::refused)?;
    write(destination, replay)?;
    let written = MatchReplayReport {
        schema: "mechcore.replay-convert-match-result",
        replay: destination.display().to_string(),
        map_id: stated.map_id,
        seed: stated.seed,
        rounds: stated.turns.len(),
    };
    let text = format!(
        "{} map {} seed {} rounds {}",
        written.replay, written.map_id, written.seed, written.rounds
    );
    report(&written, Some(text))
}

/// What a layout was written as.
#[derive(Serialize)]
struct LayoutReplayReport {
    schema: &'static str,
    replay: String,
    map_id: i32,
    seed: i32,
    round: i32,
}

/// Writes a replay with one deployment round whose snapshot is the layout.
/// Compiling it first applies the same checks as the Training Ground.
fn layout_to_replay(
    layout: mechcore_document::Layout,
    seed: Option<i32>,
    destination: &Path,
) -> Result<Answer, Failure> {
    let build = layout.game_build.clone();
    let mut plan = mechcore_document::compile_layout(layout).map_err(Failure::refused)?;
    plan.seed = seed.or(plan.seed);
    let replay =
        mechcore_document::layout_replay::layout_replay(&plan, &build).map_err(Failure::refused)?;
    write(destination, replay)?;
    let written = LayoutReplayReport {
        schema: "mechcore.replay-convert-layout-result",
        replay: destination.display().to_string(),
        map_id: plan
            .map_id
            .unwrap_or(mechcore_document::layout_replay::DEFAULT_MAP_ID),
        seed: plan.seed.unwrap_or_default(),
        round: plan.round,
    };
    let text = format!(
        "{} map {} seed {} round {}",
        written.replay, written.map_id, written.seed, written.round
    );
    report(&written, Some(text))
}

/// Writes the layout a round's fight starts from.
///
/// A round's decisions applied to the position it opened with, and that
/// position projected: it is how a fight is run again without a recording
/// being kept of one, which is why a match keeps none.
pub(crate) fn match_layout(
    bytes: &[u8],
    round: Option<i32>,
) -> Result<mechcore_document::Layout, Failure> {
    let stated_build = mechcore_document::upgrade::peek_build(bytes).map_err(Failure::refused)?;
    if !mechcore_document::upgrade::is_current_build(stated_build.as_deref()) {
        let upgraded = mechcore_document::upgrade::upgrade_match_turn(bytes, round)
            .map_err(Failure::refused)?;
        let turn = upgraded
            .game
            .turns
            .first()
            .ok_or_else(|| Failure::refused("this match holds no deployment round"))?;
        let catalog = mechcore_document::CompiledCatalog::embedded().map_err(Failure::failed)?;
        return project_match(
            &catalog.economy,
            &turn.state,
            &turn.actions,
            turn.round,
            upgraded.game.map_id,
            upgraded.game.seed,
        )
        .map(|deployment| deployment.layout)
        .map_err(Failure::refused);
    }
    let stated = mechcore_document::opening::stated(bytes)
        .map_err(Failure::refused)?
        .ok_or_else(|| Failure::refused("the document names itself a match and holds none"))?;
    let round = round
        .or_else(|| {
            stated
                .turns
                .iter()
                .map(|turn| turn.round)
                .filter(|round| *round > 0)
                .max()
        })
        .ok_or_else(|| Failure::refused("this match holds no deployment round"))?;
    let turn = stated
        .turns
        .iter()
        .find(|turn| turn.round == round)
        .ok_or_else(|| {
            Failure::refused(format!(
                "this match holds no round {round}; it holds {} of them",
                stated.turns.len()
            ))
        })?;
    mechcore_document::economy::require_current_build(Some(&stated.build))
        .map_err(Failure::refused)?;
    let catalog = mechcore_document::CompiledCatalog::embedded().map_err(Failure::failed)?;
    let economy = &catalog.economy;
    // What declining this round's offer pays is the deal's to say, and a
    // decision that declined one cannot be applied without it.
    mechcore_document::opening::verify(economy, &stated)
        .and_then(|opening| mechcore_document::reinforcement::verify(economy, &stated, &opening))
        .map_err(Failure::refused)?;
    project_match(
        economy,
        &turn.state,
        &turn.actions,
        round,
        stated.map_id,
        stated.seed,
    )
    .map(|deployment| deployment.layout)
    .map_err(Failure::refused)
}

/// The shared match-to-layout path used by conversion and live settlement.
pub(crate) fn project_match(
    economy: &mechcore_document::economy::Economy,
    opening: &mechcore_document::r#match::State,
    actions: &mechcore_document::r#match::TurnActions,
    round: i32,
    map_id: i32,
    seed: i32,
) -> Result<mechcore_document::project::Deployment, String> {
    let deployment =
        mechcore_document::project::deployment(economy, opening, actions, round, map_id, seed)?;
    for warning in &deployment.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(deployment)
}

/// A projected layout on standard output or written to a destination.
fn written_layout(
    layout: mechcore_document::Layout,
    output: Option<&Path>,
    expanded: bool,
) -> Result<Answer, Failure> {
    let round = layout.round;
    let format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };
    let yaml =
        mechcore_document::layout::canonical_yaml_with(layout, format).map_err(Failure::refused)?;
    match output {
        Some(output) => {
            write(output, &yaml)?;
            report(
                &serde_json::json!({
                    "schema": "mechcore.convert-layout-result",
                    "layout": output.display().to_string(),
                    "round": round,
                }),
                Some(format!("{} round {round}", output.display())),
            )
        }
        None => Ok(Answer::Document(yaml)),
    }
}

/// Simulates one fight from a layout, writing the recording when asked to.
///
/// The recording writer never replaces a file, so a recording that replaces
/// one is written beside it and moved over it once the fight has run: a fight
/// that is refused leaves the old file as it was.
fn recording(
    run: impl FnOnce(
        Record<'_>,
    ) -> Result<mechcore_simulation::SimulationResult, mechcore_simulation::Error>,
    output: Option<&Path>,
) -> Result<Answer, Failure> {
    let simulate = |at: Option<&Path>| {
        run(at.map_or(Record::Hash, Record::File)).map_err(|error| Failure::unsimulated(&error))
    };
    let Some(output) = output.filter(|output| output.exists()) else {
        return report(&simulate(output)?, None);
    };
    let unwritable = |error: std::io::Error| {
        Failure::failed(format!("cannot write {}: {error}", output.display()))
    };
    let beside = tempfile::Builder::new()
        .prefix(".mechcore-convert-")
        .tempdir_in(
            output
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )
        .map_err(unwritable)?;
    let staged = beside.path().join("recording.mcfr");
    let mut result = simulate(Some(&staged))?;
    std::fs::rename(&staged, output).map_err(unwritable)?;
    result.output = Some(output.display().to_string());
    report(&result, None)
}

/// Prepare the native recording before acquiring a game. GRBR stays a native
/// replay; every other input is installed from the shared layout projection.
fn recorded(
    request: &Request,
    from: Kind,
    bytes: &[u8],
    output: PathBuf,
) -> Result<crate::game::Record, Failure> {
    if from == Kind::Grbr {
        let selected = mechcore_document::record::select_round(bytes, request.round)
            .map_err(Failure::refused)?;
        let grbr = std::fs::canonicalize(&request.input).map_err(|error| {
            Failure::refused(format!("cannot read {}: {error}", request.input.display()))
        })?;
        return Ok(crate::game::Record::Replay {
            grbr,
            round: selected.round,
            output,
            instrument: request.instrument.clone(),
        });
    }
    let layout = serde_json::to_value(projected(request, from, bytes)?)
        .map_err(|error| Failure::failed(format!("cannot write the projected layout: {error}")))?;
    Ok(crate::game::Record::Layout {
        layout,
        seed: request.seed,
        output,
        instrument: request.instrument.clone(),
    })
}

/// Record once, keeping its MCFR or extracting the fight it decided.
fn in_game(request: &Request, from: Kind, bytes: &[u8], level: u8, format: Format) -> Outcome {
    let output = request
        .output
        .as_ref()
        .ok_or_else(|| Failure::usage("the game needs an output file"))?;
    if request.to == Kind::Mcfr {
        return crate::game::record_attached(
            recorded(request, from, bytes, output.clone())?,
            request.force,
            level,
        );
    }
    let directory = tempfile::tempdir()
        .map_err(|error| Failure::failed(format!("cannot stage the recording: {error}")))?;
    let staged = directory.path().join("recording.mcfr");
    let record = recorded(request, from, bytes, staged.clone())?;
    crate::game::with_game(level, async |session| record.run(session, true).await)??;
    match written(
        if request.expanded {
            crate::outcome::fight_expanded(&staged)?
        } else {
            crate::outcome::fight(&staged)?
        },
        Some(output),
        request.expanded,
    )? {
        Answer::Report {
            text: Some(text), ..
        } if format == Format::Text => {
            println!("{text}");
        }
        Answer::Report { value, .. } => crate::cli::emit(&value, format)?,
        Answer::Document(_) => unreachable!("writing a fight to a file answers a report"),
    }
    Ok(Verdict::Yes)
}

/// The fight document the simulator fights a layout into: `simulate` keeps
/// the recording in memory, as it is told to, and the recording is read as
/// `mcfr` to `fight` reads one on disk.
///
/// `verify` checks a fight document through this same path, so what it
/// compares against is exactly what `convert --to fight` would write.
///
/// # Errors
///
/// Returns a refusal naming what the simulator does not fight, or what the
/// recording does not answer.
pub(crate) fn fought(
    simulate: impl FnOnce(
        Record<'static>,
    )
        -> Result<mechcore_simulation::SimulationResult, mechcore_simulation::Error>,
    expanded: bool,
) -> Result<mechcore_document::Fight, Failure> {
    let simulated = simulate(Record::Memory).map_err(|error| Failure::unsimulated(&error))?;
    let recording = simulated
        .recording
        .ok_or_else(|| Failure::failed("the simulator kept no recording of the fight"))?;
    if expanded {
        Ok(crate::outcome::read_expanded(&recording)?.fight_expanded()?)
    } else {
        Ok(crate::outcome::read(&recording)?.fight()?)
    }
}

/// A fight document on standard output, or written to `output` and reported.
fn written(
    fight: mechcore_document::Fight,
    output: Option<&Path>,
    expanded: bool,
) -> Result<Answer, Failure> {
    let source = fight.source.as_str();
    let round = fight.round;
    let format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };
    let yaml =
        mechcore_document::fight::canonical_yaml_with(fight, format).map_err(Failure::failed)?;
    let Some(output) = output else {
        return Ok(Answer::Document(yaml));
    };
    write(output, &yaml)?;
    report(
        &serde_json::json!({
            "schema": "mechcore.convert-fight-result",
            "fight": output.display().to_string(),
            "round": round,
            "source": source,
        }),
        Some(format!(
            "{} round {round} source {source}",
            output.display()
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_keeps_native_replays_even_when_projection_refuses_their_commands() {
        let plan = mechcore_document::compile(&serde_json::json!({
            "kind": "layout", "round": 2, "seed": 7,
            "blue": {"units": [{"name": "marksman", "index": 0,
                "position": {"x": 0, "y": -50}, "source": "joined"}]},
            "red": {"units": [{"name": "arclight", "index": 0,
                "position": {"x": 0, "y": -50}}]}
        }))
        .unwrap();
        let mut bytes =
            mechcore_document::layout_replay::layout_replay(&plan, mechcore_document::game_build())
                .unwrap();
        let at = bytes
            .windows(11)
            .position(|entry| entry == b"MAD_AddUnit")
            .unwrap();
        bytes[at] = b'B';
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), &bytes).unwrap();
        let request = Request {
            input: file.path().to_owned(),
            to: Kind::Mcfr,
            output: None,
            seed: None,
            round: None,
            force: false,
            expanded: false,
            backend: Some(Backend::Game),
            parallel: None,
            instrument: Vec::new(),
        };
        assert!(projected(&request, Kind::Grbr, &bytes).is_err());
        let output = PathBuf::from("native.mcfr");
        match recorded(&request, Kind::Grbr, &bytes, output.clone()).unwrap() {
            crate::game::Record::Replay {
                grbr,
                round,
                output: actual,
                ..
            } => {
                assert_eq!(grbr, std::fs::canonicalize(file.path()).unwrap());
                assert_eq!(round, 2);
                assert_eq!(actual, output);
            }
            _ => panic!("a native replay must not be staged as a projected layout"),
        }
    }
}
