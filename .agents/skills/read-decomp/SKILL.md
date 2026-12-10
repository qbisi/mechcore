---
name: read-decomp
description: Query local Mechabellum decompilation under work/decomp or decompile a game method when investigating game mechanics, simulator divergence, or simulation refusals.
---

# Decompilation queries

To inspect the game's actual implementation, classes, methods, or C# / C decompilation, look under `scripts/decomp/`. Use `GAME_VERSION` (or the build directory you are investigating) under `work/decomp/<build>/`.

Each script documents its CLI and usage in its own docstring (`--help` or read top of file). Key entry points:

- `scripts/decomp/ghidra.py`: Decompiles a specific method to C (`ghidra.py decompile Class.Method`).
- `scripts/decomp/decompile.py`: Generates the installed game's decompilation and `index.sqlite` locally under `work/decomp/<build>`. Requires the game on this machine; artifacts stay local.
- `scripts/decomp/decomp-diff.py`: Diffs C# declarations or config tables (`--config`) across builds.
- `scripts/decomp/rules-anchors.py`: Checks or updates decompilation anchors referenced by `docs/rules/`.
- `scripts/decomp/fight-structure.py`: Summarizes `GameRiver.Fight` systems and call edges from `index.sqlite`.
- `work/decomp/<build>/index.sqlite`: Symbol and source index (`sources`, `symbols`, `calls`).
- `work/decomp/<build>/cpp2il/`: C# stubs (`DiffableCs/<Assembly>/<Namespace>/<Type>.cs`) and instruction dumps (`IsilDump/`).

## Quick queries

### Query `index.sqlite`

Tables:
- `sources(id, path, kind, sha256, size)`
- `symbols(id, assembly, namespace, type_name, name, kind, signature, source_id, start_line, end_line, low_level)`
- `calls(caller_id, target_label, target_id, resolution)`

```bash
# Find callers or callees of a method, and its source line span
sqlite3 "work/decomp/$(cat GAME_VERSION)/index.sqlite" "
  SELECT s.type_name, s.name, c.target_label, src.path, s.start_line, s.end_line
  FROM calls c
  JOIN symbols s ON c.caller_id = s.id
  JOIN sources src ON s.source_id = src.id
  WHERE (c.target_label LIKE '%BuffItemController%'
         OR (s.type_name = 'BuffItemController' AND s.kind = 'method'))
    AND c.target_label NOT LIKE '0x%'
    AND c.target_label NOT LIKE '%il2cpp%'
    AND LENGTH(c.target_label) > 3
  LIMIT 40;
"
```

### Query exported tables with `scripts/build_data.py`

```bash
python3 -c '
import sys; sys.path.insert(0, "scripts")
import build_data
build_data.select(build_data.configured_build())
container = build_data.container()          # ConfigDataContainer.m_Structure
techs = build_data.level0("TechnologyGroupData")
'
```
