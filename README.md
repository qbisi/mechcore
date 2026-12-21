# mechcore

A deterministic Mechabellum simulator and recording toolkit.

Interactive battle playback and the 3D/2D unit codex are deployed at
[qbisi.github.io/mechcore](https://qbisi.github.io/mechcore/) and developed in
[`apps/mechbench`](apps/mechbench/README.md) (local web server, Tauri desktop
app, and pure-browser WebAssembly) on top of
[`mechcore-engine`](crates/engine/README.md).

## Downloads

Latest static Linux `musl` binaries built from `master` (via nightly.link):

- `x86_64-unknown-linux-musl`: `https://nightly.link/qbisi/mechcore/workflows/musl/master/mechcore-x86_64-unknown-linux-musl.zip`
- `aarch64-unknown-linux-musl`: `https://nightly.link/qbisi/mechcore/workflows/musl/master/mechcore-aarch64-unknown-linux-musl.zip`

[CLI manual](docs/spec/mechcore/cli.md) ·
[Engine facade](docs/spec/engine/engine.md) ·
[Game rules](docs/rules/combat.md) · [Terminology](docs/terminology/README.md)
