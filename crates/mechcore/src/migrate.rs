//! `migrate`: pure static migration of historical-build `layout` and `match`
//! documents to the active pack's build.
//!
//! `docs/spec/mechcore/migrate.md` defines the contract:
//! - Accepts only `kind: layout` and `kind: match`; refuses `kind: fight`
//!   because `migrate` never runs combat simulation or rewrites battle
//!   evidence.
//! - `layout`: applies `compat/aliases.yaml`, refreshes `exp`, validates
//!   under the current compiler, and writes canonical (or `--expanded`) YAML.
//! - `match`: extracts one playable round (`--round <n>`, defaulting to the
//!   last non-terminal round) into a truncated `kind: match`, preserving the
//!   original `source`, applying aliases, honoring retired reinforcement cards,
//!   projecting `reinforce_pool`, and topping up round-opening `supply` by the
//!   exact minimum shortfall when higher current-build prices would leave
//!   otherwise legal actions short of supply.
//! - `--report <path>`: writes a structured JSON [`MigrationReport`] with
//!   `schema: "mechcore.migrate-report"` to `<path>` on success, keeping
//!   stdout pure YAML and stderr clean for error JSON.

use std::fs;
use std::path::{Path, PathBuf};

use mechcore_document::migrate::MigrationReport;
use mechcore_engine::MechEngine;
use serde::Serialize;

use crate::cli::{Args, Failure, Outcome, ProfileSpec, Verdict};
use crate::kind::{Kind, KindExt};

#[derive(Serialize)]
struct MigrateReportEnvelope<'a> {
    schema: &'static str,
    #[serde(flatten)]
    report: &'a MigrationReport,
}

/// Runs `mechcore migrate <document.yaml> [--round <n>] [--write] [--expanded] [--report <path>]`.
///
/// # Errors
///
/// Returns a usage failure for invalid flags or `--round` on non-`match` inputs,
/// a refusal for unsupported kinds (including `fight`), failed rules, or
/// terminal rounds, and a failure for I/O errors.
pub(crate) fn run(mut arguments: Args, profile: &ProfileSpec) -> Outcome {
    let write = arguments.flag("--write")?;
    let expanded = arguments.flag("--expanded")?;
    let round = arguments.parsed::<i32>("--round", "a round number")?;
    let report_path = arguments.value("--report")?.map(PathBuf::from);
    let path = arguments.path("a document to migrate")?;
    arguments.finish()?;

    let resolved = profile.resolve_required("migrate")?;
    let (kind, bytes) = Kind::read(&path)?;
    if kind == Kind::Fight {
        return Err(Failure::refused(
            "`migrate` performs pure static input migration on layout and match documents and \
             never re-simulates or rewrites battle evidence; use `mechcore convert <fight.yaml> \
             --to fight` to re-simulate under `source: simulator`, or re-record `source: game` \
             fixtures against the target game build",
        ));
    }
    kind.require("migrate")?;
    if round.is_some() && kind != Kind::Match {
        return Err(Failure::usage("--round applies only to match documents"));
    }

    let engine = ProfileSpec::load_engine(&resolved)?;
    let doc_format = if expanded {
        mechcore_document::r#match::MatchFormat::Expanded
    } else {
        mechcore_document::r#match::MatchFormat::Compact
    };

    let (mut canonical, report) = match kind {
        Kind::Layout => migrate_layout(&engine, &bytes, doc_format)?,
        Kind::Match => migrate_match(&engine, &bytes, round, doc_format)?,
        _ => unreachable!("migrate only accepts layout and match"),
    };

    let header = std::str::from_utf8(crate::format::comment_header(&bytes))
        .map_err(|error| Failure::refused(format!("invalid YAML comment header: {error}")))?;
    canonical.insert_str(0, header);

    let report_json = report_path
        .as_ref()
        .map(|_| {
            let envelope = MigrateReportEnvelope {
                schema: "mechcore.migrate-report",
                report: &report,
            };
            serde_json::to_string_pretty(&envelope)
                .map(|mut text| {
                    text.push('\n');
                    text
                })
                .map_err(|error| {
                    Failure::failed(format!("cannot serialize migration report: {error}"))
                })
        })
        .transpose()?;

    if write {
        // Stage both temp files before renaming either so an unwritable
        // `--report` path never mutates the input document (and vice versa).
        let staged_doc = StagedWrite::stage(&path, &canonical)?;
        let staged_report = match (&report_path, &report_json) {
            (Some(report_path), Some(json)) => Some(StagedWrite::stage(report_path, json)?),
            _ => None,
        };
        staged_doc.commit()?;
        if let Some(staged_report) = staged_report {
            staged_report.commit()?;
        }
    } else {
        if let (Some(report_path), Some(json)) = (&report_path, &report_json) {
            StagedWrite::stage(report_path, json)?.commit()?;
        }
        print!("{canonical}");
    }
    Ok(Verdict::Yes)
}

fn migrate_layout(
    engine: &MechEngine,
    bytes: &[u8],
    format: mechcore_document::r#match::MatchFormat,
) -> Result<(String, MigrationReport), Failure> {
    let (layout, report) =
        mechcore_document::migrate_layout_with_report_with(engine.rules(), bytes)
            .map_err(Failure::refused)?;
    let yaml = mechcore_document::canonical_layout_yaml_with(engine.rules(), &layout, format)
        .map_err(Failure::refused)?;
    Ok((yaml, report))
}

fn migrate_match(
    engine: &MechEngine,
    bytes: &[u8],
    round: Option<i32>,
    format: mechcore_document::r#match::MatchFormat,
) -> Result<(String, MigrationReport), Failure> {
    let mode = engine.mode().map_err(Failure::from)?;
    let (migrated, report) = engine
        .migrate_match_turn_with_report(bytes, round)
        .map_err(Failure::from)?;
    let yaml = migrated
        .canonical_yaml_with(mode, format)
        .map_err(Failure::refused)?;
    Ok((yaml, report))
}

struct StagedWrite<'a> {
    _dir: tempfile::TempDir,
    temp_path: PathBuf,
    target: &'a Path,
}

impl<'a> StagedWrite<'a> {
    fn stage(target: &'a Path, contents: &str) -> Result<Self, Failure> {
        let unwritable = |error: std::io::Error| {
            Failure::failed(format!("cannot write {}: {error}", target.display()))
        };
        let parent = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = tempfile::Builder::new()
            .prefix(".mechcore-migrate-")
            .tempdir_in(parent)
            .map_err(unwritable)?;
        let temp_path = dir.path().join("document.tmp");
        fs::write(&temp_path, contents).map_err(unwritable)?;
        Ok(Self {
            _dir: dir,
            temp_path,
            target,
        })
    }

    fn commit(self) -> Result<(), Failure> {
        fs::rename(&self.temp_path, self.target).map_err(|error| {
            Failure::failed(format!("cannot write {}: {error}", self.target.display()))
        })
    }
}
