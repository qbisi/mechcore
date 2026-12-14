# mechbench

Interactive battle workbench built on `mechcore-engine`.

`apps/mechbench` is an independent nested Cargo workspace (excluded from the
root `Cargo.toml` so desktop/HTTP dependencies stay decoupled from `mechcore`
CLI and Nix builds) plus a single React + TypeScript + Vite web frontend shared
across three runtime targets:

1. **Web backend (`mechbench-server`)**: local Axum HTTP server exposing
   `/api/*` and optional static web hosting for browser and IDE sidebar
   debugging.
2. **Desktop client (`mechbench-tauri`, planned)**: thin Tauri v2 wrapper over
   `mechbench-core` exposing the same logical operations through Tauri IPC.
3. **Static web + WASM (planned)**: pure browser deployment backed by a Web
   Worker running `mechcore-engine` compiled to `wasm32`.

## Structure

| Path | Role |
| --- | --- |
| `crates/core/` | `mechbench-core`: shared session store, background round compute worker, safe library scanning, and engine RPC helpers (no HTTP or Tauri dependency) |
| `crates/server/` | `mechbench-server` (binary `mechbench`): `mechbench serve` Axum HTTP server for `/api/*` and built frontend static serving |
| `web/` | Single React + TypeScript + Vite frontend with two top-level views (1:1 Replay Player with collapsible right-side replay drawer + in-game Hangar-style 3D/2D Unit Codex with live stats, formation grid, and tech loadout presets), EN/ZH language toggle, pluggable `transport/` (`HttpClient`, and future `TauriClient` / `WasmClient`), and isolated stage pages (`public/player-stage.html`, `public/model-stage.html`) reusing the player runtime under `public/player/` |

## Local Development

Build the frontend and start `mechbench serve` (auto-detects `apps/mechbench/web/dist` when present and mounts the current directory as the local replay library unless `--library <dir>` or `--no-library` is passed):

```sh
pnpm --dir apps/mechbench/web install
pnpm --dir apps/mechbench/web build
cargo run --manifest-path apps/mechbench/Cargo.toml --release --bin mechbench -- \
  serve --port 3100 --library tests
```

Open `http://127.0.0.1:3100` in any browser or IDE preview pane.

For hot-reloading Vite development (proxies `/api` to `http://127.0.0.1:3100`):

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
