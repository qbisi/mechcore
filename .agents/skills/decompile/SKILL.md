---
name: decompile
description: Query local Mechabellum classes, calls and config, decompile arm64 methods, compare builds, or prepare a newly installed build. Use for game mechanics, simulator divergence, simulation refusals and game updates.
---

# Investigate a game build

Start with the existing artifacts in `work/decomp/<build>/`. Keep them local
and out of Git. Run commands from the repository root via `uv run --project mechcore-tools mct ...`
(see the [decomp skill](../../../mechcore-tools/skills/decomp/SKILL.md) for prerequisites,
artifact locations, comparison rules and recovery steps).

## Query first

`mct decomp query` defaults to `GAME_VERSION`. Put `--build BUILD` before the subcommand
to inspect a different local build.

```sh
uv run --project mechcore-tools mct decomp query symbols BuffItemController
uv run --project mechcore-tools mct decomp query cs BuffItemController
uv run --project mechcore-tools mct decomp query calls BuffItemController.Add --direction both
uv run --project mechcore-tools mct decomp query calls BuffItemController.Add --native --direction both
uv run --project mechcore-tools mct decomp query c FogSandController.PerformItemEffect
uv run --project mechcore-tools mct decomp query data buffDatas --id 4007 --describe
```

Use `dump.cs` declarations and indexed arm64 calls to find candidates. Inspect
arm64 C for implementation details and `--native` for full native xrefs. Follow
[the evidence rules](../../../docs/README.md) when documenting findings.

## Compare builds

Use `mct decomp query c METHOD --since OLD` for one method, `mct decomp diff OLD NEW`
for declarations, and add `--config` for tables. Run `mct decomp rules-anchors --since OLD`
to find rule anchors to reread during an upgrade.

## Prepare missing artifacts

Check that the installed game matches the intended build. Only a machine
with the game can generate a fresh dump. For a new installation or missing
outputs, run `uv run --project mechcore-tools mct decomp run`. For arm64
preparation alone, run `uv run --project mechcore-tools mct decomp zword prepare`.
If the manifest reports changed files under the same version, review the
provenance before replacing a dump.
