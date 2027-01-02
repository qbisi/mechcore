//! Presentation shared by mode-defined YAML streams and combat documents.
use yaml_serde::Value;

/// How compactable fields (`tech_loadout` and `mode_state.reinforce.pool`) are written in a match.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchFormat {
    #[default]
    Compact,
    Expanded,
}
const SEPARATOR: &str = "---\n";

/// Render one canonical document per segment.
/// # Errors
/// Rejects structures that cannot be rendered as document YAML.
pub fn write_values(values: &[Value]) -> Result<String, String> {
    let mut yaml = String::new();
    for (at, value) in values.iter().enumerate() {
        if at > 0 {
            yaml.push_str(SEPARATOR);
        }
        yaml.push_str(&crate::spelling::document(value)?);
    }
    Ok(yaml)
}
