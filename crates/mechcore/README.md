# mechcore

Offline simulator CLI, SQL query engine, JSON-RPC bot harness, and local arena
runner built on `mechcore-engine`.

This binary crate owns

- local `ModPack` store management, declarative profiles (`pack profile`),
  deterministic `.mpack` bundling, and remote static-source fetching (`pack`),
- document inspection, formatting (including SQLite assertions), structural
  diffing, verification, and static cross-version migration (`format`, `diff`,
  `verify`, `migrate`),
- document conversion and combat simulation (`convert`),
- archive writing, comparison and reading through `mechcore-mcfr` with
  `MechEngine::project_fight` for settlement (`recording`),
- SQL querying over MCFR Parquet recordings via an embedded SQLite virtual
  table layer (`query`), and
- headless bot evaluation, playback timelines, and 1v1 self-play orchestration
  over bidirectional JSON-RPC 2.0 (`rpc`, `solve`, `arena`).

Every build includes all commands. Use `--parallel` on `convert` and `rpc` to
set worker limits at runtime.

[cli.md](../../docs/spec/mechcore/cli.md),
[rpc.md](../../docs/spec/mechcore/rpc.md),
[solve.md](../../docs/spec/mechcore/solve.md),
[arena.md](../../docs/spec/mechcore/arena.md), and
[migrate.md](../../docs/spec/mechcore/migrate.md) hold the CLI and protocol
contracts.

## Boundaries

- **Facade-driven execution**: combat simulation, match policy, match
  migration, coverage, and pack validation/bundling route through
  `mechcore-engine`, while pure format/diff helpers and archive operations use
  `mechcore-document` and `mechcore-mcfr` directly without duplicating kernel
  logic in CLI handlers.
- **Explicit runtime `ModPack` loading**: rule data is loaded at runtime from a
  configured `ModPack` (and optional overlays); the binary embeds no commercial
  game data, no repository version pin, and no live-game adapter or
  reverse-engineering tools.
- **Headless CLI only**: no HTTP server, no GUI shell, and no embedded
  web assets.
- **Testing**: keep `tests/cli/` focused on CLI, query, diff, RPC, and
  arena boundary contracts using shared command builders and cached read-only
  fixtures in `tests/cli/support.rs`, while domain-rule coverage lives
  in-process in the owning core crate.
