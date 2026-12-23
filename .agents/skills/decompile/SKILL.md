---
name: decompile
description: Decompile the installed Mechabellum build locally under work/decomp and diff it against another build. Use when the game updates, when a build's dump or config is missing locally, or when asked what changed between two builds.
---

# Decompile a build

Only a session on the machine that has the game installed can make a new
build. Keep the decompilation and its index local under `work/decomp/<build>/`;
do not upload them to a Git repository. A session without the installed game
can read only the local builds already available to it.

## Make

```bash
python3 mechcore-tools/scripts/decomp/decompile.py
```

- `decompile.py` reads the build number and Unity version from the game's
  `Info.plist`, downloads any missing tool into `work/tools/` (Cpp2IL,
  Il2CppDumper, zword, and AssetRipper, pinned by version and SHA-256), and
  writes `work/decomp/<build>/`: `cpp2il/DiffableCs`, `il2cppdumper/`,
  `zword/`, `zword-manifest.json`, `config-data-container.json`,
  `game-manifest.json`, `index.sqlite` (and imports the arm64 slice into the
  shared `work/decomp/zword-store-0.2.4/`).
  Most of the runtime is AssetRipper loading the game.
- A step whose output exists is skipped. `--force cs,zword,config,...` redoes
  named steps (`dylib`, `cs`, `zword`, `config`, `manifest`, `index`, or `all`);
  `--game PATH` or `MECHABELLUM_APP` points at another install.
- One version is one directory. Steam can ship new files under the same
  `CFBundleShortVersionString` without touching the rules; the script refuses
  a directory whose `game-manifest.json` was made from other files, and
  `--force all` replaces it. The manifest records Steam's `buildid` as the
  directory's provenance.

Do not change the fixed choices the script's docstring lists (x86_64 for
`DiffableCs`, arm64 for `Il2CppDumper` + `zword`, the Cpp2IL processors, the
stripped attribute lines, loading the whole `.app`). They keep two builds'
dumps comparable line by line.

## See what changed

```bash
python3 mechcore-tools/scripts/decomp/decomp-diff.py <old-build> <new-build>            # declarations, GRFight GRCore GRUtility
python3 mechcore-tools/scripts/decomp/decomp-diff.py <old-build> <new-build> --config   # config tables, row by row
```

Rows whose `limitedScene` is only 8 and 9 belong to Interstellar Expedition
(`matchSettings` with `serverSubType` 8 and 9). mechcore does not model that
mode, so leave those rows out of any review.
