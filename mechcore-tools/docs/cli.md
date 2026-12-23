# mechcore-tools command line

## Scope

These commands drive the installed game. Each command acquires a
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

## `verify`

`mechcore-tools verify [--update] [--level <0-4>] [--mechcore <path>] [<file>...]`

Read paths from stdin when no files are given. Record each fight or MCFR
again in one game session. Emit one JSON `mechcore.verify-result` per input
in order, including validity, differences and whether the file was updated.
`--update` replaces differing files with the game's result. Fight assertions
are evaluated against the fresh recording by `mechcore query --no-cache`.
Use `--mechcore` to select the query binary explicitly.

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
