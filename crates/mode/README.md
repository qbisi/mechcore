# mechcore-mode

Standard 1v1 match policy. A `StandardMode` binds a declared mode to the
shared `Arc<CompiledRules>` and owns mode-specific IDs, name references,
economy, scenarios, opening setup and reinforcement tables.

- `config` and `script` own all mode static declaration types, transactional
  `ModeDraft` validation, deterministic `ModeSlugInventory` ID binding, and
  passive `ModeReferenceTable` assembly. `script` compiles the pack-local
  `mode.star` import graph, freezes each module once per mode, and runs
  `initialize(mode)` (`mode.{economy,opening,reinforcements,catalog}`) in an
  isolated evaluator on a private draft. A failed initialization never
  publishes partial state.
- `ModeCatalog` compiles an expanded `PerkCatalog` and its bindings with the
  pack-local Starlark entry point. `initialize(mode)` reads frozen `mode.rules`
  and publishes named snapshots through `mode.register(name, data)`. Policy
  belongs to scripts. `query(catalog, request)` is read-only. Run
  `cargo run -p mechcore-mode --example mode_catalog -- <pack> <mode> [JSON]`
  to inspect all registrations or run a query against a catalog-enabled mode.
  Queries do not advance random streams. `create_match` asks the mode to
  select a map, validate options and build round zero through `initial_state`.
  Pass `{"create":{"seed":12345}}` to the `mode_state` example to inspect it.
- `ModeCatalog::decode_state` and `encode_state` exchange a `ModeSnapshot`
  with separate board and mode data. Decode a header once and supply it to
  segment calls. The script explicitly resolves inherited fields. Encoding
  rechecks identity by decoding in the same context. `open_round` advances
  one round from a settled snapshot and publishes changes only after validation.
  Run `cargo run -p mechcore-mode --example mode_state -- <pack> <mode> <request>`
  with a YAML or JSON mapping containing an optional `header`, a `state` and
  optional `openings` entries with `round` and mode-defined `options`.
  The example compares uninterrupted and restored continuations. An optional
  `actions` document applies to the last opening. An optional `outcome` invokes
  settlement with caller-supplied data. The example does not run combat.
- `mode.action` registers typed decisions and their handlers during initialization.
  `ModeCatalog::actions` exposes descriptions only. `canonical_action` checks
  syntax, `apply_action` validates a single step and `submit_slot` checks a complete sequence.
  `apply_actions` starts each requested slot from the same snapshot. When
  `finish_actions` returns `{"stop": True}` instead of `None`, remaining
  lists must be empty and their end checks are skipped on replay too. Shared
  writes from both seats require a mode-defined `merge_shared` hook.
  `normalize_actions` validates the original and replays movement shortcuts,
  retaining the original steps on any mismatch. `settle_round` returns
  `RoundTransition::Opened` or `RoundTransition::Finished`. The read-only
  `battle_map(ctx, state)` hook returns a physical map or `None` for a transition
  without combat. Scripts read the physical `ctx.map` and decisions receive
  `ctx.slot`. A terminal winner is a slot list, empty for a draw. The continuing settlement branch may return a `board` mapping
  with one patch per side alongside `state`. The host checks both patches before
  running opening grants and validates the completed snapshot atomically.
- `private_state` owns the standard reinforcement wire format shared by match
  openings and standalone checkpoints. Only snapshots carry player choices.
- `codec` and `normalize` apply mode-dependent document semantics.
  Preserve omitted values, compact and expanded representations, and the
  distinction between round openings and deployment snapshots.
- `opening`, `reinforcement`, `economy` and `ledger` own deterministic dealing,
  investment, prices and income. `reinforcement::catalog` builds and freezes
  the mode's sole static ordinary card candidate catalog (`OrdinaryCatalog` /
  `OrdinaryCatalogBuilder`) by auto-discovering supply/card-bearing perks,
  unit variants (auto-grouped by owning unit in native group/card ID order),
  equipments, and tactics, deriving tiers (`1..=4`) from effective supply, and
  sharing effective costs, repeatability, and variant groups across opening,
  dealing, economy, offer display, and pool validation. Preserve draw order
  when resuming a checkpoint. `reinforcement::policy` binds the ordinary pool
  hooks to draft membership, player investments and the native draw stream.
  Only refresh can consume RNG. Eligibility follows card identity during
  weighted draws. Restore previous offers without replaying the refresh.
  Unit offers, weights and refunds remain in the standard driver.
- `maps`, `rules`, `landing`, `mobility`, `transition` and `project` validate
  deployment, project the battle layout and apply the supplied outcome.

## Boundaries

The only workspace dependencies are [modpack](../modpack/README.md) and
[document](../document/README.md). Pass mode context explicitly. The engine
owns sessions, combat, cancellation, recording and transport integration.
The policy can run without a simulator or recording backend.

## Testing

Follow the [workspace testing rules](../README.md#testing). Use small in-memory
packs for new unit tests in `cargo test -p mechcore-mode --lib`. Exercise the
engine facade in engine integration tests. Never read root combat fixtures in
unit tests.
