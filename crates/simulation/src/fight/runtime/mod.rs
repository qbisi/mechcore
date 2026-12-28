//! Combat execution loop, MCFR snapshots, streaming observation, zero-tick
//! deployment preview, experience accounting, and battle statistics.

pub(in crate::fight) use super::*;

pub(in crate::fight) mod experience;
pub(crate) mod observe;
pub(in crate::fight) mod preview;
pub(in crate::fight) mod run;
pub(in crate::fight) mod snapshot;
pub(in crate::fight) mod statistics;
