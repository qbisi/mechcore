# mechbench-core

Headless workbench service layer shared by `mechbench-server`,
`mechbench-tauri`, and `mechbench-wasm`.

This crate owns

- transport-neutral session storage (`SessionStore`), bounded pre-serialized
  `Timeline` caching, and on-demand round computation (`session`), and
- behind the default `native` Cargo feature (`mechcore-engine/parallel`):
  `WorkbenchService`, opt-in `ModPack` visual/i18n asset JSON export and
  fail-closed declared pack asset file reading, background round compute
  workers, and safe read-only library directory scanning (`library`).

[apps/mechbench/README.md](../../README.md),
[engine.md](../../../../docs/spec/engine/engine.md), and
[timeline.md](../../../../docs/spec/engine/timeline.md) hold the workspace,
facade, and timeline contracts.

## Boundaries

- **Engine facade only**: depends exclusively on `mechcore-engine` (never
  directly on `mechcore-document`, `mechcore-simulation`, `mechcore-mcfr`
  internals, or the `mechcore` CLI).
- **Transport-free and WASM-safe**: carries no Axum/HTTP, Tauri, or DOM
  dependencies; with `default-features = false` it compiles cleanly to
  `wasm32-unknown-unknown` with zero OS thread or filesystem requirements.
- **No embedded game packs or assets**: rule catalogs come from runtime
  `ModPack` loading through `mechcore-engine`, and frontend artwork/HUD bundles
  belong strictly to the web layer.
