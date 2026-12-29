# mechcore-document

Core document formats, compiled build catalog, static layout compiler, and
non-combat deterministic rules for `mechcore`.

This crate owns

- compiled runtime catalog assembly (`CompiledCatalog`, `catalog`) from a
  `mechcore-modpack` `ModPack` (forwarding optional `archive-memory`, `archive`,
  and `mechabellum-tests` features to `mechcore-modpack`),
- the five document formats—`layout`, `fight`, `state`, `action`, and
  `match`—with canonical serialization, content identification, structural
  diffing, and static cross-version migration (`layout`, `fight`, `state`,
  `match`, `diff`, `migrate`, `standalone`, `normalize`),
- non-combat deterministic rules: PRNG streams, deployment geometry and
  landing, economy and shop pricing, experience tables, reinforcement dealing,
  single-step deployment transitions, and settlement projection (`random`,
  `territory`, `economy`, `experience`, `reinforcement`, `rules`, `transition`,
  `compile`, `project`, `reactor_damage`, `skill_effects`, `targets`), and
- optional external replay import/export behind the non-default `convert`
  Cargo feature (consumers of document types alone need no XML dependency).

[layout.md](../../docs/spec/document/layout.md),
[fight.md](../../docs/spec/document/fight.md),
[state.md](../../docs/spec/document/state.md),
[action.md](../../docs/spec/document/action.md),
[match.md](../../docs/spec/document/match.md), and
[migrate.md](../../docs/spec/mechcore/migrate.md) hold the document format and
migration contracts; `ModPack` loading, schemas, overlays, assets, and behavior
templates live in [`mechcore-modpack`](../modpack/README.md)
([pack.md](../../docs/spec/modpack/pack.md),
[skills.md](../../docs/spec/modpack/skills.md),
[unit.md](../../docs/spec/modpack/unit.md),
[fsm.md](../../docs/spec/modpack/fsm.md)).

## Boundaries

- **No embedded game packs or hardcoded version pins**: static rules data is
  always injected at runtime via `mechcore-modpack::ModPack`
  (`packs/<id>/rules/` and optional `compat/`), never baked in with
  `include_str!` or pinned to a specific commercial game build.
- **No combat simulation or I/O services**: this crate executes no tick-by-tick
  battle loop, reads no repository `tests/` fixtures, and carries no CLI,
  database, or reverse-engineering dependencies.
- **Fail-closed validation**: unknown fields, unrecognized entity slugs, and
  mismatched pack versions are rejected explicitly rather than approximated.
- **Testing**: test document codecs, migration, economy/deployment rules, and
  catalog compilation on minimal in-memory `ModPack` fixtures without coupling
  unit tests to a specific commercial pack or adding new dependencies on
  `packs/reference/`.
