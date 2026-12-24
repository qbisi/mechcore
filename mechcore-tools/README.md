# mechcore-tools

Game-alignment workspace for Mechabellum: live-game driving through the
in-process macOS Adapter, local decompilation, catalog extraction, player asset
extraction, replay corpus tooling, and task-oriented skills.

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

- `mechcore-tools`: live-game CLI and fixture coordinator. Simulation runs in
  separate `mechcore` workers
- `libmechcore_adapter.dylib`: in-process `cdylib` loaded into `Mechabellum.app`

## Crates

| Crate | What it is |
| --- | --- |
| [`crates/adapter/`](crates/adapter/) | in-process macOS `cdylib` injected into the game |
| [`crates/protocol/`](crates/protocol/) | wire messages between `mechcore-tools` and the Adapter |
| [`crates/mechcore-tools/`](crates/mechcore-tools/) | live-game CLI (`game`, `capture`, `fixtures`) |

## Python package (`mct`)

[`pyproject.toml`](pyproject.toml) exposes the `mct` CLI backed by
[`python/mct/`](python/mct/) (`uv run --project mechcore-tools mct --help`, or
`PYTHONPATH=mechcore-tools/python python3 -m mct.cli --help`). Data-root
discovery resolves `--data-root`, `MECHCORE_DATA_ROOT`, or `GAME_VERSION`
walk-up so tools work identically inside the monorepo or standalone.

| Command group | Module | What it works on |
| --- | --- | --- |
| `mct decomp` | `python/mct/decomp/` | local build decompilation under `work/decomp/<build>/`: preparing from the installed game, diffing builds, querying `index.sqlite`/tables, checking `docs/rules/` anchors, verifying Adapter IL2CPP lookups, and decompiling arm64 C |
| `mct pack` | `python/mct/pack/` | assembling `catalogs/` shards, regenerating `docs/rules/` and `docs/terminology/` name tables, and extracting offline player HUD/font/model/animation/icon assets |
| `mct corpus` | `python/mct/corpus/` | syncing, collecting, downloading, verifying, replay-comparing, and analyzing matches against `qbisi/mechcore-replay` |
| `mct check` | `python/mct/check/` | validating CLI subcommands and relative links cited across `skills/*/SKILL.md` |

## Skills

| Skill | Scope |
| --- | --- |
| [`skills/decomp/SKILL.md`](skills/decomp/SKILL.md) | preparing, querying, and comparing local game builds |
| [`skills/capture-and-align/SKILL.md`](skills/capture-and-align/SKILL.md) | live-game capture and tracked fixture alignment |
| [`skills/pack-build/SKILL.md`](skills/pack-build/SKILL.md) | assembling catalogs, rule name tables, and player assets |
| [`skills/corpus/SKILL.md`](skills/corpus/SKILL.md) | replay corpus sync, collection, tournaments, and verification |
| [`skills/upgrade-version/SKILL.md`](skills/upgrade-version/SKILL.md) | end-to-end game version upgrade orchestration |
