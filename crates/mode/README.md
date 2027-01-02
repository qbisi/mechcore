# mechcore-mode

Starlark host for pack-defined match policy. The host freezes modules,
validates registrations and applies decisions transactionally. Pack scripts
own economy, opening offers, reinforcement pools and outcome policy.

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
- `read_match` and `write_match` map YAML segments to a `MatchStream` with a
  header, ordered openings, optional submissions and a terminal result.
  Restore the recorded random state before continuing. `decision_policy`
  supplies the mode's opening checks and adjudication choices.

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
