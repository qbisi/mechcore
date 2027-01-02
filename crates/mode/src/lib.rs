//! Pack-defined match policy and transactional Starlark execution.
mod landing;
mod opening;
mod script;

pub use script::catalog::{MatchRound, MatchStream, ModeCatalog, ModeSnapshot, RoundTransition};
pub const DEFAULT_MODE_SLUG: &str = "standard";
