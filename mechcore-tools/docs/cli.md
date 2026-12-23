# mechcore-tools command line

## Scope

Commands that need live capture acquire a
[session](session.md) under the [Adapter protocol](adapter.md). The protocol
is versioned because a running game may hold an older library.

## `convert`

`mechcore-tools convert <in> --to <mcfr|fight> <out>`
[`--seed <i32>`] [`--round <n>`] [`--instrument a,b`] [`--level <0-4>`]
[`--force`] [`--expanded`] [`--format json|yaml|text`]

A layout, match or native replay produces a recording or fight. A fight
produces a recording. Only layouts accept a seed override. Only matches
and native replays accept a round selector. Use `--force` to replace an
existing file and `--expanded` for expanded fight output. The report identifies
the output file. A fight report includes its round and source.

Each recording waits its [turn](adapter.md#turns) at the requested level.
[Instrument channels](../../docs/spec/mcfr/mcfr.md#仪表盘通道) add observations
to the recording.

For native replay inputs, the game opens the original GRBR and plays its
native snapshot and actions directly.
This preserves commands that projection to a match or layout cannot represent.

A layout fought in the game is written as a replay, as `mechcore convert --to grbr`
writes it, and that replay's round is recorded as a replay's round is, so it
is fought and recorded without a Training Ground: the game fights it without a
scene, from the main menu and back to it. It answers what a replay's round
answers, with the layout it was given as `layout_input`. The game can refuse a
decision the replay records and fight on without it, so the recording is held
to the layout the game read back as the fight began: when the two differ in
any field, once both are in normal form, the recording is removed and the
refusal names the fields.

## `fixtures`

Use the repository root and release builds from both workspaces. The CLI
discovers tracked `tests/*/*.yaml` through Git and reads the document kind.
A seeded layout is a capture probe. Only a `source: game` fight can yield
a replacement. Run names default to `GAME_VERSION`. Use the same `--run NAME`
throughout a batch. All actions accept `--json` for JSON Lines.

```sh
tools=mechcore-tools/target/release/mechcore-tools
"$tools" fixtures plan --all
"$tools" fixtures run --all --level 0 --jobs 4
"$tools" fixtures status
"$tools" fixtures status --diffs
"$tools" fixtures diff PATH [--fields GROUPS] [--tick N]
"$tools" fixtures retry
"$tools" fixtures review
"$tools" fixtures review --group GROUP
"$tools" fixtures review --fixture PATH
"$tools" fixtures review --accept DIGEST
"$tools" fixtures review --group GROUP --accept GROUP_DIGEST
"$tools" fixtures review --accept GROUP1=DIGEST1 --accept GROUP2=DIGEST2
"$tools" fixtures apply --approved
"$tools" fixtures gc [--dry-run]
```

Replace uppercase operands with values from the previous reports. Choose
individual or group approval after explaining every difference. Approval
is separate from writing files.

### Plan and run

- `plan` and `run` require `--all` or repository-relative paths. `--fixture PATH`
  selects one path. `plan` checks inputs, counts matching cache entries and
  reports a nonzero exit for invalid documents or an installed version
  mismatch. `--mechcore PATH` (or `MECHCORE_BIN`) overrides
  `target/release/mechcore` on `plan`, `run`, `retry`, `apply`, `diff` and
  `status`; for fast local iteration without LTO link time, build with
  `cargo build --profile release-fast -p mechcore` and pass
  `--mechcore target/release-fast/mechcore`.
- `run` starts at most `--jobs N` persistent offline workers (1–64, default
  available parallelism clamped to 2–6). A single game connection serves
  one capture at a time at `--level 0` by default. Eviction requeues the
  outstanding capture at the same level. Three consecutive identical capture
  errors abort the batch early so a broken Adapter or build mismatch does not
  drain every fixture. `--instrument a,b` selects extra
  game channels. Use `game status` to inspect the shared queue.
- `--simulate-only` on plan, run or retry skips the installed game check
  and all game work. SIMULATED means the worker produced an MCFR. This
  does not verify the old pin or authorize publication. Give exploratory
  runs a separate name to keep their status apart from the live batch.
- `status` reports counts and failures. Select a path to see its recording
  paths and details. `--diffs` clusters `SIM_DIFF` entries by their first
  divergent field paths and earliest tick. `diff PATH` invokes `mechcore diff`
  directly on the cached game and simulator recordings for `PATH` (forwarding
  optional `--fields` and `--tick`). Run progress includes completed jobs,
  cache hits, cumulative recording bytes and an elapsed-time ETA.
- `gc` deletes cached `.mcfr` files and `recordings` rows not referenced by
  any run in `work/fixtures/index.sqlite`. Pass `--dry-run` to preview
  reclaimable space without deleting files.
- `retry` selects unfinished, failed, divergent and simulation-only paths
  from the run. Repeat the intended level, instrumentation and worker options.
  Rerun `run --all` after changing a producer to check previously successful
  jobs too. `--force` on run or retry bypasses the selected jobs' caches.
  Any invalid input, failed job or divergence makes the batch exit nonzero.
  A successful run can still have candidates awaiting review.

### Evidence and publication

The local `work/fixtures/index.sqlite` ledger uses WAL and a single writer
lock. Both producers checkpoint independently. Recordings are retained under
`work/fixtures/recordings/` by BLAKE3 digest. A game key includes the layout
with seed and round, instruments, installed build files, MCFR format and
Adapter. The simulator key includes the projection and simulator executable.
Editing a comment, SQL assertion or `mechcore-tools` CLI code reuses cached
game recordings. The comparison key binds the original YAML, both recording
hashes and the offline binary. Cached recordings are rehashed on use. Keep
this directory local.

The worker checks both producers, builds, layouts, contexts, identities
and content hashes. For fights it also checks outcomes, trajectories and
SQL answers, renders the game's answers with the original header and
queries and reads the YAML back. No simulation is required to publish.
Layout probes stop at PROBE_OK. Exact matches are UNCHANGED.

`review` groups candidates by topic and change category. These labels
do not prove causality. Inspect individual members with `--group` or
`--fixture`. The digest binds the path, original, producer keys, evidence,
differences and candidate. A group digest binds the ordered membership.
Only a matching `--accept` records approval; `--accept` may be repeated
with item digests or `GROUP=GROUP_DIGEST` pairs to approve multiple reviewed
items or groups in one transaction, and every supplied token must match.
`apply --approved` preflights
all selected approvals and reruns the pair checks before writing. It
checks the input digest immediately before each atomic rename and keeps
permissions. The batch is resumable per file. If interrupted in PUBLISHING,
repeat `apply --approved`. Check APPLIED counts, review the Git diff and
run `scripts/check/check-scripts.sh` independently before delivery.

## `game`

This namespace carries the operations of [adapter.md](adapter.md) under the names
that protocol gives them: `status`, `start_test`, `apply_layout`,
`toggle_fight`, `speed_up`, `quit_match` and `quit_game`.

`mechcore-tools game record` records what is not a file: the scene or a match
the server makes. A layout, a fight or a replay's round is fought into a
recording by `mechcore-tools convert <in> --to mcfr <out>`; `game record` given
one refuses and says so.

| Command | What it records | Protocol operation |
| --- | --- | --- |
| `mechcore-tools game record <out.mcfr>` | the fight staged in the current scene | `record_fight` |
| `mechcore-tools game record --watch` | a live standard 1v1 the server makes | `record_watch_replay` |

The scene takes `--video <file>`, `--no-speed-up`, `--instrument a,b` and
`--force`; a watch takes `--output-dir`, `--wait-for-scene-seconds` and
`--entry-timeout-seconds`. The watch enters rooms displayed at round 2 or later,
writes the available partial native replay to `work/watch/` by default as
`BattleID-rN.grbr`, and leaves immediately. `--output-dir` accepts a relative
or absolute directory. Duplicate rounds are skipped and rooms cool down for
60 seconds after leaving. `apply_layout` and a recording of the scene remain
the way to fight a layout a replay cannot state and to record a video.

[`mechcore-tools game launch [--gui] [--online]`](session.md#mechcore-tools)
starts or reuses a game and leaves it at the main menu. The default launch is
headless and offline. Use `--gui` for a window or `--online` for network
access. A standalone `game record --watch` starts an online game if none is
running. Other standalone game operations require a running game.
`--level <0-4>` orders requests against other clients.

## Error taxonomy

Exit 0 denotes success and 1 indicates failed verification. Command failures
emit a JSON diagnostic on stderr. Exit 2 means `usage`, 3 means `refused`,
4 means `unavailable` (see [session errors](session.md#error-taxonomy)),
and 5 means `failed`.

## Unresolved

None.
