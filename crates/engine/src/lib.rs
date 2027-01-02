//! Stateless Rust facade for battle rules, simulation, and timeline
//! projection.
//!
//! `mechcore-engine` collects the pure battle-engine capabilities shared by the
//! `mechcore` CLI and external Rust hosts (such as desktop Tauri applications),
//! anchored around [`MechEngine`] initialized from an explicit [`ModPack`]:
//!
//! - [`engine`]: top-level pack-bound [`MechEngine`] facade and [`PackInfo`];
//! - [`document`]: content-based document recognition and match projection;
//! - [`session`] for mode-bound checkpoints, bot decisions and match progression.
//! - [`simulate`] and settlement projection: cancellable battle simulation and fight
//!   settlement extraction;
//! - [`timeline`]: HTML-free playback [`timeline::Timeline`] assembly from
//!   layouts, fights and matches.

pub mod document;
pub mod engine;
pub mod error;
mod outcome;
pub mod perk_battle;
pub mod session;
pub mod side;
pub mod simulate;
pub mod timeline;

pub use document::{DocumentKind, identify, read_file};
pub use engine::inspect_pack;
pub use engine::{MechEngine, PackInfo};
pub use error::{Error, ErrorKind, Result};
pub use mechcore_document::{Fight, Layout, r#match::MatchFormat};
pub use mechcore_mode as mode;
pub use mechcore_modpack::{CompiledRules, ModPack, PackManifest, assets, graph};
pub use mechcore_simulation::SimulationCatalog;
pub use mode::{
    DEFAULT_MODE_SLUG, MatchRound, MatchStream, ModeCatalog, ModeSnapshot, RoundTransition,
};
pub use session::Decision;
pub use side::Side;
pub use simulate::{
    ObservationOutput, ObservationPlan, Parallelism, SimulationOptions, StreamSimulationResult,
};
