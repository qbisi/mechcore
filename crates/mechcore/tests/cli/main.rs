//! Unified integration test binary for the `mechcore` CLI.
//!
//! Consolidating all CLI boundary suites into one test binary avoids repeated
//! heavy linking and shares `OnceLock`-cached rule compilations and fixtures
//! across every module in a single process.

mod diff_cli;
mod pack_cli;
#[cfg(feature = "query")]
mod query_cli;
mod support;

#[cfg(all(
    feature = "query",
    feature = "sql-format",
    feature = "rpc",
    feature = "timeline",
    feature = "parallel"
))]
mod mechabellum {
    mod arena_cli;
    mod conversion_cli;
    mod document_cli;
    mod migrate_cli;
    mod recording_cli;
    mod rpc_cli;
    mod solve_cli;
    mod verify_candidate;
}
