//! MCFR world-recording archive codec, canonicalization, Parquet writer/reader,
//! semantic hashing, and settlement outcome extraction.
//!
//! Canonical combat frame data types and the [`FrameSink`] streaming contract
//! live in [`mechcore_frame`] and are re-exported here for MCFR consumers.

mod canonical;
mod error;
#[cfg(feature = "archive")]
mod event_table;
#[cfg(test)]
mod hashed_content;
mod metadata;
mod model;
pub mod outcome;
mod outcome_stats;
#[cfg(feature = "archive")]
mod parquet_storage;
#[cfg(feature = "archive")]
mod reader;
mod recording;
mod scene;
mod stream;
mod validation;
mod writer;

#[cfg(feature = "archive")]
pub use arrow_array;
#[cfg(feature = "archive")]
pub use arrow_schema;
pub use error::{Error, Result};
pub use mechcore_frame::{
    AbortReason, AttackPhase, BuffDataKind, BuffDataRef, BuffRemovedReason, BuffState,
    BuildingDestroyedReason, BuildingIdentity, BuildingKind, BuildingSkill, BuildingState,
    BuildingWeapon, ControlState, CreatedUnitEvidence, DamageStatistics, Domain, DurableContext,
    EnabledSkill, Event, EventKind, EventPayload, ExpandedEvidence, FormationIdentity,
    FormationState, FrameHeader, FrameSink, GaugeI32, Identities, IdentityAllocator, IdentityDelta,
    IdentityDeltaTracker, LiveUnitState, MissileEvidence, MissileIdentity, MotionState, ObjectKind,
    ObjectRef, OilOrigin, PersonalShieldState, Producer, ProductionCause, ProductionLineState,
    ProjectileState, QPlanar, QPose, QVec3, Rational, RebirthAction, RebirthState, RecorderKind,
    Settlement, SettlementEvidence, ShieldControllerState, ShieldDestroyedReason, ShieldIdentity,
    ShieldOrigin, ShieldRoundPolicy, ShieldSourceKind, ShieldState, SkillIdentity,
    SkillMachineState, SkillState, TeamSettlement, TeeSink, TerrainApplicationState,
    TerrainEffectClock, TerrainGridState, TerrainIdentity, TerrainLogicLifetime, TerrainOrigin,
    TerrainRemovedReason, TerrainState, TerrainType, TickFrame, TransitionEvents, UnitDeathReason,
    UnitIdentity, UnitNumbering, UnitOrigin, Visibility, WeaponState, WorldSnapshot, creation_key,
    event_kind_name, validate_event_refs, validate_settlement_formations, validate_tick_frame,
    validate_tick_parts,
};
pub use metadata::{Meta, Timing};
pub use model::{HASH_PROFILE, Hashes, MCFR_FORMAT, TickHashes, TickSlice};
#[cfg(feature = "archive")]
pub use parquet_storage::tables::{EventKindColumns, McfrTables, column_tags, event_kinds};
#[cfg(feature = "archive")]
pub use reader::{McfrReader, Published};
pub use recording::{MemoryRecording, Recording};
pub use stream::{HashSink, MemorySink, replay_recording_into};
pub use writer::McfrWriter;
