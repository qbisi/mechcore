# Working Style

This project is in agile development: a refactor replaces old behavior directly
and removes obsolete code and tests with it.

Before changing or creating a file, walk up from its directory and read the
nearest `README.md` (always upper case). Follow what it states, and update it in
the same pull request whenever a change makes it untrue.

Issues are GitHub issues, not files; see [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md)
before opening one.

# Testing

- **Test at the owning layer.** Put rule, codec, simulation, and projection
  tests in-process inside the crate that owns them; keep CLI and integration
  tests focused on boundary contracts (arguments, exit codes, envelopes,
  streaming wiring).
- **Keep tests fast, isolated, and meaningful.** Run pack-independent logic on
  inline synthetic inputs under default features; for pack-driven tests, share
  read-only fixtures via `OnceLock`, assert concrete outcomes or catalog-derived
  invariants (e.g. check lateral RVO deflection against an open-field baseline),
  allocate scratch paths with `tempfile`, and wire every test target into CI.
- **Scope local verification to the change; leave full `gate` to CI.** For
  normal feature, fix, or small refactor work, run only targeted checks for the
  touched crates, modules, and fixtures:
  - `cargo fmt --all` and `cargo clippy` on touched packages (use `--workspace`
    when changing shared public APIs).
  - Targeted `cargo test -p <crate> <module_or_test_filter>` (add
    `--features mechabellum-tests` only when the change touches pack-driven
    tests).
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
