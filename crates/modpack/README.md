# mechcore-modpack

Runtime `ModPack` v2 loader, declarative rule/skill/behavior schemas, RFC 7396
overlay merging, thin `assets/` container, and deterministic Q32.32 fixed-point
math for `mechcore`.

This crate owns

- restricted YAML 1.2 source reader built directly on `yaml-rust2`'s
  `Parser::next_token` event stream (`yaml`) enforcing L1-C scalar typing,
  duplicate-key rejection, and fail-closed diagnostics without `YamlLoader`,
- runtime `ModPack` loading from directories, in-memory JSON, and optional
  `.mpack` ZIP archives behind the `archive-memory` (pure
  in-memory ZIP) and `archive` (disk inspection, bundling, extraction, and
  SHA-256) Cargo features (`pack`, `pack_archive`),
- raw `modes/<mode>/*.star` source assembly, per-file overlay replacement,
  `delete` tombstones, fingerprinting, and mode-agnostic `ModeSlugInventory`
  ID resolution (zero mode business schemas). Only `mechcore-mode` loads
  imports and executes Starlark,
- declarative `PackProfile` storage and resolution (`pack_profile`),
- thin `assets/` manifest validation, source-pack path rebasing, RFC 7396
  overlay merging, and uniform directory/`.mpack` file byte reading (`assets`),
- zero-ID `ModPack` v2 rule schemas, flattened declarative weapon syntax
  (`main_weapon`, `technologies.<id>.weapon`, `variants.<id>.weapon`, explicit
  `skill_slots`) with compile-time expansion (`skills`, `skills_wire`),
  `perks` and unit-owned `variants`, shared value types, deterministic ID
  resolution, semantic bindings, and `blake3` catalog fingerprinting
  (`pack_rules/{mod,world,entities,effects,tactics,modes,compat}`, `types`),
- compile-time typed behavior templates (`rules/behaviors/*.fsm`),
  with state-centric `skill` and `movement` sources lowered to full typed JSON
  (explicit declarative movement state machines with `states`, `transitions`,
  overlays, `exposed_actions`, and `CompiledMovementMachine` IR), unified
  `ParamSlot`-parameterized AST, and canonical `CompiledBehavior` IR expansion
  (`behaviors/{mod,dsl,locals,schema,movement,compile}`),
- shared immutable static compilation (`CompiledRules` in `compiled`) and
  mode-independent deterministic tables/algorithms: physical map compilation
  (`maps`), experience (`experience`), reactor damage (`reactor_damage`),
  target categories (`targets`), tactical scheduling/scatter/oil-grid geometry
  (`tactics`), and deterministic combat PRNG (`random`), and
- deterministic Q32.32 fixed-point arithmetic shared by pack compilation and
  combat simulation (`fixed`).

[pack.md](../../docs/spec/modpack/pack.md),
[unit.md](../../docs/spec/modpack/unit.md),
[skills.md](../../docs/spec/modpack/skills.md), and
[fsm.md](../../docs/spec/modpack/fsm.md) hold the format and schema contracts.

## Boundaries

- **Pure pack layer with minimal dependencies**: depends only on `blake3`,
  `serde`, `serde_json`, `yaml-rust2` (`default-features = false`), and optional
  archive crates (`zip`, `sha2`, `tempfile`) — no `yaml_serde`, XML, document
  formats, combat simulation, CLI, or database dependencies.
- **No embedded game packs or hardcoded version pins**: static rules data is
  always injected at runtime via `ModPack` (`packs/<id>/rules/` and optional
  `compat/`), never baked in with `include_str!` or pinned to a specific
  commercial game build.
- **Fail-closed validation**: unknown fields, invalid slugs, escaping paths,
  unresolved template parameters, and mismatched pack versions or capabilities
  are rejected explicitly rather than approximated.
- **Testing**: keep schema, overlay-merge, template-expansion, movement/skill
  FSM compilation, fixed-point, and archive-security unit tests self-contained
  on minimal in-memory JSON, `testing` builders (`test-support` feature for
  downstream crate dev-dependencies), and `tempfile::tempdir()` fixtures (with
  data-driven fail-closed tables); isolate full-pack conformance in
  runtime-parameterized integration tests without on-disk pack dependencies.
