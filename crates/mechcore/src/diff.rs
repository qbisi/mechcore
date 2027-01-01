//! `diff`: what two files of one kind differ in.
//!
//! Two documents are normalized and compared field by field. For recordings,
//! the result hash covers the timeline and settlement. Field comparisons
//! also expose differences in layout and identities.

use std::path::Path;
use std::sync::Arc;

use mechcore_document::diff::{FieldDifference, document_differences, layout_differences};
use mechcore_engine::MechEngine;
use mechcore_mcfr::McfrReader;
use serde::Serialize;
use serde_json::Value;

use crate::cli::{Args, Failure, Format, Outcome, PackSpec};
use crate::difference::{self, Selection};
use crate::kind::{Kind, KindExt};

const COMPARE_SCHEMA: &str = "mechcore.fight-compare-result";

/// Reads `diff <left> <right>` off a command line.
///
/// # Errors
///
/// Returns a usage failure for a command the contract does not define, and
/// a refusal for two files of different kinds or a kind `diff` does not take.
pub(crate) fn run(mut arguments: Args, pack_spec: &PackSpec) -> Outcome {
    let format = arguments.format()?;
    let fields = arguments
        .value("--fields")?
        .map(|names| names.split(',').map(str::to_owned).collect::<Vec<_>>());
    let tick = arguments.parsed::<u32>("--tick", "a tick")?;
    let left = arguments.path("the file on the left")?;
    let right = arguments.path("the file on the right")?;
    arguments.finish()?;
    let (verdict, report) = diff(&left, &right, fields, tick, pack_spec)?;
    if format == Format::Text {
        if report["schema"] != COMPARE_SCHEMA {
            return Err(Failure::usage("a document diff has no text rendering"));
        }
        print_comparison(&report);
    } else {
        crate::cli::emit(&report, format)?;
    }
    Ok(verdict.into())
}

/// Compares two files of one kind, answering the verdict and the report.
///
/// `fields` and `tick` select and explain the groups of a recording, and a
/// document has neither.
///
/// # Errors
///
/// Returns a refusal for two kinds, a kind `diff` does not take, or options
/// the kind does not take, and whatever reading either file fails with.
pub(crate) fn diff(
    left: &Path,
    right: &Path,
    fields: Option<Vec<String>>,
    tick: Option<u32>,
    pack_spec: &PackSpec,
) -> Result<(bool, Value), Failure> {
    let (kind, left_bytes) = Kind::read(left)?;
    let (other, right_bytes) = Kind::read(right)?;
    if kind != other {
        return Err(Failure::refused(format!(
            "{} is a {} file and {} a {} file; diff compares two of one kind",
            left.display(),
            kind.name(),
            right.display(),
            other.name()
        )));
    }
    kind.require("diff")?;
    if kind == Kind::Mcfr {
        let loaded = pack_spec.load_optional()?;
        let engine = loaded.as_ref().map(|r| &r.engine);
        let selection = Selection::of(fields.unwrap_or_default());
        return compare(left, right, &selection, tick, engine).map_err(Failure::refused);
    }
    if fields.is_some() || tick.is_some() {
        return Err(Failure::usage(
            "--fields and --tick select the groups of a recording; a document has none",
        ));
    }
    let loaded = pack_spec.load_required()?;
    let engine = &loaded.engine;
    let (schema, differences) = engine.scope(
        || -> Result<(&'static str, Vec<FieldDifference>), Failure> {
            if kind == Kind::Fight {
                let parse = |bytes: &[u8]| {
                    mechcore_document::fight::parse_yaml(bytes)
                        .map(mechcore_document::Fight::normalized)
                        .map_err(Failure::refused)
                };
                Ok((
                    "mechcore.fight-diff-result",
                    document_differences(&parse(&left_bytes)?, &parse(&right_bytes)?)
                        .map_err(Failure::failed)?,
                ))
            } else {
                let parse =
                    |bytes: &[u8]| mechcore_document::parse_yaml(bytes).map_err(Failure::refused);
                Ok((
                    "mechcore.layout-diff-result",
                    layout_differences(parse(&left_bytes)?, parse(&right_bytes)?)
                        .map_err(Failure::failed)?,
                ))
            }
        },
    )?;
    let equal = differences.is_empty();
    let report = DiffReport {
        schema,
        equal,
        left: left.display().to_string(),
        right: right.display().to_string(),
        differences,
    };
    let report = serde_json::to_value(&report)
        .map_err(|error| Failure::failed(format!("cannot write the result: {error}")))?;
    Ok((equal, report))
}

#[derive(Serialize)]
struct DiffReport {
    schema: &'static str,
    equal: bool,
    left: String,
    right: String,
    differences: Vec<FieldDifference>,
}

/// Like tick fields, document groups omit list positions and object identities.
fn selected(
    selection: &Selection,
    section: &str,
    differences: Vec<FieldDifference>,
) -> Vec<FieldDifference> {
    differences
        .into_iter()
        .filter(|difference| {
            let group = difference
                .path
                .split('/')
                .filter(|part| {
                    !part.is_empty()
                        && part.parse::<usize>().is_err()
                        && !part.starts_with("index=")
                })
                .collect::<Vec<_>>()
                .join(".");
            selection.admits(&format!("{section}.{group}"))
        })
        .collect()
}

/// Compare two recordings, returning the verdict and the structured report.
///
/// The result hashes determine `equal`. An explicit field selection limits
/// the exit verdict to those fields. `at` explains the requested tick or
/// the first tick where a selected field differs.
pub(crate) fn compare(
    left_path: &Path,
    right_path: &Path,
    selection: &Selection,
    tick: Option<u32>,
    engine: Option<&Arc<MechEngine>>,
) -> Result<(bool, serde_json::Value), String> {
    let open = |path: &Path| match engine {
        Some(engine) => McfrReader::open_with(path, engine.rules()),
        None => McfrReader::open_self_contained(path),
    };
    let left = open(left_path).map_err(|error| error.to_string())?;
    let right = open(right_path).map_err(|error| error.to_string())?;
    let first_divergence = left
        .first_divergence(&right)
        .map_err(|error| error.to_string())?;
    let settlement = selected(
        selection,
        "settlement",
        document_differences(left.settlement(), right.settlement())?,
    );
    let layout_diffs = if let Some(engine) = engine {
        engine.scope(|| layout_differences(left.layout().clone(), right.layout().clone()))
    } else {
        let left_val: Value = serde_json::from_str(left.layout_json())
            .map_err(|error| format!("invalid left layout.json: {error}"))?;
        let right_val: Value = serde_json::from_str(right.layout_json())
            .map_err(|error| format!("invalid right layout.json: {error}"))?;
        document_differences(&left_val, &right_val)
    }?;
    let layout = selected(selection, "layout", layout_diffs);
    let identities = selected(
        selection,
        "identities",
        document_differences(left.identities(), right.identities())?,
    );
    let fields = difference::fields(&left, &right, selection)?;
    let at = tick
        .or_else(|| fields.first_divergence())
        .map(|tick| difference::detail(&left, &right, tick, selection))
        .transpose()?;
    let equal = left.hashes() == right.hashes();
    let verdict = if selection.is_everything() {
        equal
    } else {
        fields.equal() && settlement.is_empty() && layout.is_empty() && identities.is_empty()
    };
    let report = CompareReport {
        schema: COMPARE_SCHEMA,
        equal,
        left: RecordingSummary {
            result_hash: &left.hashes().result_hash,
            tick_count: left.tick_count(),
        },
        right: RecordingSummary {
            result_hash: &right.hashes().result_hash,
            tick_count: right.tick_count(),
        },
        first_divergence,
        compared_ticks: fields.compared_ticks,
        fields_equal: fields.equal(),
        settlement,
        layout,
        identities,
        fields: fields.nested(),
        at,
    };
    let report = serde_json::to_value(&report)
        .map_err(|error| format!("cannot serialize comparison: {error}"))?;
    Ok((verdict, report))
}

/// The same report, as a person reads it: the verdicts, each differing group
/// with the ticks it differs on, and the explained tick.
fn print_comparison(report: &serde_json::Value) {
    let agreed = |value: &serde_json::Value| {
        if value.as_bool() == Some(true) {
            "equal"
        } else {
            "different"
        }
    };
    println!(
        "hashes {}{}, {} ticks compared ({} left, {} right)",
        agreed(&report["equal"]),
        report["first_divergence"]
            .as_u64()
            .map_or(String::new(), |tick| format!(" from t{tick}")),
        report["compared_ticks"],
        report["left"]["tick_count"],
        report["right"]["tick_count"],
    );
    for section in ["layout", "identities", "settlement"] {
        for difference in report[section].as_array().into_iter().flatten() {
            println!(
                "{section} {}: {} -> {}",
                difference["path"], difference["left"], difference["right"]
            );
        }
    }
    let mut groups = Vec::new();
    collect_groups("", &report["fields"], &mut groups);
    groups.sort_by_key(|(group, first, _, _)| (*first, group.clone()));
    if groups.is_empty() {
        println!("every selected field agrees on every tick");
    }
    for (group, first, last, count) in groups {
        let span = if first == last {
            format!("t{first}")
        } else {
            format!("t{first}..t{last}")
        };
        println!("  {group:<48} {span:<12} {count} tick(s)");
    }
    let at = &report["at"];
    if at.is_null() {
        return;
    }
    println!("\nat t{}:", at["tick"]);
    for shown in at["differences"].as_array().into_iter().flatten() {
        println!(
            "  {} {}: {} | {}",
            shown["object"].as_str().unwrap_or_default(),
            shown["field"].as_str().unwrap_or_default(),
            shown["left"].as_str().unwrap_or_default(),
            shown["right"].as_str().unwrap_or_default(),
        );
    }
    if let Some(further) = at["further"].as_u64() {
        println!("  and {further} more");
    }
    if let Some(references) = at["references"]
        .as_object()
        .filter(|found| !found.is_empty())
    {
        println!("named:");
        for (name, sides) in references {
            println!(
                "  {name}: {} | {}",
                sides["left"].as_str().unwrap_or_default(),
                sides["right"].as_str().unwrap_or_default()
            );
        }
    }
    for side in ["left", "right"] {
        println!("{side} events:");
        for line in at["events"][side].as_array().into_iter().flatten() {
            println!("  {}", line.as_str().unwrap_or_default());
        }
    }
}

/// Flattens the nested `fields` map back into `(group, first, last, ticks)`.
fn collect_groups(path: &str, node: &serde_json::Value, out: &mut Vec<(String, u64, u64, u64)>) {
    let Some(fields) = node.as_object() else {
        return;
    };
    if let (Some(first), Some(last), Some(count)) = (
        fields
            .get("first_divergence")
            .and_then(serde_json::Value::as_u64),
        fields
            .get("last_divergence")
            .and_then(serde_json::Value::as_u64),
        fields
            .get("divergent_ticks")
            .and_then(serde_json::Value::as_u64),
    ) {
        out.push((path.to_owned(), first, last, count));
    }
    for (name, inner) in fields {
        if inner.is_object() {
            let at = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            collect_groups(&at, inner, out);
        }
    }
}

#[derive(Serialize)]
struct CompareReport<'a> {
    schema: &'static str,
    equal: bool,
    left: RecordingSummary<'a>,
    right: RecordingSummary<'a>,
    first_divergence: Option<u32>,
    settlement: Vec<FieldDifference>,
    layout: Vec<FieldDifference>,
    identities: Vec<FieldDifference>,
    compared_ticks: u32,
    fields_equal: bool,
    fields: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<difference::Detail>,
}

#[derive(Serialize)]
struct RecordingSummary<'a> {
    result_hash: &'a str,
    tick_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_strips_index_segments_when_matching_groups() {
        let entry = |index: i32, x: i32| serde_json::json!({"index": index, "position": {"x": x}});
        let left = serde_json::json!({"units": [entry(0, 0), entry(3, 40), entry(7, 80)]});
        let right = serde_json::json!({"units": [entry(0, 0), entry(7, 85), entry(9, 120)]});
        let differences = document_differences(&left, &right).unwrap();
        let selection = Selection::of(["layout.units.position".into()]);
        let selected = selected(&selection, "layout", differences);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].path, "/units/index=7/position/x");
    }
}
