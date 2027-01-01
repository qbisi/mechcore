# mechcore-engine

Stateless Rust facade over `mechcore`'s rules, match policy, simulation,
settlement, coverage, and timeline projection layers.

The `mechcore` CLI and external Rust hosts use this crate via `MechEngine`
(explicitly constructed from a `ModPack` directory, `.mpack` archives, overlays,
or JSON strings). `MechEngine::from_pack` compiles static rules once into a
shared `Arc<CompiledRules>`, validates each declared mode once, builds
`SimulationCatalog` from that shared `Arc`, and retains the unique `StandardMode` when available
so standalone `Layout`/`Fight` simulation works even on modeless or multi-mode
packs.

This crate owns

- active pack metadata (`pack_info`), pack inspection/bundling (`inspect_pack`,
  `bundle_pack_dir` behind `archive`), declarative `ModPack` profile resolution
  (`pack_profile`, `load_resolved_profile`), static `ModPack` v2 rules export
  (`export_catalog_json`), and opt-in `ModPack` asset loading, JSON export, and
  uniform directory/`.mpack` file byte reading (`has_assets`, `load_assets`,
  `export_assets_json`, `read_asset_bytes`, `with_loaded_assets`),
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
The optional `archive` feature enables only ModPack archive support. Neither
configuration depends on MCFR. Use `fight_outcome` for settlement alone,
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
  configurable via `MECHCORE_CONFORMANCE_PACK` and optional
  `MECHCORE_CONFORMANCE_OVERLAYS`, defaulting to the in-memory
  `mechcore_modpack::testing` sandbox pack) in `tests/*.rs` using public
  `MechEngine` entry points.
