# mechcore-engine

Stateless Rust facade over `mechcore`'s rules, match policy, simulation,
settlement, coverage, and timeline projection layers.

The `mechcore` CLI and external Rust hosts use this crate via `MechEngine`
(explicitly constructed from a `ModPack` directory, `.mpack` archives, overlays,
or JSON strings). `MechEngine::from_pack` compiles static rules once into a
shared `Arc<CompiledRules>`, validates all declared pack modes, builds
`SimulationCatalog` from that shared `Arc`, and binds `StandardMode` on demand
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
- isolated standard-1v1 match policy (`mode`: `StandardMode`, `economy`,
  `ledger`, `opening`, `reinforcement`, `landing`, `mobility`, `transition`,
  `rules`, `project`, `normalize`, `migrate`, `codec`, `maps`) depending only
  on `mechcore-modpack`, `mechcore-document`, and its own helpers—zero mode
  TLS and zero references to engine sessions, simulation, `mcfr`, `frame`,
  `timeline`, or `coverage`—marking the clean extraction boundary for a future
  `mechcore-mode` crate,
- match-replay coverage diagnostics (`coverage`),
- stateless deployment validation (`StateContext`), cross-round combat
  advancement (`advance`), and round-by-round 1v1 match progression (`MatchGame`)
  (`state`),
- cancellable battle simulation, recording comparison, and settlement outcome
  extraction (`simulate`, `outcome`), and
- optional HTML-free playback `Timeline` v3 projection (`timeline`, gated by
  the `timeline` Cargo feature; projects live simulation `AnnotatedTick`
  streams directly from `S(0)` `Layout` inputs via `AnnotatedFrameSink`, with
  all optional capabilities—`archive`, `parallel`, and `timeline`—
  opt-in under `default = []`, and domain types under `assets`, `pack_profile`,
  `mode`, `rules`, and `timeline` exposed through their submodules rather than
  flattened at the crate root).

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
  (`document -> simulation -> mcfr` and `document -> simulation -> timeline`)
  and runtime-parameterized conformance tests (`tests/pack_conformance.rs`,
  configurable via `MECHCORE_CONFORMANCE_PACK` and optional
  `MECHCORE_CONFORMANCE_OVERLAYS`, defaulting to the in-memory
  `mechcore_modpack::testing` sandbox pack) in `tests/*.rs` using public
  `MechEngine` entry points.
