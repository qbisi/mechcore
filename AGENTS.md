# Design

The project is in agile development: a refactor does not keep backward
compatibility and does not keep old code around.

# Directory rules

Before changing or creating a file, find the nearest `README.md` walking up
from its directory and read it; only when none exists up to the root is there
no rule. Readmes here are always upper case. They state what the directory
admits, which the files themselves do not show and which often forbids exactly
what an agent would do by default. A readme outranks your own judgment: follow
it, or say why it should change, but do not route around it. A change that
makes the nearest readme untrue updates the readme in the same pull request.

Issues are GitHub issues, not files. [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md)
says what qualifies as one; read it before opening one.

# Building and CI

Use stable Rust. The root workspace builds `mechcore` on every platform;
live-game alignment (`mechcore-tools` and `mechcore-adapter`) lives in the
independent `mechcore-tools/` workspace on macOS and builds both artifacts
together (`cargo build --manifest-path mechcore-tools/Cargo.toml --release`).
`mechcore-tools` searches beside its executable first, then `../lib`, for
`libmechcore_adapter.dylib`. Code that only holds on macOS goes behind
`cfg(target_os = "macos")`. What each CI job checks is in the comments of
`.github/workflows/ci.yml`.

Run `cargo fmt --all` before committing (plus
`cargo fmt --manifest-path mechcore-tools/Cargo.toml --all` and
`cargo fmt --manifest-path apps/mechbench/Cargo.toml --all` when touching those
workspaces); CI checks formatting.

Master requires the `gate` status, which `.github/workflows/gate.yml` posts
when every check is green. Pull requests merge by rebase, the only method
allowed: `gh pr merge <n> --auto --rebase`, set only after the last push. A
pull request's commits land on master as they are and its description lands
nowhere, so tidy the commits before opening the pull request, and catch a
branch up with master by rebase, not by merging master into it.

While a `refactor` pull request is open, other work waits for it: commit on
the branch locally, and push and open the pull request only after the
refactor has merged or closed, rebased onto the master that follows. A
refactor moves code that every open branch touches, and rebasing onto it
once is cheaper than every branch racing it.

# Research

Research runs one question at a time, on a branch of this repository. These
rules hold whoever does it:

- **One game, shared by turns.** `mechcore-tools capture`,
  `mechcore-tools fixtures run` and `mechcore-tools game watch`
  share the running game, or start
  one, and each recording waits its turn in the game's line beside every other
  session's. Start it directly, without asking another session first:
  `mechcore-tools/docs/adapter.md` says how turns and levels are decided, and
  `mechcore-tools game status` shows the line. A level is never raised to go
  first; a batch that may give way asks for level 0. CI verifies every fight
  document under `tests/`, and `tests/README.md` says where one lives: one home
  by where it came from, cited by every other topic it bears on.
- **A pinned hash comes from a recording made where the game runs**, never
  from the simulator. A pin that moves is a finding to explain, not a number
  to edit. The repository keeps what reproduces a recording, the fixtures and
  scripts under `tests/<topic>/` and the hashes they pin, never the recording.
- **The hash is the scorer, and its rules admit what it reads.** What the
  MCFR content hash reads is listed in `crates/mcfr/hashed-content.txt` and
  admitted by `docs/spec/mcfr/mcfr.md`'s rules. A pull request that changes
  that file says which admission condition each changed line meets.
- **Preserve live-game behavior equivalence.** The simulator must match the
  pinned build's observable mechanics, execution ordering, and fixed-point
  semantics, refusing unsupported variants by name rather than approximating
  them. Avoid duplicating one combat rule across divergent code paths: shared
  behavior should flow through a single neutral engine primitive, interface,
  or trigger/effect mechanism rather than ad-hoc per-entity special cases.
  Internal Rust modules, traits, and types do not need 1:1 Unity/C# class or
  method names; they are judged by behavioral equivalence, clean
  composability, and faithful refusal boundaries.
- **What counts as evidence** for a mechanism or a number is
  `docs/README.md`'s to say, what shows a recording sees a mechanism is
  `tests/README.md`'s, and a rule lands in `docs/rules/` as `docs/README.md`
  says.

The evidence lives outside this repository's history. Decompilation and its
`index.sqlite` are generated locally under `work/decomp/<build>/` by
`mct decomp run` on the machine with the game. These artifacts
stay local and are not uploaded to a Git repository.
Collected match documents are in the public `mechcore-replay`, under
`matches/<version>/`, fetched at master to `work/replay/` by
`mct corpus replay sync`. Native GRBR files are local research inputs;
the earlier public native archive remains in Git history. Recordings exist
only on the machine that made them.

**The game version is written only in `GAME_VERSION`**, one line, the game's
own `Application.version`. The server matches games and spectators by it, so
one version is one rule set; a Steam update that keeps the version (a new
buildid) is not a new version. Crates embed it, `mechcore-tools/python/mct/build_data.py` reads
it, and the corpus and decompilation directories are named by it;
tests and docs never write a version of their own. Changing version is
changing this line on a branch and moving the decompilation, the single active
build extraction (`packs/mechabellum/`, recording any renamed slugs in `packs/mechabellum/compat/aliases.json`
and removed reinforcement cards in `packs/mechabellum/compat/retired.json`), the recordings and
pins in `tests/`, and the corpus to it, then merging when all is green. `mct decomp rules-anchors --since <old>` lists the rules whose
anchors moved, each reread on the new version (see `docs/README.md`).

For a new version, the session with the game runs `mct decomp run` (via
`uv run --project mechcore-tools mct ...`),
which reads the build from the installed game and fetches its pinned tools
into `work/tools/`.
`mct decomp diff <old> <new>` compares two builds, and `--config`
their tables. To inspect or diff a method's C, `mct decomp zword decompile Class.Method`
(or `mct decomp query c Class.Method --since <old>`)
decompiles the arm64 slice with lazy IL2CPP struct typing and `dump.cs` interface
slot annotations; `mct decomp run` (or `mct decomp zword prepare`) prepares the zword store
once per build on the machine with the game.

To ask what a recording holds (events in a window, a unit's state at a tick,
kills by formation, how far units moved, where two recordings part), use
`mechcore query <recording> --sql …` or `--sql-file`, not a program that reads
its Parquet members. `--schema` lists the tables, their keys and the named
queries the binary carries, which are worked examples; `docs/spec/mechcore/cli.md`
holds the contract. `diff` stays the tool for whether and where two
recordings first differ.

# Commits

Follow [Conventional Commits](https://www.conventionalcommits.org/), in
English. A pull request's commits are what lands, each in the same form; its
title and body describe it for review and land nowhere, so what the history
must keep is in the commits. One pull request is one purpose: split by what
caused a change, not by layer or by what happened to be found together, and
land a mechanical move on its own.

The body says what the diff cannot: before and after, with numbers; what
disproved the old belief and what evidence did; which numbers were read from
the game and which were measured; what was verified and how, and what was
not. Every sentence will later be quoted as fact.

Corpus measurements are explicit research runs, not an automatic master CI job.
A body builds no master baseline locally. What only the machine with the game
has, its recordings, is still verified there.

Write an issue or pull request number only for a dependency: `Closes #n`,
`Blocked by #n`, or a decision that moves another item. A tracked file never
carries an issue number.

Every commit and pull request an agent writes ends with a `Co-Authored-By`
trailer naming its real model, as the last paragraph with nothing after it:

```text
Co-Authored-By: GPT-6 <noreply@openai.com>
Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>
```
