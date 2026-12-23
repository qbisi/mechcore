# mechcore-tools

Game-alignment workspace for Mechabellum: live-game driving through the
in-process macOS Adapter, local decompilation, catalog extraction, player asset
extraction, and replay corpus tooling.

This workspace is independent from the root `mechcore` workspace and is not
packaged by Nix.

See the [CLI contract](docs/cli.md), [game session lifecycle](docs/session.md)
and [Adapter protocol](docs/adapter.md).

## Build

```sh
cargo build --manifest-path mechcore-tools/Cargo.toml --release
```

The workspace defaults to building both `mechcore-tools` and `mechcore-adapter`
together into `mechcore-tools/target/release/`:

- `mechcore-tools`: pure game-backend CLI (`game`, `convert`, `verify`; no
  `--backend` flag, no simulator, no `shell`)
- `libmechcore_adapter.dylib`: in-process `cdylib` loaded into `Mechabellum.app`

## Crates

| Crate | What it is |
| --- | --- |
| [`crates/adapter/`](crates/adapter/) | in-process macOS `cdylib` injected into the game |
| [`crates/protocol/`](crates/protocol/) | wire messages between `mechcore-tools` and the Adapter |
| [`crates/mechcore-tools/`](crates/mechcore-tools/) | live-game CLI (`game`, `convert`, `verify`) |

## Scripts

See [`scripts/README.md`](scripts/README.md) for decompilation, catalog
extraction, player asset generation, fight recording, and replay corpus tools.
