//! What a file is, read from what it holds, and which verbs take it.
//!
//! A verb over files has one meaning for every kind it accepts, so the kind
//! decides only which code carries that meaning out. It is read from the
//! content, never from a flag or an extension: a YAML document names itself
//! in `kind`, an MCFR is a ZIP, and a GRBR opens with the serialization header
//! .NET's `BinaryFormatter` writes.

use std::path::Path;

use mechcore_engine::DocumentKind;

use crate::cli::Failure;

/// A kind of file the command line reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Layout,
    Fight,
    Match,
    State,
    Action,
    Mcfr,
    Grbr,
    Html,
}

/// How a conversion reaches the kind it writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Conversion {
    /// A subset of the input, without running a fight.
    Projection,
    /// The input encoded in another format, or refused if it cannot fit.
    Transcode,
    /// Facts the input does not hold, derived by running the fight.
    Computation,
}

/// A ZIP's local file header, which opens every MCFR.
const MCFR_HEADER: [u8; 4] = *b"PK\x03\x04";

impl From<DocumentKind> for Kind {
    fn from(kind: DocumentKind) -> Self {
        match kind {
            DocumentKind::Layout => Self::Layout,
            DocumentKind::Fight => Self::Fight,
            DocumentKind::Match => Self::Match,
            DocumentKind::State => Self::State,
            DocumentKind::Action => Self::Action,
            DocumentKind::Mcfr => Self::Mcfr,
            DocumentKind::Grbr => Self::Grbr,
        }
    }
}

impl Kind {
    pub(crate) const ALL: [Self; 8] = [
        Self::Layout,
        Self::Fight,
        Self::Match,
        Self::State,
        Self::Action,
        Self::Mcfr,
        Self::Grbr,
        Self::Html,
    ];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Layout => "layout",
            Self::Fight => "fight",
            Self::Match => "match",
            Self::State => "state",
            Self::Action => "action",
            Self::Mcfr => "mcfr",
            Self::Grbr => "grbr",
            Self::Html => "html",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub(crate) const fn to_engine(self) -> Option<DocumentKind> {
        match self {
            Self::Layout => Some(DocumentKind::Layout),
            Self::Fight => Some(DocumentKind::Fight),
            Self::Match => Some(DocumentKind::Match),
            Self::State => Some(DocumentKind::State),
            Self::Action => Some(DocumentKind::Action),
            Self::Mcfr => Some(DocumentKind::Mcfr),
            Self::Grbr => Some(DocumentKind::Grbr),
            Self::Html => None,
        }
    }

    /// The kind a file's bytes are.
    ///
    /// # Errors
    ///
    /// Returns an error when the bytes are neither binary kind and no YAML
    /// document naming a kind this build reads.
    pub(crate) fn of(bytes: &[u8]) -> Result<Self, String> {
        let html_head = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let html_start = html_head
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(html_head.len());
        if html_head[html_start..]
            .get(..15)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"<!doctype html>"))
        {
            return Ok(Self::Html);
        }
        mechcore_engine::identify(bytes)
            .map(Self::from)
            .map_err(|error| error.reason().to_owned())
    }

    /// The kind of the file at `path`, and its bytes.
    ///
    /// A recording is opened by its reader rather than held in memory, so an
    /// MCFR answers no bytes; every other kind answers the whole file.
    ///
    /// # Errors
    ///
    /// Returns a failure when the file cannot be read and a refusal when it is
    /// no kind this build reads.
    pub(crate) fn read(path: &Path) -> Result<(Self, Vec<u8>), Failure> {
        use std::io::Read;
        if path.is_dir() {
            return Err(Failure::usage(format!(
                "{} is a directory, use a shell glob to name the files themselves",
                path.display()
            )));
        }
        let unreadable = |error: std::io::Error| {
            Failure::failed(format!("cannot read {}: {error}", path.display()))
        };
        let mut file = std::fs::File::open(path).map_err(unreadable)?;
        let mut bytes = Vec::new();
        file.by_ref()
            .take(MCFR_HEADER.len() as u64)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        if bytes.starts_with(&MCFR_HEADER) {
            return Ok((Self::Mcfr, Vec::new()));
        }
        file.read_to_end(&mut bytes).map_err(unreadable)?;
        let kind = Self::of(&bytes)
            .map_err(|error| Failure::refused(format!("{}: {error}", path.display())))?;
        Ok((kind, bytes))
    }

    /// The verbs a file of this kind takes, `convert` with the kinds it
    /// reaches.
    pub(crate) const fn verbs(self) -> &'static [&'static str] {
        match self {
            Self::Layout | Self::Fight => {
                &["verify", "convert", "diff", "play", "format", "upgrade"]
            }
            Self::Match => &["verify", "convert", "play", "format", "upgrade", "solve"],
            Self::State => &["solve"],
            Self::Action | Self::Html => &[],
            Self::Mcfr => &["verify", "convert", "diff", "query", "play"],
            Self::Grbr => &["convert", "play"],
        }
    }

    /// The kinds this one converts to, and how.
    pub(crate) const fn conversions(self) -> &'static [(Self, Conversion)] {
        match self {
            Self::Layout => &[
                (Self::Grbr, Conversion::Transcode),
                (Self::Mcfr, Conversion::Computation),
                (Self::Fight, Conversion::Computation),
                (Self::Html, Conversion::Computation),
            ],
            Self::Match => &[
                (Self::Grbr, Conversion::Transcode),
                (Self::Layout, Conversion::Projection),
                (Self::Fight, Conversion::Computation),
                (Self::Mcfr, Conversion::Computation),
                (Self::Html, Conversion::Computation),
            ],
            Self::Grbr => &[
                (Self::Match, Conversion::Transcode),
                (Self::Layout, Conversion::Projection),
                (Self::Mcfr, Conversion::Computation),
                (Self::Fight, Conversion::Computation),
                (Self::Html, Conversion::Computation),
            ],
            // What a recording holds of its fight, written onto the layout it
            // embeds: read, not computed.
            Self::Mcfr => &[
                (Self::Fight, Conversion::Projection),
                (Self::Layout, Conversion::Projection),
                (Self::Grbr, Conversion::Transcode),
                (Self::Html, Conversion::Projection),
            ],
            // A fight is fought again from its projection and its own seed.
            Self::Fight => &[
                (Self::Layout, Conversion::Projection),
                (Self::Grbr, Conversion::Transcode),
                (Self::Mcfr, Conversion::Computation),
                (Self::Html, Conversion::Computation),
            ],
            Self::State | Self::Action | Self::Html => &[],
        }
    }

    /// How this kind converts to `to`, if it does.
    pub(crate) fn conversion(self, to: Self) -> Option<Conversion> {
        self.conversions()
            .iter()
            .find(|(kind, _)| *kind == to)
            .map(|(_, how)| *how)
    }

    /// Refuses a verb this kind does not take, naming the kind.
    ///
    /// # Errors
    ///
    /// Returns a refusal naming the kind and the verbs it does take.
    pub(crate) fn require(self, verb: &str) -> Result<(), Failure> {
        if self.verbs().contains(&verb) {
            return Ok(());
        }
        Err(Failure::refused(format!(
            "{verb} does not take a {} file; {}",
            self.name(),
            self.takes()
        )))
    }

    /// What this kind takes, as a sentence's second half.
    pub(crate) fn takes(self) -> String {
        match self.verbs() {
            [] => format!("no verb takes a {} file", self.name()),
            verbs => format!("a {} file takes {}", self.name(), verbs.join(", ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Conversion, Kind};

    /// The file verbs the command line holds.
    const VERBS: &[&str] = &[
        "verify", "convert", "diff", "query", "play", "format", "upgrade", "solve",
    ];

    #[test]
    fn a_kind_is_read_from_the_content() {
        assert_eq!(Kind::of(b"kind: layout\nround: 1\n").unwrap(), Kind::Layout);
        assert_eq!(Kind::of(b"kind: fight\nround: 1\n").unwrap(), Kind::Fight);
        assert_eq!(
            Kind::of(b"kind: match\nbuild: x\n---\nkind: action\n").unwrap(),
            Kind::Match
        );
        assert_eq!(Kind::of(b"PK\x03\x04rest").unwrap(), Kind::Mcfr);
        let mut grbr = vec![
            0x00, 0x01, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00,
        ];
        grbr.extend_from_slice(b"\x0c\x02");
        assert_eq!(Kind::of(&grbr).unwrap(), Kind::Grbr);
        assert_eq!(
            Kind::of(b"<!doctype html><html></html>").unwrap(),
            Kind::Html
        );
        assert_eq!(
            Kind::of(b"  <!DOCTYPE html><html></html>").unwrap(),
            Kind::Html
        );
        assert!(Kind::of(b"round: 1\n").unwrap_err().contains("kind"));
        assert!(Kind::of(b"kind: mcfr\n").is_err());
        assert!(Kind::of(b"kind: html\n").is_err());
        assert!(Kind::of(b"kind: novel\n").unwrap_err().contains("novel"));
    }

    /// A kind converts only through `convert`, and every verb it names is one
    /// the command line holds.
    #[test]
    fn the_verb_table_is_closed() {
        for kind in Kind::ALL {
            for verb in kind.verbs() {
                assert!(VERBS.contains(verb), "{verb}");
            }
            assert_eq!(
                kind.verbs().contains(&"convert"),
                !kind.conversions().is_empty(),
                "{kind:?}"
            );
            assert!(kind.require("unknown").is_err());
        }
        assert_eq!(
            Kind::Layout.conversion(Kind::Mcfr),
            Some(Conversion::Computation)
        );
        assert_eq!(
            Kind::Mcfr.conversion(Kind::Layout),
            Some(Conversion::Projection)
        );
        assert_eq!(
            Kind::Mcfr.conversion(Kind::Fight),
            Some(Conversion::Projection)
        );
        assert_eq!(
            Kind::Layout.conversion(Kind::Fight),
            Some(Conversion::Computation)
        );
        assert_eq!(
            Kind::Fight.conversion(Kind::Mcfr),
            Some(Conversion::Computation)
        );
        assert_eq!(
            Kind::Grbr.conversion(Kind::Mcfr),
            Some(Conversion::Computation)
        );
        assert_eq!(
            Kind::Layout.conversion(Kind::Html),
            Some(Conversion::Computation)
        );
        assert_eq!(
            Kind::Mcfr.conversion(Kind::Html),
            Some(Conversion::Projection)
        );
        assert!(Kind::Grbr.require("play").is_ok());
        assert_eq!(Kind::Html.verbs(), [] as [&str; 0]);
        assert!(Kind::Fight.require("verify").is_ok());
        assert!(Kind::State.require("solve").is_ok());
        assert!(Kind::State.require("preview").is_err());
        assert!(Kind::Layout.require("preview").is_err());
        assert!(
            Kind::State
                .require("verify")
                .unwrap_err()
                .reason()
                .contains("state")
        );
    }
}
