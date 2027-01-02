//! Normalized field-level document diffing shared across `mechcore` crates.
//!
//! Aligns identity-keyed placement collections (`units`, `constructions`,
//! `contraptions`) by their deployment `index` rather than list position so
//! insertions or removals do not cascade across neighbouring entries.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::Layout;

/// Collections whose entries carry a cross-round deployment identity.
const IDENTITY_KEYED_COLLECTIONS: [&str; 3] = ["units", "constructions", "contraptions"];

/// One differing JSON-pointer leaf between two normalized documents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldDifference {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<Value>,
}

/// Every field two layouts differ in, once both are in normal form.
///
/// # Errors
///
/// Returns an error when a layout cannot be serialized.
pub fn layout_differences(left: Layout, right: Layout) -> Result<Vec<FieldDifference>, String> {
    let public =
        |layout| crate::layout::to_json_value(layout, crate::r#match::MatchFormat::Compact);
    document_differences(&public(left.normalized())?, &public(right.normalized())?)
}

/// Every field two documents in normal form differ in.
///
/// # Errors
///
/// Returns an error when a document cannot be serialized.
pub fn document_differences<T: Serialize>(
    left: &T,
    right: &T,
) -> Result<Vec<FieldDifference>, String> {
    let left = serde_json::to_value(left)
        .map_err(|error| format!("cannot normalize a document: {error}"))?;
    let right = serde_json::to_value(right)
        .map_err(|error| format!("cannot normalize a document: {error}"))?;
    let mut differences = Vec::new();
    collect_differences("", Some(&left), Some(&right), &mut differences);
    Ok(differences)
}

fn collect_differences(
    path: &str,
    left: Option<&Value>,
    right: Option<&Value>,
    output: &mut Vec<FieldDifference>,
) {
    match (left, right) {
        (Some(Value::Object(left)), Some(Value::Object(right))) => {
            let keys = left
                .keys()
                .chain(right.keys())
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            for key in keys {
                let child = format!("{path}/{}", escape_pointer(key));
                if IDENTITY_KEYED_COLLECTIONS.contains(&key)
                    && let (Some(Value::Array(left)), Some(Value::Array(right))) =
                        (left.get(key), right.get(key))
                    && let (Some(left), Some(right)) =
                        (indexed_entries(left), indexed_entries(right))
                {
                    for identity in left
                        .keys()
                        .chain(right.keys())
                        .copied()
                        .collect::<BTreeSet<_>>()
                    {
                        collect_differences(
                            &format!("{child}/index={identity}"),
                            left.get(&identity).copied(),
                            right.get(&identity).copied(),
                            output,
                        );
                    }
                    continue;
                }
                collect_differences(&child, left.get(key), right.get(key), output);
            }
        }
        (Some(Value::Array(left)), Some(Value::Array(right))) => {
            for index in 0..left.len().max(right.len()) {
                collect_differences(
                    &format!("{path}/{index}"),
                    left.get(index),
                    right.get(index),
                    output,
                );
            }
        }
        (Some(left), Some(right)) if left == right => {}
        (left, right) => output.push(FieldDifference {
            path: if path.is_empty() { "/" } else { path }.to_owned(),
            left: left.cloned(),
            right: right.cloned(),
        }),
    }
}

/// Keys one collection by its entries' `index`, or gives up so the caller falls
/// back to position.
fn indexed_entries(entries: &[Value]) -> Option<BTreeMap<i64, &Value>> {
    let mut keyed = BTreeMap::new();
    for entry in entries {
        let index = entry.get("index")?.as_i64()?;
        if keyed.insert(index, entry).is_some() {
            return None;
        }
    }
    Some(keyed)
}

fn escape_pointer(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_diff_uses_json_pointers_and_marks_missing_values() {
        let left = serde_json::json!({"blue": {"units": [1, 2]}});
        let right = serde_json::json!({"blue": {"units": [1, 3, 4]}});
        let differences = document_differences(&left, &right).unwrap();
        assert_eq!(differences.len(), 2);
        assert_eq!(differences[0].path, "/blue/units/1");
        assert_eq!(differences[1].path, "/blue/units/2");
        assert!(differences[1].left.is_none());
    }

    #[test]
    fn placement_diff_aligns_by_deployment_index() {
        let entry = |index: i32, x: i32| serde_json::json!({"index": index, "position": {"x": x}});
        let left = serde_json::json!({"units": [entry(0, 0), entry(3, 40), entry(7, 80)]});
        let right = serde_json::json!({"units": [entry(0, 0), entry(7, 85), entry(9, 120)]});
        let differences = document_differences(&left, &right).unwrap();

        assert_eq!(differences.len(), 3);
        assert_eq!(differences[0].path, "/units/index=3");
        assert!(differences[0].right.is_none());
        assert_eq!(differences[1].path, "/units/index=7/position/x");
        assert_eq!(differences[2].path, "/units/index=9");
        assert!(differences[2].left.is_none());
    }

    #[test]
    fn placement_diff_falls_back_to_position_without_usable_indices() {
        let repeated = serde_json::json!({"index": 0, "position": {"x": 0}});
        let left = serde_json::json!({"units": [repeated, repeated]});
        let right = serde_json::json!({"units": [repeated, {"index": 0, "position": {"x": 5}}]});
        let differences = document_differences(&left, &right).unwrap();
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].path, "/units/1/position/x");
    }
}
