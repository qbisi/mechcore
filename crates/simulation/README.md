# mechcore-simulation

Pure deterministic single-round combat simulation kernel.

Given a runtime-compiled `SimulationCatalog` (from a `ModPack`) and a validated
`Layout`, this crate executes tick-by-tick Q32.32 fixed-point combat and
produces an MCFR recording, streaming observation, zero-tick deployment
preview, or recording divergence comparison with uniform cooperative
cancellation.

## Architecture

`crates/simulation` separates pre-battle preparation, an immutable
deterministic core kernel, and extensible combat subsystems:

- **Pre-battle preparation & compilation** (`compiled_catalog`, `rules`, `data`,
  `layout/`, `modifier/`): compiles read-only world/entity/structure/map specs
  from `CompiledCatalog`, translates neutral `effects[]` and `UnitFilter`
  declarations into source-tagged three-channel stat overlays, and validates
  layouts fail-closed.
- **Immutable core kernel** (`fight/`): Q32.32 fixed-point and 2D/3D vector
  math (`math`), formation deployment and initial facing (`deploy`),
  deterministic spatial quadtrees and target scoring (`search`), motion
  controllers, 4-tick RVO steering, huge-unit structure pathfinding, and
  neutral crystal collisions (`motion`, `rvo`, `path_finding`,
  `building_collide`, `building_damage`), tick scheduling and callback timers
  (`run`, `timers`), experience/statistics/identity tracking (`experience`,
  `statistics`, `identities`), streaming observation (`observe`), and zero-tick
  preview (`preview`).
- **Extensible combat subsystems & hook points** (`fight/`): lean entity state
  and unified `Attacker` owner view (`mech`, `attacker`), skill state machines
  and delivery pipelines (`skill/`, `projectile`, `sweep`, `control`,
  `underground`), single-pipeline damage resolution (`damage`), reactive
  damage-pipeline rules, proximity squad-link, and minimal L3 state-machine
  side tables (`damage_rules`, `squad_link`, `behavior`), timed buff channel,
  base tower rules, and deployed fortification structures (`buff`, `tower`,
  `construction`), plus ordered tick-phase and damage/lifecycle hook points
  where staged capabilities attach via side tables.
- **Optional Cargo features** (all opt-in, `default = []`): `archive` (enables
  on-disk MCFR archive output via `mechcore-mcfr/archive`) and `parallel`
  (enables deterministic Rayon worker parallelism without altering combat
  hashes).

Public entry points stay stable behind `SimulationCatalog`, `simulate`,
`simulate_into`, `simulate_into_pipelined`, `compare_recording`, `Record`,
`SimulationOptions`, `Parallelism`, `ObservationPlan`, and `Error`.

[architecture.md](../../docs/spec/simulation/architecture.md) defines the
architectural invariants, tick pipeline order, RNG stream contract, and
fidelity boundaries; [pack.md](../../docs/spec/modpack/pack.md),
[unit.md](../../docs/spec/modpack/unit.md),
[skills.md](../../docs/spec/modpack/skills.md), and
[fsm.md](../../docs/spec/modpack/fsm.md) define the `ModPack` data
contracts.

## Boundaries

- **Deterministic and fail-closed**: subsystem step ordering, RNG stream
  consumption, and entity iteration are strictly deterministic (never hash-map
  order). Unsupported effects, entities, or layout features fail closed by name
  with collected diagnostics rather than approximating behavior.
- **Neutral engine primitives only**: combat rules flow strictly through
  pack-driven neutral primitives, source-tagged overlays, and typed hook
  points—no embedded game packs, no hardcoded commercial entity IDs or slugs,
  no repository version pins, and no reverse-engineering identifiers.
- **Single-round scope**: this crate has no cross-round match state, no CLI, no
  network/IPC layer, and reads nothing under the repository's root `tests/`.
- **Testing**: keep pack-independent kernel tests (fixed-point math, RVO,
  spatial search, overlays, streaming sinks) runnable under default features,
  and assert concrete structural or relative invariants for combat tests.
