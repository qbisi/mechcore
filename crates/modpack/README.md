# mechcore-modpack

Runtime `ModPack` v3 loader, pure package dependency-graph resolver, additive
closure composer, declarative rule/skill/behavior schemas, thin `assets/`
container, and deterministic Q32.32 fixed-point math for `mechcore`.

This crate owns

- restricted YAML 1.2 source reader built directly on `yaml-rust2`'s
  `Parser::next_token` event stream (`yaml`) enforcing L1-C scalar typing,
  duplicate-key rejection, and fail-closed diagnostics without `YamlLoader`,
- runtime `ModPack` loading from directories, in-memory JSON, and ZIP files
  on disk or in memory (`pack`, `pack_archive`) with fixed directory discovery
  (`rules/`, `modes/<slug>/mode.star`, `compat/`, `assets/manifest.yaml`). Use
  `repo.zip#packs/name` or `ZipSource.subdir` to select a pack under a GitHub
  archive root,
- pure dependency-graph resolution (`graph`): `GitHubSource`,
  `GitHubPackageRef`, `PackageRef`, `PackageGraph::resolve`, cycle/diamond
  detection, source-conflict checking, mode-ownership collision checks,
  `--override-input` graph rewriting, and dependency-first closure extraction,
- additive disjoint closure composition (`ModPack::load_closure`,
  `ModPack::load_zip_closure`), raw `modes/<mode>/*.star` source assembly,
  fingerprinting, and mode-agnostic `ModeSlugInventory` ID resolution (zero
  mode business schemas). Only `mechcore-mode` loads imports and executes
  Starlark. An optional sibling `mode.md` is documentation and does not enter the rule fingerprint,
- thin `assets/` manifest validation, source-pack path rebasing, disjoint
  additive composition across a dependency closure, and uniform
  directory/`.zip` file byte reading (`assets`),
- zero-ID `PackRules` v2 rule schemas (decoupled from manifest `schema_version: 3`),
  flattened declarative weapon syntax (`main_weapon`, `technologies.<id>.weapon`,
  `variants.<id>.weapon`, explicit `skill_slots`) with compile-time expansion
  (`skills`, `skills_wire`), `perks` and unit-owned `variants`, shared value
  types, deterministic ID resolution, semantic bindings, and `blake3` catalog
  fingerprinting (`pack_rules/{mod,world,entities,effects,tactics,modes,compat}`,
  `types`),
- scoped Perk and independent equipment compilation (`perks::PerkCatalog`).
  `load_closure` reads dependency-first source packs, `compile` accepts an
  assembled source tree, and `reload` accepts the expanded tree.
  `load_bound` also returns independent numeric pins.
  `bind` checks those tables against an in-memory or reloaded catalog. The catalog
  fingerprint covers that tree, excluding external compatibility and asset
  tables. Use `cargo run -p mechcore-modpack --example perk_catalog -- <path>`
  to check the JSON round trip and export expanded rules. The example also checks pack export, reload and fingerprint stability
  with the same native IDs, without running scripts,
- `ModPack::load_closure` binds the same expanded catalog to the simulator's
  static tables in `CompiledRules::combat`, including weapon slots, equipment, native pins and per-type
  tower curves. Mode scripts and private economy data stay outside combat.
  The pack retains its asset sources and expanded scripts for explicit loading,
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
  `serde`, `serde_json`, `yaml-rust2` (`default-features = false`), and
  `zip` — no `yaml_serde`, XML, document
  formats, combat simulation, CLI, or database dependencies.
- **No embedded game packs or hardcoded version pins**: static rules data is
  always injected at runtime via `ModPack` (`packs/<id>/rules/` and optional
  `compat/`), never baked in with `include_str!` or pinned to a specific
  commercial game build.
- **Fail-closed validation**: unknown fields, invalid slugs, escaping paths,
  unresolved template parameters, dependency conflicts, duplicate definitions,
  and mismatched `compat_build` values are rejected explicitly rather than
  approximated.
- **Testing**: keep schema, dependency-graph, additive-composition,
  template-expansion, movement/skill FSM compilation, fixed-point, and
  archive-security unit tests self-contained on minimal in-memory JSON,
  `testing` builders (`test-support` feature for downstream crate
  dev-dependencies), and `tempfile::tempdir()` fixtures (with data-driven
  fail-closed tables); isolate full-pack conformance in runtime-parameterized
  integration tests without on-disk pack dependencies.
