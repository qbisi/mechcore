//! `capture`: fights a battle input in the live game to produce an MCFR
//! recording or fight document.
//!
//! `mechcore-tools` always uses the live game through the in-process Adapter,
//! so there is no `--backend` flag and no simulator path.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mechcore_document::{CompiledCatalog, DocumentKind};
use serde::Serialize;

use crate::cli::{Args, Failure, Format, Outcome, Verdict};

pub(crate) fn read_file(path: &Path) -> Result<(DocumentKind, Vec<u8>), Failure> {
    mechcore_document::read_file(path).map_err(|error| match error {
        mechcore_document::ReadFileError::Directory(_) => Failure::usage(error.to_string()),
        mechcore_document::ReadFileError::Io { .. } => Failure::failed(error.to_string()),
        mechcore_document::ReadFileError::Unrecognized { .. } => {
            Failure::refused(error.to_string())
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Mcfr,
    Fight,
}

impl Target {
    fn parse(name: &str) -> Result<Self, Failure> {
        match name {
            "mcfr" => Ok(Self::Mcfr),
            "fight" => Ok(Self::Fight),
            other => Err(Failure::usage(format!(
                "mechcore-tools capture only produces mcfr or fight, not {other:?}"
            ))),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Mcfr => "mcfr",
            Self::Fight => "fight",
        }
    }
}

struct Request {
    input: PathBuf,
    to: Target,
    output: PathBuf,
    seed: Option<i32>,
    round: Option<i32>,
    force: bool,
    expanded: bool,
    format: Option<Format>,
    probe: Vec<mechcore_protocol::ProbeChannel>,
}

/// Reads `capture <in> --to <mcfr|fight> <out>` off a command line.
pub(crate) fn run(arguments: Args) -> Outcome {
    let (request, level) = parse(arguments)?;
    let (from, bytes) = read_file(&request.input)?;
    validate(&request, from)?;
    in_game(&request, from, &bytes, level)
}

fn parse(mut arguments: Args) -> Result<(Request, u8), Failure> {
    let format = arguments.optional_format()?;
    let force = arguments.flag("--force")?;
    let expanded = arguments.flag("--expanded")?;
    let seed = arguments.parsed::<i32>("--seed", "a signed 32-bit integer")?;
    let round = arguments.parsed::<i32>("--round", "a round number")?;
    let probe = crate::game::probe(&mut arguments)?;
    let level = crate::acquire::level(&mut arguments)?;
    let to = arguments
        .value("--to")?
        .ok_or_else(|| Failure::usage("expected --to <mcfr|fight>: the kind to capture to"))?;
    let to = Target::parse(&to)?;
    if format.is_some() && to != Target::Fight {
        return Err(Failure::usage(
            "--format only applies when capturing to fight",
        ));
    }
    if expanded && to != Target::Fight {
        return Err(Failure::usage(
            "--expanded only applies when capturing to fight",
        ));
    }
    if !probe.is_empty() && to != Target::Mcfr {
        return Err(Failure::usage(
            "--probe only applies when capturing to mcfr",
        ));
    }
    let input = arguments.path("a file to capture")?;
    let output = arguments.path("the file to write")?;
    arguments.finish()?;
    Ok((
        Request {
            input,
            to,
            output,
            seed,
            round,
            force,
            expanded,
            format,
            probe,
        },
        level,
    ))
}

fn validate(request: &Request, from: DocumentKind) -> Result<(), Failure> {
    let valid_pair = matches!(
        (from, request.to),
        (
            DocumentKind::Layout | DocumentKind::Match | DocumentKind::Grbr,
            Target::Mcfr | Target::Fight
        ) | (DocumentKind::Fight, Target::Mcfr)
    );
    if !valid_pair {
        return Err(Failure::refused(format!(
            "a {} file cannot be fought to {} in the game",
            from.name(),
            request.to.name()
        )));
    }
    if request.seed.is_some() && from != DocumentKind::Layout {
        return Err(Failure::usage(format!(
            "--seed belongs to a layout; a {} states its own",
            from.name()
        )));
    }
    if request.round.is_some() && !matches!(from, DocumentKind::Match | DocumentKind::Grbr) {
        return Err(Failure::usage(
            "--round selects one GRBR or match round for fight or mcfr",
        ));
    }
    if request.output.exists() {
        if !request.force {
            return Err(Failure::refused(format!(
                "{} already exists; pass --force to replace it",
                request.output.display()
            )));
        }
        if !request.output.is_file() {
            return Err(Failure::refused(format!(
                "{} exists and is not a file",
                request.output.display()
            )));
        }
    }
    Ok(())
}

fn in_game(request: &Request, from: DocumentKind, bytes: &[u8], level: u8) -> Outcome {
    let catalog = crate::pack::load_catalog().map_err(Failure::failed)?;
    if request.to == Target::Mcfr {
        return crate::game::record_attached(
            recorded(&catalog, request, from, bytes, request.output.clone())?,
            request.force,
            level,
        );
    }
    let directory = tempfile::tempdir()
        .map_err(|error| Failure::failed(format!("cannot stage the recording: {error}")))?;
    let staged = directory.path().join("recording.mcfr");
    let record = recorded(&catalog, request, from, bytes, staged.clone())?;
    crate::game::with_game(level, async |session| record.run(session, true).await)??;
    let fight = if request.expanded {
        crate::outcome::fight_expanded_with(&catalog, &staged)?
    } else {
        crate::outcome::fight_with(&catalog, &staged)?
    };
    write_fight(
        &catalog,
        fight,
        &request.output,
        request.expanded,
        request.format.unwrap_or_default(),
    )?;
    Ok(Verdict::Yes)
}

fn recorded(
    catalog: &Arc<CompiledCatalog>,
    request: &Request,
    from: DocumentKind,
    bytes: &[u8],
    output: PathBuf,
) -> Result<crate::game::Record, Failure> {
    if from == DocumentKind::Grbr {
        let selected = CompiledCatalog::scope(catalog, || {
            mechcore_document::record::select_round(bytes, request.round)
        })
        .map_err(Failure::refused)?;
        let grbr = std::fs::canonicalize(&request.input).map_err(|error| {
            Failure::refused(format!("cannot read {}: {error}", request.input.display()))
        })?;
        return Ok(crate::game::Record::Replay {
            grbr,
            round: selected.round,
            output,
            probe: request.probe.clone(),
        });
    }
    let projected = CompiledCatalog::scope(catalog, || {
        mechcore_document::project::layout_from_document(from, bytes, request.round)
    })
    .map_err(Failure::refused)?;
    for warning in &projected.warnings {
        eprintln!("warning: {warning}");
    }
    let layout = CompiledCatalog::scope(catalog, || serde_json::to_value(projected.layout))
        .map_err(|error| Failure::failed(format!("cannot write the projected layout: {error}")))?;
    Ok(crate::game::Record::Layout {
        layout,
        seed: request.seed,
        output,
        probe: request.probe.clone(),
    })
}

#[derive(Serialize)]
struct FightCaptureReport<'a> {
    schema: &'static str,
    fight: String,
    round: i32,
    source: &'a str,
}

fn write_fight(
    catalog: &Arc<CompiledCatalog>,
    fight: mechcore_document::Fight,
    output: &Path,
    expanded: bool,
    format: Format,
) -> Result<(), Failure> {
    let source = fight.source.as_str();
    let round = fight.round;
    let doc_format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };
    let yaml = catalog
        .canonical_fight_yaml_with(fight, doc_format)
        .map_err(Failure::failed)?;
    std::fs::write(output, &yaml)
        .map_err(|error| Failure::failed(format!("cannot write {}: {error}", output.display())))?;
    let report = FightCaptureReport {
        schema: "mechcore.capture-fight-result",
        fight: output.display().to_string(),
        round,
        source,
    };
    if format == Format::Text {
        println!("{} round {round} source {source}", output.display());
    } else {
        crate::cli::emit(&report, format)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Args {
        Args::new(items.iter().map(|item| (*item).to_owned()))
    }

    #[test]
    fn the_game_keeps_native_replays_even_when_projection_refuses_their_commands() {
        let catalog = crate::pack::load_catalog().unwrap();
        let plan = CompiledCatalog::scope(&catalog, || {
            mechcore_document::compile(&serde_json::json!({
                "kind": "layout", "round": 2, "seed": 7,
                "blue": {"units": [{"name": "marksman", "index": 0,
                    "position": {"x": 0, "y": -50}, "source": "joined"}]},
                "red": {"units": [{"name": "arclight", "index": 0,
                    "position": {"x": 0, "y": -50}}]}
            }))
        })
        .unwrap();
        let mut bytes = CompiledCatalog::scope(&catalog, || {
            mechcore_document::layout_replay::layout_replay(&plan, &catalog.build)
        })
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
            to: Target::Mcfr,
            output: PathBuf::from("native.mcfr"),
            seed: None,
            round: None,
            force: false,
            expanded: false,
            format: None,
            probe: Vec::new(),
        };
        let catalog = crate::pack::load_catalog().unwrap();
        let output = PathBuf::from("native.mcfr");
        match recorded(
            &catalog,
            &request,
            DocumentKind::Grbr,
            &bytes,
            output.clone(),
        )
        .unwrap()
        {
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

    #[test]
    fn non_game_targets_are_rejected_without_contacting_the_game() {
        assert!(Target::parse("layout").is_err());
        assert!(Target::parse("match").is_err());
        assert!(Target::parse("grbr").is_err());
        assert_eq!(Target::parse("mcfr").unwrap(), Target::Mcfr);
        assert_eq!(Target::parse("fight").unwrap(), Target::Fight);
    }

    #[test]
    fn format_and_expanded_are_refused_for_mcfr_and_accepted_for_fight() {
        let mcfr_err = parse(args(&[
            "in.yaml", "--to", "mcfr", "out.mcfr", "--format", "text",
        ]))
        .err()
        .expect("--format must be refused on --to mcfr");
        assert!(mcfr_err.reason().contains("--format"), "{mcfr_err:?}");

        let expanded_err = parse(args(&["in.yaml", "--to", "mcfr", "out.mcfr", "--expanded"]))
            .err()
            .expect("--expanded must be refused on --to mcfr");
        assert!(
            expanded_err.reason().contains("--expanded"),
            "{expanded_err:?}"
        );

        let (fight_req, _) = parse(args(&[
            "in.yaml",
            "--to",
            "fight",
            "out.yaml",
            "--expanded",
            "--format",
            "yaml",
        ]))
        .unwrap();
        assert_eq!(fight_req.to, Target::Fight);
        assert!(fight_req.expanded);
        assert_eq!(fight_req.format, Some(Format::Yaml));

        let probe_on_fight = parse(args(&[
            "in.yaml",
            "--to",
            "fight",
            "out.yaml",
            "--probe",
            "target_refs",
        ]))
        .err()
        .expect("--probe must be refused on --to fight");
        assert!(
            probe_on_fight.reason().contains("--probe"),
            "{probe_on_fight:?}"
        );

        let (mcfr_probe_req, _) = parse(args(&[
            "in.yaml",
            "--to",
            "mcfr",
            "out.mcfr",
            "--probe",
            "target_refs",
        ]))
        .unwrap();
        assert_eq!(mcfr_probe_req.to, Target::Mcfr);
        assert_eq!(
            mcfr_probe_req.probe,
            vec![mechcore_protocol::ProbeChannel::TargetRefs]
        );
    }
}
