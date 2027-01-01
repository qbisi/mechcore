//! Canonical combat frame data model and streaming consumer contract.
//!
//! This leaf crate carries zero internal workspace dependencies so that
//! `mechcore-simulation` (producer), `mechcore-mcfr` (world-recording codec), and
//! `mechcore-engine::timeline` (playback projector) share one frame vocabulary
//! without coupling to one another.

pub mod annotations;
mod canonical;
mod error;
mod evidence;
pub mod hash;
mod hash_sink;
mod identities;
mod model;
mod numbering;
mod stream;

pub use annotations::{
    AnnotatedFrameSink, AnnotatedTeeSink, AnnotatedTick, IgnoreAnnotations, TickAnnotations,
};
pub use canonical::HASH_PROFILE;
pub use error::{Error, Result};
pub use evidence::{CreatedUnitEvidence, ExpandedEvidence, MissileEvidence, SettlementEvidence};
pub use hash::{Hashes, TickHashes};
pub use hash_sink::HashSink;
pub use identities::*;
pub use model::*;
pub use numbering::{UnitNumbering, creation_key};
pub use stream::{
    AbortReason, FrameHeader, FrameSink, IdentityDelta, IdentityDeltaTracker, ObservedEntityIds,
    SinkState, TeeSink, validate_settlement_formations, validate_tick_frame, validate_tick_parts,
};
