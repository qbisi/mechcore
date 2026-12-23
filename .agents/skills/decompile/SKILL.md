---
name: decompile
description: Query local Mechabellum classes, calls and config, decompile arm64 methods, compare builds, or prepare a newly installed build. Use for game mechanics, simulator divergence, simulation refusals and game updates.
---

# Investigate a game build

Start with the existing artifacts in `work/decomp/<build>/`. Keep them local
and out of Git. Run commands from the repository root. See the
[tool guide](../../../mechcore-tools/scripts/decomp/README.md) for prerequisites,
artifact locations, comparison rules and recovery steps.

## Query first

`query.py` defaults to `GAME_VERSION`. Put `--build BUILD` before the subcommand
to inspect a different local build.

```sh
d=mechcore-tools/scripts/decomp
python3 "$d/query.py" symbols BuffItemController
python3 "$d/query.py" cs BuffItemController
python3 "$d/query.py" calls BuffItemController.Add --direction both
python3 "$d/query.py" calls BuffItemController.Add --native --direction both
python3 "$d/query.py" c FogSandController.PerformItemEffect
python3 "$d/query.py" data buffDatas --id 4007 --describe
```

Use `dump.cs` declarations and indexed arm64 calls to find candidates. Inspect
arm64 C for implementation details and `--native` for full native xrefs. Follow
[the evidence rules](../../../docs/README.md) when documenting findings.

## Compare builds

Use `query.py c METHOD --since OLD` for one method, `decomp-diff.py OLD NEW`
for declarations, and add `--config` for tables. Run `rules-anchors.py --since OLD`
to find rule anchors to reread during an upgrade.

## Prepare missing artifacts

Check that the installed game matches the intended build. Only a machine
with the game can generate a fresh dump. For a new installation or missing
outputs, run `python3 mechcore-tools/scripts/decomp/decompile.py`. For arm64
preparation alone, see the tool guide. If the manifest reports changed
files under the same version, review the provenance before replacing a dump.
