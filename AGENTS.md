# Working Style

This project is in agile development: a refactor replaces old behavior directly
and removes obsolete code and tests with it.

Before changing or creating a file, walk up from its directory and read the
nearest `README.md` (always upper case). Follow what it states, and update it in
the same pull request whenever a change makes it untrue.

Issues are GitHub issues, not files; see [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md)
before opening one.

# Testing

Tests follow a three-layer governance model indexed here and detailed in the
nearest `README.md` for each area:

- **Unit tests (Zero-Pack, in-process)** — verify pure algorithms, schemas,
  codecs, state-machine semantics, and fail-closed validation inside the owning
  crate on minimal in-memory inputs without reading `packs/` or root `tests/`.
  Detailed rules live in [`crates/README.md`](crates/README.md#testing) and
  each crate's `README.md`.
- **Integration tests (Boundary & Pack Conformance)** — verify cross-crate
  pipelines, CLI boundary contracts (`crates/<crate>/tests/`), and
  pack-agnostic conformance checks injected with a target `ModPack` at runtime
  (e.g., `MECHCORE_CONFORMANCE_PACK` on `mechcore-engine`'s `pack_conformance`
  suite) rather than adding new compile-time pack features or on-disk pack
  dependencies. See [`crates/README.md`](crates/README.md#testing).
- **End-to-End fixtures (`tests/`)** — maintain real-game pinned combat
  fixtures for the standalone `mechabellum` pack (no overlay at this stage),
  covering multi-system coupling and bit-exact trajectory parity via
  `mechcore verify`. See [`tests/README.md`](tests/README.md).
- **Test hygiene & admission.** Organize tests by capability/invariant (never
  append chronological `roundN_review_regressions` monoliths), keep test
  functions concise without casual `#[allow(clippy::too_many_lines)]`, move
  non-trivial test modules into sibling `*_tests.rs` or `tests/<topic>.rs`
  files, and pair every new primitive, FSM action, or schema rule with both
  positive and fail-closed in-memory unit tests.
- **Scope local verification to the change; leave full `gate` to CI.** For
  normal feature, fix, or small refactor work, run only targeted checks for the
  touched crates, modules, and fixtures:
  - `cargo fmt --all` and `cargo clippy` on touched packages (use `--workspace`
    when changing shared public APIs).
  - Targeted `cargo test -p <crate> <module_or_test_filter>` (add
    `--features mechabellum-tests` only when the change touches existing
    pack-gated tests).
  - Filtered fixture verification for affected units/mechanics via
    `scripts/check/check-scripts.sh <pathspec>...` (or `mechcore verify <file>`)
    rather than all pinned fixtures.
  Run the full workspace test suite and full `scripts/check/check-scripts.sh`
  locally only for major cross-cutting refactors, release/upgrade alignments,
  or when diagnosing a CI failure.

# Pull Requests & Commits

Format Rust changes with `cargo fmt --all` before pushing.

Master requires the `gate` status (`.github/workflows/gate.yml`) and merges by
rebase: set `gh pr merge <n> --auto --rebase` only after the last push, and
catch branches up with `master` by rebase. While a `refactor` pull request is
open, keep other work local and push/open its PR after the refactor lands,
rebased onto the new `master`.

Follow [Conventional Commits](https://www.conventionalcommits.org/) in English.
Keep each pull request focused around a coherent goal, and separate large
mechanical moves when they would obscure review. Because commits land on
`master` as they are while PR descriptions do not, put the lasting record in
the commit body: before/after numbers, evidence that changed an assumption, and
how the change was verified. Reference issue or PR numbers only for dependencies
(`Closes #n`, `Blocked by #n`), never in tracked files.

Every commit and pull request an agent writes ends with an `Assisted-by`
trailer naming its real model, as the last paragraph with nothing after it:

```text
Assisted-by: GPT-6.3 Astra
Assisted-by: Gemini Neon
```
