# mechcore-document

Core document formats, runtime `ModPack` loader, static layout compiler, and
non-combat deterministic rules for `mechcore`.

This crate owns

- runtime `ModPack` loading (directory and optional `.mpack` ZIP archive
  behind the `archive-memory` / `archive` Cargo features), declarative
  `PackProfile` resolution (`pack_profile`), RFC 7396 overlay
  merging (including the thin `assets/` file/i18n/visuals container with
  source-pack path rebasing and uniform directory/archive byte reading),
  compile-time typed combat behavior templates and canonical `CompiledBehavior`
  IR expansion (`behaviors`), `blake3` catalog
  fingerprinting, and compiled catalog schemas
  (`pack`, `pack_archive`, `pack_profile`, `assets`, `behaviors`, `skills`,
  `pack_rules`, `compiled_catalog`, `catalog`),
- the five document formats—`layout`, `fight`, `state`, `action`, and
  `match`—with canonical serialization, structural diffing, and static
  cross-version migration (`layout`, `fight`, `state`, `match`, `diff`,
  `migrate`),
- non-combat deterministic rules: Q32.32 fixed-point math, PRNG streams,
  deployment geometry and landing, economy and shop pricing, experience tables,
  reinforcement dealing, single-step deployment transitions, and settlement
  projection (`fixed`, `random`, `territory`, `economy`, `experience`,
  `reinforcement`, `rules`, `transition`, `compile`, `project`), and
- optional external replay import/export behind the non-default `convert`
  Cargo feature (consumers of document types alone need no XML dependency).

[pack.md](../../docs/spec/modpack/pack.md),
[skills.md](../../docs/spec/modpack/skills.md),
[unit.md](../../docs/spec/modpack/unit.md),
[fsm.md](../../docs/spec/modpack/fsm.md),
[layout.md](../../docs/spec/document/layout.md),
[fight.md](../../docs/spec/document/fight.md),
[state.md](../../docs/spec/document/state.md),
[action.md](../../docs/spec/document/action.md),
[match.md](../../docs/spec/document/match.md), and
[migrate.md](../../docs/spec/mechcore/migrate.md) hold the format and rule
contracts.

## Boundaries

- **No embedded game packs or hardcoded version pins**: static rules data is
  always injected at runtime via `ModPack` (`packs/<id>/rules/` and optional
  `compat/`), never baked in with `include_str!` or pinned to a specific
  commercial game build.
- **No combat simulation or I/O services**: this crate executes no tick-by-tick
  battle loop, reads no repository `tests/` fixtures, and carries no CLI,
  database, or reverse-engineering dependencies.
- **Fail-closed validation**: unknown fields, unrecognized entity slugs, and
  mismatched pack versions are rejected explicitly rather than approximated.
