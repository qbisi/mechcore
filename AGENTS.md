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
the interactive workbench lives in the independent `apps/mechbench/` workspace.
Code that only holds on macOS goes behind `cfg(target_os = "macos")`. What
each CI job checks is in the comments of `.github/workflows/ci.yml`.

Run `cargo fmt --all` before committing (plus
`cargo fmt --manifest-path apps/mechbench/Cargo.toml --all` and
`cargo fmt --manifest-path mechcore-tools/Cargo.toml --all` when touching those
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

# Core Engine & Verification

- **Runtime `ModPack` data injection.** Core crates (`mechcore-document`,
  `mechcore-mcfr`, `mechcore-simulation`, `mechcore-engine`, `mechcore`) and
  `apps/mechbench` must not embed commercial game data or repository version
  pins. All rule data is loaded explicitly at runtime from a `ModPack`
  (`packs/<id>/` and optional overlays, see [`docs/spec/document/pack.md`](docs/spec/document/pack.md)).
- **Neutral primitives and fail-closed boundaries.** Preserve deterministic
  execution ordering and Q32.32 fixed-point semantics, refusing unsupported
  variants by name rather than approximating them. Shared behavior should flow
  through neutral engine primitives, interfaces, or trigger/effect mechanisms
  rather than ad-hoc per-entity special cases.
- **The hash is the scorer, and its rules admit what it reads.** What the
  MCFR content hash reads is listed in `crates/mcfr/hashed-content.txt` and
  admitted by `docs/spec/mcfr/mcfr.md`'s rules. A pull request that changes
  that file says which admission condition each changed line meets.
- **Inspecting recordings.** To ask what a recording holds (events in a window,
  a unit's state at a tick, kills by formation, how far units moved, where two
  recordings part), use `mechcore query <recording> --sql …` or `--sql-file`,
  not a program that reads its Parquet members. `--schema` lists the tables,
  their keys and the named queries the binary carries;
  `docs/spec/mechcore/cli.md` holds the contract. `diff` stays the tool for
  whether and where two recordings first differ.
- **Game-specific alignment.** While this monorepo also houses commercial-game
  alignment tooling, live-game capture, decompilation, version pinning, and
  corpus rules live in `mechcore-tools/README.md`.

# Commits

Follow [Conventional Commits](https://www.conventionalcommits.org/), in
English. A pull request's commits are what lands, each in the same form; its
title and body describe it for review and land nowhere, so what the history
must keep is in the commits. One pull request is one purpose: split by what
caused a change, not by layer or by what happened to be found together, and
land a mechanical move on its own.

The body says what the diff cannot: before and after, with numbers; what
disproved the old belief and what evidence did; which numbers were measured;
what was verified and how, and what was not. Every sentence will later be
quoted as fact.

Write an issue or pull request number only for a dependency: `Closes #n`,
`Blocked by #n`, or a decision that moves another item. A tracked file never
carries an issue number.

Every commit and pull request an agent writes ends with a `Co-Authored-By`
trailer naming its real model, as the last paragraph with nothing after it:

```text
Co-Authored-By: GPT-6 <noreply@openai.com>
Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>
```
