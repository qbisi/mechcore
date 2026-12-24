//! How the documents are spelled.
//!
//! A layout and a match segment are written by the same three rules, stated in
//! `docs/spec/document/layout.md` and `docs/spec/document/match.md`. They
//! decide spelling by the shape of a value and never by its field, so one
//! document has one byte sequence and a new field needs no rule of its own.
//!
//! `yaml_serde` has no per-field style, so the documents are written here from
//! the value `yaml_serde` would have written. A list item is what a document
//! holds by the dozen or the thousand, whether an action, a formation or a
//! terrain, and one line each keeps a document on a screen and makes a diff
//! name the item that changed. A coordinate pair and an allocator are scalar
//! mappings, so they fold too; a side, a shop or a technology list mixes
//! shapes and stays a block.

use serde::Deserialize;
use yaml_serde::Value;

/// Pure syntactic YAML formatter for historical-build `layout` documents.
///
/// Preserves `game_build`, historical entity names, and values verbatim without
/// consulting the current catalog.
///
/// # Errors
///
/// Returns an error if the document is not valid YAML or does not state `kind: layout`.
pub fn format_syntactic_layout(bytes: &[u8]) -> Result<String, String> {
    let value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid layout YAML: {error}"))?;
    if value.get("kind").and_then(Value::as_str) != Some("layout") {
        return Err("expected a layout document".into());
    }
    document(&value)
}

/// Pure syntactic YAML formatter for historical-build `fight` documents.
///
/// Preserves `game_build`, historical entity names, `outcome`, and trajectory
/// verbatim, while formatting `asserts[].sql` through `format_sql`.
///
/// # Errors
///
/// Returns an error if the document is not valid YAML, does not state `kind: fight`,
/// or `format_sql` fails on an assert query.
pub fn format_syntactic_fight<F>(bytes: &[u8], mut format_sql: F) -> Result<String, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut value: Value =
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid fight YAML: {error}"))?;
    if value.get("kind").and_then(Value::as_str) != Some("fight") {
        return Err("expected a fight document".into());
    }
    if let Some(asserts) = value
        .as_mapping_mut()
        .and_then(|map| map.get_mut("asserts"))
        .and_then(Value::as_sequence_mut)
    {
        for (index, item) in asserts.iter_mut().enumerate() {
            if let Some(sql_value) = item
                .as_mapping()
                .and_then(|map| map.get("sql"))
                .and_then(Value::as_str)
            {
                let formatted = format_sql(sql_value)
                    .map_err(|error| format!("assert[{index}] SQL: {error}"))?;
                if let Some(map) = item.as_mapping_mut() {
                    map.insert(Value::String("sql".into()), Value::String(formatted));
                }
            }
        }
    }
    fight(&value)
}

/// Pure syntactic YAML formatter for historical-build `match` streams.
///
/// Preserves `build`, historical entity names, and every segment verbatim.
///
/// # Errors
///
/// Returns an error if any segment is invalid YAML or the stream does not begin
/// with `kind: match`.
pub fn format_syntactic_match(bytes: &[u8]) -> Result<String, String> {
    let mut formatted = Vec::new();
    for (index, doc) in yaml_serde::Deserializer::from_slice(bytes).enumerate() {
        let value = Value::deserialize(doc)
            .map_err(|error| format!("match segment {} is not YAML: {error}", index + 1))?;
        if index == 0 && value.get("kind").and_then(Value::as_str) != Some("match") {
            return Err("expected a match document".into());
        }
        formatted.push(document(&value)?);
    }
    if formatted.is_empty() {
        return Err("expected a match document".into());
    }
    Ok(formatted.join("---\n"))
}

/// Writes one document in the normal form's spelling.
///
/// Three rules cover every value, and none names a field:
///
/// - a sequence item is written on one line, in flow style;
/// - a mapping or sequence whose members are all scalars is written in flow
///   style on its key's line;
/// - every other value is written in block style.
///
/// # Errors
///
/// Returns an error when the document is not a mapping, or a scalar cannot be
/// quoted.
pub(crate) fn document(root: &Value) -> Result<String, String> {
    let Value::Mapping(fields) = root else {
        return Err("a document is a mapping".into());
    };
    let mut out = String::new();
    block_mapping(fields, 0, &mut out)?;
    Ok(out)
}

/// Fight results use the layout's spelling; assertions keep SQL literal
/// and each answer row on its own line, preserving the SQL string exactly.
pub(crate) fn fight(root: &Value) -> Result<String, String> {
    let Value::Mapping(fields) = root else {
        return Err("a document is a mapping".into());
    };
    let mut out = String::new();
    for (key, value) in fields {
        if key.as_str() != Some("asserts") {
            let mut one = yaml_serde::Mapping::new();
            one.insert(key.clone(), value.clone());
            block_mapping(&one, 0, &mut out)?;
            continue;
        }
        let items = value.as_sequence().ok_or("asserts is not a sequence")?;
        out.push_str("asserts:\n");
        for item in items {
            let fields = item.as_mapping().ok_or("an assert is not a mapping")?;
            let sql = fields
                .get("sql")
                .and_then(Value::as_str)
                .ok_or("an assert has no SQL")?;
            if sql
                .chars()
                .any(|character| character.is_control() && !matches!(character, '\n' | '\t'))
            {
                // YAML literal blocks normalize carriage returns; quote these
                // strings so formatting cannot change the SQL value.
                out.push_str("- sql: ");
                flow(&Value::String(sql.to_owned()), &mut out)?;
                out.push('\n');
            } else {
                let ending =
                    if sql.ends_with("\n\n") || (sql.trim().is_empty() && sql.ends_with('\n')) {
                        "+"
                    } else if sql.ends_with('\n') {
                        ""
                    } else {
                        "-"
                    };
                let indentation = if sql
                    .lines()
                    .find(|line| !line.is_empty())
                    .is_none_or(|line| line.starts_with([' ', '\t']))
                {
                    "2"
                } else {
                    ""
                };
                out.push_str("- sql: |");
                out.push_str(indentation);
                out.push_str(ending);
                out.push('\n');
                for line in sql.split_terminator('\n') {
                    out.push_str("    ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            if let Some(rows) = fields.get("rows") {
                let rows = rows.as_sequence().ok_or("assert rows is not a sequence")?;
                if rows.is_empty() {
                    out.push_str("  rows: []\n");
                } else {
                    out.push_str("  rows:\n");
                    for row in rows {
                        out.push_str("  - ");
                        flow(row, &mut out)?;
                        out.push('\n');
                    }
                }
            }
        }
    }
    Ok(out)
}

fn block_mapping(
    fields: &yaml_serde::Mapping,
    indent: usize,
    out: &mut String,
) -> Result<(), String> {
    let pad = " ".repeat(indent);
    for (key, value) in fields {
        out.push_str(&pad);
        flow(key, out)?;
        out.push(':');
        match value {
            Value::Mapping(inner) if !is_flat(value) => {
                out.push('\n');
                block_mapping(inner, indent + 2, out)?;
            }
            Value::Sequence(items) if !is_flat(value) => {
                out.push('\n');
                for item in items {
                    out.push_str(&pad);
                    out.push_str("- ");
                    flow(item, out)?;
                    out.push('\n');
                }
            }
            _ => {
                out.push(' ');
                flow(value, out)?;
                out.push('\n');
            }
        }
    }
    Ok(())
}

/// Whether a value is a scalar, or a collection holding only scalars.
fn is_flat(value: &Value) -> bool {
    let scalar = |value: &Value| {
        matches!(
            value,
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
        )
    };
    match value {
        Value::Sequence(items) => items.iter().all(scalar),
        Value::Mapping(fields) => fields.values().all(scalar),
        Value::Tagged(_) => false,
        _ => true,
    }
}

/// Writes a YAML value in flow style.
pub(crate) fn flow(value: &Value, out: &mut String) -> Result<(), String> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Number(value) => out.push_str(&value.to_string()),
        Value::String(value) => {
            // An identifier, a gauge such as `124/450`, a team such as
            // `vortex-fire_badger`, a version such as `0.0.0.0.1` or a hash
            // such as `23:e4ed…` is written bare, unless the reader would take it for something
            // other than this string, as it would `true`, `null`, `12` or
            // `1.5`.
            let plain = value
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_alphanumeric())
                && value.chars().all(|character| {
                    character.is_ascii_alphanumeric()
                        || matches!(character, '_' | '/' | '-' | '.' | ':')
                })
                && yaml_serde::from_str::<Value>(value).is_ok_and(|read| read == *value.as_str());
            if plain {
                out.push_str(value);
            } else {
                out.push_str(
                    &serde_json::to_string(value)
                        .map_err(|error| format!("cannot quote {value:?}: {error}"))?,
                );
            }
        }
        Value::Sequence(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                flow(item, out)?;
            }
            out.push(']');
        }
        Value::Mapping(fields) => {
            out.push('{');
            for (at, (key, field)) in fields.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                flow(key, out)?;
                out.push_str(": ");
                flow(field, out)?;
            }
            out.push('}');
        }
        Value::Tagged(tagged) => {
            out.push_str(&tagged.tag.to_string());
            out.push(' ');
            flow(&tagged.value, out)?;
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use yaml_serde::Value;

    fn written(value: &str) -> String {
        let mut out = String::new();
        super::flow(&Value::String(value.to_owned()), &mut out).unwrap();
        out
    }

    /// A string is written bare when it reads back as itself, which is what
    /// keeps a name, a gauge and a build readable and a number quoted.
    #[test]
    fn a_string_is_bare_only_when_it_reads_back_as_itself() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for bare in [
            "marksman",
            "vortex-fire_badger",
            "124/450",
            "0.0.0.0.1",
            "1a",
            "23:e4ed",
        ] {
            assert_eq!(written(bare), bare);
        }
        for quoted in ["12", "1.5", "true", "null", "", "a b", "a: b", "a:"] {
            assert_eq!(
                written(quoted),
                format!("{quoted:?}"),
                "{quoted} must be quoted"
            );
        }
    }

    #[test]
    fn syntactic_formatters_preserve_old_build_and_names() {
        const OLD_BUILD: &str = "0.0.0.0.1";
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let old_layout = format!(
            "\
kind: layout
game_build: {OLD_BUILD}
seed: 7
round: 2
blue:
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, position: {{x: 5, y: -120}}, equipments: [small_amplifying_core]}}
red:
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: -120}}}}
"
        );
        let formatted = super::format_syntactic_layout(old_layout.as_bytes()).unwrap();
        assert!(formatted.contains(OLD_BUILD));
        assert!(formatted.contains("small_amplifying_core"));
        assert!(formatted.contains("secondary_equipment_expert"));

        let old_fight = format!(
            "\
kind: fight
source: game
game_build: {OLD_BUILD}
seed: 7
round: 1
blue:
  units:
  - {{name: fang, index: 0, position: {{x: 0, y: -120}}, equipments: [small_amplifying_core]}}
red:
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: 120}}}}
outcome:
  blue: {{core_damage: 0}}
  red: {{core_damage: 100}}
asserts:
- sql: select 1
  rows:
  - [1]
"
        );
        let formatted_fight =
            super::format_syntactic_fight(old_fight.as_bytes(), |sql| Ok(sql.to_uppercase()))
                .unwrap();
        assert!(formatted_fight.contains(OLD_BUILD));
        assert!(formatted_fight.contains("small_amplifying_core"));
        assert!(formatted_fight.contains("SELECT 1"));

        let old_match = format!(
            "\
kind: match
build: {OLD_BUILD}
source: game
reinforce: true
max_round: 10
map_id: 1021
seed: 12345
blue: {{name: Blue, tech_loadout: full}}
red: {{name: Red, tech_loadout: full}}
---
kind: result
round: 1
winner: red
blue: {{reactor_core: 0}}
red: {{reactor_core: 1500}}
"
        );
        let formatted_match = super::format_syntactic_match(old_match.as_bytes()).unwrap();
        assert!(formatted_match.contains(OLD_BUILD));
        assert!(formatted_match.contains("kind: result"));
    }
}
