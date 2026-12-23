//! Content-based document recognition and match-to-layout projection.

use std::path::Path;

pub use mechcore_document::DocumentKind;

use crate::error::{Error, Result};

/// Identifies a document's kind purely from its raw bytes (never by filename or
/// extension).
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when `bytes` are not a
/// recognized document kind.
pub fn identify(bytes: &[u8]) -> Result<DocumentKind> {
    mechcore_document::identify(bytes).map_err(Error::refused)
}

/// Identifies a file at `path` and reads its bytes.
///
/// For [`DocumentKind::Mcfr`], only the ZIP magic header is inspected and an
/// empty byte vector is returned so callers can open the archive directly.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Usage`] when `path` is a directory,
/// [`crate::error::ErrorKind::Failed`] on I/O errors, and
/// [`crate::error::ErrorKind::Refused`] when the content is unrecognized.
pub fn read_file(path: &Path) -> Result<(DocumentKind, Vec<u8>)> {
    mechcore_document::read_file(path).map_err(|error| match error {
        mechcore_document::ReadFileError::Directory(_) => Error::usage(error.to_string()),
        mechcore_document::ReadFileError::Io { .. } => Error::failed(error.to_string()),
        mechcore_document::ReadFileError::Unrecognized { .. } => Error::refused(error.to_string()),
    })
}

/// Parses a YAML/JSON `kind: layout` document for the active build.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when parsing or build checks fail.
pub fn parse_layout(bytes: &[u8]) -> Result<mechcore_document::Layout> {
    mechcore_document::parse_yaml(bytes).map_err(Error::refused)
}

/// Serializes a [`mechcore_document::Fight`] into a JSON value in the requested
/// compact or expanded format.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Failed`] if serialization fails.
pub fn fight_to_json(
    fight: mechcore_document::Fight,
    format: mechcore_document::r#match::MatchFormat,
) -> Result<serde_json::Value> {
    mechcore_document::fight::to_json_value(fight, format).map_err(Error::failed)
}

/// Projects a match turn's opening state and actions into a combat deployment
/// (`Layout`, post-deployment `State`, and order-sensitivity warnings).
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when any decision or resulting
/// deployment violates the game's rules.
pub fn project_match(
    economy: &mechcore_document::economy::Economy,
    opening: &mechcore_document::r#match::State,
    actions: &mechcore_document::r#match::TurnActions,
    round: i32,
    map_id: i32,
    seed: i32,
) -> Result<mechcore_document::project::Deployment> {
    mechcore_document::project::deployment(economy, opening, actions, round, map_id, seed)
        .map_err(Error::refused)
}
