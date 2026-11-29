//! Which side of a match an operation names.

use serde::{Deserialize, Serialize};

use crate::cli::Failure;

/// Which side of a match, which is what an operation names itself by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Side {
    Blue,
    Red,
}

impl Side {
    pub(crate) const BOTH: [Self; 2] = [Self::Blue, Self::Red];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Red => "red",
        }
    }

    /// Whether this is the side the board's rules call red, which decides
    /// where what a decision hands out lands.
    pub(crate) const fn red(self) -> bool {
        matches!(self, Self::Red)
    }

    /// The seat the map deals this side, which its reactor core is read by.
    pub(crate) const fn seat(self) -> usize {
        match self {
            Self::Blue => 0,
            Self::Red => 1,
        }
    }

    pub(crate) fn parse(name: &str) -> Result<Self, Failure> {
        match name {
            "blue" => Ok(Self::Blue),
            "red" => Ok(Self::Red),
            other => Err(Failure::usage(format!("side {other:?} is not blue or red"))),
        }
    }
}
