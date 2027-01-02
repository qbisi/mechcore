# mechcore-engine

Stateless Rust facade over `mechcore`'s rules, match policy, simulation,
settlement, coverage, and timeline projection layers.

The `mechcore` CLI and external Rust hosts use this crate via `MechEngine`
(explicitly constructed from a `ModPack` directory, `.zip` archive, resolved
dependency closure, or JSON strings). `MechEngine::from_pack` /
`load_closure_with_mode` compiles static rules once into a shared
`Arc<CompiledRules>`, builds `SimulationCatalog` from that shared `Arc`, and
binds the requested mode (or default `standard` when present) so standalone
`Layout`/`Fight` simulation works even when no mode is bound.

For a scoped catalog, `perk_battle::PerkBattle` compiles static combat
tables once. `simulate` accepts a standalone scoped Layout without loading
a mode. Each top-level slot defaults to its own team. `advance` projects a completed `ModeSnapshot` when the mode requests
combat and settles it from a single simulation. The report includes trajectory
ticks and hash plus compact and expanded outcomes in deployment ordinal order.
Run `cargo run --release -p mechcore-engine --example perk_battle -- <pack> <request>`
with a Layout or a mapping containing `state` and optional `header`, first-round
`opening` options and `actions`. The example checks checkpoint determinism.

This crate owns

- active pack metadata (`pack_info`), pack inspection (`inspect_pack`),
  dependency-closure loading (`load_closure`, `load_closure_with_mode`),
  static `PackRules` v2 rules export (`export_catalog_json`), and opt-in
  `ModPack` asset loading, JSON export, and uniform directory/`.zip` file byte
  reading (`has_assets`, `load_assets`, `export_assets_json`,
  `read_asset_bytes`, `with_loaded_assets`),
- content-based document recognition and file reading (`document`), plus
  static `Layout`/`Fight` parsing and match projection (`engine`),
- mode selection and the `mode`, `StandardMode` and `rules` re-exports from
  [mechcore-mode](../mode/README.md),
- match-replay coverage diagnostics (`coverage`),
- stateless deployment validation (`StateContext`), cross-round combat
  advancement (`advance`), and round-by-round 1v1 match progression (`MatchGame`)
  (`state`),
- cancellable battle simulation with caller-supplied frame sinks (`simulate`),
- compact and expanded `Fight` projection from `mechcore_frame::SettlementEvidence`
  (`outcome`). Live observations and recordings share the same projection.
  The host supplies the producer and trajectory for archived fights, and
- HTML-free playback `Timeline` v3 projection from live simulation
  `AnnotatedTick` streams via `AnnotatedFrameSink`.

Timeline projection is always available. Simulation defaults to
`Parallelism::Serial` and callers can select `Parallelism::Adaptive` at runtime.
Directory and ZIP loading are always available. The engine has no Cargo
features and does not depend on MCFR. Use `fight_outcome` for settlement alone,
`simulate_fight` for a trajectory-bearing fight, `simulate_settlement` for
a run summary together with hashes and settlement evidence, and `simulate_into` or
`simulate_annotated_into` for custom consumers. Round advancement returns
settlement without retaining a frame history.

[engine.md](../../docs/spec/engine/engine.md) holds the facade interface contract,
and [timeline.md](../../docs/spec/engine/timeline.md) holds the `Timeline` output
format specification.
This crate carries no CLI parsing, no HTTP server, no SQLite query engine, no
live-game IPC, and no embedded web assets.

## Testing

- **Facade & projection unit tests**: keep state-machine, match-progression,
  and timeline projection unit tests on minimal synthetic tracks/annotations in
  dedicated test modules (`*_tests.rs` or `tests/*.rs`), rather than growing
  large inline `#[cfg(test)]` blocks inside production `mod.rs` files.
- **Integration & pack conformance**: keep cross-crate pipeline checks
  (`document -> simulation -> settlement` and `document -> simulation -> timeline`)
  and runtime-parameterized conformance tests (`tests/pack_conformance.rs`,
  configurable via `MECHCORE_CONFORMANCE_PACK`, defaulting to the in-memory
  `mechcore_modpack::testing` sandbox pack) in `tests/*.rs` using public
  `MechEngine` entry points.
