# Local game decompilation

Run these commands from the repository root with Python 3. The scripts use
the standard library. Keep dumps, indexes, exported data and cached C local
under `work/`. Never upload them to Git.

## Choose a query

`query.py` reads the build named by [GAME_VERSION](../../../GAME_VERSION).
Use `--build BUILD` or `--json` before the subcommand. Each script and
subcommand documents its options with `--help`.

```sh
d=mechcore-tools/scripts/decomp
python3 "$d/query.py" --json symbols BuffItemController --assembly GRFight
python3 "$d/query.py" cs BuffItemController
python3 "$d/query.py" calls BuffItemController.Add --direction both
python3 "$d/query.py" calls BuffItemController.Add --native --direction both
python3 "$d/query.py" c FogSandController.PerformItemEffect
python3 "$d/query.py" data buffDatas --id 4007 --describe
```

- `symbols`, `cs` and default `calls` use `index.sqlite` and
  `il2cppdumper/dump.cs`. The index parses types, arm64 field offsets,
  properties and method signatures from `dump.cs`, and resolves direct arm64
  `BL`/`B` call edges (including tail calls) against `script.json` method
  addresses so overloads stay distinct. [fight-structure.py](fight-structure.py)
  summarizes `GameRiver.Fight` systems and call edges from this index.
- `calls --native` queries full arm64 cross-references via [zword.py](zword.py)
  (including data references and indirect/vtable sites). Use [zword.py](zword.py)
  directly for `callers`, `callees` or batch `decompile`. For each requested
  method the wrapper loads the required types, applies its C signature,
  annotates interface dispatches from slot metadata and caches the C output.
- `data` uses [build_data.py](../build_data.py) to inspect exported tables.
  Rows whose `limitedScene` contains only 8 and 9 belong to Interstellar
  Expedition, outside mechcore's modeled mode.

## Prepare the installed game

```sh
python3 mechcore-tools/scripts/decomp/decompile.py
```

[decompile.py](decompile.py) reads the installed macOS game's version and
Unity version from its Info.plist. Select another installation with
`--game PATH` or `MECHABELLUM_APP`. Check the installed version before
preparing historical data. The script and [zword.py](zword.py) fetch pinned
tools into `work/tools/` and verify their SHA-256 hashes.

When Il2CppDumper needs to run, the wrapper fetches a pinned macOS arm64
.NET 8 runtime into `work/tools/` and launches its private `dotnet` by path
with `DOTNET_ROLL_FORWARD=Major`. No system runtime or SDK is required.
Querying a prepared build skips this download.

### Outputs and comparison invariants

Paths below are relative to `work/decomp/<build>/` unless stated otherwise.
Keep the slice, processor and filtering choices fixed across builds.

| Step | Inputs and outputs |
| --- | --- |
| `dylib` | Extract the arm64 slice of the universal `GameAssembly.dylib` to `work/inputs/<build>/GameAssembly-arm64.dylib`. |
| `zword` | Il2CppDumper reads arm64 and game metadata. `il2cppdumper/script.json` supplies symbols and signatures, `il2cpp.h` supplies structures and `dump.cs` supplies declarations, arm64 field offsets and interface slots. `zword` imports the slice and symbols into the shared store and builds `zword/meta.sqlite`. |
| `config` | AssetRipper loads the entire app so it can locate GameAssembly and recover MonoBehaviour fields. This can take several minutes. It writes `config-data-container.json` and `<file>/<Class>.json`. |
| `manifest` | `game-manifest.json` records input hashes, Steam build ID when available, tools and exports. |
| `index` | `index.sqlite` indexes `il2cppdumper/dump.cs` in `sources` and `symbols` (with arm64 addresses) and scans arm64 `BL`/`B` targets into `calls`. |

For arm64 alone, run `python3 mechcore-tools/scripts/decomp/zword.py prepare`
with the matching game and build. The wrapper creates `zword/il2cpp_zword.h`,
`zword/meta.sqlite` and `zword/symbols.nm`. It imports the slice and symbols
into the shared versioned store under `work/decomp/zword-store-*/`.
`zword-manifest.json` links the build to its binary ID and slice hash.
On-demand C output lives in `zword/c/`.

### Rebuild only what changed

The full script skips completed steps. Pass a comma-separated list such as
`--force zword,index` to redo selected steps. If the zword manifest survived
a missing metadata database or store, use `--force zword` to prepare again.
This clears cached C and applied type tracking for the build.

Steam can replace files without changing the game version. If installed
hashes differ from the manifest, the script refuses partial reuse. Compare
the recorded and installed Steam build IDs before using `--force all` to
regenerate the outputs in the same version directory.

## Compare local builds

Replace OLD and NEW with local build directory names.

```sh
d=mechcore-tools/scripts/decomp
python3 "$d/decomp-diff.py" OLD NEW
python3 "$d/decomp-diff.py" OLD NEW --config
python3 "$d/query.py" --build NEW c FogSandController.PerformItemEffect --since OLD
python3 "$d/rules-anchors.py" --since OLD
python3 "$d/adapter-check.py" --build NEW
```

[adapter-check.py](adapter-check.py) scans `mechcore-tools/crates/adapter/src/`
against `work/decomp/<build>/il2cppdumper/dump.cs` to verify literal IL2CPP
class, field, method, and `Dictionary`/`SyncDictionary` container lookups
before launching the game.

[decomp-diff.py](decomp-diff.py) compares `il2cppdumper/dump.cs` declarations
per assembly and type in GRFight, GRCore and GRUtility (dropping attributes,
per-build RVAs and `TypeDefIndex` comments while keeping arm64 field offsets).
With `--config` it compares tables, rows by ID and changed fields. Use
`query.py c` for normalized arm64 C differences.
[rules-anchors.py](rules-anchors.py) checks references in
[the rules](../../../docs/rules/) against `il2cppdumper/dump.cs` and compares
method bodies across builds with normalized arm64 instruction streams from
`zword/meta.sqlite`.
