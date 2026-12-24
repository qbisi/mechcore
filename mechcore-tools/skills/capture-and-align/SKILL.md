---
name: capture-and-align
description: Drive the live macOS Mechabellum process through the Adapter to record fights, inspect sidecar probe channels, and run the tracked fixture alignment ledger.
---

# Live-Game Capture and Fixture Alignment

`mechcore-tools` coordinates live captures against the running macOS game through the in-process Adapter. See the [CLI contract](../../docs/cli.md), [game session lifecycle](../../docs/session.md), and [Adapter protocol](../../docs/adapter.md) for wire semantics, queue priorities, and error exit codes.

## Build

```sh
cargo build --manifest-path mechcore-tools/Cargo.toml --release
```

This builds both `mechcore-tools/target/release/mechcore-tools` and `libmechcore_adapter.dylib` together. Always verify `mct decomp adapter-check` before launching against a new game build.

## One-shot capture and game session

Sessions share one running game by turns (`--level 0` for background batches; never raise level to cut in line).

```sh
tools=mechcore-tools/target/release/mechcore-tools
"$tools" game start [--gui] [--online] [--level 0]
"$tools" game status
"$tools" capture <layout-or-replay> --to mcfr /tmp/mechcore/out.mcfr [--seed SEED] [--round N] [--probe target_refs]
"$tools" capture <layout-or-replay> --to fight tests/mechanics/<domain>/<name>.yaml [--seed SEED]
"$tools" probe query /tmp/mechcore/out.mcfr --schema
"$tools" game stop [--match]
```

Use `mechcore-tools game watch` for live spectator captures and `mechcore-tools game tournament <list|page|download>` for server tournament downloads (orchestrated by the [corpus skill](../corpus/SKILL.md)).

## Tracked fixture alignment (`fixtures`)

Run from the data repository root with release builds of both `mechcore` and `mechcore-tools`. During fast simulator iteration, pass `--mechcore target/release-fast/mechcore` (or set `MECHCORE_BIN`).

```sh
tools=mechcore-tools/target/release/mechcore-tools
"$tools" fixtures plan --all
"$tools" fixtures run --all --level 0 --jobs 4
"$tools" fixtures status --diffs
"$tools" fixtures diff PATH
"$tools" fixtures retry --level 0
"$tools" fixtures review
"$tools" fixtures review --group GROUP
"$tools" fixtures review --accept DIGEST
"$tools" fixtures apply --approved
"$tools" fixtures gc --dry-run
```

- `fixtures run` checkpoints game and simulator recordings in `work/fixtures/index.sqlite` (local only; never commit `work/`).
- `--simulate-only` runs offline workers without touching the game; it cannot verify old pins or authorize publication.
- Inspect every `SIM_DIFF` with `fixtures diff PATH` and `mechcore query`. Approve only explained candidates in `fixtures review`, then publish with `fixtures apply --approved`.

## Sidecar probe channels & reading recordings

What a recording does not hash, a sidecar probe channel writes into the sibling `<stem>.probes/` directory beside it (`--probe <channels>` on `capture` or `fixtures run`):

| Channel | What it shows |
| --- | --- |
| `target_refs` | Each skill's state and attack phase, tick by tick |
| `target_search`, `target_candidate` | What a search scored and its best candidates |
| `skill_attackable_checker` | Every `Check` call with the slot that made it and its lock before and after |
| `rvo_solve`, `rvo_neighbour`, `rvo_vo` | RVO solve inputs, neighbour list, VOs, and gradient traces |
| `projectile_reach` | Each projectile's `IsInRange3D` reach check against `CalculateMaxMoveDistance` |
| `exp_range` | Formations sharing experience before and added by `ExpSystem.AddRangeUnit` |

Query sidecar probes joined with the pure `.mcfr` archive (auto-discovering `<stem>.probes/` and verifying `recording_result_hash`) via `mechcore-tools probe query <recording.mcfr> --sql ...` or `mct probe query <recording.mcfr> --sql ...` (use `--probes game=<dir> --probes sim=<dir>` to compare multiple probe sets, or pass `<probe-dir>` standalone).

Common `mechcore query <recording>` reading notes (run `mechcore query <recording> --schema` for full table schema):

- Battle skill sub-effects reference `skill_id` in `identities_skills`; air-drop direct hits name that release, while summoned units' subsequent attacks name the unit.
- Control beam turning hits have no damage row; inspect `ev_unit_team_changed` and preceding `control` progress (`formation` is null while controlled; `identities_units` retains original deployment).
- Missile projectiles have no launcher in `projectile_released`; look up `identities_missiles` for the contraption index.
- Reborn units keep their ID: `rebirths` holds the waiting task, and `rebirth_count` increments on re-entry without a new creation event.
- `identities_buildings__members` maps building IDs to placement and segment ordinal; a construction's recorder uses the smallest member ID.
- Kill-triggered explosions appear as `damage` naming the unit with no skill.

## Mechanism research & witness verification

When isolating a new mechanic or modifier:

1. Reduce the question to one number or branch, read decompiled code first (`mct decomp`), and record what remains unestablished.
2. Put a modifier on a unit, record one tick, and query `mechcore query <recording> --query unit-at --param unit=<id> --param tick=1` (or `enabled__current_attack_interval` in `units__skills`).
3. Design discriminating fights with a deterministic control (record the control twice and require tick-for-tick agreement before drawing conclusions).
4. Verify every implemented mechanism has a **witness** on the simulator alone:
   - **Off**: disabling the mechanism moves the probe's hash.
   - **Late**: shifting by one tick or nudging a constant produces a first divergence near the tick it first acts.
   - **Cause**: damages, buffs, and spawned units carry the build's cause rather than null.
   - **Entry**: every hooked build entry the mechanism passes emits its event.
