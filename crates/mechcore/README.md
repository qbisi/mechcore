# mechcore

Offline simulator CLI, SQL query engine, JSON-RPC bot harness, and local arena
runner built on `mechcore-engine`.

This binary crate owns

- local `ModPack` store management, deterministic `.mpack` bundling, and
  optional remote static-source fetching behind the `pack-manager` Cargo
  feature (`pack`),
- document inspection, formatting, structural diffing, verification, and static
  cross-version migration (`format`, `diff`, `verify`, `migrate`),
- document conversion and combat simulation (`convert`, plus opt-in flamegraph
  profiling behind the `profile` Cargo feature and optional external replay
  transcoding),
- SQL querying over MCFR Parquet recordings via an embedded SQLite virtual
  table layer (`query`), and
- headless bot evaluation and 1v1 self-play orchestration over bidirectional
  JSON-RPC 2.0 (`rpc`, `solve`, `arena`).

[cli.md](../../docs/spec/mechcore/cli.md),
[rpc.md](../../docs/spec/mechcore/rpc.md),
[solve.md](../../docs/spec/mechcore/solve.md),
[arena.md](../../docs/spec/mechcore/arena.md), and
[migrate.md](../../docs/spec/mechcore/migrate.md) hold the CLI and protocol
contracts.

## Boundaries

- **Facade-driven execution**: combat simulation, document compilation, and
  non-combat rules route through `mechcore-engine` rather than duplicating
  kernel logic in CLI handlers.
- **Explicit runtime `ModPack` loading**: rule data is loaded at runtime from a
  configured `ModPack` (and optional overlays); the binary embeds no commercial
  game data, no repository version pin, and no live-game adapter or
  reverse-engineering tools.
- **Headless CLI only**: no HTTP server, no GUI shell, and no embedded
  web assets (those live in `apps/mechbench/`).
