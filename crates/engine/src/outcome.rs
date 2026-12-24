//! Settlement outcome extraction delegated to [`mechcore_mcfr::outcome`] with
//! unified [`crate::Error`] mapping.

#[cfg(feature = "archive")]
use std::path::Path;
use std::sync::Arc;

use mechcore_document::{CompiledCatalog, Fight, Layout};
#[cfg(feature = "archive")]
use mechcore_mcfr::McfrReader;
use mechcore_mcfr::{Recording, SettlementEvidence};

use crate::error::{Error, Result};

/// A recording read for what its fight decided.
pub struct Reading {
    inner: mechcore_mcfr::outcome::Reading,
    pub unresolved: Vec<String>,
}

impl Reading {
    fn from_mcfr(inner: mechcore_mcfr::outcome::Reading) -> Self {
        let unresolved = inner.unresolved.clone();
        Self { inner, unresolved }
    }

    /// Compact fight document with settlement written in.
    ///
    /// # Errors
    ///
    /// Refuses a reading with unresolved settlement fields.
    pub fn fight(self) -> Result<Fight> {
        self.inner.fight().map_err(Error::from)
    }

    /// Expanded fight document with Level 0 per-entity statistics.
    ///
    /// # Errors
    ///
    /// Refuses a reading with unresolved fields or missing expanded evidence.
    pub fn fight_expanded(self) -> Result<Fight> {
        self.inner.fight_expanded().map_err(Error::from)
    }
}

/// Opens a recording on disk against an explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal when the file is not a readable recording for this catalog.
#[cfg(feature = "archive")]
pub fn open_with(catalog: &Arc<CompiledCatalog>, path: &Path) -> Result<McfrReader> {
    mechcore_mcfr::outcome::open_with(catalog, path).map_err(Error::from)
}

/// Opens a recording on disk.
///
/// # Errors
///
/// Returns a refusal when the file is not a readable recording for this build.
#[cfg(feature = "archive")]
pub fn open(path: &Path) -> Result<McfrReader> {
    mechcore_mcfr::outcome::open(path).map_err(Error::from)
}

/// Compact fight document read from a recording on disk using an explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal on invalid recording or unresolved settlement fields.
#[cfg(feature = "archive")]
pub fn fight_with(catalog: &Arc<CompiledCatalog>, path: &Path) -> Result<Fight> {
    mechcore_mcfr::outcome::fight_with(catalog, path).map_err(Error::from)
}

/// Compact fight document read from a recording on disk.
///
/// # Errors
///
/// Returns a refusal on invalid recording or unresolved settlement fields.
#[cfg(feature = "archive")]
pub fn fight(path: &Path) -> Result<Fight> {
    mechcore_mcfr::outcome::fight(path).map_err(Error::from)
}

/// Expanded fight document read from a recording on disk using an explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal on invalid recording or unresolved settlement fields.
#[cfg(feature = "archive")]
pub fn fight_expanded_with(catalog: &Arc<CompiledCatalog>, path: &Path) -> Result<Fight> {
    mechcore_mcfr::outcome::fight_expanded_with(catalog, path).map_err(Error::from)
}

/// Expanded fight document read from a recording on disk.
///
/// # Errors
///
/// Returns a refusal on invalid recording or unresolved settlement fields.
#[cfg(feature = "archive")]
pub fn fight_expanded(path: &Path) -> Result<Fight> {
    mechcore_mcfr::outcome::fight_expanded(path).map_err(Error::from)
}

/// Reads a recording against an explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal when the scene cannot be matched to the embedded layout.
pub fn read_with(catalog: &Arc<CompiledCatalog>, reader: &dyn Recording) -> Result<Reading> {
    mechcore_mcfr::outcome::read_with(catalog, reader)
        .map(Reading::from_mcfr)
        .map_err(Error::from)
}

/// Reads a recording for what its fight decided.
///
/// # Errors
///
/// Returns a refusal when the scene cannot be matched to the embedded layout.
pub fn read(reader: &dyn Recording) -> Result<Reading> {
    mechcore_mcfr::outcome::read(reader)
        .map(Reading::from_mcfr)
        .map_err(Error::from)
}

/// Reads a recording with full per-tick expanded outcome evidence against an
/// explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal when the recording cannot be read or matched.
pub fn read_expanded_with(
    catalog: &Arc<CompiledCatalog>,
    reader: &dyn Recording,
) -> Result<Reading> {
    mechcore_mcfr::outcome::read_expanded_with(catalog, reader)
        .map(Reading::from_mcfr)
        .map_err(Error::from)
}

/// Reads a recording with full per-tick expanded outcome evidence.
///
/// # Errors
///
/// Returns a refusal when the recording cannot be read or matched.
pub fn read_expanded(reader: &dyn Recording) -> Result<Reading> {
    mechcore_mcfr::outcome::read_expanded(reader)
        .map(Reading::from_mcfr)
        .map_err(Error::from)
}

/// Builds a compact [`Fight`] from simulator settlement evidence against an
/// explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal on build mismatch or incomplete evidence.
pub fn observed_with(
    catalog: &Arc<CompiledCatalog>,
    layout: Layout,
    facts: SettlementEvidence,
    tick: u32,
) -> Result<Fight> {
    mechcore_mcfr::outcome::observed_with(catalog, layout, facts, tick).map_err(Error::from)
}

/// Builds a compact [`Fight`] from simulator settlement evidence.
///
/// # Errors
///
/// Returns a refusal on build mismatch or incomplete evidence.
pub fn observed(layout: Layout, facts: SettlementEvidence, tick: u32) -> Result<Fight> {
    mechcore_mcfr::outcome::observed(layout, facts, tick).map_err(Error::from)
}

/// Builds an expanded [`Fight`] from simulator settlement evidence against an
/// explicit [`CompiledCatalog`].
///
/// # Errors
///
/// Returns a refusal on build mismatch or incomplete evidence.
pub fn observed_expanded_with(
    catalog: &Arc<CompiledCatalog>,
    layout: Layout,
    facts: SettlementEvidence,
    tick: u32,
) -> Result<Fight> {
    mechcore_mcfr::outcome::observed_expanded_with(catalog, layout, facts, tick)
        .map_err(Error::from)
}

/// Builds an expanded [`Fight`] from simulator settlement evidence.
///
/// # Errors
///
/// Returns a refusal on build mismatch or incomplete evidence.
pub fn observed_expanded(layout: Layout, facts: SettlementEvidence, tick: u32) -> Result<Fight> {
    mechcore_mcfr::outcome::observed_expanded(layout, facts, tick).map_err(Error::from)
}
