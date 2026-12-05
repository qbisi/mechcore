# Scripts

What the `mechcore` binary does not: reading the build, keeping the replay
corpus, checking the repository, and loops over the binary that keep what
they make. A job the binary can do in one command belongs in the binary, and a
script that only calls it once per file is retired for that command.

Each script says in its own docstring how to run it. Scripts are Python 3 from
the standard library unless the docstring names the packages to run it with
through `uv run --with`. Two exceptions: `player/export-models.mjs` is Node,
because what it exports is the player's own JavaScript, and `decomp/ghidra/` is
Java, the language Ghidra runs a headless script in without a Python of its own.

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
| [`decomp/`](decomp/) | `decompile.py`, `test_decompile.py`, `decomp-diff.py`, `rules-anchors.py`, `fight-structure.py`, `ghidra.py` and `ghidra/*.java` | the build's decompilation under `work/decomp/<build>/`: making it locally from the installed game, comparing two builds, holding `docs/rules/`'s anchors to it, reading the fight architecture out of its index, and decompiling a method to C with Ghidra; game-free tests cover AssetRipper process and temporary-file cleanup |
| [`extract/`](extract/) | `extract-*.py`, `extract_*.py`, `name-tables.py`, `buff_rows.py` | `config/`, read out of the build's typed export; `name-tables.py` writes the name tables of `docs/rules/` and `docs/terminology/` from `config/localization.yaml`, and `buff_rows.py` is the buff source the equipment and technology extractions both write |
| [`corpus/`](corpus/README.md) | `replay.py`, `default-loadout.py`, `collect-replays.py`, `tournament-replays.py`, `export-replay-corpus.py`, `verify-matches.py`, `match-replays.py`, `divergence-issue.py` | the collected match corpus and local native replay studies |
| [`player/`](player/) | `model-views.py`, `export-models.mjs`, `pose-timing.py`, `rhino-slash.py`, `sandworm-motion.py`, `shot-effects.py`, `skill-icons.py`, `hud-font.py`, `officers.py`, `unit-panels.py`, `arsenal.py`, `tower-cards.py` | the player's sprites in `crates/player/web/`: the game's models seen from above, which they are drawn after, also in the poses a recording shows; the sprites exported as [`assets/models/`](../assets/models/README.md); the attack timings read off a recording's poses; the Rhino's strike and its Whirlwind spin, keyed off their clips; the Sandworm's 3D burrow, emerge, and ground/air attack kinematics generated into `crates/player/web/sandworm-motion.js`; the effects the game flies for each weapon; native skill icons traced into vectors; the HUD's numeric font subset; native officer names and descriptions; and unit portraits and technology icons for the side drawers |
| [`arena/`](arena/) | `random-player.py`, `game-ai-player.py`, `bot_round.py` | Two reference bots and their shared pure-stdlib Python 3 JSON-RPC 2.0 client. The random bot buys legal placements; the game AI models the game's computer opponent over expanded pure-JSON `problem` inputs. |
| [`models/`](models/README.md) | `outcome_dataset.py`, `rpc_client.py`, `layout_codec.py`, `mutators.py`, `test_outcome_dataset.py` | offline Combat Outcome dataset construction (`rosters/` + `outcome_<version>/`), `catalog`-driven thematic mutators, `mechcore verify` auditor, and `systemd --user` service wrapper |
| [`check/`](check/) | `check-docs.py`, `check-fixture-readers.py`, `check-scripts.sh` | the repository itself: CI runs all three, with `check-fixture-readers.py` holding that no crate's code reads a fixture |
| this directory | `build_data.py` | the build's typed export, which every script reading the build imports |
| this directory | `record-fights.py` | fight documents recorded with the game, keeping the recordings for a study, usually with instrument channels |

A script under a directory imports `build_data` from here; one whose file name
is not a module name is loaded by path. Scripts that write `config/` stamp the
path they were run from into the file's header, so moving one is regenerating
what it writes.

`player/skill-icons.py` extracts the twenty native deployment symbols' front-facing
high-resolution `*_f` variants from the installed game and traces their alpha contours with Potrace into
`crates/player/web/skill-icons.js`. Original images and intermediate traces
stay under `work/player/skill-icons/`. Its `--check` requires the game and is
a local asset-generation check, not a Linux CI prerequisite.

`player/hud-font.py` subsets Xolonium-Regular to the HUD's numeric glyphs,
retaining its font metadata. It writes `crates/player/web/hud-font.css`.
Its `--check` also needs the installed game and is a local generation check
rather than a CI prerequisite. The HUD's SVG borders and repeating texture
are designed in the player and are not extracted from game artwork.

`player/officers.py` extracts native English officer names and resolved effect
descriptions into `crates/player/web/officers.json`, limited to the officers
named by `config/names.yaml`. Its `--check` requires the local build export.
The player carries only each deployment's held officers into the offline page.

`player/unit-panels.py` reads the native CardData portraits and
TechnologyGroupData icons and descriptions for the player's closed side
drawers. It writes deduplicated WebP thumbnails and text into
`crates/player/web/unit-panels.json`; the page selects only assets its rounds
use. Its `--check` needs the installed game and local build export.

`player/tower-cards.py` reads EnergyTowerSkillData and blueprint icon names from
the local build export and extracts their native sprites from the installed
game into `crates/player/web/tower-cards.json`. Both teams and all rounds share
one embedded copy. Its `--check` requires the installed game and matching export.

`player/arsenal.py` reads CommanderSkillGroupData and EquipmentGroupData for
the adjacent skill and unequipped-inventory strips. It writes native names,
resolved effects and deduplicated WebP icons to `crates/player/web/arsenal.json`.
Its `--check` requires the installed game and matching local build export.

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
