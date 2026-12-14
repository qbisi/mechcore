//! Stateless Rust facade for Mechabellum rules, simulation, and timeline
//! projection.
//!
//! `mechcore-engine` collects the pure battle-engine capabilities shared by the
//! `mechcore` CLI and external Rust hosts (such as desktop Tauri applications):
//!
//! - [`catalog`]: active `GAME_VERSION` compiled and JSON static catalogs;
//! - [`document`]: content-based document recognition and match projection;
//! - [`state`]: stateless deployment validation (`StateContext`), stateless
//!   round progression (`advance`), and round-by-round 1v1 match progression
//!   (`MatchGame`);
//! - [`simulate`] and [`outcome`]: cancellable battle simulation, zero-tick
//!   deployment previews, and fight settlement extraction;
//! - [`timeline`]: HTML-free playback [`timeline::Timeline`] assembly from
//!   recordings, layouts, fights, matches, and native replays.

pub mod catalog;
pub mod document;
pub mod error;
pub mod outcome;
mod outcome_stats;
mod scene;
pub mod side;
pub mod simulate;
pub mod state;
pub mod timeline;

pub use document::{DocumentKind, identify, project_match, read_file};
pub use error::{Error, ErrorKind, Result};
pub use side::Side;
pub use simulate::{
    ObservationOutput, fight_outcome, preview_layout, simulate_observed, simulate_recording,
};
pub use state::{
    ActActions, ActResult, AdvanceOptions, AdvanceResult, MatchGame, MatchOptions, StateContext,
    StatelessAdvance, advance,
};
pub use timeline::{
    AppliedDeploymentSkill, AttackCycle, BuffSpan, Building, BuildingCategory, ComputedRound,
    ControlSpan, Deployment, DeploymentGeometry, DeploymentSkillKind, EquippedItem,
    FollowTargetSpan, FormationTrack, NewContraption, Opening, OpeningAction, OpeningFormation,
    OpeningOrigin, OpeningReinforceChoice, OpeningSide, PersonalShieldTrack, PreemptiveSpan,
    PreparedSession, ProductionLineTrack, Projectile, Rebirth, RebirthSpan, RecoveredConstruction,
    RoundSpec, Shield, SkillPathKind, SkillRole, SkillSlotMeta, SkillSlotStatus, SkillStateSpan,
    SkillTargetSpan, SkillTiming, Stance, StatisticTrack, SweepStroke, TargetSpan, TeamSpan,
    Terrain, TickSpan, Timeline, TimelineEvent, TimelineEventPayload, Unit, UnitSpan,
    WeaponRotationTrack, compute_round, prepare_session, timeline_from_recording,
};
