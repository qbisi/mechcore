//! `format`: writes a document in its normal form.

use std::fs;

use crate::cli::{Args, Failure, Outcome, ProfileSpec, Verdict};
use crate::kind::{Kind, KindExt};

/// Writes the document in its normal form, on standard output or in place
/// with `--write`.
///
/// # Errors
///
/// Returns a usage failure for a command the contract does not define, and a
/// refusal for a kind `format` does not take or a document that does not read.
pub(crate) fn run(mut arguments: Args, profile: &ProfileSpec) -> Outcome {
    let write = arguments.flag("--write")?;
    let expanded = arguments.flag("--expanded")?;
    let path = arguments.path("a document to format")?;
    arguments.finish()?;
    let resolved = profile.resolve_required("format")?;
    let (kind, bytes) = Kind::read(&path)?;
    kind.require("format")?;
    let engine = ProfileSpec::load_engine(&resolved)?;
    let stated_build = mechcore_document::migrate::peek_build(&bytes).map_err(Failure::refused)?;
    let mut canonical = if engine.rules().is_current_build(stated_build.as_deref()) {
        let doc_format = if expanded {
            mechcore_document::r#match::MatchFormat::Expanded
        } else {
            mechcore_document::r#match::MatchFormat::Compact
        };
        match kind {
            Kind::Match => engine
                .normalize_match_yaml(&bytes, doc_format)
                .map_err(|err| err.reason().to_owned()),
            Kind::Fight => engine.scope(|| {
                mechcore_document::fight::parse_yaml(&bytes).and_then(|mut fight| {
                    format_fight_asserts(&mut fight.asserts)?;
                    mechcore_document::fight::canonical_yaml_with(fight, doc_format)
                })
            }),
            _ => engine.scope(|| {
                mechcore_document::parse_yaml(&bytes).and_then(|layout| {
                    mechcore_document::layout::canonical_yaml_with(layout, doc_format)
                })
            }),
        }
    } else {
        if expanded {
            return Err(Failure::refused(format!(
                "cannot format --expanded for document written against build {} \
                 (loaded pack targets {}); run `mechcore migrate` first",
                stated_build.as_deref().unwrap_or(""),
                engine.game_build()
            )));
        }
        match kind {
            Kind::Match => mechcore_document::spelling::format_syntactic_match(&bytes),
            Kind::Fight => {
                mechcore_document::spelling::format_syntactic_fight(&bytes, format_sql_assertion)
            }
            _ => mechcore_document::spelling::format_syntactic_layout(&bytes),
        }
    }
    .map_err(Failure::refused)?;
    let header = std::str::from_utf8(comment_header(&bytes))
        .map_err(|error| Failure::refused(format!("invalid YAML comment header: {error}")))?;
    canonical.insert_str(0, header);
    if write {
        fs::write(&path, canonical).map_err(|error| {
            Failure::failed(format!("cannot write {}: {error}", path.display()))
        })?;
    } else {
        print!("{canonical}");
    }
    Ok(Verdict::Yes)
}

/// Preserve the initial comment block verbatim. Leading blank lines alone
/// are formatting, so they survive only when the block contains a comment.
pub(crate) fn comment_header(bytes: &[u8]) -> &[u8] {
    let mut end = 0;
    let mut has_comment = false;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        match line.iter().find(|byte| !byte.is_ascii_whitespace()) {
            Some(b'#') => has_comment = true,
            None => {}
            _ => break,
        }
        end += line.len();
    }
    if has_comment { &bytes[..end] } else { &[] }
}

fn format_fight_asserts(asserts: &mut [mechcore_document::fight::Assert]) -> Result<(), String> {
    if asserts.is_empty() {
        return Ok(());
    }
    #[cfg(feature = "sql-format")]
    {
        let mut formatter = syntaqlite::Formatter::new();
        for (index, assertion) in asserts.iter_mut().enumerate() {
            assertion.sql = formatter.format(&assertion.sql).map_err(|error| {
                format!("asserts[{index}].sql is not readable SQLite SQL: {error}")
            })?;
        }
        Ok(())
    }
    #[cfg(not(feature = "sql-format"))]
    {
        Err("formatting fight SQL asserts requires the `sql-format` Cargo feature".into())
    }
}

fn format_sql_assertion(sql: &str) -> Result<String, String> {
    #[cfg(feature = "sql-format")]
    {
        let mut formatter = syntaqlite::Formatter::new();
        formatter
            .format(sql)
            .map_err(|error| format!("is not readable SQLite SQL: {error}"))
    }
    #[cfg(not(feature = "sql-format"))]
    {
        let _ = sql;
        Err("formatting fight SQL asserts requires the `sql-format` Cargo feature".into())
    }
}
