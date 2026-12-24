# mechcore-tools command line

## Scope

Commands that need live capture acquire a
[session](session.md) under the [Adapter protocol](adapter.md). The protocol
is versioned because a running game may hold an older library.

## `capture`

`mechcore-tools capture <in> --to <mcfr|fight> <out>`
[`--seed <i32>`] [`--round <n>`] [`--probe a,b`] [`--level <0-4>`]
[`--force`] [`--expanded`] [`--format json|yaml|text`]

A layout, match or native replay produces a recording or fight. A fight
produces a recording. Only layouts accept a seed override. Only matches
and native replays accept a round selector. Use `--force` to replace an
existing file. `--expanded` and `--format` apply only to `--to fight` and are
refused on `--to mcfr`; `--probe` applies only to `--to mcfr` and is refused
on `--to fight`. The report identifies the output file. A fight report
includes its round and source.

Each recording waits its [turn](adapter.md#turns) at the requested level.
`--probe a,b` writes sidecar diagnostic probe channels into the sibling
`<stem>.probes/` directory beside `<out>` (see
[record_replay_round](adapter.md#record_replay_round)), keeping the `.mcfr`
archive pure and hash-identical. On `--force` capture without `--probe`, any
stale sibling `<stem>.probes/` directory is removed so stale probes never
remain beside a new recording.

For native replay inputs, the game opens the original GRBR and plays its
native snapshot and actions directly.
This preserves commands that projection to a match or layout cannot represent.

The CLI writes a layout as a temporary GRBR and records the selected round
through the same scene-free replay path. The report includes the original
layout as `layout_input`. The game can refuse a decision the replay
records and fight on without it, so the recording is held
to the layout the game read back as the fight began: when the two differ in
any field, once both are in normal form, the recording is removed and the
refusal names the fields.

## `probe query`

`mechcore-tools probe query [<recording.mcfr> | <probe-dir>]`
[`--probes [<alias>=]<dir>`]...
(`--sql <sql>` | `--sql-file <path>` | `--schema`)
[`--param <name=value>`]... [`--allow-hash-mismatch`]
[`--format text|json|yaml`]

Runs SQL queries in an in-memory SQLite engine over pure MCFR recordings
joined with sidecar `<stem>.probes/` directories, or over standalone probe
directories. The same command is exposed through `mct probe query`.

- Passing `<recording.mcfr>` loads all pure MCFR tables (including `ev_*`
  views, `meta`, `fight`, `layout`, `layout_units`, `settlement_*`, and
  `identities_*`) and auto-discovers the sibling `<stem>.probes/` directory
  under prefix `probe_` when no `--probes` flag is supplied.
- Passing `<probe-dir>` (or `--probes` without a recording) queries probe
  tables directly without an MCFR archive.
- Explicit `--probes [<alias>=]<dir>` attaches one or more probe directories
  (default prefix `probe_`; named alias `<alias>_`, e.g. `game_rvo_solve` and
  `sim_rvo_solve`). Nested structs flatten with `__` and lists expand to child
  tables keyed by `row` and `ordinal`, matching `mechcore query`.
- When a recording is opened alongside one or more probe directories, each
  probe directory's `manifest.json` `recording_result_hash` must match the
  recording's `meta.result_hash` unless `--allow-hash-mismatch` is passed.
- Output defaults to aligned `text`; pass `--format json` or `--format yaml`
  for structured output.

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
  drain every fixture. `--probe a,b` selects sidecar diagnostic
  probe channels written beside cached game recordings. Use `game status` to inspect the shared queue.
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
- `gc` deletes cached `.mcfr` files, orphaned `<key>.probes/`
  directories, and `recordings` rows not referenced by
  any run in `work/fixtures/index.sqlite`. Pass `--dry-run` to preview
  reclaimable space without deleting files.
- `retry` selects unfinished, failed, divergent and simulation-only paths
  from the run. Repeat the intended level, probe and worker options.
  Rerun `run --all` after changing a producer to check previously successful
  jobs too. `--force` on run or retry bypasses the selected jobs' caches.
  Any invalid input, failed job or divergence makes the batch exit nonzero.
  A successful run can still have candidates awaiting review.

### Evidence and publication

The local `work/fixtures/index.sqlite` ledger uses WAL and a single writer
lock. Both producers checkpoint independently. Recordings are retained under
`work/fixtures/recordings/` by BLAKE3 digest (`<digest>.mcfr`), while
requested diagnostic probe sidecars are isolated by capture key
(`<key>.probes/`) so distinct `--probe` channel sets never clobber one
another. A game key includes the layout
with seed and round, probes, installed build files, MCFR format and
Adapter. The simulator key includes the projection and simulator executable.
Editing a comment, SQL assertion or `mechcore-tools` CLI code reuses cached
game recordings. The comparison key binds the original YAML, both recording
hashes and the offline binary. Cached recordings and probe sidecars are
verified on use. Keep this directory local.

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

Use `capture` to record a layout, fight, match or native replay. The `game`
namespace drives the running game process directly:

- [`mechcore-tools game start [--gui] [--online] [--level <0-4>]`](session.md#mechcore-tools)
  starts or reuses a game and leaves it at the main menu. The default launch is
  headless and offline. Use `--gui` for a window or `--online` for network
  access.
- `mechcore-tools game status [--level <0-4>]` prints the current game status
  alongside the shared `queue` snapshot from a running game.
- `mechcore-tools game stop [--match] [--level <0-4>]` stops the running game
  (`quit_game`), or exits the active replay or spectated match (`quit_match`)
  when `--match` is passed.
- `mechcore-tools game watch [--output-dir <dir>] [--wait-for-scene-seconds <n>] [--entry-timeout-seconds <n>] [--level <0-4>]`
  captures a live standard 1v1 through `record_watch_replay`. It starts an
  online game if none is running, enters rooms displayed at round 2 or later,
  writes the available partial native replay to `work/watch/` by default as
  `BattleID-rN.grbr`, and leaves immediately. `--output-dir` accepts a relative
  or absolute directory. Duplicate rounds are skipped and rooms cool down for
  60 seconds after leaving.
- `mechcore-tools game tournament <list|page|download> [options] [--level <0-4>]`
  exposes the Adapter's online `tournament` operation and starts an online game
  if none is running:
  - `list` prints the retained tournament list and replay server base URLs.
  - `page --match-id <n> --sub-id <n> --page <n>` reads one subdivision ranking
    page.
  - `download --replay-path <ver/id.rep> --output <file.grbr>` downloads and
    exports one native server replay.

Standalone `game status` and `game stop` require a running game. `--level <0-4>`
orders requests against other clients.

## Error taxonomy

Exit 0 denotes success and 1 indicates failed verification. Command failures
emit a JSON diagnostic on stderr. Exit 2 means `usage`, 3 means `refused`,
4 means `unavailable` (see [session errors](session.md#error-taxonomy)),
and 5 means `failed`.

## Unresolved

None.
