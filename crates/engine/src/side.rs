//! Which side of a 1v1 match an operation targets.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// One side of a 1v1 match (`blue` = seat 0, `red` = seat 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Blue,
    Red,
}

impl Side {
    pub const BOTH: [Self; 2] = [Self::Blue, Self::Red];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Red => "red",
        }
    }

    /// Whether this side uses red's mirrored deployment rules.
    #[must_use]
    pub const fn red(self) -> bool {
        matches!(self, Self::Red)
    }

    /// Zero-based seat index (`0` for blue, `1` for red).
    #[must_use]
    pub const fn seat(self) -> usize {
        match self {
            Self::Blue => 0,
            Self::Red => 1,
        }
    }

    /// Parses `"blue"` or `"red"`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] for any other string.
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "blue" => Ok(Self::Blue),
            "red" => Ok(Self::Red),
            other => Err(Error::usage(format!("side {other:?} is not blue or red"))),
        }
    }
}
