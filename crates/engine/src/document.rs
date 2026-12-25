//! Pack-independent document recognition and file reading.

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
