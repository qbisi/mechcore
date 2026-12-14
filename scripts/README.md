# Scripts

What the `mechcore` binary does not: reading the build, keeping the replay
corpus, checking the repository, and loops over the binary that keep what
they make. A job the binary can do in one command belongs in the binary, and a
script that only calls it once per file is retired for that command.

Each script says in its own docstring how to run it. Scripts are Python 3 from
the standard library unless the docstring names the packages to run it with
through `uv run --with`. `check/check-scripts.sh` is POSIX `sh`. The Node
scripts `player/export-models.mjs` and `player/preview-3d.mjs` use the player's
own JavaScript. `decomp/ghidra/` is Java, the language Ghidra runs a headless
script in without a Python of its own.

`decomp/decompile.py` uses AssetRipper both to enumerate configuration objects
and to export their JSON. It reads script types from the loaded objects and
keeps their original names, falling back to their GameObject names for unnamed
components. Enumeration uses Python's standard HTML parser and requires no
third-party Python package.
Each AssetRipper run hard-links the executable and native libraries into its
own temporary directory under `work/tools/`: AssetRipper writes its unpacked
data beside that executable. The child is stopped and reaped before the
directory is removed on normal completion, startup or export failure,
keyboard interruption, or SIGTERM. The combined server log remains at
`work/tools/assetripper.log`; other runs' temporary directories are untouched.

| Directory | Scripts | What they work on |
| --- | --- | --- |
| [`decomp/`](decomp/) | `decompile.py`, `test_decompile.py`, `decomp-diff.py`, `query.py`, `test_query.py`, `rules-anchors.py`, `fight-structure.py`, `ghidra.py` and `ghidra/*.java` | the build's decompilation under `work/decomp/<build>/`: making it locally from the installed game, comparing two builds, querying `index.sqlite`/`cpp2il`/tables (`query.py`), holding `docs/rules/`'s anchors to it, reading the fight architecture out of its index, and decompiling a method to C with Ghidra; game-free tests cover AssetRipper process cleanup and decomp queries |
| [`extract/`](extract/) | `build-catalog.py`, `catalog_metadata.py`, `extract-*.py`, `extract_*.py`, `name-tables.py`, `buff_rows.py` | [`catalogs/`](../catalogs/README.md), read out of the build's typed export and assembled into the eight shards under `catalogs/`; `name-tables.py` writes the name tables of `docs/rules/` and `docs/terminology/` from `catalogs/`, and `buff_rows.py` is the buff source the equipment and technology extractions both write |
| [`corpus/`](corpus/) | [Corpus scripts and usage](corpus/README.md) | collection and verification of match documents, loadout statistics and local native replay studies |
| [`player/`](player/) | `model-views.py`, `preview-3d.mjs`, `export-models.mjs`, `pose-timing.py`, `rhino-slash.py`, `sandworm-motion.py`, `shot-effects.py`, `skill-icons.py`, `hud-font.py`, `hud-assets.py` | the player's sprites in `apps/mechbench/web/public/player/`: top, side and oblique model references from the local game, including top and side views for recorded poses and measured resting dimensions for `model-sizes.js`, the offline 3D viewer by unit type, the sprites exported as [`assets/models/`](../assets/models/README.md); the attack timings read off a recording's poses; the Rhino's strike and its Whirlwind spin, keyed off their clips; the Sandworm's 3D burrow, emerge, and ground/air attack kinematics generated into `apps/mechbench/web/public/player/sandworm-motion.js`; the effects the game flies for each weapon; native skill icons traced into vectors; the HUD's numeric font subset; and native officer, tower/blueprint, skill/equipment, and unit-panel text and WebP thumbnails |
| [`arena/`](arena/) | `random-player.py`, `game-ai-player.py`, `bot_round.py` | Two reference bots and their shared pure-stdlib Python 3 JSON-RPC 2.0 client. The random bot buys legal placements; the game AI models the game's computer opponent over expanded pure-JSON `problem` inputs. |
| [`check/`](check/) | `check-docs.py`, `check-fixture-readers.py`, `check-scripts.sh` | the repository itself: CI runs all three, with `check-fixture-readers.py` holding that no crate's code reads a fixture |
| this directory | `build_data.py`, `mechcore_rpc.py` | shared access to the build's typed export, Q32.32 values and localized names, plus a pure-stdlib JSON-RPC 2.0 client for `mechcore rpc` |
| this directory | [`benchmark.py`](benchmark.py), [`benchmark_ci.py`](benchmark_ci.py), [`benchmark_comment.py`](benchmark_comment.py), `test_benchmark_ci.py` | [performance comparisons](#performance-comparisons) for local binaries and the optional PR report |
| this directory | `record-fights.py`, `test_record_fights.py` | resumable game recordings (`--level 0`). Before the first fresh recording, `--update` uses `game launch` to check the Adapter of a lingering session. A failed launch stops at the current checkpoint. It compares each pair, verifies the game-derived candidate including its SQL answers, and replaces the original atomically. Review changes in `review.json` before passing `--accept <digest>` for each reviewed candidate. Failed attempts keep both recordings. |

A script under a directory imports `build_data` from here; one whose file name
is not a module name is loaded by path. `extract/build-catalog.py` runs the individual extractors in-process (sharing one
loaded `build_data` export cache) into a temporary staging directory and
assembles the eight shards under `catalogs/`.

`player/skill-icons.py` extracts the twenty native deployment symbols' front-facing
high-resolution `*_f` variants from the installed game and traces their alpha contours with Potrace into
`apps/mechbench/web/public/player/skill-icons.js`. Original images and intermediate traces
stay under `work/player/skill-icons/`. Its `--check` requires the game and is
a local asset-generation check, not a Linux CI prerequisite.

`player/hud-font.py` subsets Xolonium-Regular to the HUD's numeric glyphs,
retaining its font metadata. It writes `apps/mechbench/web/public/player/hud-font.css`.
Its `--check` also needs the installed game and is a local generation check
rather than a CI prerequisite. The HUD's SVG borders and repeating texture
are designed in the player and are not extracted from game artwork.

`player/hud-assets.py` reads the active `catalogs/` shards and the local build export (plus `sharedassets0.assets` from the installed game for sprite targets) to generate and `--check` `apps/mechbench/web/public/player/officers.json`, `tower-cards.json`, `arsenal.json`, and `unit-panels.json` in a single asset-bundle pass (`--only officers` runs with only the local build export and stdlib Python). `scripts/check/check-docs.py` verifies without the game that all four JSON files remain in sync with `catalogs/`.

`check/check-scripts.sh` verifies every tracked fight fixture in parallel and
keeps a report for every fixture under a fresh run directory in
`work/check/fixtures/`, or `FIXTURE_REPORT_DIR` when set. It prints complete
JSON reports in fixture-path order after the workers finish. `results.jsonl`
holds every report, `failures.jsonl` the failed ones, and `status.tsv` and
`stderr.log` keep process failures that produced no verification report. The
per-fixture files preserve stdout, stderr and the exit code separately.
CI uploads the complete run as its `fixture-verify` artifact on success or
failure. A fight document can report every outcome, assert, tick-count and
hash difference; a hash alone cannot locate a differing tick. Comparing
per-tick fields still needs the game's recording and `mechcore diff`.

## Performance comparisons

From the repository root, pass two release binaries in base, head order.

```sh
python3 scripts/benchmark_ci.py ./before ./after /tmp/mechcore-perf.json
python3 scripts/benchmark.py ./before ./after convert tests/corpus/1572-r11.yaml --write
python3 scripts/benchmark.py ./before ./after simulate tests/corpus/1572-r11.yaml --fight
python3 -m unittest discover -s scripts -p test_benchmark_ci.py
```

The first command runs the full PR suite. The next two select individual
cases. Each pinned fight supplies five rows in the report. `convert` hashes
the fight and writes MCFR in separate runs. Warm `rpc simulate` measures a
single request, four requests on four workers and a tick-zero preview.

Before timing, `simulate --fight` turns the same fight into a standalone
deployment, preserving the seed, map, round, formations and ordered skill
targets. It fills in the state-only economy and allocator fields and sends
no deployment actions. The reader supports this round's area releases.
Full simulations must match the fixture's end tick and both core damage
values.

After one warmup per binary, five samples alternate order. The table uses
median elapsed time per sample and the JSON keeps the individual timings.
A different answer or input suppresses the comparison for that row.

The [perf workflow](../.github/workflows/perf.yml) uses separate release builds
of the PR base and head on one Linux runner. Both read the base checkout's
fixtures. The [comment workflow](../.github/workflows/perf-comment.yml) runs
from the default branch and formats the uploaded numbers after checking
that the PR still has the measured head. If auto-merge finishes first, the
comment still shows the original base and head on the merged PR. Closed
unmerged PRs are skipped. Neither workflow participates in `gate`.
