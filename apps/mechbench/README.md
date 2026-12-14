# mechbench

Interactive battle workbench built on `mechcore-engine`.

`apps/mechbench` is an independent nested Cargo workspace (excluded from the
root `Cargo.toml` so desktop/HTTP dependencies stay decoupled from `mechcore`
CLI and Nix builds) plus a single React + TypeScript + Vite web frontend shared
across three runtime targets:

1. **Web backend (`mechbench-server`, binary `mechbench`)**: single-binary
   local Axum HTTP server exposing `/api/*` with `web/dist` embedded at compile
   time (when built) plus `--static-dir` override for development and IDE
   sidebar debugging.
2. **Desktop client (`mechbench-tauri`, binary `mechbench-app`)**: standalone
   Tauri v2 native desktop app (`.app`/`.dmg`, `.msi`/`.exe`, `.AppImage`) over
   `mechbench-core` with zero local HTTP ports, raw binary IPC for pre-serialized
   timelines, and native OS file/folder pickers.
3. **Static web + WASM (planned)**: pure browser deployment backed by a Web
   Worker running `mechcore-engine` compiled to `wasm32`.

## Structure

| Path | Role |
| --- | --- |
| `crates/core/` | `mechbench-core`: shared session store, background round compute worker, safe library scanning, and engine RPC helpers (no HTTP or Tauri dependency) |
| `crates/server/` | `mechbench-server` (binary `mechbench`): `mechbench serve` single-binary Axum HTTP server embedding `web/dist` at compile time for `/api/*` and standalone web hosting |
| `crates/tauri/` | `mechbench-tauri` (binary `mechbench-app`): Tauri v2 desktop bundle embedding `web/dist` directly over in-process `mechbench-core` IPC with native file/folder dialogs |
| `web/` | Single React + TypeScript + Vite frontend with two top-level views (1:1 Replay Player with collapsible right-side replay drawer and bottom-right on-demand local library search + in-game Hangar-style 3D/2D Unit Codex with live stats, formation grid, and tech loadout presets), EN/ZH language toggle, pluggable `transport/` (`HttpClient`, `TauriClient`, and future `WasmClient`), isolated stage pages (`public/player-stage.html`, `public/model-stage.html`) backed by the canonical 2D/3D player runtime under `public/player/`, demo scenes (`scenes/`), and Node visual/3D regression tests (`tests/*.test.mjs`) |

## Local Development & Standalone Packaging

Build the frontend and produce the standalone single-binary `mechbench` CLI
(embeds `apps/mechbench/web/dist` directly into the binary so it runs from any
directory without external UI files; mounts CWD unless `--library <dir>` or
`--no-library` is passed):

```sh
pnpm --dir apps/mechbench/web install
pnpm --dir apps/mechbench/web build
cargo build --manifest-path apps/mechbench/Cargo.toml --release --bin mechbench
./apps/mechbench/target/release/mechbench serve --port 3100 --library tests
```

Open `http://127.0.0.1:3100` in any browser or IDE preview pane.

Build or run the standalone Tauri v2 desktop application (`.app` / `.dmg` on
macOS):

```sh
pnpm --dir apps/mechbench/web tauri:dev
pnpm --dir apps/mechbench/web tauri:build
```

For hot-reloading Vite development against `mechbench serve` (proxies `/api` to
`http://127.0.0.1:3100`):

```sh
cargo run --manifest-path apps/mechbench/Cargo.toml --bin mechbench -- \
  serve --port 3100 --library tests --no-static
pnpm --dir apps/mechbench/web dev
```

Open `http://127.0.0.1:5173`.

## Boundaries

- `mechbench` Rust crates depend only on `mechcore-engine` (and document schema
  types re-exported for state/layout JSON), never directly on
  `mechcore-simulation`, `mechcore-mcfr` internals, or the `mechcore` CLI.
- React components communicate exclusively through `web/src/transport/` and
  feature-gate host capabilities through `HostCapabilities`, never calling
  `fetch('/api/...')` or Tauri APIs directly.
