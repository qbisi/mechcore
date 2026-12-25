# mechbench-server

Local Axum HTTP backend and `mechbench` CLI entrypoint.

This binary crate owns

- CLI flag parsing (`--host`, `--port`, `--library`, `--no-library`,
  `--static-dir`, `--no-static`, and pack selection) and the `mechbench link`
  subcommand for encoding a layout/match/replay into a `#doc=` deep-link,
- the `/api/*` HTTP routes delegating session, timeline, catalog, `ModPack`
  assets (`/api/assets` and `/api/assets/files/{pack_id}/{*path}`), and library
  operations to `mechbench-core::WorkbenchService` (`api`), and
- optional compile-time embedding of built frontend assets (`web/dist`) with
  runtime `--static-dir` override for local development (`embedded`).

[apps/mechbench/README.md](../../README.md) documents build, development, and
packaging workflows.

## Boundaries

- **Thin HTTP adapter**: all session state, timeline caching, library scanning,
  and simulation scheduling live in `mechbench-core` and `mechcore-engine`;
  HTTP handlers perform only request parsing, routing, and response framing.
- **No direct kernel or reverse-engineering dependencies**: depends only on
  `mechbench-core` and `mechcore-engine`, never on lower-level core crates,
  live-game adapters, or embedded commercial game packs.
- **Independent workspace**: stays inside `apps/mechbench/` so HTTP/Tokio/Axum
  dependencies never leak into the root `mechcore` workspace.
