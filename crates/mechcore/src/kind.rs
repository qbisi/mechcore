//! Which CLI verbs and conversions each [`mechcore_document::DocumentKind`]
//! admits, plus CLI-level file reading with [`crate::cli::Failure`] mapping.

use std::path::Path;

pub(crate) use mechcore_document::DocumentKind as Kind;

use crate::cli::Failure;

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

pub(crate) trait KindExt: Sized {
    fn read(path: &Path) -> Result<(Self, Vec<u8>), Failure>;
    fn verbs(self) -> &'static [&'static str];
    fn conversions(self) -> &'static [(Self, Conversion)];
    fn conversion(self, to: Self) -> Option<Conversion>;
    fn require(self, verb: &str) -> Result<(), Failure>;
    fn takes(self) -> String;
}

impl KindExt for Kind {
    fn read(path: &Path) -> Result<(Self, Vec<u8>), Failure> {
        mechcore_document::read_file(path).map_err(|error| match error {
            mechcore_document::ReadFileError::Directory(_) => Failure::usage(error.to_string()),
            mechcore_document::ReadFileError::Io { .. } => Failure::failed(error.to_string()),
            mechcore_document::ReadFileError::Unrecognized { .. } => {
                Failure::refused(error.to_string())
            }
        })
    }

    fn verbs(self) -> &'static [&'static str] {
        match self {
            Self::Layout => &["verify", "convert", "diff", "format", "migrate"],
            Self::Fight => &["verify", "convert", "diff", "format"],
            Self::Match => &["verify", "convert", "format", "migrate", "solve"],
            Self::State => &["solve"],
            Self::Action => &[],
            Self::Mcfr => &["verify", "convert", "diff", "query"],
            Self::Grbr => &["convert"],
        }
    }

    fn conversions(self) -> &'static [(Self, Conversion)] {
        match self {
            Self::Layout => &[
                (Self::Grbr, Conversion::Transcode),
                (Self::Mcfr, Conversion::Computation),
                (Self::Fight, Conversion::Computation),
            ],
            Self::Match => &[
                (Self::Grbr, Conversion::Transcode),
                (Self::Layout, Conversion::Projection),
                (Self::Fight, Conversion::Computation),
                (Self::Mcfr, Conversion::Computation),
            ],
            Self::Grbr => &[
                (Self::Match, Conversion::Transcode),
                (Self::Layout, Conversion::Projection),
                (Self::Mcfr, Conversion::Computation),
                (Self::Fight, Conversion::Computation),
            ],
            Self::Mcfr => &[
                (Self::Fight, Conversion::Projection),
                (Self::Layout, Conversion::Projection),
                (Self::Grbr, Conversion::Transcode),
            ],
            Self::Fight => &[
                (Self::Layout, Conversion::Projection),
                (Self::Grbr, Conversion::Transcode),
                (Self::Mcfr, Conversion::Computation),
                (Self::Fight, Conversion::Computation),
            ],
            Self::State | Self::Action => &[],
        }
    }

    fn conversion(self, to: Self) -> Option<Conversion> {
        self.conversions()
            .iter()
            .find(|(kind, _)| *kind == to)
            .map(|(_, how)| *how)
    }

    fn require(self, verb: &str) -> Result<(), Failure> {
        if self.verbs().contains(&verb) {
            return Ok(());
        }
        Err(Failure::refused(format!(
            "{verb} does not take a {} file; {}",
            self.name(),
            self.takes()
        )))
    }

    fn takes(self) -> String {
        match self.verbs() {
            [] => format!("no verb takes a {} file", self.name()),
            verbs => format!("a {} file takes {}", self.name(), verbs.join(", ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Conversion, Kind, KindExt};

    /// The file verbs the command line holds.
    const VERBS: &[&str] = &[
        "verify", "convert", "diff", "query", "format", "migrate", "solve",
    ];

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
            Kind::Fight.conversion(Kind::Fight),
            Some(Conversion::Computation)
        );
        assert_eq!(
            Kind::Grbr.conversion(Kind::Mcfr),
            Some(Conversion::Computation)
        );
        assert!(Kind::Fight.require("verify").is_ok());
        assert!(Kind::Fight.require("migrate").is_err());
        assert!(Kind::Layout.require("migrate").is_ok());
        assert!(Kind::Match.require("migrate").is_ok());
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
