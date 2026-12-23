---
name: read-decomp
description: Query local Mechabellum decompilation under work/decomp or decompile a game method when investigating game mechanics, simulator divergence, or simulation refusals.
---

# Decompilation queries

To inspect the game's actual implementation, classes, methods, or C# / C decompilation, look under `mechcore-tools/scripts/decomp/`. Use `GAME_VERSION` (or the build directory you are investigating) under `work/decomp/<build>/`.

Each script documents its CLI and usage in its own docstring (`--help` or read top of file). Key entry points:

- `mechcore-tools/scripts/decomp/query.py`: Queries `index.sqlite` (`symbols`, `calls`, plus `calls --native` via zword), decompiles or diffs typed C method bodies via zword (`c --since <old>`), prints `DiffableCs` stubs (`cs`), and inspects `build_data` config tables (`data`). Uses only the Python standard library.
- `mechcore-tools/scripts/decomp/zword.py`: Prepares the per-build `Il2CppDumper` + zword store (`zword.py prepare`), decompiles methods to typed, interface-slot-annotated C (`zword.py decompile Class.Method`), lists native arm64 `callers`/`callees`, and diffs normalized C across builds (`zword.py diff --since <old> Class.Method`).
- `mechcore-tools/scripts/decomp/decompile.py`: Generates the installed game's `DiffableCs`, `il2cppdumper/`, zword store, exported config tables, and `index.sqlite` locally under `work/decomp/<build>`. Requires the game on this machine; artifacts stay local.
- `mechcore-tools/scripts/decomp/decomp-diff.py`: Diffs C# declarations or config tables (`--config`) across builds.
- `mechcore-tools/scripts/decomp/rules-anchors.py`: Verifies decompilation anchors referenced by `docs/rules/` and (with `--since <old>`) reports anchors whose declarations or normalized arm64 bodies changed.
- `mechcore-tools/scripts/decomp/fight-structure.py`: Summarizes `GameRiver.Fight` systems and call edges from `index.sqlite`.
- `work/decomp/<build>/index.sqlite`: C# symbol and `[Calls]` index (`sources`, `symbols`, `calls`).
- `work/decomp/<build>/cpp2il/DiffableCs/`: C# stubs (`<Assembly>/<Namespace>/<Type>.cs`).
- `work/decomp/<build>/zword/`: Flattened IL2CPP header, `meta.sqlite`, and cached decompiled C (`c/`).

## Quick queries

```bash
python3 mechcore-tools/scripts/decomp/query.py symbols BuffItemController
python3 mechcore-tools/scripts/decomp/query.py calls BuffItemController.PerformItemEffect --direction both
python3 mechcore-tools/scripts/decomp/query.py c FogSandController.PerformItemEffect --since <old-build>
python3 mechcore-tools/scripts/decomp/query.py data buffDatas --id 4007 --describe
```

For ad-hoc SQL against `index.sqlite` (`sources`, `symbols`, `calls`) or custom table scripts over `mechcore-tools/scripts/build_data.py`, `query.py --json` also emits structured output.
