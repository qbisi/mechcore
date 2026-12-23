//! Shared MCFR data model, canonicalization, Parquet writer, reader, validation,
//! and semantic hashing.
//!
//! Recording producers such as the live-game recorder and the deterministic
//! simulation call [`McfrWriter`] directly. Consumers call [`McfrReader`]
//! directly, or read a fight through [`Recording`], which also supports
//! timelines kept in memory.

mod canonical;
mod error;
#[cfg(feature = "archive")]
mod event_table;
mod evidence;
#[cfg(all(test, feature = "archive"))]
mod hashed_content;
mod identities;
mod instrument;
mod metadata;
mod model;
mod numbering;
pub mod outcome;
mod outcome_stats;
#[cfg(feature = "archive")]
mod parquet_storage;
#[cfg(feature = "archive")]
mod reader;
mod recording;
mod scene;
mod validation;
mod writer;

pub use error::{Error, Result};
pub use evidence::{CreatedUnitEvidence, ExpandedEvidence, MissileEvidence, SettlementEvidence};
pub use identities::*;
pub use instrument::{
    CheckedSkill, ExpRange, INSTRUMENT_TICK_COLUMN, InstrumentRow, PoseClip, ProjectileReach,
    RvoExit, RvoNeighbour, RvoNeighbourKind, RvoSolve, RvoVec, RvoVo, SkillAttackableCheck,
    TARGET_CANDIDATES, TargetCandidate, TargetRefs, TargetSearch, TargetSearchPath, UnitPose,
    valid_channel_name,
};
pub use metadata::{Meta, Timing};
pub use model::*;
pub use numbering::UnitNumbering;
#[cfg(feature = "archive")]
pub use parquet_storage::tables::{
    EventKindColumns, McfrTables, TableOrigin, column_tags, event_kinds,
};
#[cfg(feature = "archive")]
pub use reader::{McfrReader, Published};
pub use recording::{MemoryRecording, Recording};
pub use writer::McfrWriter;
