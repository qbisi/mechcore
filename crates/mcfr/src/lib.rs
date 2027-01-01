//! MCFR world-recording archive codec, Parquet I/O and settlement evidence collection.
//!
//! Canonical combat frame types, content hashing and the [`FrameSink`] streaming contract
//! live in [`mechcore_frame`] and are re-exported here for MCFR consumers.

mod error;
mod event_table;
mod evidence;
#[cfg(test)]
mod hashed_content;
mod metadata;
mod model;
mod parquet_storage;
mod reader;
mod stream;
mod validation;
mod writer;

pub use arrow_array;
pub use arrow_schema;
pub use error::{Error, Result};
pub use evidence::{EvidenceDetail, settlement_evidence};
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
pub use mechcore_frame::{HASH_PROFILE, HashSink, Hashes, TickHashes};
pub use metadata::{Meta, Timing};
pub use model::{MCFR_FORMAT, TickSlice};
pub use parquet_storage::tables::{EventKindColumns, McfrTables, column_tags, event_kinds};
pub use reader::{McfrReader, Published};
use stream::replay_recording_into;
pub use writer::McfrWriter;
