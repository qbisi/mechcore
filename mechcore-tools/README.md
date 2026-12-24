# mechcore-tools

Game-alignment workspace for Mechabellum: live-game driving through the
in-process macOS Adapter, local decompilation, catalog extraction, player asset
extraction, replay corpus tooling, and task-oriented skills.

This workspace is independent from the root `mechcore` workspace and is not
packaged by Nix.

See the [CLI contract](docs/cli.md), [game session lifecycle](docs/session.md)
and [Adapter protocol](docs/adapter.md).

## Build

```sh
cargo build --manifest-path mechcore-tools/Cargo.toml --release
```

The workspace defaults to building both `mechcore-tools` and `mechcore-adapter`
together into `mechcore-tools/target/release/`:

- `mechcore-tools`: live-game CLI and fixture coordinator. Simulation runs in
  separate `mechcore` workers; `mechcore-tools` searches beside its executable
  first, then `../lib`, for `libmechcore_adapter.dylib`
- `libmechcore_adapter.dylib`: in-process `cdylib` loaded into `Mechabellum.app`

## Crates

| Crate | What it is |
| --- | --- |
| [`crates/adapter/`](crates/adapter/) | in-process macOS `cdylib` injected into the game |
| [`crates/protocol/`](crates/protocol/) | wire messages and sidecar `<stem>.probes/` Parquet schemas, writer, and reader |
| [`crates/mechcore-tools/`](crates/mechcore-tools/) | live-game CLI (`game`, `capture`, `probe`, `fixtures`) |

## Python package (`mct`)

[`pyproject.toml`](pyproject.toml) exposes the `mct` CLI backed by
[`python/mct/`](python/mct/) (`uv run --project mechcore-tools mct --help`, or
`PYTHONPATH=mechcore-tools/python python3 -m mct.cli --help`). Data-root
discovery resolves `--data-root`, `MECHCORE_DATA_ROOT`, or `GAME_VERSION`
walk-up so tools work identically inside the monorepo or standalone.

| Command group | Module | What it works on |
| --- | --- | --- |
| `mct decomp` | `python/mct/decomp/` | local build decompilation under `work/decomp/<build>/`: preparing from the installed game, diffing builds, querying `index.sqlite`/tables, checking `docs/rules/` anchors, verifying Adapter IL2CPP lookups, and decompiling arm64 C |
| `mct pack` | `python/mct/pack/` | assembling `packs/mechabellum/` shards, regenerating `docs/rules/` and `docs/terminology/` name tables, and extracting offline player HUD/font/model/animation/icon assets |
| `mct corpus` | `python/mct/corpus/` | syncing, collecting, downloading, verifying, replay-comparing, and analyzing matches against `qbisi/mechcore-replay` |
| `mct probe` | `python/mct/probe/` | querying pure MCFR recordings joined with sidecar `<stem>.probes/` diagnostic probe directories |
| `mct check` | `python/mct/check/` | validating CLI subcommands and relative links cited across `skills/*/SKILL.md` |

## Skills

| Skill | Scope |
| --- | --- |
| [`skills/decomp/SKILL.md`](skills/decomp/SKILL.md) | preparing, querying, and comparing local game builds |
| [`skills/capture-and-align/SKILL.md`](skills/capture-and-align/SKILL.md) | live-game capture and tracked fixture alignment |
| [`skills/pack-build/SKILL.md`](skills/pack-build/SKILL.md) | assembling catalogs, rule name tables, and player assets |
| [`skills/corpus/SKILL.md`](skills/corpus/SKILL.md) | replay corpus sync, collection, tournaments, and verification |
| [`skills/upgrade-version/SKILL.md`](skills/upgrade-version/SKILL.md) | end-to-end game version upgrade orchestration |

## Research & Alignment Rules

Live-game alignment research runs one question at a time on a branch. These
rules hold whoever does it:

- **One game, shared by turns.** `mechcore-tools capture`,
  `mechcore-tools fixtures run` and `mechcore-tools game watch` share the
  running game, or start one, and each recording waits its turn in the game's
  line beside every other session's. Start it directly, without asking another
  session first: [`docs/adapter.md`](docs/adapter.md) says how turns and levels
  are decided, and `mechcore-tools game status` shows the line. A level is never
  raised to go first; a batch that may give way asks for level 0. CI verifies
  every fight document under `tests/`, and `tests/README.md` says where one
  lives: one home by where it came from, cited by every other topic it bears on.
- **A pinned hash comes from a recording made where the game runs**, never
  from the simulator. A pin that moves is a finding to explain, not a number
  to edit. The repository keeps what reproduces a recording, the fixtures and
  scripts under `tests/<topic>/` and the hashes they pin, never the recording.
- **Preserve live-game behavior equivalence.** The simulator must match the
  pinned build's observable mechanics, execution ordering, and fixed-point
  semantics, refusing unsupported variants by name rather than approximating
  them. Internal Rust modules, traits, and types do not need 1:1 Unity/C# class
  or method names; they are judged by behavioral equivalence, clean
  composability, and faithful refusal boundaries.
- **What counts as evidence** for a mechanism or a number is
  `docs/README.md`'s to say, what shows a recording sees a mechanism is
  `tests/README.md`'s, and a rule lands in `docs/rules/` as `docs/README.md`
  says. Corpus measurements are explicit research runs, not an automatic master
  CI job; a commit body builds no master baseline locally, and what only the
  machine with the game has (its recordings) is still verified there.

### Local Artifacts, Decompilation & `GAME_VERSION`

Research evidence lives outside Git history:

- Local decompilation and its `index.sqlite` are generated under
  `work/decomp/<build>/` by `mct decomp run` on the machine with the game.
  These artifacts stay local and are never uploaded to a Git repository.
- Collected match documents live in public `mechcore-replay`, under
  `matches/<version>/`, fetched at master to `work/replay/` by
  `mct corpus replay sync`. Native GRBR files are local research inputs;
  recordings exist only on the machine that made them.

**The game version is written only in `GAME_VERSION`**, one line, the game's
own `Application.version`. The server matches games and spectators by it, so
one version is one rule set; a Steam update that keeps the version (a new
buildid) is not a new version. `packs/mechabellum/` and
`mechcore-tools/python/mct/build_data.py` read it, and the corpus and
decompilation directories are named by it; core crates, tests, and docs never
write a version of their own. Changing version means updating `GAME_VERSION` on
a branch and moving the decompilation, the single active build extraction
(`packs/mechabellum/`, recording renamed slugs in
`packs/mechabellum/compat/aliases.json` and removed reinforcement cards in
`packs/mechabellum/compat/retired.json`), the recordings and pins in `tests/`,
and the corpus to it, then merging when all is green.
`mct decomp rules-anchors --since <old>` lists the rules whose anchors moved,
each reread on the new version.

For a new version, the session with the game runs `mct decomp run` (via
`uv run --project mechcore-tools mct ...`), which reads the build from the
installed game and fetches its pinned tools into `work/tools/`.
`mct decomp diff <old> <new>` compares two builds, and `--config` their tables.
To inspect or diff a method's C, `mct decomp zword decompile Class.Method` (or
`mct decomp query c Class.Method --since <old>`) decompiles the arm64 slice
with lazy IL2CPP struct typing and `dump.cs` interface slot annotations;
`mct decomp run` (or `mct decomp zword prepare`) prepares the zword store once
per build on the machine with the game.
