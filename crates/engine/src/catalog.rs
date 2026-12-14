//! Active `GAME_VERSION` static catalog access.

use std::sync::Arc;

use mechcore_document::CompiledCatalog;
use serde_json::Value;

use crate::error::{Error, Result};

/// The single game build (`GAME_VERSION`) compiled into this binary.
#[must_use]
pub fn game_build() -> &'static str {
    mechcore_document::game_build()
}

/// Validates that an optional caller-declared build matches `GAME_VERSION`.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when `build` is `Some("")` or
/// names a different game build.
pub fn require_current_build(build: Option<&str>) -> Result<String> {
    mechcore_document::economy::require_current_build(build).map_err(Error::refused)
}

/// Returns the shared compiled catalog for the active `GAME_VERSION`.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Failed`] if the embedded catalog cannot
/// be loaded.
pub fn compiled() -> Result<&'static Arc<CompiledCatalog>> {
    CompiledCatalog::embedded().map_err(Error::failed)
}

/// Exports the lossless static catalog JSON (`schema_version`, `build`,
/// entities, localization, economy, geometry, and combat parameters) for
/// `GAME_VERSION`.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] if `build` mismatches
/// `GAME_VERSION`, or [`crate::error::ErrorKind::Failed`] on serialization error.
pub fn export_json(build: Option<&str>) -> Result<Value> {
    require_current_build(build)?;
    mechcore_simulation::combat_catalog().map_err(|error| Error::failed(error.to_string()))
}
