# Crates

The root Rust workspace. Each crate says what it does in its crate-level
comment; `mechcore` is the simulator and offline toolkit binary that every
other crate is reached through.

| Crate | What it is |
| --- | --- |
| [`document/`](document/) | document formats (layout, fight, state, action, match), content identification, compiled build catalog (`CompiledCatalog`), and non-combat deterministic rules (shop pricing, board geometry, deployment transitions, deals, and settlement projection) |
| [`engine/`](engine/README.md) | stateless Rust facade for external hosts and the CLI: catalog, document helpers, non-combat rules re-exports, cancellable battle simulation, cross-round match orchestration (`advance`, `MatchGame`), and optional HTML-free playback `Timeline` (`timeline` feature) |
| [`mcfr/`](mcfr/) | the MCFR recording data model, canonicalization, hashing, Parquet archive I/O (`archive` feature), streaming settlement evidence, and recording-to-`Fight` outcome extraction |
| [`mechcore/`](mechcore/) | the simulator and offline CLI (routes combat execution through `mechcore-engine`) |
| [`modpack/`](modpack/) | runtime `ModPack` v2 loader (directory, JSON, and `.mpack` archives), `PackProfile` resolution, RFC 7396 overlay merge, thin `assets/` container, rule/skill/behavior schemas, compile-time typed behavior template expansion, and Q32.32 fixed-point math |
| [`simulation/`](simulation/) | pure single-round combat kernel: simulates a `&Layout` into a recording, streaming observation, or recording comparison with uniform cooperative cancellation |

Crate code, comments, diagnostics and tests describe the contracts they own.
Keep references to consuming projects and their maintenance commands outside
these crates and the core specifications.

## Testing

- **Focused feature gates**: Keep `#[cfg(feature = "...")]` on the specific
  tests that require that feature so default `cargo test` exercises all pure
  logic (math, codecs, formatting, hashing, spatial search).
- **Fast, isolated setups**: Share read-only pack/catalog/recording fixtures
  through `OnceLock`, inject small thresholds under `#[cfg(test)]` to reach
  batch/window boundaries quickly, and allocate scratch directories with
  `tempfile::tempdir()`.
- **Catalog-derived and structural assertions**: Derive expected limits, IDs,
  or base values from the loaded catalog or baseline fixture (for example
  `catalog.research_limit(unit)` or `base.catalog.units[...]` instead of magic
  literals), and match structured error kinds or key tokens rather than full
  prose sentences.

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
