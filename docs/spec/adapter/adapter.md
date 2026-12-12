# Mechcore adapter

## Scope

This contract defines the socket an in-process adapter exposes to the clients
that share the game: how a client claims it, which operations it may then
request, in what order they reach the game, what each returns, and what each
refuses.

It does not define the documents that cross that socket. A layout is
[layout.md](../document/layout.md) and a recording is
[mcfr.md](../mcfr/mcfr.md); the adapter validates against those rather than
restating them. Cross-scene readiness is not here either. A lifecycle operation
returns when its own native work completes, and waiting for the game to settle
afterwards belongs to [session.md](../mechcore/session.md).

Operations read a live game or submit native actions and read the result back. All are
fail-closed: an accepted native action is never sufficient on its own, and
nothing partial is ever published.

## Build and launch

`mechcore-adapter` is an in-process Rust `cdylib`. On macOS the release
artifact is `target/release/libmechcore_adapter.dylib`; the artifact name is
not tied to a game version.

The repository selects stable Rust in `rust-toolchain.toml`. The CLI and
Adapter are independent Cargo packages. Build both from the repository root
when using the game:

```sh
cargo build -p mechcore --release
cargo build -p mechcore-adapter --release
```

Rebuild `mechcore-adapter` when its source or shared dependencies change.
`cargo run --release -- game launch` builds the CLI alone and loads the
existing Adapter. The workspace defaults to the CLI; use `--workspace` for
workspace-wide checks on macOS. Everything that needs no game builds without
the Adapter on other platforms:

```sh
cargo build -p mechcore --release
cargo test --workspace --exclude mechcore-adapter
```

Both packages use the workspace's release profile, which permits unwinding
so the Adapter can catch panics at the game boundary. Building both puts their
artifacts in the same release directory:

```text
target/release/mechcore
target/release/libmechcore_adapter.dylib
```

Debug builds, custom target directories and explicit target triples use their
corresponding output directory. The CLI searches its own executable directory
first, then `../lib`, for `libmechcore_adapter.dylib`. An installation may
therefore put `mechcore` in `bin/` and the Adapter in `lib/`. Resolution is
relative to the running executable, independent of the working directory.
When both candidates are missing, `game launch` refuses with `launch_failed`
and lists the paths searched. A running game
keeps the Adapter it loaded, including when using `attach`. A game `mechcore`
launched lingers after its last client, and the next `game launch`, as a
command or in a shell, retires it and starts a new one when the Adapter it
loaded is not the one found by `mechcore` and no other client is connected, so a
rebuilt Adapter is loaded without quitting anything by hand. A game started any other way is joined with the
Adapter it has; `quit_game` is a plain operation any client can call for that
reason. When the wire contract itself changed, the running game answers with
the old `protocol` name and every new client is refused with
`protocol_mismatch`; a lingering game quits itself within 30 s, and any other
is quit from the game's own menu, before launching again.

The default Steam game executable is home-relative:

```text
Library/Application Support/Steam/steamapps/common/Mechabellum/Mechabellum.app/Contents/MacOS/Mechabellum
```

`mechcore` launches the game itself. It resolves and injects the Adapter, so
no caller assembles that command:

```sh
mechcore shell
> game launch
```

The equivalent by hand, for a game this tool will later `attach` to:

```sh
DYLD_INSERT_LIBRARIES="$PWD/target/release/libmechcore_adapter.dylib" \
  "$HOME/Library/Application Support/Steam/steamapps/common/Mechabellum/Mechabellum.app/Contents/MacOS/Mechabellum"
```

A headless game is the same command with Unity's `-batchmode -nographics`
after the executable. The Adapter reads those two switches off the game's own
command line: `-batchmode` keeps the process out of the Dock, and
`-nographics` refuses a video and lets the game past the resolution check
that would stop it before logging in
([session.md](../mechcore/session.md#headless)). An offline game is started
inside `sandbox-exec` with rules that refuse every IP connection, and the
Adapter refuses `record_watch_replay` in a sandboxed process
([session.md](../mechcore/session.md#offline)).

[session.md](../mechcore/session.md) defines which of the two applies, what each verb
refuses, and where the launched game's output is written. Both sides resolve
`MECHCORE_ADAPTER_SOCKET` the same way, so an override moves the endpoint for
the Adapter and every client together.

The Adapter reports failures it cannot answer over the socket, such as a
rejected peer or a dropped client, on the game process's standard error.
See [session.md](../mechcore/session.md#diagnostics) for where that stream lands and
how it differs from Unity's own `Player.log`.

## Wire protocol

The adapter creates a Unix domain socket and serves every client that claims
it. When `MECHCORE_ADAPTER_SOCKET` is absent, the endpoint is
`/tmp/mechcore-adapter-<uid>.sock`. A configured path must be absolute and no
longer than 100 bytes. The adapter refuses to replace a non-socket or a socket
owned by another user, creates the endpoint with mode `0600`, and admits only a
peer with the same effective UID.

Messages are UTF-8 JSON, one object per line, with a maximum encoded size of
1 MiB. A new connection speaks first, and says who it is and what it is worth:

```json
{"kind":"claim","protocol":"mechcore.adapter.v14","level":1,"client":"mechcore-divergence"}
```

`client` names whose requests these are, and is what turns are shared out by:
the commands one session runs, each on its own connection, are one client.
`mechcore` takes it from `MECHCORE_CLIENT`, and otherwise from the name of the
directory it runs in, which is a session's own checkout. The level is `0..=4`.
It orders requests and nothing else ([Turns](#turns)). A connection that says
nothing within three seconds is dropped, and anything that is not a claim, or a
claim that names no client, is answered
`{"kind":"refused","protocol":"...","reason":"..."}` so it is not mistaken for
an adapter that stopped answering.

Every claim receives:

```json
{
  "kind": "hello",
  "protocol": "mechcore.adapter.v14",
  "capabilities": [
    "status",
    "start_test",
    "apply_layout",
    "record_fight",
    "record_replay_round",
    "record_watch_replay",
    "tournament",
    "toggle_fight",
    "speed_up",
    "quit_match",
    "quit_game",
    "lease",
    "queue"
  ],
  "game": {
    "adapter": "9f2c…",
    "headless": true,
    "offline": true,
    "linger_seconds": 30
  }
}
```

`game` is what the claim was admitted to. `adapter` is the BLAKE3 of the
Adapter library the game loaded, read when the Adapter started; `headless` is
whether the game was started with `-nographics`; `offline` is whether the
process runs in a sandbox, which is how `mechcore` takes the network away and
nothing else puts the game in one; `linger_seconds` is how long
the game waits for its next client before it quits itself, and is `null` for a
game that waits for ever. A launch reads it to decide whether a game left
running can do its work
([session.md](../mechcore/session.md#leaving-the-game)).

A game lingers only when it was started with `MECHCORE_ADAPTER_LINGER_SECONDS`,
a positive number of seconds, which `mechcore` sets on every game it launches;
any other value stops the Adapter from starting. A game lingers from the moment
nobody is connected and nothing is asked of it. When no claim arrives for that
long, it quits the game from the main menu, answers every claim that arrives
meanwhile `{"kind":"leaving","protocol":"..."}`, and ends the process itself
if it has not exited 30 s later. A client told `leaving` waits for the game to
be gone and starts another.

A request contains a caller-chosen identifier:

```json
{"id":1,"operation":"record_replay_round","arguments":{"grbr":"…","round":6,"output":"…"}}
```

Success and failure responses preserve that identifier:

```json
{"kind":"response","id":1,"ok":true,"result":{"recorded":true}}
{"kind":"response","id":2,"ok":false,"error":{"code":"invalid_game_state","message":"no active match"}}
```

A request that waits for its turn is told so first, with where it stands in
line counting from one, and again when it starts, which is where its own time
begins; a client's timeout for the operation runs from `started`, not from the
request:

```json
{"kind":"queued","id":1,"position":3}
{"kind":"started","id":1}
```

Request arguments are typed, and their types live in `mechcore-protocol`
alongside the operation names, so both ends of the socket compile against one
definition. Every argument type rejects unknown fields. Naming them in one place
is what keeps a caller from inventing a field the adapter will refuse, which is
otherwise only observable with the game running. `apply_layout` carries a layout
document, whose type the same crate names and `mechcore-document` validates.

### Turns

The game is one, and its clients are many. How a request reaches it depends on
the operation:

- **At once.** `status`, `queue` and `quit_game` are answered whoever holds the
  game. `status` asked by anyone but the lease holder is what the game last
  answered, read at least once a second while it is free and after every turn:
  asking the game itself would wait for somebody else's turn to end.
- **In its turn.** `record_replay_round`, `record_watch_replay`, `tournament`
  and `lease` wait in line. Recordings start and end at the main menu;
  tournament requests use the online proxies without entering a match.
- **Under the lease.** `start_test`, `apply_layout`, `record_fight`,
  `toggle_fight`, `speed_up` and `quit_match` act on a scene, which outlives
  the request that made it, so only the client holding the lease may ask for
  them; anyone else is refused with `no_lease`. The holder's requests, of every
  kind, go before anyone else's. The lease goes with the connection that took
  it: when that connection closes, the game is returned to the main menu before
  the next turn.

Whenever the game is free, the next request is one of the highest level
waiting, and among those, one from the client served longest ago, and among
its requests, the first asked. A batch of a thousand rounds and a single round
asked for after them therefore share the game turn by turn, rather than one
waiting for the other to end.

A started request runs to its end, unless a request of a strictly higher level
arrives: that stops it at its next polling point, a capture included, and it
answers `evicted`. A request of a higher level likewise takes the lease back,
as does any request at all once the lease has gone 60 s without a scene request:
the holder is told

```json
{"kind":"evicted","protocol":"mechcore.adapter.v14","by_level":3}
```

and its connection closes. That notice is the difference between a taken game
and a crashed one. A client that reads it must leave the game process alone:
the adapter is keeping it for whoever outranked it. Requests of one level never
stop each other, so a batch that is willing to give way asks for level 0.

A connection that closes takes its waiting requests with it, and its running
request is abandoned at its next polling point. `quit_game` stops everything:
the running request is abandoned, every waiting one is answered
`game_stopped`, and the game returns to the main menu and quits.

`queue` reports what the game is doing for whom:

```json
{
  "ready": true,
  "lease": null,
  "running": {"client": "mechcore-divergence", "level": 1, "operation": "record_replay_round", "seconds": 2.4},
  "queued": [{"client": "scheduler", "level": 1, "operation": "record_replay_round", "seconds": 0.8}],
  "clients": [
    {"client": "mechcore-divergence", "connections": 1, "queued": 0, "done": 41, "failed": 0, "cancelled": 0},
    {"client": "scheduler", "connections": 1, "queued": 1, "done": 3, "failed": 0, "cancelled": 1}
  ]
}
```

`ready` is whether the game has reached its main menu since it started; no
turn starts before it has. `queued` is in the order the requests would be
served now. `clients` counts each client's requests since the game started,
`cancelled` being those dropped because their connection closed or the game
stopped.

### Execution

The hello capability list is authoritative. Operations not present in that
list are rejected even if private implementation helpers still exist inside
the dylib. Each connection's requests are read and parsed on a thread of its
own, which answers what is answered at once and queues the rest; one worker
thread runs the turns. Individual native actions execute synchronously on
Unity's main dispatch queue; the worker coordinates the multiple short actions
and status samples required by a multi-round `apply_layout`. A failed or disconnected mutation must not be
automatically retried.

The adapter returns after the native call or readback completes. `apply_layout`
also waits until the requested activation-round deployment is stable.
`record_fight` remains active through the complete logic-tick capture and
atomic MCFR publication. `record_replay_round` additionally owns replay
loading and round selection; it fights the replay without a scene, so it starts
and ends at the main menu.
`record_watch_replay` owns live matchmaking-scene selection, the available
replay cache, native GRBR publication, and return to the main menu; a
request of a higher level ends it early and without a recording.
Other cross-scene readiness belongs to the session layer, which observes the status
stream before returning from a lifecycle operation.

## Operations

### apply_layout

Neutral map crystals in the global `BuildingSystem` are retained, including
their RVO agents and collision/query indexes. They are native scene inputs, not
layout-side deployments: deleting them solely because they have no team can
change RVO neighbour queries even when they are outside the deployment area.
The prepare result reports their `retained_count` and `rvo_controller_count`
under `retained.neutral_crystals`. The session passes optional `layout.map_id`
to `start_test`, which validates it with `Config.GetMatchSettingOrNull` and
sets `BattleInfo.MapID` before `CreateHost`. Without it Mechcore explicitly uses
map 1021 rather than inheriting a mutable game default.
Replay export reads the actual `Match.GetBattleInfo().MapID`, so replay roundtrip
selects the source map rather than assuming the default scene is equivalent.

Input is the complete layout object defined by [layout.md](../document/layout.md), with a
positive top-level `round` and `sides.blue` and `sides.red` fields.
A layout is valid at any round, but this operation stages every earlier setup
round inside one timeout budget, so it refuses a `round` above
`MAX_STAGED_ROUND`, which is `15`. That budget is an executor limit, not a game
rule or a schema rule.

Typical output:

```json
{"applied":true,"round":3,"unit_count":12,"construction_count":1,"contraption_count":0,"skipped_rounds":[1,2],"stages":[{"stage":"prepare"},{"stage":"activation"}]}
```

The operation begins only during first-round Training Ground deployment. It
compiles and validates the complete layout before mutation, clears both sides,
and expires earlier empty deployment states synchronously. Every formation is
created in declaration/index order after the activation round begins, with its
index set directly through `MAD_AddUnit.UIDX`; missing indices remain absent
without creating/removing placeholder units. The
Adapter sets `MechTeam` experience, explicitly corrects a mismatching native
travelling state, and requires authoritative experience and
`SuperDeploymentSystem.IsTravellingUnit` readback after the final move.
Same-seed opening constructions are retained when `(type, position)` matches
and otherwise removed. Missing constructions are applied in declaration order
with native-allocated indices, without index placeholders. Contraptions and modifiers are then applied in the activation
round, whose deployment timer is reset before the operation returns.

Prepare only counts neutral scene FightCrystals; it does not deactivate, hide,
unregister or remove them. Selecting map 1021 produces 27 neutral
crystals with zero RVO controllers, while map 1001 produces 891 with 73 RVO
controllers. These are map inputs, not a Training Ground cleanup category.

Before the first combat update, capture fixes the deployed units and
their native formation slots. Units created on the first update take
IDs after all deployed units. The seven sections of
[`identities.json`](../mcfr/mcfr.md#实体清单identitiesjson) retain each
object's original association across team changes, death and rebirth.
A skill's release ordinal comes from the normalized layout. Each resolved
sub-effect records its actual position and any interrupting shield.

Replay and Training Ground capture allocate MCFR Building IDs by
`(team_id, building_type_id, position.x, position.y, position.z)` using raw Q32.32
coordinates; duplicate keys fail closed. Native construction/building counters
and layout order do not determine these IDs. Existing IDs and target/event
references remain stable after allocation, including after object removal.

A structurally valid layout may contain a standing Sticky Oil Bomb area as a
`sticky_oil_bomb` entry of a side's `battle_skills` carrying `standing`. During
activation the Adapter installs every standing shield, then every standing oil
area, after the contraptions and before any release. It expands each oil
area's two ordered control points with the native fixed-point primitives,
creates only the mapped active indexes through `RangeItemSystem.AddItem`, and
restores any final clipped grids with immediate native readback. The mechanism
it restores is [terrain.md](../../rules/terrain.md); which sources
produce which values is not part of that contract, and this operation restores
whatever the replay recorded rather than deriving it from a type.

### quit_game

Input is an empty object.

Typical output:

```json
{"requested":true,"exit_code":0}
```

The operation ends the game for every client, and is answered at once rather
than in a turn ([Turns](#turns)): the running request is abandoned, every
waiting one is answered `game_stopped`, any match is left, and Unity
application shutdown is invoked from the main menu. The adapter confirms the
request; the session additionally waits for the Adapter to disconnect.

### record_fight

Input contains one absolute, non-existing destination with a `.mcfr` suffix:

```json
{"output":"/absolute/path/fight.mcfr"}
```

An optional `video_output` enables the logic-frame visual recording, and an optional `speed_up`
selects whether the recording runs on scaled time:

```json
{
  "output":"/absolute/path/fight.mcfr",
  "video_output":"/absolute/path/fight.mov",
  "speed_up":true
}
```

`speed_up` defaults to `true` and applies only without `video_output`. From arming until the
terminal tick the adapter holds Unity's `Time.timeScale` at 50, setting it again on every
`FightController.Update` because the game's `FightSpeedUpController` sets its own play speed while it
fights, and then puts back the value it found when it armed; a failed or stopped recording puts it back
too. The fight advances in logic ticks whatever the frame rate and the capture samples every tick, so
the scale changes how long a recording takes and nothing it records: a Rhino mirror of 210 ticks, a
Crawler against Wasps of 417 and a replay round of 2289 hash the same at 1x and 50x. It is set at
arming, not at the first fighting tick, because the transition into fighting runs on scaled time too
and took two of a recording's seconds unscaled. Above 50 a recording is bound by the game's own work
per tick: the Crawler swarm takes about 4 ms a tick at 50x and at 100x alike. The recording
does not vote for the game's speed-up (`RequestSpeedUp`), which the separate `speed_up` operation
still does. `record_replay_round` has no such field: it fights without a scene, so no frame paces it.

The optional path must be absolute, non-existing, distinct from `output`, and use `.mov`. A game
started with `-nographics` renders no frame, so it refuses a `video_output` with
`invalid_game_state` before arming anything. With no
`video_output`, no screenshot metadata is resolved, the camera is untouched, and no visual encoding
work occurs. With it enabled, the adapter uses the deterministic `calibration_topdown` view: native
Cinemachine and mouse/keyboard pan, orbit, and zoom controllers are suspended; the main camera is
fixed at world `(0,1070,-1070)`, rotated to `(45,0,0)`, and given a perspective field of view of
`20` degrees. It points at the battlefield origin along equal Y and Z offsets. The render is fixed at
1920x1080. Because the field of view is vertical and unchanged, vertical coverage is the same as the
earlier 2560x1600 render while horizontal coverage is wider, so frames from the two resolutions are
not pixel-comparable. Native perspective rendering is used so tower shadow decals do not become
opaque black quads. A renderer reproduces the calibration from the reported camera position,
rotation, field of view and media dimensions rather than from a fixed scale factor. A visual
recording temporarily sets `Application.targetFrameRate` to 20 and runs on unscaled time: the render
barrier below paces the logic update. A main-camera post-render hook releases the next `FightController.Update`; pixel readback at
that following update therefore captures a completed render of the pending MCFR snapshot rather than
the state being advanced.
The normal screen-space UI is included. The terminal snapshot is not returned until its completed
render has also been captured. Frames are JPEG-encoded and written as a QuickTime Motion JPEG stream
whose sample duration equals `D.logic_step`; frame count must equal MCFR tick count. Screen and camera
controller state and the original target frame rate are restored after terminal capture or failure,
and partial media remains unpublished.
The result reports `view`, `projection`, camera position/rotation, and field of view alongside the media
dimensions so a renderer can reconstruct the same world-to-screen calibration.

The operation is valid only after layout completion in Training Ground deployment. It arms native
capture, starts combat, and records from `S(1)` after the first combat update through every subsequent
`FightController.Update` boundary through the unique fighting-to-over transition. When video capture
is disabled, time is scaled as `speed_up` describes. It calls `mechcore-mcfr::McfrWriter` directly, whose `finish` reads the
packaged file back and checks its hash before publishing it atomically, and returns the
state/transition counts and `hashes.result_hash`.

Projectile release/removal and damage use narrow native hooks so objects created and removed inside
one logic step remain in `E`. The release hook records the native projectile, owner and target; the
removal hook additionally records position and the native `intercepted` argument. During
`DamagePerformer.Perform`, the Adapter scopes the native provider attribution. Each
`FightController.OnActorHitted(HitDamageInfo)` then records one actor target and its positive
`damageReal`; `FightActor.ReduceLife(HitDamageInfo)` scopes that same attribution around synchronous
death processing. Battlefield Shield damage is recorded per actual Shield result. The same native
chain attaches the Shield reference to the subsequent projectile removal as `absorbed_by`. A target
no snapshot has numbered yet, a unit or shield that joined the fight within the tick, such as a
Rhino Assault's rhinos, is held by its native object and resolved once the tick's snapshot has
numbered it; a target that snapshot does not hold fails the recording. A unit that stands alive
again after its death, as a Phoenix does, may die again.

The native snapshot closure directly reads units, projectiles, the alive `FightCrystal` union
from every FightTeam's towers, buildings, and constructions, battlefield shields from
`AdvancedEnergyShieldSystem`, dynamic battlefield terrain from `RangeItemSystem`, personal shields, the four native status bits, the three
numeric-modifier channels, and every weapon of every entry returned by `FightMech.GetSkills()`.
Modifier getters are read in full and fail the recording on error; MCFR persistence then encodes
successfully read zero values as nullable sparse fields whose semantic default is no modifier.
Neutral map crystals registered only in `BuildingSystem` are outside the Building domain; their
`FightCrystal.OnDead` calls do not emit `building_destroyed`.

Battlefield shields are the independent `FightEnergyShield` objects managed by
`AdvancedEnergyShieldSystem`; a unit's `EnergyShieldController` remains the `personal_shield`
component of its Unit row. The Adapter obtains each Training Ground side's `IFightGroup` through
`FightTeam.GetFightGroup()` and reads both the full shield list and the active list. It persists
`active` and the nullable active-list index `active_order`, because runtime
reactivation appends an object and can change the interception order independently of Shield ID.
Unknown shield data-source classes, inconsistent active-list membership and dangling projectile birth
containment references fail the recording. A destroyed shield's address can be handed to a later
object, so a pointer that has left the full list and appears again is a new shield with a new
Shield ID, as a terrain's is. Whether the game pools the objects or the collector reuses the
memory was not read. Shield lifecycle
events are generated from authoritative changes in full-list membership at consecutive native
snapshot boundaries; the removal source proves destruction but not a narrower cause, so
`shield_destroyed.reason` is `unknown`.

Embedded layout contraptions are read from current native inventory, not
`GetFightObjectRecorder().GeRecords()`: full contraption shields (including
inactive reset-next-round objects), `TeamMineManager.GetLandMines()`, and the
live interceptor subset of `TeamInterceptSourceManager` sources. This retains
earlier-round objects without resurrecting consumed missiles or destroyed
interceptors. Unit interception sources are not layout contraptions. Layout
retains native full-list shield order at deployment and is not delayed or
reordered from S(1).

The same shield collection also holds standing Shield Airdrops. Those are
commander-skill objects, so export splits them out of `contraptions` into
standing `shield_airdrop` entries of the side's `battle_skills`. Each standing
Sticky Oil Bomb area, read from `RangeItemSystem` and grouped by its provider,
is exported as a standing entry named by that provider's skill.

Units are numbered afresh by every snapshot before S(1), because units can join as the fight
starts and the initial numbering is S(1)'s scene; the numbering S(1) writes is final, references the
first combat tick cached are carried over to it, and later units append IDs.
An ID assigned to a unit seen only in within-tick events remains valid for
the recording. The battle statistics dictionaries can retain that unit as
a recorder after it dies, even though no snapshot ever held it alive.
Before a unit has an ID, its death still carries the last hit's attribution
from that tick's unresolved native traces. Numbering resolves the unit
reference without dropping its source.

Native hooks use temporary Shield IDs before S(1). At the first advancing combat
snapshot, initial IDs are assigned once in `(team_id, active_order)` order, with
inactive shields following each team's active shields. First-tick-removed
shields follow all S(1) rows, grouped by team, keeping persisted IDs contiguous.
Those fallback groups sort by source kind, owner reference, position X/Y/Z,
radius, round policy, maximum energy and current energy; indistinguishable keys
fail closed. Cached references and first-tick traces are remapped before state,
projectile, instrument and event references are finalized. Removed objects
retain identities for E(1). After that boundary, IDs remain pointer-stable even
when active order changes; later new shields append IDs without reuse.
The layout still uses only `type`, `x`, `y` and ordinary placement bounds.

Dynamic terrain is enumerated by the six native `RangeItemType` controllers. A controller or item
list that has not been instantiated contributes an empty collection; each member returned by
`RangeItemController.GetItems()` is active and receives a stable Terrain ID. A pointer that has
left the lists and appears again is a new terrain with a new Terrain ID, since a released item's
address can be handed to a later object. The Adapter reads its
team, type, position, radius, optional grid mask, optional cross-round remainder, optional logic
lifetime, and the controller's direct unit applications. `affectedUnits` is joined to Unit IDs;
`affectedUnitTimes` and positive `effectTimeDuration` provide an optional periodic clock.
Terrain creation and removal events follow authoritative item-list membership changes at consecutive
snapshot boundaries. Removed pointers are tombstoned, and the removal source records
`terrain_removed.reason=unknown`. These snapshot-difference events are synthesized,
not native callback traces: creation events are appended first, then removal
events, with each batch ordered by stable Terrain ID rather than process-local
pointer address. Previously captured combat callbacks retain their original order.

Native capture coverage includes `oil`, `fire`, `acid`, and `fog` battle-skill
layouts. In those recordings all four terrain types were present in `terrains.parquet` and their
application lists referenced the affected enemy units. Oil populated the sparse
`remaining_rounds` field; fire, acid, and fog used null.

### record_replay_round

Input identifies an existing native replay, a one-based combat round, and a new
MCFR destination. The round has no upper bound: reading round `N` out of a
replay is decoding, not staging, so `MAX_STAGED_ROUND` does not apply here. The
replay may be one the game saved or a layout that `mechcore convert --to grbr`
wrote as one.

```json
{
  "grbr": "/absolute/path/match.grbr",
  "round": 6,
  "output": "/absolute/path/round-6.mcfr"
}
```

Both `record_replay_round` and `record_fight` take an optional `instrument`
list, the channels to record into the MCFR beside its tables:

```json
{"instrument": ["target_refs", "skill_attackable_checker", "target_search"]}
```

A channel is a view of the fight's inside that a study asks for. Channels
combine freely, every requested channel is written as the fight is, one member
`instrument/<channel>.parquet` each, and the hash does not read them, so a
recording with channels hashes the same as one without
([mcfr.md](../mcfr/mcfr.md#仪表盘通道)). A tick whose captured rows
do not answer exactly the requested channels fails the recording with
`capture_failed`. A channel whose hooks could not be resolved is refused before
arming, naming the channel and why.

`target_refs` records, per unit and tick, the mech's lock and the main skill's
`lockTarget` and `attackTarget`. Beside them, `skill_state` names the class of
the skill's current `SkillStateController` state (`SkillIdleState`,
`SkillPrepareState`, `SkillAttackState`, `SkillCoolingState`, …),
`skill_attack_phase` says which `SkillAttackController` phase is current —
`before`, `attacking`, `after`, or null between blows — and `skill_is_idle`
reads `FightSkillBase.IsIdle`. All three are plain field reads at the snapshot
boundary; they are null for a skill that is not a `FightSkill`.

`unit_pose` records how the view animates each unit's model: the pose a unit
is drawn in, which the fight never reads. `FightMech.GetMechEventListener()` is
the scene's `Mech`, whose `animationController` holds the model's main
`Animator` (`AnimationController.GetMainAnimator()`), and each of the
animator's layers is one row per tick: its name and weight
(`GetLayerName`, `GetLayerWeight`), the current state's `fullPathHash` and
`shortNameHash`, its `normalizedTime`, `length` and speed times speed
multiplier (`GetCurrentAnimatorStateInfo`), the state it is blending into while
`IsInTransition` (`GetNextAnimatorStateInfo`), the clips the state plays by
asset name with their blend weights (`GetCurrentAnimatorClipInfo`, each clip
named through `AnimatorClipInfo.InstanceIDToAnimationClipPPtr`), and the
animator's own `speed`. A unit whose view holds no animator, as a
Sledgehammer's does not, has no rows. A view animates once per rendered
frame, so a recording read for its poses runs with `speed_up: false`: at
the default scale fifty times the game's, the reads land on a frame
advanced by many ticks at once. A headless game animates its views too. The
channel reads the scene's views, and a fight with no scene, as
`record_replay_round` fights, has none: its units have no rows.

`projectile_reach` records each projectile's reach check.
`FightProjectile.Update` asks, of a projectile that locks a live or dead
target, `CalculateMaxMoveDistance` and then `FightCalculator.IsInRange3D`
whether the projectile still stands within that of its owner, and releases
one that does not with no damage. Both methods are hooked: the first notes,
on its thread, the projectile, its `owner` and `moveRange` and what it
returned; the second, when asked against that value, records the check it was
asked for: the transform's `position3D`, the radius, the projectile's
position, the range and its answer. The projectile and its owner are named
while the hook runs, since a projectile the check releases is gone by the
snapshot.

A unit's `control` is read at each snapshot from its entry in
`TeamTranslationSystem.translatingDatas`: the power its beams have added
(`TranslationData.progress`), and the owners of the skills whose beams hold it
(`TranslationData.sources`), in the order the build keeps them.
`ControllEffect.Start` and `Stop` add and take away a beam's skill,
`ControllEffect.Perform` adds each hit's power through
`TeamTranslationSystem.Translate`, and the entry goes with its last beam. The
field is a `SyncDictionary`, read through the two lists it keeps side by side.

The `rebirths` collection is read at each snapshot from
`DeadRebirthController.rebirthTasks`, the rebirth controller among
`DeadEffectSystem.deadEffectControllers`: each task's unit
(`RebirthTask.mFightMech`), numbered as it was alive, and where it will stand
again, `RebirthTask.GetPosAndRotation`, called with the task's own two `out`
vectors. A unit's `rebirth_count` is `FightMech.rebirthCount`, read with the
rest of its row.

Settlement scores come from the hook on
`FightResultController.CalculateScore(team, isAlive)`. While capture is armed,
each standing-unit answer is kept with `FightTeam.GetTeamIndex()`, including
calls outside `FightController.Update` at forced timeout. After both answers,
`MechTeam.expFloat` and `maxExpFloat` are read for every recorded formation;
`BattleSystem.OnFightOver` has already pruned experience. The recording is
published only after complete settlement and the last combat snapshot or
headless completion. No score event is appended to a combat tick.

`exp_range` records each kill's search for the formations near enough to share
its experience. `ExpSystem.DoCalculateExp` lists the formations that hit the
target and then calls `ExpSystem.AddRangeUnit`, which asks the killer's side's
`mechQuadtree` for a square `assistExpRange` wide around the target and appends
the formation of each unit it finds in range. The method is hooked, and the
list is read before and after it: a row holds the target, the formations
listed `before` the search and the formations it `added`, each by the
recording's formation number.

`skill_attackable_checker` records every call of
`SkillAttackableChecker.Check(bool isAttackingCheck)` made during the update a
row closes, in call order: the skill's owner, the skill's index in the
owner's `GetSkills()` (or its parent's, for a child skill the list does not
hold; null when neither is listed), `is_attacking_check`, the skill's
lock, attack target, state and attack phase read just `before` the call and
just `after` it, with its `attackTime`, `attackInterval` and its attack
controller's `performCount`, and what it returned. The method is hooked the way the
selector method is — its first four arm64 instructions, `sub sp` and three
`stp`, are stack-only and move to a trampoline unchanged — and is forwarded
with its arguments and result untouched; the reads on either side are field
reads, with no managed call. The skill's index is found at the snapshot
boundary, where `GetSkills()` may be called.

`target_search` records every target search of the update, one row each in
the order the searches returned: the unit or construction that searched, the
skill's index in its `GetSkills()` (null when it searched for itself), the
path the build took, how many candidates it scored, what it returned and the
nearest actor. `target_candidate` holds a search's five lowest scores, which
the build calls best, with the candidate and, where they are seen,
`CalculateScore`'s arguments: distance, distance score, angle, angle score
and side, and the search's maximum attack range, source rotation and rotation
window. Rows grow with the number of searches, not with
searches times candidates.

The build scores targets three ways, and the Adapter names a candidate in each:

- `select`: `ScoreRatingTargetSelector.Select` over fewer than 51 actors
  scores on the main thread, calling `CalculateScore` and then
  `Selector.CheckResultTarget(score, candidate)` for each candidate. The terms
  are kept from the first and the candidate taken from the second.
- `select_job`: `Select` over 51 or more actors scores on worker threads in
  `ScoreRatingTargetSelectJob` and calls `CheckResultTarget` on the main
  thread afterwards, so the candidate and its score are seen and the terms are
  null.
- `team`: a main skill without a skill group whose selector is a score
  selector is searched for its whole team at once by
  `TeamScoreRatingTargetSelectJob` on worker threads, which keeps only each
  source's winners. After `TrySelect` reads them back, the Adapter scores the
  source's candidates again from the job's `SourceData` and `TargetData`, with
  the job's own native functions (`DistanceCalculator.Calculate`,
  `FPoint.op_GreaterThanOrEqual` for the minimum range,
  `DistanceScoreCalculator.Calculate`, `FightUtility.CalculateAngle`,
  `AngleScoreCalculator.Calculate`, `CalculateScore`), and the winner the job
  kept must be the lowest score within `FPoint.op_LessThan`'s tolerance, or
  the recording fails.

A search that falls back from `TrySelect` to `Select` is two rows. What a
search returned is the second best when the best is not visible.

The three RVO channels record each `RVOAgentFixed.CalculateVelocity` of the
update, read on either side of the call. A solve sees only its agent's
neighbour list, at most `maxNeighbours` agents (20 in every recording so far),
and makes at most one VO from each, so the channels grow with the number of
agents, not with its square.

- `rvo_solve`, one row per solve: the agent's position, elevation and height,
  current and desired velocity (`sync_desiredVelocity`), desired target and
  speed, maximum speed, radii, size, priority, layers, `sync_group`,
  `sync_ignoreSameGroup`, `sync_team`, `maxNeighbours` and the neighbour count;
  how the solve ended (`locked`, `manual`, `free`, `avoided`); the velocity and
  target `BiasDesiredVelocity` left; the best point and score of each of the two
  `Trace`s of an avoided solve; and the `calculatedTargetPoint` and
  `calculatedSpeed` it wrote.
- `rvo_neighbour`, one row per entry of the neighbour list, nearest first: the
  neighbour, its squared distance, what `GenerateNeighbourAgentVOs` made of it
  (`opponent` for another RVO group, `team_radius`, `same_group`,
  `ignored_same_group` when the neighbour lets its group pass, `other_elevation`
  when the vertical ranges do not overlap), the index, radius and `colliding` of
  the VO it made, the VO's `Gradient` weight at the unbiased desired velocity
  (how far inside it that velocity lay) and, for an avoided solve, its
  `ScaledGradient` weight at the output velocity; the largest of those is the VO
  that bound the solution. A neighbour the recording does not hold, a map
  `FightCrystal` in neither side's building lists (map 1032 has them, map 1021
  none), has a null identity.
- `rvo_vo`, one row per VO of the solve's buffer, every field of `Agent.VO`. It
  is the one to leave off: it is about six times the other two together,
  in a fight of a few dozen units and in a round of a few hundred alike.

The kind of each neighbour is decided the way the build's loop decides it, and
the VOs it counts must equal the buffer's length, or the recording fails. The
weights come from the build's own `VO.Gradient` and `VO.ScaledGradient`, called
on a copy of each VO. A multithreaded simulator solves on worker threads and
joins them at the next update, four ticks later; while an RVO channel is
armed, the Adapter joins them before the tick that started them ends, with the
simulator's own `BlockUntilSimulationStepIsDone`, so every solve belongs to that
tick. The solves read only the buffers the update synchronised, and the physics
hash of every fight recorded with the channels equals the one recorded
without. A solve of an agent the recording does not hold is left out, and
must be a locked one.

The Adapter requires `main_menu`, and the fight never leaves it: the replay is
fought the way the game's own `SimpleSimulator` fights one, in a
`FastSimulationMatch` that builds no scene and runs to its end inside one
main-thread call. `MatchUtility.LoadReplay` reads the file and
`BattleRecord.IsValid` and `BattleRecord.IsAvaliableRound` must accept it and the
round. Every `PlayerRoundRecord` after the round is dropped, which is where the
match reads the round it ends on. The Adapter then builds the `BattleSetting`
that `PlayReplayCommand.StartReplay` builds for a replay (`MatchType.Replay`, the
record's map, both players replayed, the requested start round) and hands it to
`MatchUtility.StartFastBattleSimulation` rather than to `ClientAgent.CreateHost`.
That call sets `ExternalConfig.fastBattleSimulation` and clears
`fastFightSimulation` and `enableBattleView` and never puts them back; while
the first is set, `CreateHost` refuses every match that is not a replay, and
without the battle view a later match's units have no model, so its
`unit_pose` channel is empty. The Adapter restores all three before it
returns.

A round opens from its `PlayerRoundRecord` snapshot, not from the actions of the
rounds before it. The fight draws only from streams the game derives from the
record's `SystemSeed` and the round, so a round fought this way is the round a
scene replay of the same file fights.

Capture is armed before the match exists. It reaches the match through the
current `FightController`'s `match`, since a `FastSimulationMatch` is not a
`MatchClient`, and it ignores every update until `Match.get_RoundCount()` reads
the requested round. The capture hook reads the embedded layout at entry to the
final player's `PlayerController.FinishDeploy()`, before the native transition
can initialize fighting, but does not persist that pre-update state. `S(1)` is
the first state row. Earlier players are rejected unless every other player has
already completed deployment, so a partially replayed deployment cannot be
published. The existing fighting-to-over edge terminates MCFR recording. The
headless call runs on the main thread from a thread of its own, and the queue is
drained into the writer while it runs, so writing overlaps the fight; the
operation waits for the call to return before it answers or stops the capture.
The call returns once the fight is over. A fight that runs out of time ends
outside `FightController.Update`, so the capture never sees its fighting-to-over
edge; the tick last captured before the call returns is then the terminal one.
Two corpus rounds that ran out of time both end at tick 2360.

Replay formations remain ordered by and export their stable native unit index,
but those indices may contain gaps left by units removed in earlier rounds.
Each formation also exports its integer `MechTeam` experience. Replay
constructions export only `type/x/y`, sorted by that tuple, without native
construction indices. Negative and duplicate unit indices and negative experience fail
closed. Active commander
abilities enter `battle_skills` only when native
`TryGetReleaseCommanderSkillData` supplies positional release data; active
non-release abilities are outside that layout field.

The writer verifies the MCFR before publishing it, and the operation returns at
the main menu it started from. It never quits the game process. Invalid input, an unavailable
round and a capture failure publish nothing. A replay whose match ends before
the requested round's fight, so that the call returns with no tick captured, is
a `capture_failed` refusal as soon as it does, since nothing more can arrive.

### record_watch_replay

Input names an existing absolute work directory and bounded selection and
entry timeouts:

```json
{
  "output_dir": "/absolute/work/watch",
  "wait_for_scene_seconds": 900,
  "entry_timeout_seconds": 30
}
```

The operation enters a normal `VS_1_1` scene displayed at round two or later,
exports the available native replay cache, and immediately quits to
`main_menu`. It waits for neither a complete round nor the match result. The
native serializer writes directly into `output_dir`, never through the game's
Replay directory. `wait_for_scene_seconds` bounds selection and entry retries
together (1..86400); `entry_timeout_seconds` bounds each selected room's entry
(1..180), within that total budget.

The admissible scene is fixed, and no caller widens it:

- the server's matchmaking watch list (`ERoomListFilter.MatchFirst`), without
  competition `matchInfo`;
- exactly two players, subtype `Mod1V1`, no custom rule deltas, normal game
  mode, `VS_1_1` map mode, and displayed round at least two;
- fewer than the native 300-watcher limit.

Selection uses `SceneID`. The directory's `.watch-visits.json` excludes a
visited scene until 60 seconds after leaving it. Unvisited scenes precede
visited ones, then older visits and lower watcher counts decide priority.

The file is `BattleID-rN.grbr`, with both identity and round read from the
available spectator cache. The lobby's live round can be ahead of the captured
round. A result names `battle_id`, `round`, `output`, `recorded`, `duplicate`,
`finished`, `scene`, `left_at_ms`, `cleanup.match_exited` and the final `status`.
`finished` describes the match when captured; it need not be true. A duplicate
has `recorded: false` and `duplicate: true` and leaves the existing file intact.
Publication is atomic and never overwrites, including a concurrent collision.
An unavailable scene or an entry timeout returns `skipped: true` with a reason;
other failures remain errors. A published file survives a cleanup failure,
which returns an error instead of accepting the capture.

A request of a higher level stops the operation at its next poll with
`evicted`; the scheduler returns the game to the main menu for its claimant.
`scripts/corpus/collect-replays.py` asks at level 0 and stops at other errors.
The CLI defaults `output_dir` to `work/watch/`; the raw adapter API requires it.

After a game update, qualify this path with a live batch: every accepted entry
must return to `main_menu` and publish a nonempty native replay under the
requested work directory. Check that the default Replay directory has no new
files and repeat entry after the cooldown to compare the same room's BattleID.
Converting these partial replays to match documents is a separate task.

### tournament

An online-only API for tournament history and the game's server replay downloader.
It has no CLI verb. Each action owns one scheduler turn, yields to higher levels,
and waits at most 65 seconds, including online login and the native response.
Download preparation also waits for the native `TryLoadReplay(false)` cache load.
Python callers normally claim level 0. Sandboxed games refuse it with
`invalid_game_state`; malformed arguments with `invalid_arguments`; native
failures with `tournament_failed`; an unfinished response with `operation_timeout`.

List the recent tournaments retained by the server:

```json
{"action":"list"}
```

The result contains `ready: true`, `replay_urls` and `tournaments`.
`replay_urls` lists the configured native resource servers' replay base URLs;
a caller appends a native replay path to download the original protobuf `.rep`.
Each tournament has `match_id`,
`sub_ids`, Unix-second `start_time`, localized `title`, three untranslated
configuration `params`, `division_type`, `subtype`, and `source` (`history` or
`recent`). The list combines the native historical archive with ended entries
from the regular competition list, including midweek mini tournaments that
are absent from the archive, deduplicated by `match_id`. The regular list is
requested through the game's own request path; its throttle may reuse the
cached list. Dates, regions and tournament selection belong to the caller;
download selection uses `match_id`.

Load a subdivision's ranking page, starting with page 1:

```json
{"action":"page","match_id":12345,"sub_id":0,"page":1}
```

The result contains `ready`, `match_id`, `sub_id`, `page`, `pages`,
`rank_count` and deduplicated `replays` (native server paths). `results` holds
each 1v1 ranking row's `replay_path`, `player_id` (a decimal string), signed
`reactor_core`, signed `opponent_reactor_core`, and boolean `win`. These are
the history response's scores, independent of the downloaded replay. The caller
maps player IDs to replay seats and checks repeated rows for agreement. Each response
contains that server page only; callers deduplicate paths across all pages
and subdivisions. The Adapter reads the native ranking reply before the game
dispatches it to its history cache or results window. This also admits ended
mini tournaments without a historical-cache entry or an open results window.
Only the requested `match_id`, `sub_id` and `page` can complete the request.

Download and export one replay through `ReplayProxy`:

```json
{"action":"download","replay_path":"1.2.3/123456789.rep","output":"/absolute/work/tournaments/replay.grbr"}
```

The path must have the game's `<numeric-version>/<numeric-id>.rep` form;
`output` must be a new absolute `.grbr` path. The game downloads and decodes
the protobuf through its normal replay cache. The Adapter serializes the
resulting native replay, checks that the document reader accepts it, then
publishes atomically without overwriting. The result contains `ready`,
`battle_id`, `replay_path` and `output`. The native `BattleID` is the match's
identity, independent of the numeric server filename. Native cache files
remain in the game's Replay directory. Match conversion and batch publication
belong to `scripts/corpus/tournament-replays.py`, outside this API.

### lease

Input is an empty object.

Output:

```json
{"lease":true}
```

The operation waits for its turn and then holds the game for this connection,
at the main menu, until the connection closes or the lease is taken back
([Turns](#turns)). Asked again by the holder, it answers at once.

### queue

Input is an empty object, and the output is described under
[Turns](#turns). It refuses nothing and waits for nothing.

### quit_match

Input is an empty object.

Typical output:

```json
{"performed":true}
```

The operation requests that the active Training Ground, replay, or spectated
match exit. It refuses with `invalid_game_state` when there is no active match.
The MCP layer additionally waits for `main_menu`.

### speed_up

Input is an empty object.

Typical output:

```json
{"requested":true}
```

The operation submits the native fight speed-up request. It refuses with
`invalid_game_state` when there is no active match, and again when the match
exposes no action controller. `status` carries no speed field, so the native
call completing normally is the authoritative completion condition.

### start_test

Input optionally specifies the native match seed:

```json
{"seed":1787720817}
```

Omitting `seed`, or passing `0`, preserves the game's system-generated seed
behavior. Any nonzero signed 32-bit value is written to `BattleSetting.SystemSeed`
before host creation. This operation is the native boundary, so `0` keeps its
native meaning here. The layout schema does not: it rejects `seed: 0` and
expresses the same request by omitting the field, because a document has to
denote one scenario.

Typical output:

```json
{"created":true,"initial_supply":10000,"requested_seed":1787720817}
```

The operation creates the single fixed Training Ground mode used by
`apply_layout`. Both sides start with 10000 supply; advanced teams and all
reinforcement systems are disabled. Native constructions remain enabled during
room creation to preserve standard round-one deployment depth, then
`apply_layout` clears them before applying the requested layout. The MCP layer
additionally waits for first-round deployment readiness.

Both `PlayerAgent` objects are configured with `FirstRoundSupply=10000` and
`MaxRoundSupply=10000` before `CreateHost`, with exact getter readback
required. `apply_layout` therefore performs no hidden economy mutation of its
own: native layout actions still run their ordinary affordability checks and
deduct their exact costs.

### status

Input is an empty object.

Main-menu output:

```json
{"status":"main_menu"}
```

Training Ground output:

```json
{"status":"training_ground","round_count":1,"fight_ready":true,"deploying":true,"fighting":false,"match_seed":1787720817}
```

`status` is exactly one of `main_menu`, `training_ground`, `replay`,
`spectating`, or `unknown`. Every active match status additionally reports
`round_count`, `fight_ready`, `deploying`, `fighting`, and the effective
`match_seed` read from the native match random stream; a temporarily
unavailable native detail is `null`. `fight_ready` is whether the match already
owns a `FightController`, so `deploying` and `fighting` are `null` exactly while
it is `false`. `spectating` also reports `finished` from
`Match.get_IsFinished`, `watch_delay` from `BattleInfo.WatchDelay`, and `live`.

`live` is what the fight server said the match was doing when the spectator
joined, `null` until the server has answered the join. A spectator runs about
`watch_delay` seconds behind the match, so its own `round_count`, `deploying`
and `fighting` say where the match was; `live` is copied from the
`MatchStageInfo` answering the join, in `MH_MatchStageInfo.DoProcess`, since
the client keeps none of it:

```json
{"round":7,"state":"deploy","state_elapsed_seconds":61.0,"since_start_seconds":852.0,"deploy_time_seconds":100,"deploy_remaining_seconds":39.0}
```

`state` is one of `zero`, `loading`, `prepare`, `deploy`, `fighting` or
`ending` (`EFightState`). The two elapsed times are measured by the server's
clock, `ServerProxy.GetTimeSpanToCurrentServerTime`, from when the state and the
match began, and are read afresh at each `status`. `deploy_remaining_seconds`
is set in `deploy` only: `BattleInfo.DeployTime` less the time spent, the
latest the fight can begin, since both players may finish sooner. Deployments
have been seen to run a few seconds past it.

`main_menu` is the menu scene, `MainMenu` at build index 0, with no current
match. That scene is the active one from the game's start, at its login window
and at the popup an offline game stops on, so `main_menu` does not say the
game has logged in or shown its own main menu, only that no match is in the
way of the next operation.

`status` refuses nothing. It reports `unknown` rather than failing, so a caller
may use it to decide what to do about any other operation's
`invalid_game_state`.

### toggle_fight

Input is an empty object.

Typical output:

```json
{"performed":true}
```

The operation changes the Training Ground process state from deployment to
fight. The MCP layer additionally observes the fight transition before
returning.

## Errors

A failed response carries a `code` and a human `message`. The code is what a
caller branches on, and it answers one question: is repeating this request
worth anything?

**The request is wrong.** Repeating it unchanged cannot succeed.

| Code | Raised when |
| --- | --- |
| `invalid_arguments` | an argument is missing, malformed, or names a field no argument type declares |
| `invalid_request` | the line is not a request this protocol defines |
| `unsupported` | the operation is real but this build does not implement the path it needs |

**The game is not where the operation needs it.** Repeating the request from
the same game state fails the same way. Something has to move the game first.

| Code | Raised when |
| --- | --- |
| `invalid_game_state` | the operation requires a scene or phase the game is not in |
| `game_rejected_operation` | the game was in the right state and refused the native action anyway |
| `il2cpp_error` | a call into the game failed; a managed exception is named by its class and the managed frames it was thrown through |

**The game was taken.** `evicted` means a request of a higher level arrived,
or the lease went unused while someone waited. It is the one failure that asks
the caller to come back: the adapter keeps the game for whoever outranked it,
so a client that reads it must leave the process alone and ask again rather
than treat the adapter as crashed. `game_stopped` means `quit_game` ended the
game: whatever was running or waiting is answered with it, and the game is on
its way out. A scene operation asked without the lease is refused `no_lease`,
which asking for `lease` first answers.

**The operation did not finish.** `operation_timeout` and
`main_thread_dispatch_failed` say the work did not complete, not that it did
not happen. A mutation is never retried automatically, and a caller that
retries one is responsible for deciding the game is still where it thinks.

**The output failed.** Nothing partial is published, so a failed recording
leaves nothing to clean up, and retrying is harmless but pointless until the
cause is addressed.

| Code | Raised when |
| --- | --- |
| `capture_failed` | the capture itself broke, including a second recording header |
| `deployment_capture_failed`, `deployment_capture_timeout` | a named round's readback failed or did not reach its opening/finish boundaries |
| `match_capture_failed` | round/source coverage, state continuity or match writing failed, or the whole-match resource budget expired |
| `match_publication_failed` | destination creation, source identity recheck, syncing or no-clobber publication failed |
| `mcfr_error` | the recording could not be written, or did not read back as written |
| `video_error`, `video_verification_failed` | the optional video output could not be written or did not verify |
| `watch_history_io` | the work directory's visit history could not be read or saved |

**The teardown failed.** `replay_cleanup_failed` and `watch_cleanup_failed`
replace whatever code the operation would otherwise have returned, so the
original cause survives only in the message. They mean the game may not be back
at the main menu, which makes them the one class where the next operation's
precondition is genuinely unknown.

## Unresolved

**Should the error codes be a closed set?** A code is a free-form `String`
constructed at each failure site, and only `evicted` has a named constant in
`mechcore-protocol`. A caller cannot match exhaustively, and a typo at one site
is indistinguishable from a new code. Making them an enum would settle it, at
the cost of a protocol change every time a failure mode is added.

**Should a teardown failure hide the failure it followed?** Today the cleanup
code wins and the original error survives only as text. The alternative is
reporting both, which needs a shape the response format does not currently
have.

**Whose limit is `MAX_STAGED_ROUND`?** This contract refuses a round above it
because staging every earlier round must fit one timeout budget, and says so as
an executor limit rather than a schema rule.
[layout.md](../document/layout.md) leaves the matching question open from the
other side: whether a layout above that round is a valid document nothing can
currently apply, or not a document at all.
