# mechcore-document

Core document formats, structural codecs, static layout/fight compiler, and
static cross-version migration for `mechcore`.

This crate owns

- static `Layout` and `Fight` codecs, canonical serialization, content
  identification, structural diffing, static layout compilation (`compile`,
  `territory`, `skill_effects`), and static layout/fight migration (`migrate`)
  backed by shared `Arc<mechcore_modpack::CompiledRules>` with no mode
  selection required,
- structural schemas and codecs for `state`, `action`, and `match` (`match`,
  `standalone`, `names`, `spelling`, `diff`) using passive
  `ModeReferenceTable` name spelling while keeping omitted vs explicit empty or
  zero values intact and leaving policy validation/derivation outside
  deserialization. Separate shared `mode_state` and unreserved player fields
  as opaque input for Mode. Resolved pool, offers and choice are runtime-only
  fields. Use the Mode codecs to persist a complete checkpoint,
- pure static re-exports and adapters over `mechcore-modpack` (`catalog`,
  `random`, `reactor_damage`, `targets`, `compiled_catalog` thread-local
  scoping and `*_with` static entry points).

Standard-match policy (`economy`, `opening`, `reinforcement`, `landing`,
`mobility`, `transition`, `rules`, `project`, `normalize`, match migration)
lives in [mechcore-mode](../mode/README.md).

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
  always injected at runtime via `mechcore-modpack::ModPack` /
  `Arc<CompiledRules>`, never baked in with `include_str!` or pinned to a
  specific commercial game build.
- **No match policy, combat simulation, or I/O services**: this crate executes
  no match policy transitions or tick-by-tick battle loop, carries no archive
  or XML codecs, reads no repository `tests/` fixtures, and has no dependency
  on `mechcore-engine`, `mechcore-simulation`, or `mechcore-mcfr`.
- **Fail-closed validation**: unknown fields, unrecognized entity slugs, and
  mismatched pack versions are rejected explicitly rather than approximated.
- **Testing**: test structural codecs, static layout/fight compilation, and
  static migration on minimal in-memory `ModPack` fixtures
  (`mechcore_modpack::testing`) without coupling unit tests to on-disk packs
  under `packs/`.
