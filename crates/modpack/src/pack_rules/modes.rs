//! Game mode script container schema (`modes/<mode>/*.star`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Pure Starlark script container for a declared game mode.
///
/// `mechcore-modpack` collects, overlays, validates filenames, and fingerprints
/// mode scripts without interpreting mode business configuration; `mechcore-mode`
/// compiles and executes `mode.star` (`initialize(mode)` and runtime hooks).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeRulesSpec {
    /// UTF-8 Starlark sources keyed by local filename, including `mode.star`.
    pub scripts: BTreeMap<String, String>,
}
