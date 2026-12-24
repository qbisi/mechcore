# mechbench

Interactive battle workbench built on `mechcore-engine`.

`apps/mechbench` is an independent nested Cargo workspace (excluded from the
root `Cargo.toml` so desktop/HTTP dependencies stay decoupled from the
`mechcore` CLI and its Nix package) plus a single React + TypeScript + Vite web
frontend shared across three runtime targets:

1. **Web backend (`mechbench-server`, binary `mechbench`)**: single-binary
   local Axum HTTP server exposing `/api/*` with `web/dist` embedded at compile
   time (when built) plus `--static-dir` override for development and IDE
   sidebar debugging.
2. **Desktop client (`mechbench-tauri`, binary `mechbench-app`)**: standalone
   Tauri v2 native desktop app (`.app`/`.dmg`, `.msi`/`.exe`, `.AppImage`) over
   `mechbench-core` with zero local HTTP ports, raw binary IPC for pre-serialized
   timelines, and native OS file/folder pickers.
3. **Static web + WASM (`mechbench-wasm`, GitHub Pages)**: pure-browser
   deployment running `mechcore-engine` compiled to `wasm32-unknown-unknown`
   inside a Dedicated Web Worker, searching and streaming public matches from
   `qbisi/mechcore-replay` alongside local `.yaml`/`.grbr` uploads.

## Structure

| Path | Role |
| --- | --- |
| `crates/core/` | `mechbench-core`: shared session store, bounded pre-serialized timeline cache, and (behind the default `native` feature) background round compute worker and safe library scanning (no HTTP or Tauri dependency) |
| `crates/server/` | `mechbench-server` (binary `mechbench`): `mechbench serve` single-binary Axum HTTP server embedding `web/dist` at compile time for `/api/*` and standalone web hosting |
| `crates/tauri/` | `mechbench-tauri` (binary `mechbench-app`): Tauri v2 desktop bundle embedding `web/dist` directly over in-process `mechbench-core` IPC with native file/folder dialogs |
| `crates/wasm/` | `mechbench-wasm`: `cdylib` WebAssembly bindings over `mechbench-core` (`default-features = false`, zero C/Parquet/Rayon dependencies) for pure-browser static deployments |
| `package.nix` | Nix package building `web/` into a standalone `mechbench` binary with embedded UI (exposed as `github:qbisi/mechcore#mechbench`) |
| `web/` | Single React + TypeScript + Vite frontend with two top-level views (Replay Player with collapsible right-side replay drawer and bottom-right on-demand local or `qbisi/mechcore-replay` search + in-game Hangar-style 3D/2D Unit Codex with live stats, formation grid, and tech loadout presets), EN/ZH language toggle, pluggable `transport/` (`HttpClient`, `TauriClient`, and `WasmClient` Web Worker), isolated stage pages (`public/player-stage.html`, `public/model-stage.html`) backed by the canonical 2D/3D player runtime under `public/player/`, and Node visual/3D regression tests (`tests/*.test.mjs`) |

## Local Development & Standalone Packaging

Build the frontend and produce the standalone single-binary `mechbench` CLI
(embeds `apps/mechbench/web/dist` directly into the binary so it runs from any
directory without external UI files; mounts CWD unless `--library <dir>` or
`--no-library` is passed):

```sh
pnpm --dir apps/mechbench/web install
pnpm --dir apps/mechbench/web build
cargo build --manifest-path apps/mechbench/Cargo.toml --release --bin mechbench
./apps/mechbench/target/release/mechbench serve --pack packs/mechabellum --port 3100 --library tests
```

Or build and run the same standalone binary via Nix (the flake builds `web/`
and embeds it into `mechbench`):

```sh
nix build .#mechbench
nix run github:qbisi/mechcore#mechbench -- serve
```

Open `http://127.0.0.1:3100` in any browser or IDE preview pane.

Build or run the standalone Tauri v2 desktop application (`.app` / `.dmg` on
macOS):

```sh
pnpm --dir apps/mechbench/web tauri:dev
pnpm --dir apps/mechbench/web tauri:build
```

Build the pure-static WebAssembly bundle (`apps/mechbench/web/dist-pages/`,
deployed automatically to GitHub Pages by `.github/workflows/pages.yml`,
without disturbing `web/dist/` used by `mechbench serve` and Tauri):

```sh
rustup target add wasm32-unknown-unknown
pnpm --dir apps/mechbench/web build:pages
pnpm --dir apps/mechbench/web preview:pages
```

For hot-reloading Vite development against `mechbench serve` (proxies `/api` to
`http://127.0.0.1:3100`):

```sh
cargo run --manifest-path apps/mechbench/Cargo.toml --bin mechbench -- \
  serve --pack packs/mechabellum --port 3100 --library tests --no-static
pnpm --dir apps/mechbench/web dev
```

Open `http://127.0.0.1:5173`.

## Boundaries

- `mechbench` Rust crates depend exclusively on `mechcore-engine` (with
  `default-features = false, features = ["timeline", "convert"]`, plus
  `parallel` on native `mechbench-core`), never directly on
  `mechcore-document`, `mechcore-simulation`, `mechcore-mcfr` internals, or the
  `mechcore` CLI.
- React components communicate exclusively through `web/src/transport/` and
  feature-gate host capabilities through `HostCapabilities`, never calling
  `fetch('/api/...')` or Tauri APIs directly.
