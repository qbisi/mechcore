# Game session acquisition

## Scope

This contract defines how a `mechcore` process acquires the running game, how
it classifies what it finds, and what each classification permits. It is the
shared contract behind shell sessions, standalone game commands and the game
backend of `convert` and `verify`. Each caller selects one of the acquisition
modes in the [state matrix](#state-matrix).

What happens after acquisition is not here. The socket, its operations and
their refusals are [adapter.md](../adapter/adapter.md). This document ends
where a client is greeted.

## Who owns the socket file

The Adapter owns `/tmp/mechcore-adapter-<uid>.sock` (or `MECHCORE_ADAPTER_SOCKET`)
for its whole lifetime. It creates the endpoint at mode `0600`, admits only a
peer with the same effective UID, and removes the endpoint on exit.

On bind the Adapter refuses to replace a non-socket or a socket owned by
another UID, refuses to replace an endpoint that is still live, and otherwise
unlinks the stale file before binding.

**The endpoint exists exactly as long as the hosting process.** The Adapter
runs on a detached thread, so a Unity shutdown tears the process down without
unwinding it; a process exit handler therefore unlinks the endpoint. This also
covers the player closing the window. Deleting the endpoint earlier, when
`quit_game` is handled, would leave a window in which the game is still alive
with no endpoint, which a client cannot distinguish from state **C**.

An exit handler does not run on `SIGKILL`, `abort()`, or `_exit()`, so a
crashed or force-killed game still leaves state **B** behind. That is a
recoverable state, not a leak: the next bind clears it.

`mechcore` never creates, unlinks, or chmods that path. A stale endpoint is
resolved by the next Adapter bind, not by the client.

## Detection signals

Three independent signals classify the environment. None requires `lsof`,
parsing another process's environment, or any dependency beyond `libc`.

**1. Game process.** Enumerate processes and match the Mechabellum executable
path. This is the only way to distinguish "no game" from "a game the player
started without the Adapter".

**2. Connect result.** `connect()` on the endpoint. `ENOENT` means no file;
`ECONNREFUSED` means a stale file with no listener.

**3. Greeting.** A client claims the game, and the Adapter answers that claim. A client that connects, claims, and receives no line has not been
accepted by a serving loop.

The game is shared ([adapter.md](../adapter/adapter.md#turns)), so every claim
is greeted, however many clients are connected and whatever they are doing:

```json
{"kind":"hello","protocol":"mechcore.adapter.v14","capabilities":["status", "..."],"game":{"adapter":"…","headless":true,"offline":true,"linger_seconds":30}}
{"kind":"leaving","protocol":"mechcore.adapter.v14"}
```

The one other answer is `leaving`, from a game that has started to quit. A
greeting timeout after a successful connect is therefore never occupancy; it
indicates an unresponsive Adapter and must be reported as such.

The greeting is written by a thread that does nothing else, so its absence is
the Adapter's, not a client's. State **F** is reproduced by stopping the game process: the
kernel still completes the connection from its listen backlog, but no thread
writes a greeting, and `attach` reports `adapter_unresponsive` at the deadline.
Continuing the process restores the greeting, so **F** is a momentary reading
rather than a latched state.

## State matrix

| Process | Endpoint | Probe | State | `launch` | `join` | `attach` |
| --- | --- | --- | --- | --- | --- | --- |
| absent | absent | — | **A** clean | launch | launch | fail `no_game` |
| absent | present | connect refused | **B** stale endpoint | launch | launch | fail `no_game` |
| present | absent | — | **C** foreign game | fail `foreign_game` | fail `foreign_game` | fail `foreign_game` |
| present | present | `hello` | **D** adapter listening | join, or retire and launch | join | join |
| present | present | `leaving` | **E** a game quitting | wait, then as found | same | same |
| present | present | no greeting | **F** adapter unresponsive | fail `adapter_unresponsive` | same | same |

State **C** is the player's own game. The Adapter cannot be injected into a
live process, and starting a second instance would corrupt both. All three modes
fail closed and name the running PID.

The verbs differ in states **A** and **B**, where `launch` and `join` start a
game and `attach` refuses to, and in **D**, where only a launch judges the game
it found. `join` is what a request that only needs its turn acquires with
([Declaration](#declaration)): any game can serve it, and one started for it
serves everyone after.

In state **D** a launch looks at the game it found. A game `mechcore` launched
is [lingering](#leaving-the-game) once nobody uses it, and a launch reuses it when
it can do the work, which is the point of lingering: a batch of commands pays
for one game start. It cannot when it loaded an Adapter other than the one
beside this `mechcore`, as it does after a rebuild, when it runs headless and
the launch wants a window, or when it is offline and the launch is not, or the
other way round. The launch then asks it to quit, waits until
the process and its endpoint are gone, and starts a new game as in state
**A**; a game another client is connected to is not retired under it, and the
launch fails `adapter_busy` instead. A game started any other way is joined as
it is, window or not, stale Adapter or not.

State **B** does not unlink anything. The Adapter clears the stale endpoint
when the newly launched game binds.

Every acquisition carries a level in `0..=4`, declared where the acquisition is
made — `game launch --level` in a prompt or as a command, `--level` on any
other command — and defaulting to `1`. A level orders this client's requests
against everyone else's ([adapter.md](../adapter/adapter.md#turns)): it decides
who goes first, and a strictly higher one stops a running request or takes a
lease back. Requests of one level take turns by client, and never stop each
other.

An evicted client has nothing left to release: the game is being kept for
whoever outranked it. Its run ends where it was interrupted, reports
`{"operation":"evicted","completed":false}`, and exits successfully.

A game that has started to quit answers every claim `leaving`, whatever its
level, and then goes. Its endpoint is removed as the process exits, so for
that moment the process is there with no endpoint, which a claim that was told
to wait reads as the game on its way out rather than as state **C**; it then
finds state **A**.

## Leaving the game

No session shuts the game down on its way out, whether it launched the game or
joined it. A game `mechcore` launched **lingers**: `mechcore` starts it with
`MECHCORE_ADAPTER_LINGER_SECONDS=30`, and once its last client has left and
nothing is asked of it, the game is at the main menu and waits 30 s for the
next one. A
claim in that time is served at once, by the same process. A game nobody
claims quits itself from the main menu; if the process has not exited 30 s
after asking Unity to quit, the Adapter ends it.

A game started any other way, with the Adapter injected by hand, has no linger
and waits for ever. It belongs to whoever started it.

`quit_game` is an operation any client may call to end the game now, for
everyone: whatever runs or waits is answered `game_stopped`. A running
game keeps the Adapter it started with, and a launch retires a lingering game
whose Adapter is not the one found beside it or in `../lib`, so a rebuilt
Adapter is loaded by the next launch without quitting anything by hand.

The shell banner says whether a session launched the game or joined it, and
where a launched game's output goes.

## Declaration

### mechcore shell

```sh
mechcore shell
> game launch
> game launch --online
> game launch --gui --online
> game attach --level 3
> game detach
```

A shell opens without a game and reports how to acquire when a game operation is
asked for. Acquiring is an operation and not an option: the prompt is a
session, and a session says so in a line rather than in the command that
started it. `--level` rides on the line that claims, defaulting to `1`, so
what a session's requests outrank is stated where it is claimed and nowhere
else. A session's first scene operation takes the lease, which it keeps until
it leaves the game.

A session may therefore start without a game, run a comparison, and take
the game only when it needs one. `game detach` and `quit` leave the game as
any exit does ([Leaving the game](#leaving-the-game)).

### mechcore game

A command is one operation and then an exit. `game launch` starts a game,
headless and offline unless `--gui` asks for a window or `--online` for the
network, answers once it stands at the main menu, and leaves it to linger.

`convert --backend game` and `verify --backend game` use `join` to take turns
in the running game. If none runs they start a headless, offline game.
`game record --watch` also uses `join`, starting a headless, online game
when needed. Other standalone game operations, including `game record` of
the current scene, require a running game.

```sh
mechcore game launch
mechcore game status
mechcore game apply_layout layout.yaml --level 3
```

A launch that finds a game it can reuse joins it, as in a shell. `--launch` on
any other command is refused and names `game launch`; `attach` and `detach`
hold a game for longer than one command, so only a shell takes them.

`--level` is the one acquisition option a command takes, because a command
claims like any other client. `game status` reports the game's line beside its
status, under `queue`.

## Headless

A headless launch starts the game with Unity's `-batchmode -nographics`.
It opens no window and uses the null graphics device. The same fight must
produce the same MCFR content hash with or without a window.

The Adapter reads the same two switches off the game's command line, whoever
started it:

- `-batchmode` keeps the game out of the Dock. A process is filed as a Dock
  application or a background one from its bundle's `Info.plist` when it checks
  in, so the Adapter marks the in-memory copy `LSBackgroundOnly` from its
  initializer, before that happens; the bundle on disk is untouched.
- `-nographics` refuses `record_fight` with a `video_output`, since no frame
  is ever rendered ([adapter.md](../adapter/adapter.md#record_fight)).
- `-nographics` also answers `VideoSetting.TryFixResolution()` false. Without
  graphics the screen reads 640x480, below the smallest resolution the game
  supports, and `StartUpCommand.OnPlatformInitCb` then asks for a restart in a
  popup and returns without opening the login window: the game never logs in,
  and the lobby and the proxies login registers, `LobbyProxy` among them, do
  not exist. `-screen-width` and `-screen-height` are not honoured without
  graphics, so the Adapter hooks the method instead, from its initializer,
  and the boot goes on as it does with a window.

## Offline

An offline launch takes the game's network away, Steam's included. The game
is started as `sandbox-exec -p <rules> /usr/bin/env DYLD_INSERT_LIBRARIES=<Adapter>
<game>`, and the rules refuse every IP connection in either direction, the
loopback included. `env` is there because dyld drops `DYLD_` variables on the
way into a system binary, so the Adapter has to be named inside the sandbox.
The Adapter's endpoint is a Unix socket, which the rules leave alone.

Steam's client talks to the game over the loopback, so its initialisation
fails ("Cannot create IPC pipe to Steam client process"). The game then shows
a popup that only quits, never logs in and sends no request to its servers,
and stays in its menu scene with no match. That is all `main_menu` means
([adapter.md](../adapter/adapter.md#status)). Training Ground and replay
recordings work without Steam running or signed in. The Adapter refuses
`record_watch_replay` and `tournament` in a sandboxed process with
`invalid_game_state`. Use `game launch --online` for these operations.

## Error taxonomy

Every acquisition failure carries a stable code, the observed state, and the
concrete next action.

| Code | Meaning | Reported detail |
| --- | --- | --- |
| `no_game` | `attach` with no running game | endpoint path probed |
| `foreign_game` | game running without the Adapter | PID, executable path |
| `adapter_busy` | a launch would retire a game other clients are connected to | why the game cannot be reused, how many others |
| `adapter_unresponsive` | the greeting or the exit of a game answering `leaving` timed out | endpoint path, deadline |
| `protocol_mismatch` | greeting protocol or capability set differs | expected and observed |
| `launch_failed` | Adapter dylib or game executable missing | resolved paths tried |

`adapter_busy` and `adapter_unresponsive` are distinct states and must not be
collapsed into one message: the first is a game that answers and is in use,
the second one that does not answer.

## Resolved paths

| Item | Resolution order |
| --- | --- |
| Adapter dylib | beside the running `mechcore` executable, then in `../lib` relative to its directory |
| Game executable | `MECHCORE_GAME`, then the default Steam location |
| Endpoint | `MECHCORE_ADAPTER_SOCKET`, then `/tmp/mechcore-adapter-<uid>.sock` |

Resolving the dylib as a sibling of the executable keeps a built `target/release`
directory relocatable as a unit. A `launch_failed` error names every path it
tried.

## Diagnostics

Two log channels carry native-side detail, and they are separate. Neither
appears in a frontend's own output, so both are worth naming before a capture
is investigated.

| Log | Written by | Contains |
| --- | --- | --- |
| `/tmp/mechcore-game-<uid>.log` | this tool, per launch | the game process's stdout and stderr, including every Adapter `eprintln!` |
| `/tmp/mechcore-game-<uid>.unity.log` | Unity, headless launches | engine startup, IL2CPP, and game-side exceptions |
| `~/Library/Logs/GameRiver/Mechabellum/Player.log` | Unity, launches with a window | engine startup, IL2CPP, and game-side exceptions |

A headless launch names its Unity log explicitly with `-logFile`, so native
startup can use `Application.consoleLogPath`.

**These do not overlap.** Unity writes `Player.log` through its own file
handle, not through file descriptor 2, so Adapter diagnostics never reach it;
conversely the game's own engine logging never reaches the launch log. A failed
capture usually needs both.

`Player.log` is truncated on each game start and the previous run is kept as
`Player-prev.log`, which is the copy to read after a failure that has already
been followed by another launch. Its directory is the Unity company and product
name, chosen by the game rather than by this tool, so an update may move it.

The launch log sits beside the endpoint, user-scoped for the same reason and
truncated on each launch. A game reused by the next launch keeps writing to
the log it was started with, so a batch's sessions share one. Its path is reported
in the shell banner. An **attached** session has no launch log: whoever started
that game chose where its output went.

A non-default `MECHCORE_ADAPTER_SOCKET` moves the endpoint for both the Adapter
and the client. A game launched with a custom endpoint while the client probes
the default one is indistinguishable from state **C**; pass the same override to
both sides.

## Unresolved

**Should a custom endpoint be discoverable?** A game launched with
`MECHCORE_ADAPTER_SOCKET` set, probed by a client using the default, reads
exactly as state **C**: a foreign game. The current answer is that both sides
must be given the same override. The alternative is for detection to read the
endpoint from the process it already found, which would remove a class of
confusing failure at the cost of a fourth detection signal.


