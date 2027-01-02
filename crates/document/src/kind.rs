//! Content-based document recognition shared across all `mechcore` crates.
//!
//! A document's kind is always inferred from its raw content, never from a file
//! name or extension: MCFR archives begin with the ZIP local file header, and
//! YAML documents declare `kind: <kind>` in their first document segment.

use std::{
    fmt,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// A ZIP local file header, which opens every MCFR archive.
pub const MCFR_HEADER: [u8; 4] = *b"PK\x03\x04";

/// Every document kind recognized by `mechcore`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Layout,
    Fight,
    Match,
    State,
    Action,
    Mcfr,
}

impl DocumentKind {
    pub const ALL: [Self; 6] = [
        Self::Layout,
        Self::Fight,
        Self::Match,
        Self::State,
        Self::Action,
        Self::Mcfr,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Layout => "layout",
            Self::Fight => "fight",
            Self::Match => "match",
            Self::State => "state",
            Self::Action => "action",
            Self::Mcfr => "mcfr",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Inspect the first YAML segment before decoding names against the selected pack.
/// # Errors
/// Rejects malformed YAML.
pub fn peek_build(bytes: &[u8]) -> Result<Option<String>, String> {
    let mut docs = yaml_serde::Deserializer::from_slice(bytes);
    let Some(first) = docs.next() else {
        return Ok(None);
    };
    let value =
        yaml_serde::Value::deserialize(first).map_err(|error| format!("invalid YAML: {error}"))?;
    let Some(map) = value.as_mapping() else {
        return Ok(None);
    };
    let kind = map.get("kind").and_then(yaml_serde::Value::as_str);
    let key = if kind == Some("match") {
        "build"
    } else {
        "game_build"
    };
    Ok(map
        .get(key)
        .and_then(yaml_serde::Value::as_str)
        .map(str::to_owned))
}

/// Identifies a document's kind purely from its raw bytes (never by filename or
/// extension).
///
/// # Errors
///
/// Returns an error when `bytes` are neither an MCFR archive nor a YAML
/// document naming a recognized `kind: <kind>`.
pub fn identify(bytes: &[u8]) -> Result<DocumentKind, String> {
    if bytes.starts_with(&MCFR_HEADER) {
        return Ok(DocumentKind::Mcfr);
    }
    let first = yaml_serde::Deserializer::from_slice(bytes)
        .next()
        .and_then(|document| <yaml_serde::Value as serde::Deserialize>::deserialize(document).ok())
        .ok_or_else(|| "neither a recording nor a YAML document".to_owned())?;
    let named = first
        .get("kind")
        .and_then(yaml_serde::Value::as_str)
        .ok_or_else(|| {
            "the document does not name its kind: it starts with `kind: <kind>`".to_owned()
        })?;
    DocumentKind::parse(named)
        .filter(|kind| !matches!(kind, DocumentKind::Mcfr))
        .ok_or_else(|| format!("no document is of kind {named:?}"))
}

/// Failure returned by [`read_file`], preserving whether the caller named a
/// directory (usage), hit an I/O error (failed), or passed unrecognized bytes
/// (refused).
#[derive(Debug)]
pub enum ReadFileError {
    Directory(PathBuf),
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Unrecognized {
        path: PathBuf,
        reason: String,
    },
}

impl fmt::Display for ReadFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory(path) => write!(
                formatter,
                "{} is a directory, use a shell glob to name the files themselves",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::Unrecognized { path, reason } => {
                write!(formatter, "{}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for ReadFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Directory(_) | Self::Unrecognized { .. } => None,
        }
    }
}

/// Identifies the file at `path` and reads its bytes.
///
/// For [`DocumentKind::Mcfr`], only the ZIP magic header is inspected and an
/// empty byte vector is returned so callers can open the archive directly
/// without loading it into memory.
///
/// # Errors
///
/// Returns [`ReadFileError::Directory`] when `path` is a directory,
/// [`ReadFileError::Io`] on I/O errors, and [`ReadFileError::Unrecognized`]
/// when the content is not a recognized document kind.
pub fn read_file(path: &Path) -> Result<(DocumentKind, Vec<u8>), ReadFileError> {
    if path.is_dir() {
        return Err(ReadFileError::Directory(path.to_path_buf()));
    }
    let io_error = |source: std::io::Error| ReadFileError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MCFR_HEADER.len() as u64)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.starts_with(&MCFR_HEADER) {
        return Ok((DocumentKind::Mcfr, Vec::new()));
    }
    file.read_to_end(&mut bytes).map_err(io_error)?;
    let kind = identify(&bytes).map_err(|reason| ReadFileError::Unrecognized {
        path: path.to_path_buf(),
        reason,
    })?;
    Ok((kind, bytes))
}

#[cfg(test)]
mod tests {
    use super::{DocumentKind, identify};

    #[test]
    fn identifies_all_document_kinds() {
        assert_eq!(
            identify(b"kind: layout\nround: 1\n").unwrap(),
            DocumentKind::Layout
        );
        assert_eq!(
            identify(b"kind: fight\nround: 1\n").unwrap(),
            DocumentKind::Fight
        );
        assert_eq!(
            identify(b"kind: match\nbuild: x\n---\nkind: action\n").unwrap(),
            DocumentKind::Match
        );
        assert_eq!(
            identify(b"kind: state\nround: 1\n").unwrap(),
            DocumentKind::State
        );
        assert_eq!(
            identify(b"kind: action\nround: 1\n").unwrap(),
            DocumentKind::Action
        );
        assert_eq!(identify(b"PK\x03\x04rest").unwrap(), DocumentKind::Mcfr);
        // Legacy 17-byte binary serialization header is no longer recognized.
        let legacy_binary_header = [
            0x00, 0x01, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x0c, 0x02,
        ];
        assert!(identify(&legacy_binary_header).is_err());
        assert!(identify(b"<!doctype html><html></html>").is_err());
        assert!(identify(b"kind: mcfr\n").is_err());
        assert!(identify(b"kind: grbr\n").is_err());
        assert!(identify(b"round: 1\n").is_err());
    }
}
