---
name: read-decomp
description: Query local Mechabellum decompilation under work/decomp or decompile a game method when investigating game mechanics, simulator divergence, or simulation refusals.
---

# Decompilation queries

To inspect the game's actual implementation, classes, methods, or C# / C decompilation, look under `mechcore-tools/scripts/decomp/`. Use `GAME_VERSION` (or the build directory you are investigating) under `work/decomp/<build>/`.

Each script documents its CLI and usage in its own docstring (`--help` or read top of file). Key entry points:

- `mechcore-tools/scripts/decomp/query.py`: Queries `index.sqlite` (`symbols`, `calls`), prints or diffs `IsilDump` method bodies (`isil --since <old>`), prints `DiffableCs` stubs (`cs`), and inspects `build_data` config tables (`data`). Uses only the Python standard library.
- `mechcore-tools/scripts/decomp/ghidra.py`: Decompiles a specific method to C (`ghidra.py decompile Class.Method`).
- `mechcore-tools/scripts/decomp/decompile.py`: Generates the installed game's decompilation and `index.sqlite` locally under `work/decomp/<build>`. Requires the game on this machine; artifacts stay local.
- `mechcore-tools/scripts/decomp/decomp-diff.py`: Diffs C# declarations or config tables (`--config`) across builds.
- `mechcore-tools/scripts/decomp/rules-anchors.py`: Verifies decompilation anchors referenced by `docs/rules/` and (with `--since <old>`) reports anchors whose declarations or bodies changed.
- `mechcore-tools/scripts/decomp/fight-structure.py`: Summarizes `GameRiver.Fight` systems and call edges from `index.sqlite`.
- `work/decomp/<build>/index.sqlite`: Symbol and source index (`sources`, `symbols`, `calls`).
- `work/decomp/<build>/cpp2il/`: C# stubs (`DiffableCs/<Assembly>/<Namespace>/<Type>.cs`) and instruction dumps (`IsilDump/`).

## Quick queries

```bash
python3 mechcore-tools/scripts/decomp/query.py symbols BuffItemController
python3 mechcore-tools/scripts/decomp/query.py calls BuffItemController.PerformItemEffect --direction both
python3 mechcore-tools/scripts/decomp/query.py isil FogSandController.PerformItemEffect --since <old-build>
python3 mechcore-tools/scripts/decomp/query.py data buffDatas --id 4007 --describe
```

For ad-hoc SQL against `index.sqlite` (`sources`, `symbols`, `calls`) or custom table scripts over `mechcore-tools/scripts/build_data.py`, `query.py --json` also emits structured output.
