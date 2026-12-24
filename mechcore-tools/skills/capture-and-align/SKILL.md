---
name: capture-and-align
description: Drive the live macOS Mechabellum process through the Adapter to record fights, inspect instrument channels, and run the tracked fixture alignment ledger.
---

# Live-Game Capture and Fixture Alignment

`mechcore-tools` coordinates live captures against the running macOS game through the in-process Adapter. See the [CLI contract](../../docs/cli.md), [game session lifecycle](../../docs/session.md), and [Adapter protocol](../../docs/adapter.md) for wire semantics, queue priorities, and error exit codes.

## Build

```sh
cargo build --manifest-path mechcore-tools/Cargo.toml --release
```

This builds both `mechcore-tools/target/release/mechcore-tools` and `libmechcore_adapter.dylib` together. Always verify `mct decomp adapter-check` before launching against a new game build.

## One-shot capture and game session

Sessions share one running game by turns (`--level 0` for background batches; never raise level to cut in line).

```sh
tools=mechcore-tools/target/release/mechcore-tools
"$tools" game start [--gui] [--online] [--level 0]
"$tools" game status
"$tools" capture <layout-or-replay> --to mcfr /tmp/mechcore/out.mcfr [--seed SEED] [--round N] [--instrument target_refs]
"$tools" capture <layout-or-replay> --to fight tests/<topic>/<name>.yaml [--seed SEED]
"$tools" game stop [--match]
```

Use `mechcore-tools game watch` for live spectator captures and `mechcore-tools game tournament <list|page|download>` for server tournament downloads (orchestrated by the [corpus skill](../corpus/SKILL.md)).

## Tracked fixture alignment (`fixtures`)

Run from the data repository root with release builds of both `mechcore` and `mechcore-tools`. During fast simulator iteration, pass `--mechcore target/release-fast/mechcore` (or set `MECHCORE_BIN`).

```sh
tools=mechcore-tools/target/release/mechcore-tools
"$tools" fixtures plan --all
"$tools" fixtures run --all --level 0 --jobs 4
"$tools" fixtures status --diffs
"$tools" fixtures diff PATH
"$tools" fixtures retry --level 0
"$tools" fixtures review
"$tools" fixtures review --group GROUP
"$tools" fixtures review --accept DIGEST
"$tools" fixtures apply --approved
"$tools" fixtures gc --dry-run
```

- `fixtures run` checkpoints game and simulator recordings in `work/fixtures/index.sqlite` (local only; never commit `work/`).
- `--simulate-only` runs offline workers without touching the game; it cannot verify old pins or authorize publication.
- Inspect every `SIM_DIFF` with `fixtures diff PATH` and `mechcore query`. Approve only explained candidates in `fixtures review`, then publish with `fixtures apply --approved`.
