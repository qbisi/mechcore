# mechcore-engine

Stateless Rust facade over `mechcore`'s rules, simulation, settlement, and
timeline projection layers.

Both the `mechcore` CLI and external Rust hosts (such as a Tauri desktop app)
consume this crate for:

- active `GAME_VERSION` catalog access (`catalog`),
- content-based document recognition and match projection (`document`),
- stateless deployment action validation, state transitions, and round-by-round
  match progression (`state`),
- cancellable battle simulation, zero-tick deployment previews, and settlement
  outcome extraction (`simulate`, `outcome`), and
- HTML-free playback `Timeline` assembly from recordings, layouts, fights,
  matches, and native replays (`timeline`).

[engine.md](../../docs/spec/engine/engine.md) holds the facade interface contract,
and [timeline.md](../../docs/spec/engine/timeline.md) holds the `Timeline` output
format specification.
This crate carries no CLI parsing, no HTTP server, no SQLite query engine, no
macOS Adapter IPC, and no embedded web assets.
