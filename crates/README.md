# Crates

The workspace has seven crates with strict one-way boundaries. Static rules
compile once into shared `Arc<mechcore_modpack::CompiledRules>`; `document`
owns structural schemas, codecs, and static `Layout`/`Fight` compilation;
standard match policy lives in the isolated `engine::mode` module (ready for
future extraction into `mechcore-mode`).

## Dependency direction

Each row lists the allowed direct workspace dependencies for production code.
An arrow from a consumer to a dependency must never require a callback into
that consumer to load a standalone layout.

| Crate | Direct dependencies | Responsibility |
| --- | --- | --- |
| [modpack](modpack/README.md) | none | Load, merge, validate and fingerprint packs. Own the canonical rule tree, static compilation, behavior compiler and shared game math. |
| [document](document/README.md) | modpack | Define Layout, Fight, State, Action and Match. Own codecs, structural checks, static reference resolution, canonical spelling, structural diffs and Layout validation. |
| [frame](frame/README.md) | none | Define per-tick frames, identities, annotations, settlement evidence and sink contracts. |
| [simulation](simulation/README.md) | modpack, document, frame | Compile combat tables and execute a single Layout. Own live behavior instances, combat timing, cancellation and frame production. |
| [mcfr](mcfr/README.md) | modpack, document, frame | Encode, hash, read and validate recordings. Extract fight outcomes from combat evidence. |
| [engine](engine/README.md) | modpack, document, frame, simulation, mcfr | Bind rules and match policy, coordinate deployment, battle, settlement, verification, recording and timeline playback. Provide the public Rust facade. |
| [mechcore](mechcore/README.md) | engine, modpack, document, mcfr | Handle CLI and RPC transport, file selection, pack management, SQL queries and arena processes. Route gameplay through the engine. |

### Static rules and battle inputs

- `ModPack` owns resources and provenance. `PackRules` is the canonical
  serializable rule tree. `CompiledRules` owns reusable immutable indices,
  physical maps, entity facts, skill tables and typed behavior programs.
  Compile a rule set once and share it across consumers. Keep the rules RPC
  and pack fingerprint independent of caches and interpreter objects.
- A physical map defines geometry and slots. A Layout binds seats and teams.
  Scenario selection, starting resources and maximum rounds belong to match
  policy. Explicit Layout compilation must work without choosing a mode.
- `document` checks what a Layout describes and builds its validated placement
  plan. `simulation` installs that plan and runs the battle. A combat-only
  consumer needs neither the match controller nor an interpreter.
- Shared deterministic algorithms have one implementation. For example,
  static tactical geometry and timing live with the rules, document adapters
  expand recorded positions, and simulation schedules the live effects.

### Match policy and orchestration

For this refactor, keep the standard Rust policy in an isolated
`engine::mode` module. The module may use `modpack`, `document` and its own
helpers. It must be possible to extract it later without a dependency on
engine sessions, simulation, recordings or transport. The future
`mechcore-mode` crate will own mode script compilation and execution.
No new workspace member or interpreter is required for this split.

- The policy owns initial offers, dealing, legal actions, pricing, placement
  decisions, transitions, State-to-Layout projection and applying an outcome
  to the match. It accepts explicit inputs and returns values to the engine.
- The engine selects a policy, supplies context for mode-dependent document
  operations, runs combat when requested and passes the outcome back. CLI,
  RPC, verification and playback share these entry points.
- Document codecs can represent a pool delta. Expanding it from a seed,
  deriving a missing shop allowance or validating a sequence of purchases
  requires policy. Keep those operations outside deserialization. Preserve
  the distinction between omitted values and explicit empty or zero values.
- Native Linux builds, including static musl, are supported. The target
  conversion surface covers native documents and MCFR. Keep in-memory pack
  loading independent of filesystem bundling.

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
  that require an optional crate capability (`archive`, `timeline`, `parallel`,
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
