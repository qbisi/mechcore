---
name: pack-build
description: Assemble the eight versionless catalog shards, regenerate docs name tables, and extract offline player HUD, font, model-size, animation, and skill-icon assets.
---

# Build Packing: Catalogs, Rule Name Tables, and Player Assets

All packing commands read local exports from `work/decomp/<build>/` (prepared by the [decomp skill](../decomp/SKILL.md)) and resolve the data repository via `--data-root`, `MECHCORE_DATA_ROOT`, or `GAME_VERSION` walk-up.

## 1. Static catalog shards (`packs/mechabellum/data/`)

Regenerate or byte-verify all eight compact-leaf JSON shards (`meta.json`, `units.json`, `technologies.json`, `maps.json`, `commander_skills.json`, `equipments.json`, `officers.json`, `reinforcements.json`):

```sh
uv run --project mechcore-tools mct pack catalog
uv run --project mechcore-tools mct pack catalog --check
```

Pass `--output-dir DIR` to write outside `<data_root>/packs/mechabellum/data/` or `--build BUILD` to target another local decompilation. Update `packs/mechabellum/compat/aliases.json` and `packs/mechabellum/compat/retired.json` by hand when entity slugs rename or reinforcement cards retire.

## 2. Generated name tables (`docs/terminology/`)

Synchronize or verify every `<!-- names: <kind> -->` table in `docs/terminology/` from `packs/mechabellum/data/` (pure stdlib):

```sh
uv run --project mechcore-tools mct pack rules
uv run --project mechcore-tools mct pack rules --check
```

## 3. Offline player assets

All five asset generators accept `--out DIR` / `--output-dir DIR` (defaulting to `<data_root>/apps/mechbench/web/public/player`) and `--data PATH` (defaulting to `MECHABELLUM_APP/Contents/Resources/Data`).

```sh
uv run --project mechcore-tools --extra assets mct pack assets
uv run --project mechcore-tools --extra assets mct pack assets --check
uv run --project mechcore-tools mct pack assets --only officers --check
uv run --project mechcore-tools --extra assets mct pack model-views --dimensions write
uv run --project mechcore-tools --extra assets mct pack sandworm-motion --write
uv run --project mechcore-tools --extra font mct pack hud-font
nix-shell -p potrace --run 'uv run --project mechcore-tools --extra assets mct pack skill-icons'
```

## 4. Reference inspections (local only)

Render unit reference views, inspect Rhino/VFX prefabs, or generate the standalone 3D unit preview HTML into `work/player/`:

```sh
uv run --project mechcore-tools --extra render mct pack model-views [sprite...]
uv run --project mechcore-tools --extra assets mct pack rhino-slash
uv run --project mechcore-tools --extra assets mct pack shot-effects
uv run --project mechcore-tools mct pack preview work/player/units.html
```
