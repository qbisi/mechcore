//! `verify`: checks fight documents and MCFR recordings against the live game.
//!
//! `mechcore-tools` always uses the live game through the in-process Adapter.
//! `--update` rewrites files whose live game recording differs from what they
//! state. SQL `asserts` in fight documents are evaluated via `mechcore query`.

use std::{
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use mechcore_document::{DocumentKind, fight::FightDifference};
use serde::Serialize;
use serde_json::Value;

use crate::cli::{Args, Failure, Outcome};
use crate::convert::read_file;
use crate::session::Session;

const SCHEMA: &str = "mechcore.verify-result";

/// Checks each named fight or MCFR file against the live game.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let update = arguments.flag("--update")?;
    let level = crate::acquire::level(&mut arguments)?;
    let mechcore = arguments.value("--mechcore")?.map(PathBuf::from);
    let paths = inputs(&mut arguments)?;
    arguments.finish()?;
    let mut valid = true;
    let mut emit = |report: &Report| -> Result<(), Failure> {
        valid &= report.valid;
        write_report(report)
    };
    crate::game::with_game(level, async |session| {
        for path in paths {
            emit(&in_game(&path, session, update, mechcore.as_deref()).await)?;
        }
        Ok::<(), Failure>(())
    })??;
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

async fn in_game(
    path: &Path,
    session: &Arc<Session>,
    update: bool,
    mechcore: Option<&Path>,
) -> Report {
    match read_file(path).map_err(|failure| failure.reason().to_owned()) {
        Ok((DocumentKind::Fight, bytes)) => {
            fight_in_game(path, &bytes, session, update, mechcore).await
        }
        Ok((DocumentKind::Mcfr, _)) => recording_in_game(path, session, update).await,
        Ok((kind, _)) => Err(format!(
            "mechcore-tools verify checks fight or mcfr files in the live game, not {}",
            kind.name()
        )),
        Err(error) => Err(error),
    }
    .unwrap_or_else(|error| Report::refused(path, error))
}

async fn fight_in_game(
    path: &Path,
    bytes: &[u8],
    session: &Arc<Session>,
    update: bool,
    mechcore: Option<&Path>,
) -> Result<Report, String> {
    let document = mechcore_document::fight::parse_yaml(bytes)?.normalized();
    let expanded = document.outcome.is_expanded();
    let staged = tempfile::Builder::new()
        .prefix("mechcore-verify-")
        .tempdir()
        .map_err(|error| format!("cannot stage the recording: {error}"))?;
    let layout = serde_json::to_value(mechcore_document::fight::project(&document))
        .map_err(|error| format!("cannot write the fight's layout: {error}"))?;
    let recorded = match record(layout, Vec::new(), staged.path(), session, expanded).await {
        Ok((recorded, recording)) => mechcore_document::Fight {
            asserts: answered(&document.asserts, &recording, mechcore)?,
            ..recorded
        },
        Err(refused) => return Ok(game_report(path, "fight", Some(refused), &[], false)),
    };
    let actual = if update {
        recorded.clone()
    } else {
        mechcore_document::Fight {
            source: document.source,
            trajectory: document
                .trajectory
                .as_ref()
                .and(recorded.trajectory.clone()),
            ..recorded.clone()
        }
    };
    let (error, differences) =
        mechcore_document::fight::compare(&document, &actual, "the game's fight")?;
    if error.is_none() || !update {
        return Ok(game_report(path, "fight", error, &differences, false));
    }
    let format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };
    let yaml = mechcore_document::fight::render_preserving_header(bytes, recorded, format)?;
    std::fs::write(path, yaml)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok(game_report(path, "fight", None, &differences, true))
}

async fn recording_in_game(
    path: &Path,
    session: &Arc<Session>,
    update: bool,
) -> Result<Report, String> {
    let reader = crate::outcome::open(path).map_err(|error| error.to_string())?;
    let instrument = reader
        .instrument_channels()
        .map(|name| {
            serde_json::from_value(Value::String(name.to_owned()))
                .map_err(|_| format!("{name:?} is no instrument channel this build records"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let layout: Value = serde_json::to_value(reader.layout())
        .map_err(|error| format!("the recording's layout does not read: {error}"))?;
    let read = crate::outcome::read(&reader)
        .and_then(crate::outcome::Reading::fight)
        .map(mechcore_document::Fight::normalized)
        .map_err(|error| error.to_string());
    drop(reader);
    let staged = tempfile::Builder::new()
        .prefix(".mechcore-verify-")
        .tempdir_in(
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )
        .map_err(|error| format!("cannot stage the recording: {error}"))?;
    let (recorded, written) = match record(layout, instrument, staged.path(), session, false).await
    {
        Ok(recorded) => recorded,
        Err(refused) => return Ok(game_report(path, "mcfr", Some(refused), &[], false)),
    };
    let (error, differences) = match read {
        Ok(found) => mechcore_document::fight::compare(&found, &recorded, "the game's fight")?,
        Err(unread) => (
            Some(format!("the recording does not read as a fight: {unread}")),
            Vec::new(),
        ),
    };
    if error.is_none() || !update {
        return Ok(game_report(path, "mcfr", error, &differences, false));
    }
    std::fs::rename(&written, path)
        .map_err(|error| format!("cannot replace {}: {error}", path.display()))?;
    Ok(game_report(path, "mcfr", None, &differences, true))
}

async fn record(
    layout: Value,
    instrument: Vec<mechcore_protocol::InstrumentChannel>,
    directory: &Path,
    session: &Arc<Session>,
    expanded: bool,
) -> Result<(mechcore_document::Fight, PathBuf), String> {
    let output = directory.join("recording.mcfr");
    crate::game::Record::Layout {
        layout,
        seed: None,
        output: output.clone(),
        instrument,
    }
    .run(session, false)
    .await
    .map_err(|failure| format!("the game does not fight it: {}", failure.reason()))?;
    let recorded = if expanded {
        crate::outcome::fight_expanded(&output)
    } else {
        crate::outcome::fight(&output)
    }
    .map_err(|error| error.to_string())?
    .normalized();
    Ok((recorded, output))
}

fn answered(
    asserts: &[mechcore_document::fight::Assert],
    recording: &Path,
    mechcore: Option<&Path>,
) -> Result<Vec<mechcore_document::fight::Assert>, String> {
    if asserts.is_empty() {
        return Ok(Vec::new());
    }
    let bin = resolve_mechcore(mechcore)?;
    asserts
        .iter()
        .map(|assert| {
            let output = Command::new(&bin)
                .arg("query")
                .arg(recording)
                .arg("--sql")
                .arg(&assert.sql)
                .arg("--no-cache")
                .output()
                .map_err(|error| format!("cannot run {}: {error}", bin.display()))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!("mechcore query failed: {}", stderr.trim()));
            }
            let payload: Value = serde_json::from_slice(&output.stdout)
                .map_err(|error| format!("cannot parse mechcore query output: {error}"))?;
            let rows: Vec<Vec<Value>> = serde_json::from_value(payload["rows"].clone())
                .map_err(|error| format!("cannot read mechcore query rows: {error}"))?;
            Ok(mechcore_document::fight::Assert {
                sql: assert.sql.clone(),
                rows: Some(rows),
            })
        })
        .collect()
}

fn resolve_mechcore(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(format!("mechcore binary not found at {}", path.display()))
        };
    }
    if let Ok(env) = std::env::var("MECHCORE") {
        let path = PathBuf::from(env);
        if path.is_file() {
            return Ok(path);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut candidates = Vec::new();
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("mechcore"));
        }
        // mechcore-tools/target/<profile>/mechcore-tools -> ../../target/<profile>/mechcore
        if let (Some(profile), Some(repo)) = (
            exe.parent().and_then(Path::file_name),
            exe.parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .and_then(Path::parent),
        ) {
            candidates.push(repo.join("target").join(profile).join("mechcore"));
        }
        for candidate in candidates {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Ok(PathBuf::from("mechcore"))
}

fn game_report(
    path: &Path,
    kind: &'static str,
    error: Option<String>,
    differences: &[FightDifference],
    updated: bool,
) -> Report {
    Report {
        schema: SCHEMA,
        valid: error.is_none(),
        kind,
        path: path.display().to_string(),
        error,
        detail: serde_json::json!({
            "backend": "game",
            "updated": updated,
            "differences": differences,
        }),
    }
}

#[derive(Serialize)]
struct Report {
    schema: &'static str,
    valid: bool,
    kind: &'static str,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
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
