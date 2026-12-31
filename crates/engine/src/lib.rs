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
//! - [`simulate`] and [`outcome`]: cancellable battle simulation and fight
//!   settlement extraction;
//! - [`timeline`]: HTML-free playback [`timeline::Timeline`] assembly from
//!   recordings, layouts, fights, matches, and optional external replays.

pub mod coverage;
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
#[cfg(feature = "archive")]
pub use engine::{bundle_pack_dir, inspect_pack};
pub use error::{Error, ErrorKind, Result};
pub use mechcore_document::{
    Fight, Layout,
    r#match::{Action, Match, MatchFormat, TurnActions},
    standalone::StandaloneState,
};
pub use mechcore_mode as mode;
pub use mechcore_modpack::{CompiledRules, ModPack, PackKind, PackManifest, assets, pack_profile};
pub use mechcore_simulation::SimulationCatalog;
pub use mode::{StandardMode, rules};
pub use side::Side;
pub use simulate::{
    ObservationOutput, ObservationPlan, Parallelism, Record, SimulationComparison,
    SimulationOptions, SimulationResult,
};
pub use state::{
    ActActions, ActResult, AdvanceOptions, AdvanceResult, MatchGame, MatchOptions, PreparedCombat,
    PreparedFight, RawActActions, StateContext, StatelessAdvance,
};
