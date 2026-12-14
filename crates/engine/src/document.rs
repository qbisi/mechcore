//! Content-based document recognition and match-to-layout projection.

use std::{fs::File, io::Read, path::Path};

use crate::error::{Error, Result};

/// `BinaryFormatter`'s serialization header: record type 0, root id 1,
/// header id -1, format version 1.0.
const GRBR_HEADER: [u8; 17] = [
    0x00, 0x01, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];

/// A ZIP local file header, which opens every MCFR archive.
const MCFR_HEADER: [u8; 4] = *b"PK\x03\x04";

/// Every document kind recognized by the battle engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Layout,
    Fight,
    Match,
    State,
    Action,
    Mcfr,
    Grbr,
}

impl DocumentKind {
    pub const ALL: [Self; 7] = [
        Self::Layout,
        Self::Fight,
        Self::Match,
        Self::State,
        Self::Action,
        Self::Mcfr,
        Self::Grbr,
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
            Self::Grbr => "grbr",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Identifies a document's kind purely from its raw bytes (never by filename or
/// extension).
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Refused`] when `bytes` are neither an
/// MCFR archive, a native GRBR replay, nor a YAML document naming a recognized
/// `kind: <kind>`.
pub fn identify(bytes: &[u8]) -> Result<DocumentKind> {
    if bytes.starts_with(&MCFR_HEADER) {
        return Ok(DocumentKind::Mcfr);
    }
    if bytes.starts_with(&GRBR_HEADER) {
        return Ok(DocumentKind::Grbr);
    }
    let first = yaml_serde::Deserializer::from_slice(bytes)
        .next()
        .and_then(|document| <yaml_serde::Value as serde::Deserialize>::deserialize(document).ok())
        .ok_or_else(|| Error::refused("neither a recording, a replay nor a YAML document"))?;
    let named = first
        .get("kind")
        .and_then(yaml_serde::Value::as_str)
        .ok_or_else(|| {
            Error::refused("the document does not name its kind: it starts with `kind: <kind>`")
        })?;
    DocumentKind::parse(named)
        .filter(|kind| !matches!(kind, DocumentKind::Mcfr | DocumentKind::Grbr))
        .ok_or_else(|| Error::refused(format!("no document is of kind {named:?}")))
}

/// Identifies a file at `path` and reads its bytes.
///
/// For [`DocumentKind::Mcfr`], only the ZIP magic header is inspected and an
/// empty byte vector is returned so callers can open the archive directly with
/// [`mechcore_mcfr::McfrReader`] without loading the whole file into memory.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Usage`] when `path` is a directory,
/// [`crate::error::ErrorKind::Failed`] on I/O errors, and
/// [`crate::error::ErrorKind::Refused`] when the content is not a recognized
/// document kind.
pub fn read_file(path: &Path) -> Result<(DocumentKind, Vec<u8>)> {
    if path.is_dir() {
        return Err(Error::usage(format!(
            "{} is a directory, not a document file",
            path.display()
        )));
    }
    let unreadable =
        |error: std::io::Error| Error::failed(format!("cannot read {}: {error}", path.display()));
    let mut file = File::open(path).map_err(unreadable)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MCFR_HEADER.len() as u64)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.starts_with(&MCFR_HEADER) {
        return Ok((DocumentKind::Mcfr, Vec::new()));
    }
    file.read_to_end(&mut bytes).map_err(unreadable)?;
    let kind = identify(&bytes)
        .map_err(|error| Error::refused(format!("{}: {}", path.display(), error.reason())))?;
    Ok((kind, bytes))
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

#[cfg(test)]
mod tests {
    use super::{DocumentKind, GRBR_HEADER, identify};

    #[test]
    fn identifies_all_engine_document_kinds() {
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
        let mut grbr = GRBR_HEADER.to_vec();
        grbr.extend_from_slice(b"\x0c\x02");
        assert_eq!(identify(&grbr).unwrap(), DocumentKind::Grbr);
        assert!(identify(b"<!doctype html><html></html>").is_err());
        assert!(identify(b"kind: mcfr\n").is_err());
        assert!(identify(b"kind: grbr\n").is_err());
        assert!(identify(b"round: 1\n").is_err());
    }
}
