# mechbench-wasm

WebAssembly (`cdylib` / `rlib`) bindings for running the Mechbench workbench
entirely inside a browser Dedicated Web Worker.

This crate owns

- the `wasm-bindgen` JavaScript entrypoint (`MechbenchWasmEngine`) exposing
  catalog export, validated in-memory `ModPack` assets JSON loading/export,
  session creation/management, and round timeline computation for static web
  deployments, and
- thin single-threaded delegation to `mechbench-core::session::SessionStore`
  compiled with `default-features = false` (no Rayon threads, no Parquet/C
  archive libraries, and no OS filesystem access).

[apps/mechbench/README.md](../../README.md) documents the static Pages build
and preview workflow.

## Boundaries

- **Pure-Rust `wasm32-unknown-unknown` target**: must remain free of native
  filesystem, process, thread-pool, HTTP, and C FFI dependencies.
- **Zero duplicated session logic**: session storage, bounded timeline caching,
  and error/summary schemas come directly from `mechbench-core` and
  `mechcore-engine`.
- **No embedded commercial packs or artwork**: rule data is supplied at runtime
  as a `ModPack` payload and UI artwork remains optional in the web frontend.
