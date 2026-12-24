---
name: decomp
description: Prepare local Mechabellum build decompilation artifacts, query C# declarations, arm64 call graphs, decompiled C, and exported config tables, and compare builds.
---

# Local Game Decompilation

Run commands via `uv run --project mechcore-tools mct ...` (or with `mct` on `PATH`). Pass `--data-root PATH` (or set `MECHCORE_DATA_ROOT`) when running outside a game-data checkout. Keep dumps, indexes, exported tables, and cached C local under `work/decomp/<build>/`; never commit them to Git.

## Query first

`mct decomp query` defaults to the version in `GAME_VERSION`. Pass `--build BUILD` or `--json` before the subcommand.

```sh
uv run --project mechcore-tools mct decomp query --json symbols BuffItemController --assembly GRFight
uv run --project mechcore-tools mct decomp query cs BuffItemController
uv run --project mechcore-tools mct decomp query calls BuffItemController.Add --direction both
uv run --project mechcore-tools mct decomp query calls BuffItemController.Add --native --direction both
uv run --project mechcore-tools mct decomp query c FogSandController.PerformItemEffect
uv run --project mechcore-tools mct decomp query data buffDatas --id 4007 --describe
```

- `symbols`, `cs`, and default `calls` read `index.sqlite` and `il2cppdumper/dump.cs` (types, arm64 field offsets, properties, method signatures, and direct arm64 `BL`/`B` edges). Use `mct decomp fight-structure` to summarize `GameRiver.Fight` modules and derived-property dependencies.
- `calls --native` queries full arm64 xrefs via `zword` (including data references and indirect/vtable sites). Use `mct decomp zword` directly for `callers`, `callees`, or batch `decompile`.
- `data` reads AssetRipper's typed config tables with localized English names; rows whose `limitedScene` contains only `8` and `9` belong to Interstellar Expedition (outside standard 1v1).

## Prepare an installed build

Only a machine with the matching macOS game installed can prepare a fresh dump. Select a non-default install with `--game PATH` or `MECHABELLUM_APP`.

```sh
uv run --project mechcore-tools mct decomp run
```

Pinned tools (Il2CppDumper, private arm64 .NET runtime, `zword`, AssetRipper) are fetched into `work/tools/` and verified by SHA-256 on first use. Completed steps are skipped automatically; redo specific steps with `--force dylib,zword,config,manifest,index` or `--force all`.

| Step | Inputs and outputs under `work/decomp/<build>/` |
| --- | --- |
| `dylib` | Extract the arm64 slice of universal `GameAssembly.dylib` into `work/inputs/<build>/GameAssembly-arm64.dylib`. |
| `zword` | Run Il2CppDumper (`il2cppdumper/{dump.cs,script.json,il2cpp.h}`), flatten C structs into `zword/meta.sqlite`, import the slice and symbols into the shared `work/decomp/zword-store-*/`, and write `zword-manifest.json`. |
| `config` | Load the full `.app` in headless AssetRipper and export `config-data-container.json` plus `<file>/<Class>.json`. |
| `manifest` | Write `game-manifest.json` with artifact SHA-256 hashes, Steam `buildid`, tools, and export inventory. |
| `index` | Build `index.sqlite` from `dump.cs` declarations and direct arm64 `BL`/`B` call edges. |

For arm64 preparation alone, run `mct decomp zword prepare`. If Steam updates files under the same game version, `mct decomp run` refuses partial reuse; review the recorded vs installed Steam `buildid` before running `--force all`.

## Compare builds and check anchors

```sh
uv run --project mechcore-tools mct decomp diff OLD NEW
uv run --project mechcore-tools mct decomp diff OLD NEW --config
uv run --project mechcore-tools mct decomp query --build NEW c FogSandController.PerformItemEffect --since OLD
uv run --project mechcore-tools mct decomp rules-anchors --since OLD
uv run --project mechcore-tools mct decomp adapter-check --build NEW
```

- `mct decomp adapter-check` verifies every literal IL2CPP class, field, method, and `Dictionary`/`SyncDictionary` lookup in `crates/adapter/src/` against `dump.cs` before launching the game.
- `mct decomp rules-anchors` verifies every `docs/rules/` `## 锚点` (or legacy `### Read`) anchor resolves; with `--since OLD`, it compares declarations and normalized arm64 instruction streams to surface claims that must be reread.
