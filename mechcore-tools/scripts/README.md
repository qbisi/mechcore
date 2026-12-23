# Alignment scripts

Game-alignment, decompilation, catalog extraction, asset generation, and replay
corpus scripts that target the root `mechcore` repository.

| Directory / Script | What it works on |
| --- | --- |
| [`decomp/`](decomp/) | local build decompilation under `work/decomp/<build>/`: making it from the installed game, diffing builds, querying `index.sqlite`/tables, checking `docs/rules/` anchors, and decompiling methods to C |
| [`extract/`](extract/) | [`catalogs/`](../../catalogs/README.md) shards assembled from the build's typed export, plus `name-tables.py` for `docs/rules/` and `docs/terminology/` |
| [`corpus/`](corpus/README.md) | collection, verification, loadout statistics, and native replay comparison against [mechcore-replay](https://github.com/qbisi/mechcore-replay) |
| [`player/`](player/) | extracting unit views, pose timings, animations, VFX, skill icons, numeric font subsets, and HUD assets into `apps/mechbench/web/public/player/` |
| `build_data.py` | shared access to the build's typed export, Q32.32 values, localized names, and `catalogs/` shards |
| `record-fights.py`, `test_record_fights.py` | resumable game recordings (`--level 0`) using `mechcore-tools` for live game captures and `mechcore` for simulator verification, diffing, and candidate checks |
