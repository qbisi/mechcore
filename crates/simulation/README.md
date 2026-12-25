# mechcore-simulation

Pure deterministic single-round combat simulation kernel.

Given a runtime-compiled `SimulationCatalog` (from a `ModPack`) and a validated
`Layout`, this crate executes tick-by-tick fixed-point combat and produces an
MCFR recording, streaming observation, zero-tick deployment preview, or
recording divergence comparison with uniform cooperative cancellation.

This crate owns

- pre-battle preparation: read-only unit/tower/map specs, three-layer attribute
  overlays (`data`), layout compilation (`layout/`), and pre-battle modifier
  assembly (`modifier/`),
- the deterministic combat kernel (`fight/`): fixed-order tick loop, Q32.32
  fixed-point math, spatial search, motion and RVO steering, unified weapon
  skill state machines, declarative `ModPack` FSM runtime (`fight/fsm.rs`),
  single-pipeline damage resolution, shields, terrains, buffs, rebirths, and
  battle statistics, and
- optional Cargo features (all opt-in, `default = []`): `archive` (enables
  on-disk MCFR archive output via `mechcore-mcfr/archive`) and `parallel`
  (enables Rayon worker parallelism without altering combat determinism or
  content hashes).

[architecture.md](../../docs/spec/simulation/architecture.md) holds the
architectural invariants and fidelity boundaries, and
[unit-rules.md](../../docs/spec/simulation/unit-rules.md) holds the unit
baseline configuration contract.

## Boundaries

- **Deterministic and fail-closed**: subsystem step ordering and entity
  iteration are strictly deterministic (never hash-map order). Unsupported
  mechanisms, entity combinations, or pack configurations fail closed by name
  rather than approximating behavior.
- **Neutral engine primitives only**: combat rules flow through shared,
  pack-driven primitives and modifier/buff channels—no embedded game packs, no
  hardcoded commercial unit/skill IDs, no repository version pins, and no
  reverse-engineering identifiers.
- **Single-round scope**: this crate has no cross-round match state, no CLI, no
  network/IPC layer, and reads nothing under the repository's root `tests/`.
- **Testing**: keep pack-independent kernel tests (math, RVO, spatial search)
  runnable under default features, and assert structural or relative invariants
  (such as recovery tick offsets or obstacle deflection against an open-field
  baseline) when exercising combat behavior.
