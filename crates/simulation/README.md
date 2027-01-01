# mechcore-simulation

Pure deterministic single-round combat simulation kernel.

Given a runtime-compiled `SimulationCatalog` (from a `ModPack`) and a validated
`Layout`, this crate executes tick-by-tick Q32.32 fixed-point combat and
streams canonical [`mechcore_frame::TickFrame`]s into a `FrameSink` (or paired
with authoritative single-tick [`mechcore_frame::TickAnnotations`] into an
`AnnotatedFrameSink`), or streaming observation with uniform cooperative
cancellation (zero dependency on `mechcore-mcfr`).
Enabling or disabling annotations is guaranteed transparent to RNG consumption,
entity numbering, canonical frames, and settlement.

## Architecture

`crates/simulation` separates pre-battle preparation, an immutable
deterministic core kernel, and extensible combat subsystems:

- **Pre-battle preparation & compilation** (`compiled_catalog`, `rules`, `data`,
  `layout/`, `modifier/{mod,effects,tests}`): compiles read-only
  world/entity/structure/map specs from shared `Arc<CompiledRules>`, translates
  neutral `effects[]` and `UnitFilter` declarations into source-tagged
  three-channel stat overlays, and validates layouts fail-closed via
  `mechcore-document`.
- **Simulation orchestration & tick pipeline** (`fight/{mod,step}`): core
  `Simulation` / `Actor` / `ActorMap` state and battle-start assembly (`mod`),
  plus the ten-stage deterministic tick loop, event ordering, fight-ending
  drain logic, and settlement (`step`).
- **L0 immutable core kernel** (`fight/kernel/`): Q32.32 fixed-point and 2D/3D
  vector math (`math`, `line_range`), deterministic callback timers and object
  identities (`timers`, `identities`), formation deployment and initial facing
  (`deploy`), spatial quadtrees and target scoring (`search`), motion
  controllers, 4-tick RVO steering, huge-unit structure pathfinding,
  table-driven declarative movement state machines (`movement_ability`), and
  neutral crystal collisions/damage (`motion`, `rvo`, `path_finding`,
  `movement_ability`, `crystal_collide`, `crystal_damage`).
- **L1 core combat pipeline** (`fight/combat/`): lean entity state and unified
  `Attacker` owner view (`mech`, `attacker`), skill state machines (`skill/`
  including unified `SkillManager` preemption leases in `preemptive` and
  group coordination policies in `group`), independent extra skills, proximity
  AoE (`Around`), self-destruct (`Suicide`), and `join_group` slots, delivery
  pipelines (`projectile`, `sweep`, `control`, `diffusion`), single-pipeline
  damage resolution (`damage`), and unified reactive damage-pipeline rules
  (`damage_rules`).
- **L1 battlefield structures & physical entities** (`fight/world/`): base
  tower rules (`tower`), deployed fortification structures (`construction`),
  sentry missile contraptions (`missile`), unified anti-missile interception
  contraptions and unit interception groups (`interceptor`), battlefield shield
  contraptions, carried/regenerating dome barriers, temporary spawned shields,
  and personal energy shields (`shield/`), circular battlefield terrains (`fire`,
  `oil`, `fog`, `fog_sand`, `acid`) whose quadtree controllers tick in that
  order (`terrain/`), battlefield powers and waypoint movement commands
  (`power/{mod,waypoint}`), and delayed flank/ambush arrival state (`arrival`). Falling non-piercing powers can be intercepted by
  either side’s dome. On interception terrain powers apply their optional buff
  to exposed units without creating terrain. Shield cuts and clearing use 5 m
  cell masks. Standing oil restores surviving cells in world coordinates.
  Ignition removes each overlapping batch before converting it depth first. The
  final snapshot retains surviving oil with its updated round count.
- **L1/L3 pluggable side-tables & declarative rules** (`fight/systems/`):
  timed/stacking buff, immunity, periodic aura, and global EMP sweep subsystem
  (`buff/{mod,emp,auras}`), proximity squad links (`squad_link`), unified unit
  production, movement-event/death summons, and support-power arrival side-table
  (`spawner`), delayed in-place and follow-ally pilot rebirth side-table
  (`rebirth`), and minimal L3 state-machine side-table
  (`behavior/{mod,locals,hit_history,actions,overlays}`, including stationary siege
  stances via `siege_mode.fsm`).
- **Execution loop, snapshots & observation** (`fight/runtime/`): fight runner
  (`run`), canonical world/entity snapshot builders (`snapshot`), streaming
  observation (`observe`), and experience/statistics accounting (`experience`,
  `statistics`), plus in-process fight kernel tests under `fight/tests/`.
- **Runtime parallelism**: `Parallelism::Serial` is the default.
  `Parallelism::Adaptive` uses Rayon for eligible batches when workers are
  available, preserving deterministic combat frames.

Public entry points stay stable behind `SimulationCatalog`, `simulate_into`,
`simulate_into_pipelined`, `simulate_annotated_into`,
`simulate_annotated_into_pipelined`, `SimulationOptions`, `Parallelism`,
`ObservationPlan`, `StreamSimulationResult`, and `Error`. Annotated streams report terminal frames and
sentry missile launches for live settlement. The CLI composes the engine
with MCFR writers and archive comparison sinks.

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
- **Testing**: keep kernel and subsystem unit tests (fixed-point math, RVO,
  spatial search, overlays, movement/skill FSMs, damage/buff/spawner pipelines,
  and streaming sinks) runnable under default features on minimal in-memory
  configs/builders rather than cloning full packs; group tests by subsystem and
  invariant in dedicated `*_tests.rs` / `tests.rs` files (no review-round
  monoliths), assert concrete structural or relative invariants, and leave
  full-battle real-game parity to root [`tests/README.md`](../../tests/README.md).
