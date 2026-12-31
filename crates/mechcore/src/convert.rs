//! `convert`: derives a file of another kind from one of these.
//!
//! A conversion either projects recorded content or computes facts by running
//! the fight in the simulator. [`crate::kind`] names the pairs and their
//! categories.
//!
//! The input is read, never written, and an existing destination is refused
//! unless the caller says to replace it: a conversion that silently replaced a
//! file would make a document's provenance unrecoverable.

#[cfg(feature = "parallel")]
use std::sync::atomic::AtomicUsize;
use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use serde_json::Value;

use crate::cli::{Args, Failure, Format, Outcome, ProfileSpec, Verdict};
use crate::kind::{Conversion, Kind, KindExt};
use mechcore_engine::{MechEngine, Parallelism, Record, SimulationOptions, SimulationResult};

/// One conversion and the options explicitly supplied by its caller.
pub(crate) struct Request {
    pub(crate) input: PathBuf,
    pub(crate) to: Kind,
    pub(crate) output: Option<PathBuf>,
    pub(crate) seed: Option<i32>,
    pub(crate) round: Option<i32>,
    /// Whether an existing output is replaced rather than refused.
    pub(crate) force: bool,
    /// Whether to write output documents (`layout`, `fight`) in expanded form.
    pub(crate) expanded: bool,
    /// Limit on simulator compute workers for one fight.
    parallel: Option<NonZeroUsize>,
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
pub(crate) fn run(mut arguments: Args, profile: &ProfileSpec) -> Outcome {
    let format = arguments.format()?;
    let force = arguments.flag("--force")?;
    let expanded = arguments.flag("--expanded")?;
    let seed = arguments.parsed::<i32>("--seed", "a signed 32-bit integer")?;
    let round = arguments.parsed::<i32>("--round", "a round number")?;
    let parallel =
        arguments.parsed::<NonZeroUsize>("--parallel", "a positive number of worker threads")?;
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
    let resolved = profile.resolve_required("convert")?;
    let request = Request {
        input,
        to,
        output,
        seed,
        round,
        force,
        expanded,
        parallel,
    };
    let (from, bytes) = Kind::read(&request.input)?;
    validate(&request, from)?;
    let engine = ProfileSpec::load_engine(&resolved)?;
    let answer = convert(&engine, &request, from, &bytes)?;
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
    if request.expanded && !matches!(request.to, Kind::Layout | Kind::Fight) {
        return Err(Failure::usage(
            "--expanded only applies when converting to layout or fight",
        ));
    }
    if request.parallel.is_some()
        && (how != Conversion::Computation || !matches!(request.to, Kind::Mcfr | Kind::Fight))
    {
        return Err(Failure::usage(
            "--parallel applies only when the simulator computes a fight or mcfr",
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
        (Kind::Match, Kind::Layout | Kind::Fight | Kind::Mcfr)
    );
    if request.round.is_some() && !takes_round {
        return Err(Failure::usage(
            "--round selects one match round for layout, fight or mcfr",
        ));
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

/// Each execution consumes the same layout projection.
fn convert(
    engine: &Arc<MechEngine>,
    request: &Request,
    from: Kind,
    bytes: &[u8],
) -> Result<Answer, Failure> {
    let output = request.output.as_deref();
    match (from, request.to) {
        (_, Kind::Layout) => written_layout(
            engine,
            &projected(engine, request, from, bytes)?,
            output,
            request.expanded,
        ),
        (Kind::Mcfr, Kind::Fight) => written(
            engine,
            if request.expanded {
                engine.recording_fight_expanded(&request.input)?
            } else {
                engine.recording_fight(&request.input)?
            },
            output,
            request.expanded,
        ),
        (_, Kind::Mcfr | Kind::Fight) => {
            let allow_generated_seed = from == Kind::Layout;
            let layout = projected(engine, request, from, bytes)?;
            compute(engine, request, &layout, allow_generated_seed)
        }
        _ => unreachable!("every pair the kind table names is converted here"),
    }
}

/// Give a single conversion its own pool only when requested. The kernels
/// use the same work thresholds as RPC, with just one active fight.
fn compute(
    engine: &Arc<MechEngine>,
    request: &Request,
    layout: &mechcore_document::Layout,
    allow_generated_seed: bool,
) -> Result<Answer, Failure> {
    let run = |parallelism| {
        let mut options = SimulationOptions::default()
            .with_seed(request.seed)
            .with_parallelism(parallelism);
        if allow_generated_seed {
            options = options.allow_generated_seed();
        }
        let simulate = |record: Record<'_>| engine.simulate_fight(layout, record, &options);
        let output = request.output.as_deref();
        if request.to == Kind::Mcfr {
            recording(simulate, output)
        } else {
            written(
                engine,
                fought(engine, simulate, request.expanded)?,
                output,
                request.expanded,
            )
        }
    };
    let Some(limit) = request.parallel.filter(|n| n.get() > 1) else {
        return run(Parallelism::Serial);
    };
    #[cfg(feature = "parallel")]
    {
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
            .map_err(|error| {
                Failure::failed(format!("cannot start conversion workers: {error}"))
            })?;
        pool.install(|| {
            run(Parallelism::Adaptive {
                active_jobs: Arc::new(AtomicUsize::new(1)),
                max_threads,
            })
        })
    }
    #[cfg(not(feature = "parallel"))]
    {
        let _ = limit;
        Err(Failure::refused(
            "`--parallel > 1` requires the `parallel` Cargo feature",
        ))
    }
}

/// The common boundary between multi-round documents, completed fights and
/// the input to one execution. MCFR layout extraction never reads settlement.
fn projected(
    engine: &Arc<MechEngine>,
    request: &Request,
    from: Kind,
    bytes: &[u8],
) -> Result<mechcore_document::Layout, Failure> {
    match from {
        Kind::Layout | Kind::Fight | Kind::Match => {
            let projected = engine
                .layout_from_document(from, bytes, request.round)
                .map_err(Failure::from)?;
            for warning in &projected.warnings {
                eprintln!("warning: {warning}");
            }
            Ok(projected.layout)
        }
        Kind::Mcfr => Ok(engine.open_recording(&request.input)?.layout().clone()),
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

/// Writes the layout a round's fight starts from.
#[cfg(feature = "rpc")]
pub(crate) fn match_layout(
    engine: &Arc<MechEngine>,
    bytes: &[u8],
    round: Option<i32>,
) -> Result<mechcore_document::Layout, Failure> {
    let projected = engine
        .project_match_layout_bytes(bytes, round)
        .map_err(Failure::from)?;
    for warning in &projected.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(projected.layout)
}

/// A projected layout on standard output or written to a destination.
fn written_layout(
    engine: &Arc<MechEngine>,
    layout: &mechcore_document::Layout,
    output: Option<&Path>,
    expanded: bool,
) -> Result<Answer, Failure> {
    let round = layout.round;
    let format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };
    let yaml = mechcore_document::canonical_layout_yaml_with(engine.rules(), layout, format)
        .map_err(Failure::refused)?;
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
    run: impl FnOnce(Record<'_>) -> mechcore_engine::Result<SimulationResult>,
    output: Option<&Path>,
) -> Result<Answer, Failure> {
    let simulate =
        |at: Option<&Path>| run(at.map_or(Record::Hash, Record::File)).map_err(Failure::from);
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
    engine: &Arc<MechEngine>,
    simulate: impl FnOnce(Record<'static>) -> mechcore_engine::Result<SimulationResult>,
    expanded: bool,
) -> Result<mechcore_document::Fight, Failure> {
    let simulated = simulate(Record::Memory)?;
    let recording = simulated
        .recording
        .ok_or_else(|| Failure::failed("the simulator kept no recording of the fight"))?;
    if expanded {
        Ok(engine.read_outcome_expanded(&recording)?.fight_expanded()?)
    } else {
        Ok(engine.read_outcome(&recording)?.fight()?)
    }
}

/// A fight document on standard output, or written to `output` and reported.
fn written(
    engine: &Arc<MechEngine>,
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
    let yaml = mechcore_document::canonical_fight_yaml_with(engine.rules(), fight, format)
        .map_err(Failure::failed)?;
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
