//! Stateless Rust facade for battle rules, simulation, and timeline
//! projection.
//!
//! `mechcore-engine` collects the pure battle-engine capabilities shared by the
//! `mechcore` CLI and external Rust hosts (such as desktop Tauri applications),
//! anchored around [`MechEngine`] initialized from an explicit [`ModPack`]:
//!
//! - [`engine`]: top-level pack-bound [`MechEngine`] facade and [`PackInfo`];
//! - [`document`]: content-based document recognition and match projection;
//! - [`state`]: stateless deployment validation (`StateContext`), stateless
//!   round progression (`StateContext::advance`), and round-by-round 1v1 match
//!   progression (`MatchGame`);
//! - [`simulate`] and [`outcome`]: cancellable battle simulation, zero-tick
//!   deployment previews, and fight settlement extraction;
//! - [`timeline`]: HTML-free playback [`timeline::Timeline`] assembly from
//!   recordings, layouts, fights, matches, and optional external replays.

pub mod document;
pub mod engine;
pub mod error;
pub mod outcome;
pub mod side;
pub mod simulate;
pub mod state;
#[cfg(feature = "timeline")]
pub mod timeline;

pub use document::{DocumentKind, identify, read_file};
pub use engine::{MechEngine, PackInfo};
pub use error::{Error, ErrorKind, Result};
#[cfg(feature = "pack-archive")]
pub use mechcore_document::{BundleReport, bundle_pack_dir};
pub use mechcore_document::{
    CompiledCatalog, Fight, Layout, ModPack, PackKind, PackManifest, assets,
    r#match::{Action, Match, MatchFormat, TurnActions},
    pack_profile, rules,
    standalone::StandaloneState,
};
pub use mechcore_simulation::SimulationCatalog;
pub use side::Side;
pub use simulate::{
    ObservationOutput, ObservationPlan, Parallelism, Record, SimulationComparison,
    SimulationOptions, SimulationResult,
};
pub use state::{
    ActActions, ActResult, AdvanceOptions, AdvanceResult, MatchGame, MatchOptions, StateContext,
    StatelessAdvance,
};
