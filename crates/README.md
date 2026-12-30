# Crates

The root Rust workspace. Each crate says what it does in its crate-level
comment; `mechcore` is the simulator and offline toolkit binary that every
other crate is reached through.

| Crate | What it is |
| --- | --- |
| [`document/`](document/) | document formats (layout, fight, state, action, match), content identification, compiled build catalog (`CompiledCatalog`), and non-combat deterministic rules (shop pricing, board geometry, deployment transitions, deals, and settlement projection) |
| [`engine/`](engine/README.md) | stateless Rust facade for external hosts and the CLI: catalog, document helpers, non-combat rules re-exports, cancellable battle simulation and MCFR recording/comparison orchestration, cross-round match orchestration (`advance`, `MatchGame`), and optional HTML-free playback `Timeline` (`timeline` feature) |
| [`frame/`](frame/README.md) | zero-internal-dependency leaf crate defining the canonical per-tick combat frame (`TickFrame`, `WorldSnapshot`, `TransitionEvents`, `Identities`, `Settlement`, `UnitNumbering`), evolvable single-tick `annotations::TickAnnotations`, settlement evidence, and `FrameSink` / `AnnotatedFrameSink` streaming contracts |
| [`mcfr/`](mcfr/) | the MCFR world-recording codec: canonicalization, BLAKE3 content hashing, Parquet archive I/O (`archive` feature), `HashSink` / `MemorySink` / `McfrWriter`, and recording-to-`Fight` outcome extraction |
| [`mechcore/`](mechcore/) | the simulator and offline CLI (routes combat execution through `mechcore-engine`) |
| [`modpack/`](modpack/) | runtime `ModPack` v2 loader (directory, JSON, and `.mpack` archives), `PackProfile` resolution, RFC 7396 overlay merge, thin `assets/` container, rule/skill/behavior schemas, compile-time typed behavior template expansion, and Q32.32 fixed-point math |
| [`simulation/`](simulation/) | pure single-round combat kernel: simulates a `&Layout` into a `mechcore-frame::FrameSink` / `AnnotatedFrameSink` or streaming observation with uniform cooperative cancellation and zero dependency on `mechcore-mcfr` |

Crate code, comments, diagnostics and tests describe the contracts they own.
Keep references to consuming projects and their maintenance commands outside
these crates and the core specifications.

## Testing

Rust tests across the workspace split into two distinct layers (with real-game
end-to-end fixtures living in root [`tests/README.md`](../tests/README.md)):

- **Unit tests (Zero-Pack, in-process)**: Own pure algorithms, schema/codec
  roundtrips, state-machine semantics, invariants, and fail-closed validation.
  Build minimal in-memory specs through `mechcore_modpack::testing` builders
  or small inline fixtures instead of cloning a full pack and patching large
  inline JSON blocks. Do not add unit-test dependencies on on-disk packs under
  `packs/`.
- **Integration tests (`crates/<crate>/tests/*.rs`)**: Exercise public crate
  boundaries only—cross-crate pipelines (`modpack -> document -> simulation ->
  mcfr -> engine`), CLI/RPC contracts, and pack-agnostic conformance checks.
  Prefer passing a target `ModPack` at runtime over introducing new
  compile-time pack feature gates.
- **File layout & anti-bloat discipline**:
  - Move inline `#[cfg(test)]` blocks exceeding ~200 lines out of production
    source files into sibling `*_tests.rs` or `tests/<topic>.rs` modules.
  - Organize tests by **capability or invariant** (one focused test per
    invariant or transition path, and data-driven tables for invalid-input
    matrices). Never accumulate chronological `roundN_review_regressions`
    monoliths; merge new regression assertions into the owning topic test and
    remove superseded cases during refactors.
  - Keep test functions concise; avoid bypassing `clippy::too_many_lines` on
    multi-scenario test functions.
- **Focused feature gates**: Keep `#[cfg(feature = "...")]` strictly on tests
  that require an optional crate capability (`archive`, `timeline`, `convert`,
  etc.) so default `cargo test` exercises all core logic.
- **Fast, isolated setups**: Share read-only catalog/pack/recording fixtures
  through `OnceLock`, inject small thresholds under `#[cfg(test)]` to reach
  batch/window boundaries quickly, and allocate scratch directories with
  `tempfile::tempdir()`.
- **Catalog-derived and structural assertions**: Derive expected limits, IDs,
  or base values from the loaded catalog or baseline fixture (for example
  `catalog.research_limit(unit)` or `base.catalog.units[...]` instead of magic
  literals), and match structured error kinds or key tokens rather than full
  prose sentences.
- **Admission**: Every new engine primitive, FSM action/guard/overlay, or
  schema rule lands with both positive and fail-closed in-memory unit tests in
  the owning crate, and every new test target must be wired into CI.

### What a test reads

A test reads nothing under the repository's root `tests/`. A fixture there is
the game's evidence, recorded again whenever the rules or the version move,
and `verify` checks every one in CI; a test that read one would fail for a
re-recording rather than for the code it tests, and check again what that
verify already checks. A test that needs a fight writes one, from a layout
in its own crate's `tests/fixtures/` or one it states itself, and a test
that needs a fixture's fact states it as the fixture's assert
([fight.md](../docs/spec/document/fight.md#录制断言asserts)).

A comment may cite a fixture as the evidence for what the code does; that
cites it and reads nothing. A crate's own test data under `crates/<crate>/tests/`
is the crate's. `scripts/check/check-fixture-readers.py` holds the rule.
