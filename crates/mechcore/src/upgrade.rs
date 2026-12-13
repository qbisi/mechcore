//! `upgrade`: migrates historical-build documents (`layout`, `fight`, `match`)
//! to the active `GAME_VERSION`.
//!
//! `docs/spec/mechcore/upgrade.md` defines the contract:
//! - `layout`: applies `catalogs/aliases.json`, refreshes `exp`, validates under
//!   the current compiler, and writes canonical (or `--expanded`) YAML.
//! - `fight`: applies aliases to the starting layout, recomputes `outcome` (and
//!   trajectory when present) with the current simulator (`source: simulator`),
//!   and strictly verifies every SQL `asserts` entry before emitting or writing.
//! - `match`: extracts one playable round (`--round <n>`, defaulting to the last
//!   non-terminal round) into a truncated `kind: match`, applying aliases,
//!   honoring `catalogs/retired.json`, projecting `reinforce_pool`, and topping
//!   up round-opening `supply` by the exact minimum shortfall when higher
//!   current-build prices would leave otherwise legal actions short of supply.

use std::fs;
use std::path::Path;

use crate::cli::{Args, Failure, Outcome, Verdict};
use crate::kind::Kind;

/// Runs `mechcore upgrade <document.yaml> [--round <n>] [--write] [--expanded]`.
///
/// # Errors
///
/// Returns a usage failure for invalid flags or `--round` on non-`match` inputs,
/// a refusal for unsupported kinds, failed rules, or mismatched fight assertions,
/// and a failure for I/O errors.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let write = arguments.flag("--write")?;
    let expanded = arguments.flag("--expanded")?;
    let round = arguments.parsed::<i32>("--round", "a round number")?;
    let path = arguments.path("a document to upgrade")?;
    arguments.finish()?;

    let (kind, bytes) = Kind::read(&path)?;
    kind.require("upgrade")?;
    if round.is_some() && kind != Kind::Match {
        return Err(Failure::usage("--round applies only to match documents"));
    }

    let doc_format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };

    let mut canonical = match kind {
        Kind::Layout => upgrade_layout(&bytes, doc_format)?,
        Kind::Fight => upgrade_fight(&bytes, expanded)?,
        Kind::Match => upgrade_match(&bytes, round, doc_format)?,
        _ => unreachable!("upgrade only accepts layout, fight, and match"),
    };

    let header = std::str::from_utf8(crate::format::comment_header(&bytes))
        .map_err(|error| Failure::refused(format!("invalid YAML comment header: {error}")))?;
    canonical.insert_str(0, header);

    if write {
        write_atomic(&path, &canonical)?;
    } else {
        print!("{canonical}");
    }
    Ok(Verdict::Yes)
}

fn upgrade_layout(
    bytes: &[u8],
    format: mechcore_document::r#match::MatchFormat,
) -> Result<String, Failure> {
    let layout = mechcore_document::upgrade::upgrade_layout(bytes).map_err(Failure::refused)?;
    mechcore_document::layout::canonical_yaml_with(layout, format).map_err(Failure::refused)
}

fn upgrade_fight(bytes: &[u8], expanded: bool) -> Result<String, Failure> {
    let input = mechcore_document::upgrade::upgrade_fight_input(bytes).map_err(Failure::refused)?;
    let layout_yaml = mechcore_document::canonical_yaml(input.layout).map_err(Failure::failed)?;
    let outcome_expanded = expanded || input.outcome_was_expanded;
    let fight_format = if outcome_expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };

    let (simulated, verified_asserts) = if input.asserts.is_empty() {
        let simulated = crate::convert::fought(
            |record| mechcore_simulation::simulate_document(layout_yaml.as_bytes(), record, None),
            outcome_expanded,
        )?
        .normalized();
        (simulated, Vec::new())
    } else {
        let staged = tempfile::Builder::new()
            .prefix("mechcore-upgrade-")
            .tempdir()
            .map_err(|error| Failure::failed(format!("cannot stage the recording: {error}")))?;
        let recording = staged.path().join("fight.mcfr");
        mechcore_simulation::simulate_document(
            layout_yaml.as_bytes(),
            mechcore_simulation::Record::File(&recording),
            None,
        )
        .map_err(|error| Failure::unsimulated(&error))?;
        let simulated = if outcome_expanded {
            crate::outcome::fight_expanded(&recording)?
        } else {
            crate::outcome::fight(&recording)?
        }
        .normalized();
        let verified = verify_asserts(&input.asserts, &recording)?;
        (simulated, verified)
    };

    let upgraded = mechcore_document::Fight {
        source: mechcore_document::fight::Source::Simulator,
        trajectory: input.has_trajectory.then_some(()).and(simulated.trajectory),
        asserts: verified_asserts,
        ..simulated
    };
    mechcore_document::fight::canonical_yaml_with(upgraded, fight_format).map_err(Failure::refused)
}

fn verify_asserts(
    asserts: &[mechcore_document::fight::Assert],
    recording: &Path,
) -> Result<Vec<mechcore_document::fight::Assert>, Failure> {
    let mut formatter = syntaqlite::Formatter::new();
    let mut formatted_asserts = Vec::with_capacity(asserts.len());
    let mut mismatches = Vec::new();
    for (index, assertion) in asserts.iter().enumerate() {
        let formatted_sql = formatter.format(&assertion.sql).map_err(|error| {
            Failure::refused(format!(
                "asserts[{index}].sql is not readable SQLite SQL: {error}"
            ))
        })?;
        let actual = crate::query::rows(recording, &formatted_sql).map_err(|failure| {
            Failure::refused(format!(
                "asserts[{index}] failed on the upgraded simulation: {}",
                failure.reason()
            ))
        })?;
        match &assertion.rows {
            Some(expected) if *expected == actual => {
                formatted_asserts.push(mechcore_document::fight::Assert {
                    sql: formatted_sql,
                    rows: Some(actual),
                });
            }
            Some(expected) => {
                mismatches.push(format!(
                    "asserts[{index}] mismatch: expected {}, got {}",
                    serde_json::to_string(expected).unwrap_or_default(),
                    serde_json::to_string(&actual).unwrap_or_default()
                ));
            }
            None => {
                mismatches.push(format!(
                    "asserts[{index}] states no expected rows (upgraded simulation returned {})",
                    serde_json::to_string(&actual).unwrap_or_default()
                ));
            }
        }
    }
    if !mismatches.is_empty() {
        return Err(Failure::refused(format!(
            "fight assertions failed after upgrading to {}: {}",
            mechcore_document::game_build(),
            mismatches.join("; ")
        )));
    }
    Ok(formatted_asserts)
}

fn upgrade_match(
    bytes: &[u8],
    round: Option<i32>,
    format: mechcore_document::r#match::MatchFormat,
) -> Result<String, Failure> {
    let upgraded =
        mechcore_document::upgrade::upgrade_match_turn(bytes, round).map_err(Failure::refused)?;
    upgraded
        .canonical_yaml_with(format)
        .map_err(Failure::refused)
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), Failure> {
    let unwritable = |error: std::io::Error| {
        Failure::failed(format!("cannot write {}: {error}", path.display()))
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staged = tempfile::Builder::new()
        .prefix(".mechcore-upgrade-")
        .tempdir_in(parent)
        .map_err(unwritable)?;
    let temp_path = staged.path().join("document.yaml");
    fs::write(&temp_path, contents).map_err(unwritable)?;
    fs::rename(&temp_path, path).map_err(unwritable)?;
    Ok(())
}
