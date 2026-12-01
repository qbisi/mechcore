# mechcore command line

## Scope

This contract defines the surface of the `mechcore` binary: the verbs it holds
over files, the namespaces it holds for what outlives one command, what each
operation takes and answers, how a result is written, and what an exit code
means. It is the shared contract behind the four ways an operation is called,
so a caller that learns one way can use the others.

What an operation means is not here. A decision's effect on a position is the
[action](../document/action.md) and [state](../document/state.md) specs, a
layout's shape is [layout.md](../document/layout.md), the stateless JSON-RPC
engine protocol is [rpc.md](rpc.md), single-problem bot solving is
[solve.md](solve.md), continuous arena hosting is [arena.md](arena.md), the
wire protocol behind the `game` namespace is [adapter.md](../adapter/adapter.md),
how a process acquires the game is [session.md](session.md). What the game
itself decides is [`docs/rules/`](../../rules), beside the tables in
[`config/`](../../../config) that the binary carries and computes with. This
document says how each operation is invoked and what comes back.

A match played here is a match of standard 1v1 as the documents describe it,
played by the rules this binary carries and fought by the simulator it carries.
The game is driven, never asked to decide: if a running game ever gains the
operations to take a player's decisions, that is another contract and not a
second engine behind this one.

A match header always writes its game version as `build`. Operations accept
older match versions and preserve the declared version when rewriting the
match, with a warning on standard error when it differs from this binary.
Validation, projection and simulation still use the current catalogues and
rules, so their answers may differ from the historical game. A version warning
does not change the exit code; malformed or unsupported data still can fail.

The binary carries no matchmaking, no accounts and no persistent match
coordination state: two-player matches run in memory under [`arena`](#arena)
or via external tooling over [`rpc`](#rpc).

## The shape of a command

```sh
mechcore <verb> <file>... [--options]
mechcore <namespace> <verb> [operands] [--options]
```

Four rules decide which of the two a command is and what it means.

**A namespace exists only for something whose state outlives a single operation.**
Two do:

| Namespace | Its object |
| --- | --- |
| `arena` | players, and the in-memory matches it runs them through |
| `game` | the running game process, and the session that holds it |

**An operation on files is a top-level verb, and a verb has one meaning across
every kind it takes.** The kind is read from the content, never from a flag or
an extension, and a verb given a kind it does not take is refused, naming the
kind. [Kinds and verbs](#kinds-and-verbs) says how each kind is recognised and
which verbs take it.

**`convert <in> --to <kind> [<out>]` derives a file of another kind.** `--to`
is required. Each pair is a **projection**, which extracts a subset of its
input; a **transcode**, which encodes input in another format or refuses what
that format cannot hold; or a **computation**, which runs the fight to derive
facts the input does not hold. Only a computation accepts `--backend`.
Without `<out>`, conversion to a layout or fight answers the document on
standard output, and a simulator computation to MCFR answers its result
without keeping a recording. Conversion to GRBR or match, and every game
computation, requires `<out>`.

`shell` and `rpc` stand outside both, because their object is an interactive
prompt or a stateless JSON-RPC service rather than a file or namespace. `solve`
is a top-level verb over a `match` or standalone `state` document that invokes
a bot over the shared bidirectional RPC protocol ([solve.md](solve.md)).

## Kinds and verbs

| Kind | Recognised by |
| --- | --- |
| `layout` | a YAML document whose first document states `kind: layout` |
| `fight` | a YAML document stating `kind: fight` |
| `match` | a YAML stream whose first document states `kind: match` |
| `state` | a YAML document stating `kind: state` |
| `action` | a YAML document stating `kind: action` |
| `mcfr` | the ZIP local file header an [MCFR](../mcfr/mcfr.md) opens with |
| `grbr` | the serialization header .NET's `BinaryFormatter` writes, which a native replay opens with |
| `html` | a self-contained player HTML page opening with `<!doctype html>` |

A YAML document that names no kind, or one this binary does not read, is
refused rather than guessed at.

| Kind | `verify` | `convert --to` | `diff` | `query` | `play` | `format` | `preview` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `layout` | yes | `grbr` (transcode), `mcfr` (computation), `fight` (computation), `html` (computation) | yes | — | yes (computation) | yes | yes |
| `fight` | yes | `layout` (projection), `grbr` (transcode), `mcfr` (computation), `html` (computation) | yes | — | yes (computation) | yes | — |
| `match` | yes | `grbr` (transcode), `layout` (projection), `fight`, `mcfr`, and `html` (computation) | — | — | yes (computation) | yes | — |
| `state` | — | — | — | — | — | — | yes |
| `action` | — | — | — | — | — | — | — |
| `mcfr` | yes | `fight`, `layout`, and `html` (projection), `grbr` (transcode) | yes | yes | yes | — | — |
| `grbr` | — | `match` (transcode), `layout` (projection), `mcfr`, `fight`, and `html` (computation) | — | — | yes (computation) | — | — |
| `html` | — | — | — | — | — | — | — |

A state and an action are verified inside a match. A standalone state also takes
`preview`, `solve`, and stateless `rpc` operations.

## One operation, two callers

An operation is a name, an argument object, and a result object. A top-level
verb is named by the verb alone, `verify` or `convert`, and a namespace's verb
as `<namespace>.<verb>`, `arena.new` or `game.record`. Multiple callers reach
the same underlying operations:

| Caller | How it names the operation |
| --- | --- |
| A command | `mechcore convert m.yaml --to layout` |
| A shell line | `convert m.yaml --to layout` |

A command's operands and options are the argument object written on a command
line. Each operation below names its operands in order; `--<field> <value>`
sets that field, and `--<field>` alone sets a boolean field to true. A caller
that would rather pass the object whole writes `--args '<yaml>'`, which no
other option may accompany.

A shell line is a command with the program name dropped. [`rpc`](#rpc),
[`solve`](#solve) and [`arena`](#arena) expose a separate bidirectional JSON-RPC
2.0 protocol defined by [rpc.md](rpc.md) and [solve.md](solve.md).

## Results

A result is one JSON object on standard output, carrying the `schema` of its
kind, which names the kind and no version: the shape follows the release, and
nothing here keeps an older one alive beside it. The Adapter's protocol is the
one versioned name, because a game can hold a dylib older than the CLI that
talks to it:

```json
{"schema": "mechcore.verify-result", "valid": true, "kind": "layout", ...}
```

An operation that answers per input writes one object per line, one per input,
in the order the inputs were given. `--format yaml` writes the same object as
YAML and `--format text` as a short human rendering; `json` is the default, and
an operation that has no text rendering refuses `--format text` rather than
inventing one.

Standard output carries results and nothing else. Progress, warnings and
prompts go to standard error, so a caller may read a result from a pipe while a
person watches the same run.

## Error taxonomy

A failure is one JSON object on standard error and an exit code:

```json
{"schema": "mechcore.error", "kind": "refused", "operation": "solve",
 "reason": "this match has no round 99"}
```

| Exit | Kind | What it means | Who fixes it |
| --- | --- | --- | --- |
| 0 | — | The operation happened | — |
| 1 | — | The operation happened and the answer is no: a file does not verify, two files differ | the caller's inputs |
| 2 | `usage` | The command is not one this contract defines | the caller's command line |
| 3 | `refused` | The rules do not allow what was asked: an illegal decision, a layout that does not compile, a kind the verb does not take, a fight outside what the chosen backend resolves | the caller's request |
| 4 | `unavailable` | The game is absent, busy or unresponsive, as [session.md](session.md) classifies it | the environment |
| 5 | `failed` | The operation could not be carried out: unreadable input, unwritable output, a broken file | the environment |

A fight the simulator refuses adds `sites`, where in the simulator's source
each of its reasons was raised, as `file:line` in the order the reasons are
given. A site is the same for every fight one binary refuses for that reason,
so a batch of fights counts its refusals by site; it names nothing a caller
can change, and moves with the source from one build to the next.

Exit 1 is an answer, not an error, and carries a result rather than an error
object. The four error kinds are distinguished so that an agent can tell a
decision it should not repeat (3) from a platform it should wait for (4).

A refusal never half-applies: a refused decision leaves the match exactly as it
was, and a refused operation writes no file.

## `verify`

`verify [--backend game [--update]] <file>...` checks each file against the contract its kind defines. It
takes its paths as operands, or one per line on standard input when it has
none, and answers one report per file, in order. A file that does not verify is
an answer, not an error: the reports are written and the command exits 1. A
file that cannot be read, names no kind, or is of a kind `verify` does not take
is a report like any other, whose `kind` is `unreadable`, so the rest of a
batch still runs.

- A **layout** is compiled as `game apply_layout` would compile it, and the
  report carries the counts of what it places.
- A **match** is checked against its seed, and each round's next opening is
  predicted from the one before. Every round is then fought from the layout its
  decisions deploy, as `convert --to layout` projects it: the simulator's result
  is written onto the deployment and held to the position the next round opens
  with, on the leaves the fight decides (the reactor core, each formation's
  `exp`, the contraptions and the standing objects). Each round starts from the
  position the match states for it, so one that is refused or differs does not
  keep the rounds after it from being fought. `fights.rounds` carries each
  round's `result`: `equal`; `differs`, with each leaf that does; `unsupported`,
  with the simulator's reason; or `not_projected`, with why its deployment is
  no layout. A match verifies only when every leaf outside the fight is
  predicted and agrees, every round projects onto a layout the compiler takes,
  and every fight is fought and agrees, except a round explicitly reported as
  `warning`. Stealth Cloak acquired after a Phantom Ray's flank
  deployment warns that layout projection cannot preserve that order. Acquiring Aerial Mode
  with Aerial Specialist and travelling Void Eyes also warns: research/flank
  order affects native life corrections which the state does not preserve,
  including after normalization. Wraiths with Floating Artillery Array and
  Aerial Specialist, with Land Cruiser researched before the round, warn about
  extra-weapon officer corrections retained across rounds. Those corrections
  are absent from state/layout. A warned round's fight comparison is skipped.
  All other checks continue, and
  this warning alone does not fail the match. Its `error` names the first
  check that fails.
- A **recording** is checked by simulating the layout it embeds again and
  comparing the result with what it holds. The report's `comparison` carries
  both timelines, the first tick they part at, and that tick explained.
- A **fight** is fought again as [`convert --to fight`](#convert) fights a
  layout: its projection, with its seed, through the simulator and the one
  reader. It verifies when the simulator's document states what it states, as
  [fight.md](../document/fight.md#根级字段) says a fight is checked: its
  outcome, its asserts' rows when it makes any, the simulator's recording
  asked each assert's query, and `ticks` and `hash` when the document states
  them. `compared` names which were, and `differences` lists each path
  they part on, as `diff` spells one, with the document's value as `expected`
  and the simulator's as `actual`. A document holds no tick of its fight, so a
  hash that differs names no tick; `verify` over the recording it was read
  from does. A fight the simulator does not fight, or whose recording its
  reader does not answer, does not verify, and the refusal is the reason.

`--backend game` has the game fight instead of the simulator, in a game
somebody started, attached once for the whole batch, as
[`convert --backend game`](#convert) joins one. A fight is recorded from its
projection with its seed, and a recording from the layout it embeds with its
seed and the instrument channels it holds; each recording is read back as a
fight and compared as above, the game's fight as `actual`. A layout or a
match holds no fight and is checked as without it. No game answering is
`unavailable`, and stops the batch.

`--update`, only with `--backend game`, writes the game's fight back to each
file it differs from: a fight document becomes what `convert --to fight`
reads from the new recording, with its leading comment kept, no
`game_build` where it stated none, and each assert's rows the new
recording's answer to its query, and a recording is replaced by the new one.
A recording that no longer reads as a fight, one of an older MCFR format, is
recorded again from its layout all the same. The report says `updated`, still
lists the `differences` it wrote over, and is valid. The simulator never
updates a file: a pinned result comes from the game.

## `convert`

`convert <in> --to <kind> [<out>]` derives a file of another kind, with
`--force` to replace an existing `<out>` and `--expanded` to write expanded
YAML documents when converting to `match`, `layout`, or `fight` (for `fight`,
expanding both deterministic input `sub_effects` and full entity-level
`outcome`). Passing
`--expanded` to `mcfr`, `grbr`, or `html` conversions is a `usage` failure.
Without `--force` an existing
destination is refused, because a conversion that silently replaced a file
would make a document's provenance unrecoverable; the input is read, never
written. A pair [the table](#kinds-and-verbs) does not name is refused, naming
both kinds.

**`grbr` to `match`, a transcode.** Reads a native replay and writes the match
document it records to `<out>`. It answers what it wrote and how much of each
transition the rules predict. A replay this converter does not read is refused
rather than partly converted, and the refusal names which of the replay's
properties it stands on.

**`match` to `grbr`, a transcode.** Writes a match back to `<out>` as the replay
it converts from, which converts to the same match again byte for byte, and
whose rounds the game fights ([match.md](../document/match.md#2-对局写回原生回放convert---to-grbr)
says where such a fight parts from the match's). A match it cannot write is
refused, naming why. It answers the replay's path, map, seed and rounds.
Both whole-match transcodes refuse `--round`. A partial match without the
opening and complete prefix cannot be encoded as a match replay; projecting
one available round to layout and encoding that layout produces a synthetic
single-round replay instead.

**`layout`, `fight` or `mcfr` to `grbr`, a transcode.** Writes a layout to `<out>` as a replay the
game fights: one deployment round, the layout's, opened from a snapshot that
holds legacy units and whose native restoration commands install the rest.
A fight or MCFR first projects its embedded starting layout; the replay carries
that position, not the original decisions, timeline or settlement. Only a
layout accepts `--seed`, which overrides the layout's seed,
and one of the two has to name it. The layout is compiled first, so a layout
`game apply_layout` would refuse is refused here too, and so is one a replay
cannot open or play: [layout.md](../document/layout.md#合成原生回放grbr) says what
it states and what it refuses. It answers the replay's path, map, seed and
round.

**`match` to `layout`, a projection of one round.** `--round <n>` selects a recorded
round; omitted, it selects the last state in the stream, including a partial
match's last captured state. A match with no deployment state is refused. The
layout is the one that round's fight starts from: the round's
decisions applied to the position it opened with, and that position projected.
It holds what the match states about that fight and nothing the match does
not, and a round whose decisions the rules do not settle is refused. It is how
a fight is run again without a recording being kept of it. Without `<out>` it
answers the layout on standard output; with one it writes the layout there and
answers its path and round.

When Stealth Cloak was acquired after a Phantom Ray's flank
deployment, this shared projection emits a warning on standard error and
continues. The simulator
always settles with technologies activated before deployment, so it may differ
from the native game; actual settlement follows the selected backend. New
purchases expand their explicit placement into native purchase and movement.
Initialization-sensitive histories retain the original research/flank order
when converted from GRBR or formatted as match documents. Only adjacent moves
of the same formation that stay within the same main/left-flank/right-flank
region are collapsed; crossing moves and intervening operations remain.
Verification reports the warning and skips that round's fight comparison,
continuing to check legal actions and non-combat transitions. Live match
settlement in `arena` uses this same projection path.

Acquiring Aerial Mode in a round with Aerial Specialist and travelling Void
Eyes also emits a projection warning. The native life corrections depend
on research/flank order that the state does not preserve even after
formatting. Conversion still executes the projected layout; match verification
reports that round as `warning` and skips its fight comparison. Rounds that
open with Aerial Mode already researched are outside this warning.

Acquiring Fire Extinguisher with travelling Hounds also warns about research
after flank deployment activating terrain clearing before arrival. This
controller state is absent from layout, including after normalization.
Conversion executes the projection; match verification skips only that
warned round's fight comparison. Rounds that open with Fire Extinguisher
already researched are outside this warning.

Wraiths with Floating Artillery Array and Aerial Specialist also warn when
Land Cruiser was researched before the round, or when Floating Artillery Array
is researched after Land Cruiser in this round. Their extra weapons can retain
officer corrections from initialization history which state/layout does not carry.
Conversion still executes the projection, and match verification skips only
the warned round's fight comparison. Researching the extra weapons before
Land Cruiser does not add the same-round warning.

**`match` to `fight` or `mcfr`, a computation.** Selects the round exactly as `match` to
`layout` does, projects its recorded state and decisions through that same
path, and fights the resulting layout. `--backend simulator` is the default;
`--backend game` records the layout in the game. The fight is recomputed,
rather than inferred from a later match state. The match supplies the seed,
so `--seed` is refused. Partial matches use only the decisions they hold.

**`fight` to `layout`, a projection.** Projects the fight's starting position,
including its seed, round and initial experience, through the same projection
used when recording a fight again. Drops settlement results, asserts, source,
ticks and hash. It runs neither backend. Without `<out>` it answers the layout
on standard output; with one it writes the file and reports its path and round.

**`layout` to `mcfr`, a computation.** Simulates one fight from a layout, with
`--seed <i32>` overriding the layout's own. It answers the simulation result:
the terminal structure of the fight, its hashes and its profiling. With
`<out>` it also writes the recording there, which [mcfr.md](../mcfr/mcfr.md)
defines.

The profiling is what the fight cost to compute, so the simulator's speed can
be followed from one change to the next. It gives the whole generation's
duration and its rate against the fight's own time, and splits the duration
into phases that add up to it: `prepare`, building the scene; `step`, the
rules advancing each tick; `snapshot`, reading each tick's state out; `record`,
hashing each tick and storing it when a recording is kept; and `finish`,
closing the recording and reading a written one's tick hashes back to check
its result hash. Beside them it states the fight's size as `unit_ticks`, the
live units summed over every tick, with `peak_live_units`, and the step's cost
per tick and per unit-tick, with the tick whose step took longest and how many
units it had.

**`--profile <svg>` samples where the time goes.** The phases say how a
conversion's duration splits; `--profile` says which functions inside them it
is spent in. The call stacks of the conversion this binary makes are sampled a
thousand times a second while it runs and drawn as a flame graph to `<svg>`,
which the report then names as `flamegraph`. An existing `<svg>` is refused
without `--force`, and the game's conversion, with `--backend game`, is not
sampled. A release build strips its symbols, so its graph names addresses;
`cargo build --profile profiling` is the release build with them kept, and
the binary to profile with.

**`fight` to `mcfr`, a computation.** Fights a fight document's projection
with the seed the document states, which is why it takes no `--seed`: the
fight whose result the document is.

**`grbr` to `layout`, a projection.** Selects a positive round shared by the
match snapshot and both players. `--round <n>` selects it explicitly; omitted,
the greatest available round number is selected, not a count of entries. A
standard replay follows the GRBR-to-match and match-to-layout paths. A
synthetic [layout replay](../document/layout.md#合成原生回放grbr) restores its snapshot
and commands directly; earlier empty placeholders are not available rounds.
An unavailable or unrepresentable selected round is refused, without falling
back to another round.

**`grbr` to `mcfr` or `fight`, a computation.** Uses the same round selection.
The simulator executes the layout that GRBR-to-layout projects. The game
opens the original GRBR and plays its native snapshot and actions directly;
it does not convert through match or layout, and does not inherit their
admission limits. An unsupported simulator projection is refused without
switching backends.

**`mcfr` to `layout`, a projection.** Reads `layout.yaml` from a valid MCFR,
without interpreting its timeline or settlement. A recording whose result
cannot be mapped to a fight may still yield its starting layout. It preserves
the stored seed and round. Layout, fight and MCFR inputs refuse `--round`;
GRBR and match accept it only when selecting one layout, fight or MCFR.
Inputs other than layout refuse `--seed`.

**Who fights a computation into a recording.** `--backend simulator`, the
default, fights with the simulator this binary carries. `--backend game`
fights in the game, headless, through the Adapter, and writes what the game
recorded, or with `--to fight` the fight document that recording states, read
as [`mcfr` to `fight`](#convert) reads one, the recording itself not kept; it
requires `<out>`, takes `--instrument a,b`, the instrument
channels to record into the MCFR by name
([mcfr.md](../mcfr/mcfr.md#instrument-channels)), and, as a command, joins a
game somebody started, with the `--level` the [`game`](#game) namespace's
commands take. A run step names it `backend: game`, and the run declares a
game for it as it does for `game.*`. A client that finds the game served
waits a moment for the holder to go before it is refused, so a pipeline of
commands records one fight after another.

A layout fought in the game is written as a replay, as `convert --to grbr`
writes it, and that replay's round is recorded as a replay's round is, so it
is fought and recorded without a Training Ground: the game fights it without a
scene, from the main menu and back to it. It answers what a replay's round
answers, with the layout it was given as `layout_input`. The game can refuse a
decision the replay records and fight on without it, so the recording is held
to the layout the game read back as the fight began: when the two differ in
any field, once both are in normal form, the recording is removed and the
refusal names the fields.

**`mcfr` to `fight`, a projection.** Reads a recording for what its fight decided
and writes its `outcome` alongside the layout the recording embeds, as the
[fight](../document/fight.md) document it records: `source` is `game` for a
recording the game made and `simulator` for one the simulator wrote, as the
recording's `producer` says, and `ticks` and `hash` are the recording's.
Every result is read from the recording and none is computed; a recording that
does not answer one is refused, naming all it does not answer, and no document
is written. Without `<out>` it answers the document; with one it writes it
there and answers its path, round and source.

The recording holds the fight's objects under its own identities, so each
layout entry is found by what the two share. A formation is paired with its
placement by where its members open the fight at the first tick (excluding
units handed by an officer as the fight is built, which have no placement), and
its `outcome` `exp` is
the formation's experience at the last tick, cut to a whole number as the
fight's end cuts it; the formation has to open the fight holding the layout's
experience, and its bar has to be the table's. `core_damage` is what
[reactor_damage.md](../../rules/reactor_damage.md) states, from the units
standing at the last tick. A contraption is retained exactly when its deployment index is in its side's
settlement `retained_contraptions`. A standing Shield Airdrop is the commander-skill
shield at its position and is retained when it still stands at the end. A Shield
Airdrop released this round is retained when a commander-skill shield of the
side stands at its position at the last tick. A Sticky Oil Bomb released this
round leaves each of its seven points where an oil area of the side the fight
created still stands at the last tick with a round left to run, as its grid
when it holds one. Two recorded objects that could each be one entry, or one
that could be two, are refused rather than chosen between.

**`layout` to `fight`, a computation.** Simulates one fight from a layout, as
`convert --to mcfr` does and with the same `--seed`, and reads the recording it
makes as `mcfr` to `fight` does. Its `source` names the backend that fought it:
`simulator` by default or `game` with `--backend game`.

**To `html` (`layout`, `fight`, `match`, `grbr` as computation; `mcfr` as projection).**
Writes one self-contained offline HTML player page to `<out>` (`mechcore convert <in> --to html <out.html>`),
embedding all selected timelines, sprites, panels, and styles with no external
requests. Requires `<out>` and refuses `--backend` (conversion runs locally in
the binary; `--force` replaces an existing file). `--seed` overrides a layout's
seed, and `--round` selects a single playable round from a `match` or `grbr`
(without `--round`, multi-round matches and match GRBRs include every completed
deployment). Answers `schema: "mechcore.convert-html-result"` with `from`,
`to: "html"`, `backend`, `output`, `ticks`, optional `rounds`, and `seed`/`seed_source`.

## `diff`

`diff <left> <right>` reports what two files of one kind differ in, and exits 1
when they differ. Two files of different kinds are refused.

Two **layouts**, or two **fights**, are normalized and every field they differ
in is reported, as a JSON pointer with both sides' values. A unit, construction or contraption is
matched by its `index` rather than its place in the list, so an inserted entry
reads as one addition rather than a change to every entry after it.

Two **recordings** are compared for more than whether they agree. The verdict
and its first divergent tick come from the stored tick hashes, which cover
every field, as `equal` and `first_divergence`; `left` and `right` carry each
recording's `result_hash` and tick count. Then every tick both recordings hold is
compared **field by field**: each object is flattened into its leaves, and a
leaf's field group is its path with the object and any list position removed,
so `unit 2`'s `skills[0].enabled.attack_target` counts under
`units.skills.enabled.attack_target`. An object only one side holds differs in
`<collection>.present`, and a tick's event list in `events`. `fields` holds
every group that differs, nested by its dotted path, with the first and last
tick it differs on and how many; `fields_equal` says none does.

`at` explains one tick: the first divergence of the selected groups, or the
tick `--tick <n>` names. It lists each differing leaf with both sides' values,
each side's events on that tick and the one before, and every object a
difference names as each side has it then — its life, or the tick it died or
was destroyed at. `--fields <group>,...` restricts all of this to the named
groups and everything under them, and makes their agreement the verdict, so
`--fields units.motion_state` exits 0 on recordings that differ elsewhere. `--format text` prints the same report for a person.

[mcfr.md](../mcfr/mcfr.md) defines what a recording holds and what makes two of
them equal.

A recording `diff` includes a `settlement` array of field differences.
`--fields settlement` selects its results, with field prefixes such as
`settlement.teams.score`. A settlement-only mismatch makes `equal` false while
`first_divergence` stays null and the per-tick field comparisons can all agree.
`verify` compares the complete content hash, including settlement. Converting to a fight reads final experience from settlement rather than
truncating the last snapshot.

## `query`

`query <file>... --sql <sql>` answers SQL over the tables of one recording or
several, as SQLite runs it in a database of the binary's own, so a question a
recording can answer needs no program beside the binary. `--sql-file <path>`
reads the SQL from a file, `--query <name>` runs SQL the binary carries
instead, and `--schema` answers what can be asked: every table with its key
and columns, and every named statement with what it answers and the
parameters it takes. Exactly one of the four is given.

The SQL is one statement or several, separated by `;` outside a string and a
comment, run in order, and the answer is the last one's. An earlier statement
may make a temporary table, view or index a later one reads, and each
statement's tables are filled as it is prepared. A statement's `:name`
parameters are bound by `--param name=value`, once each, as an integer or a
number where the value reads as one and as text otherwise, in every statement
that names it; a parameter no statement takes, or one a statement takes and is
not given, is a usage failure, and so is SQL that holds no statement.

**Several recordings.** One recording's tables go unprefixed. Two paths are
`left` and `right`, as `diff` takes them, and `name=path` names each of any
number, a name of lowercase letters, digits and `_` other than `main` and
`temp`; a statement then reads each recording's tables under its name, as
`left.units` and `right.units`, the same tables one recording has. A name given
twice is a usage failure. `meta` holds each recording's `path` beside its file
metadata, and `fight.producer` says which made it, whatever its name.

The answer carries `columns`, the statement's column names, and `rows`, each
an array of values in the order the statement answered them. `--format text`
prints them as aligned columns under a header.

**Tables.** Each member of the recording is a table under its own name,
`instrument/<channel>` as `instrument_<channel>`; a per-tick table the
recording leaves out is a table with no rows. A member's columns are laid out
by one rule read off its schema:

- a scalar field is a column under its own name;
- a struct's fields are columns of the row that holds it, named
  `<struct>__<field>`, so a position is `position__x`, `position__y` and
  `position__z` and an event's source `source__kind` and `source__id`; `__`
  separates a path's steps in a column's name and a table's, and no field the
  format names holds it, so no laid-out name is another's. A struct that may
  be null adds `has_<struct>`, 1 where it is present, so a null struct is told
  from one whose fields are null;
- a list is a table of its own, `<table>__<list>`, one row per element: the
  key of the row that holds it, `ordinal`, the element's place in the list
  from 0, then the element's columns, or `value` for an element that is a
  scalar. A deeper list's table names its parent's `ordinal` after the parent's
  list, so `units__skills__enabled__weapons` is keyed by `tick`, `unit_id`,
  `skills_ordinal` and `ordinal`;
- an enum is its tag's name as [mcfr.md](../mcfr/mcfr.md#common-types-and-enum-tags)
  names it, `ObjectRef`'s `kind` included, and `events.reason`, whose enum
  depends on the event's type, its integer tag, which each kind's view names;
- a fixed-point value, a `tick_hash` and every other value is the stored one,
  an unsigned 64-bit integer keeping its bits in SQLite's signed one, and a
  binary value is lowercase hex.

A member's own table is keyed by `tick` and the identity the format orders its
rows by: `unit_id`, `projectile_id`, `building_id`, `shield_id`,
`terrain_id`, `formation_id`, the recorder for `statistics` and `ordinal` for
`events`. An instrument channel has no identity and is keyed by `row`, its
row's place in the member. `meta` holds `ticks.parquet`'s file metadata as
`key` and `value`, with the embedded layout under `layout.yaml`, and `fight`
is one row of it: `producer`, which says whether the game or the simulator
made the recording, `game_build`, `format`, `result_hash`, `tick_count`,
`terminal_tick` and `combat_round`. `--schema` names each table's recording under
`database` when several are read, says of each table whether the content hash
reads it, and gives each column its place in the member and each
enum column its tags.

**Event kinds.** Each event kind has a view of `events`, `ev_<kind>` such as
`ev_damage` or `ev_buff_removed`, holding that kind's rows with the event's
`tick` and `ordinal`, its references, and the payload columns the kind may
set and no others. Its `reason`, where it carries one, is the tag's name as
the kind's own enum names it.

**Formations by placement.** The embedded layout is read as it is written,
from `meta`'s `layout.yaml`; two tables hold what naming a formation takes.
`layout` is one row of `game_build`, `map_id`, `seed` and `round`, and
`layout_units` one row per formation placement, keyed by `side` and
`placement`, the placement's `index`, with the `team_id` the recording records
the side under, its `name`, and `formation_id`, the recorded formation the
placement is, matched by where
the formation's members stand at the first tick. A placement no formation is
matched to has none, and where the matching refuses every one is null and
`meta` holds the refusal as `layout_formations_refused`.

Beside SQLite's own functions, `q32(x)` reads a fixed-point value as a real
number, and `sqrt(x)` and `hypot(x, y)` are the square root and the length of a
vector.

A table is decoded only once a statement reads it, so a statement pays for the
members it names and no others.

**The cache.** A recording's tables are kept in a database file named by the
recording's content and by the binary, so a later query of the same recording
by the same binary reads what an earlier one decoded, wherever the recording
has moved, and another build lays it out afresh. The files are kept in
`MECHCORE_QUERY_CACHE`, or by default in `/tmp/mechcore-query`, which the
system clears; a platform without `/tmp` uses its temporary directory.
Queries of one recording at once share its file, each table filled once.
`--no-cache` keeps the tables in memory for the one query, and a cache that
cannot be written is read in memory, which standard error says.

`query` also exposes `settlement_teams(team_id, score, core_damage)`,
`settlement_contraptions(team_id, deployment_index)` and
`settlement_formations(formation_id, team_id, experience, max_experience)`
from `ticks.parquet`'s settlement metadata. They have no tick column. Formation
experience and maximum retain Q32.32 encoding and can be read with `q32()`;
core damage is the opposing team's score. `--schema` lists these views.

## `play`

`play <file> [--seed <i32>] [--port <u16>] [--no-open] [--no-cache]` runs a
foreground local HTTP playback engine backed by `mechcore` for a `layout`,
`fight`, `match`, `mcfr`, or `grbr`. It loads or simulates round 0 first, binds
`127.0.0.1:<port>` (`0` selects a free port), emits a single-line startup report
(`schema: "mechcore.play-result"`, `input`, `kind`, `producer`, `url`, `rounds`,
`ticks` of round 0, optional `seed`/`seed_source`, `cached`, `opened`) and
flushes standard output, then serves the UI until interrupted (`SIGINT` /
`SIGTERM`). `--no-open` skips asking the system browser (`open`, `xdg-open`,
or `start`) to open `<url>`; a browser launch failure prints to standard error
without failing the command. Exporting a standalone offline HTML file is
handled by `mechcore convert <in> --to html <out.html>`.

On multi-round `match` and `grbr` inputs, round 0 opens immediately (`GET /`
serves the initial timeline and pre-collected panel catalogs for all rounds)
while a background worker decodes and simulates rounds `1..N` sequentially.
Switching in the UI to an uncached round requests `GET /api/round/<i>` and
prioritizes that round ahead of the background queue; `GET /api/status` reports
each round's `ready` and `failed` status. Conceded turns and a trailing state
without decisions are excluded just as in `convert --to layout --round`, and a
match or replay with no playable round is refused before binding.

Computed round timelines are cached in memory and on disk under
`MECHCORE_PLAY_CACHE` (defaulting to `/tmp/mechcore-play`), keyed by round
content and the current binary build fingerprint so repeated invocations reuse
already-simulated rounds (`cached: true`). `--no-cache` keeps rounds in memory
only for the active session. `--seed` overrides a `layout`'s seed and is a usage
error for every other input kind (`fight`, `match`, `mcfr`, `grbr`), which supply
their own seed or recorded outcome.

Inside the player, the round dropdown immediately left of speed selects a round
at its initial frame (`window.player.startTick`) while retaining speed
(`0.5×`, `1.0×`, `2.0×`, `4.0×`) and playback state; `Autoplay next round`
advances across rounds after score settlement. Recordings with `unit_pose`
channels draw recorded animation clips while simulator fights animate from
motion and cues, negative/zero lead-in frames replay deployment actions on
independent per-side clocks, the presentation tail settles survivor scores onto
the opposing core, and the SVG download / `window.player.snapshot(frame)`
exports a deterministic vector snapshot at any frame.

## `format`

`format <document>` writes the document in its normal form, in place with
`--write`. Layouts, fights and matches are the kinds it takes. The leading comment
block and its blank lines are preserved verbatim; comments within the document
are not retained. Leading blank lines without a comment are removed. For a
match document, `--expanded` writes each side's `tech_loadout` as an
expanded unit-to-technology mapping (instead of `"full"` or the compact
Base64url bitset), each round's `reinforce_pool` (including round 0, when
reinforcements are enabled) as the full active ordinary reinforcement pool card
list (instead of the `{removed, added}` delta); for a layout or fight document, `--expanded` expands `sub_effects` on
random-circle `battle_skills` releases (`orbital_bombardment`,
`lightning_storm`) on `blue` and `red` (standing `sticky_oil_bomb` and
static-geometry skills stay unexpanded; their geometry, landing schedules, and
oil grid template live in `catalog`); additionally, on `convert --to fight
--expanded` it emits the full expanded `outcome` ([fight.md](../document/fight.md#展开战果expanded)),
and `format --expanded` on a fight document normalizes and preserves an existing
expanded `outcome` without simulating compact outcomes. Without `--expanded`,
expanded inputs (both `sub_effects` and expanded `outcome`) are validated and
normalized back to compact canonical form.

Fight assertion SQL is formatted with `syntaqlite`'s built-in SQLite dialect
and default style: 80-column lines, two-space indentation, uppercase keywords
and statement-ending semicolons. SQL strings and comments are handled by the
SQL formatter. An assertion whose SQL cannot be parsed is refused before the
file is written. Reading a document and ordinary canonical serialization
preserve its SQL string; this rewrite belongs to `format` alone.

Match formatting reconstructs each deployment's standard actions from its
opening and closing states, as [action.md](../document/action.md#3-标准-12-阶段规范化convert-与-format)
defines. Historical action sequences remain readable; formatting rewrites them
only after the new sequence reproduces the deployment endpoint. It does not
rewrite the recorded states or run a fight.

## `preview`

```sh
mechcore preview <layout|state> [--seed <i32>]
```

Initializes the supplied deployment through the simulator, stopping at fight
entry without advancing a logic tick. Empty deployment sides are allowed.
This is a decision feature query, not a fight result or a recording. It never
writes the input, a turn cache or an MCFR. Unsupported mechanisms retain the
simulator's named refusals. JSON and YAML output use the normal `--format`.

The seed comes from `--seed`, then the layout or standalone state, then the
fixed preview default `1`. The result states `seed` and `seed_source` (`external`,
`layout` or `default`); zero is refused. The seed controls native member jitter
and initialization draws. A default-seed forecast is reproducible but need not
match a later battle fought with another seed.

The result has `schema: mechcore.preview`, the original `document`, `tick: 0`,
`boundary: fight_start_presearch`, `coordinates: own_side_metres`, seed
provenance and an `objects` array. Positions use each object's own side frame:
`x` across, `y` towards the enemy and `height` above the ground, in metres.
Distances, speeds and intervals are ordinary numeric metres, metres per second
and seconds, converted from the simulator's fixed-point values.

Each object has `id`, `kind`, `side`, optional-valued `index`, `name`, `members`,
`lock_basis`, `locks`, `locked_by`, `attacks` and `attacked_by`. Formation IDs use `blue/unit/<index>` or
`red/unit/<index>`. Constructions and contraptions use their corresponding
input indices; each construction keeps its native blocks together. Towers
are named by side and building type. Runtime-created shields without a
deployment index have separate shield identities. IDs identify relationships,
not ordered numeric model features.

Formation members carry initialized life, maximum life, personal shields,
movement speed, collision radius, ground/air damage and ranges, per-hit damage
reduction, domain, visibility, travelling state and skill slots. Each slot states
whether it is enabled and its damage, range, minimum range, splash radius,
composed attack interval and target domains. Member values are preserved rather
than assuming every member of one formation has identical properties.
Damage is before mitigation; a conditional mechanism's future stacks, laser
ramp and future buffs are not simulated into a constant. Buildings carry their
life and available attack attributes; interceptors carry interception values,
missiles their trigger range and shot properties, and shields their energy,
radius and active state. An inapplicable attribute is null rather than zero.

`locks` entries are `{object, in_range, out_of_range}`. The two counts sum
member-level main-skill relationships to that destination object. A formation
may therefore lock several formations or buildings. Every outgoing entry has
an equal reverse entry under the destination's `locked_by`, whose `object`
names the source. In-range uses the native skill range predicate, including
minimum range and target radius; it does not promise a shot is ready or aimed.

`attacks` entries are `{object, via_lock, redirected_by, in_range, out_of_range}`.
They forecast the main skill's attack-target search at frozen fight-entry
positions. `object` identifies the resulting attack object, `via_lock` the
presearch lock it was evaluated against, and `redirected_by` is `shield`,
`wall`, or null for direct attacks. Counts aggregate members sharing all three
fields. Every entry has an equal reverse under the destination's `attacked_by`,
whose `object` names the attacker and whose `via_lock` still names the lock.
Range is checked against the resulting object, including the shield surface.
The forecast uses the existing shield and wall checkers, including shield
crossing and the interaction of a wall with a shield. Shield and wall searches
apply their current reach checks: a protected target beyond those checks can
still have a direct, out-of-range relation at this boundary. It leaves the reported
presearch locks intact even where a later native attack search would replace
a skill lock with a wall. It does not advance the skill state machine, release
projectiles, predict barrier destruction, or forecast extra-weapon retargeting.
Missile trigger relations appear only in `locks`; passive shields and
interceptors have no outgoing attack forecast.

`lock_basis` states which initial-position relation is being shown:

| Value | Meaning |
| --- | --- |
| `deployment_presearch` | unit main-skill locks from the existing deployment presearch |
| `initial_search_forecast` | a searchable construction's first lock search at frozen initial positions |
| `initial_trigger_forecast` | a missile's existing nearest-trigger-target query, without firing it |
| `none` | no target search forecast for this object |

Unit presearch precedes fight-entry effects such as entrenchment; the reported
effective attributes and range checks are at fight entry. No unit moves or
attacks to obtain these relations. Travelling units do not produce active lock
edges before arrival. Interceptors find projectiles, so their initial lock
lists are empty; passive shields also have no outgoing lock. Shield blocking
of a later attack is not fabricated into a deployment lock. Extra weapons and
later retargeting can select other enemies once updates begin.

Preview sees exactly the supplied deployment. For a decision model, pass the
current own position and the opponent's round-opening position, not both
players' completed deployment. It neither applies unseen opponent actions nor
removes information the caller already put in its input.

## `rpc`

```sh
mechcore rpc [--parallel <N>]
```

Starts a persistent stateless JSON-RPC 2.0 server over standard input and
output (`stdin`/`stdout` JSON Lines; diagnostics on `stderr`), exposing
`convert` (pure in-memory YAML/JSON document conversion to expanded standalone
JSON `state`), `act`, `simulate` (including tick-0 `preview` and limited battle
observations) and `$/cancel` over explicit immutable contexts (`state` JSON
object or `ref`). The full wire protocol, context resolution, `until`/`collect`
specification and error taxonomy are defined in [rpc.md](rpc.md).

## `solve`

```sh
mechcore solve <match.yaml|state.yaml> --side blue|red --bot '<command>' \
  [--round <n>] [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]
```

Reads a `match` or standalone round-opening `state` document read-only, starts
one persistent bot process, performs the `initialize` handshake and dispatches
one expanded pure-JSON `solve` request while serving reverse stateless RPC calls
([rpc.md](rpc.md)) over the same pipes, validates the returned actions, and
writes the result to stdout. The full contract, expanded `problem` schema,
process lifecycle and `--log` format are defined in [solve.md](solve.md).

## `arena`

```sh
mechcore arena new --blue 'python3 blue.py' --red 'python3 red.py' \
  --seed 7 --no-reinforce --full-tech --timeout 0 >match.yaml
mechcore arena load match.yaml --round 3 --blue 'python3 blue.py' --red 'python3 red.py' \
  --timeout 0 --log continuation.jsonl >continuation.yaml
```

Plays one match in memory by continuously dispatching round-opening `solve`
problems ([solve.md](solve.md)) to two persistent bot processes over the shared
bidirectional JSON-RPC 2.0 protocol ([rpc.md](rpc.md)), and writes the final
canonical match document to stdout. Full command options, scheduling order,
deployment-round timeout and illegal-action `concede` adjudication, and logging
rules are defined in [arena.md](arena.md).

## `game`

The `game` namespace carries the operations of [adapter.md](../adapter/adapter.md)
under the names that protocol gives them: `status`, `start_test`,
`apply_layout`, `toggle_fight`, `speed_up`, `quit_match` and `quit_game`. Each
takes the argument object that protocol defines and answers what it answers.

`game record` records what is not a file: the scene or a match the server
makes. A layout, a fight or a replay's round is a file, and it is fought into a
recording by [`convert --to mcfr --backend game`](#convert); `game record`
given one refuses and says so.

| Command | What it records | Protocol operation |
| --- | --- | --- |
| `game record <out.mcfr>` | the fight staged in the current scene | `record_fight` |
| `game record --watch` | a live standard 1v1 the server makes | `record_watch_replay` |

The scene takes `--video <file>`, `--no-speed-up`, `--instrument a,b` and
`--force`; a watch takes `--output-dir`, `--wait-for-scene-seconds` and
`--entry-timeout-seconds`. The watch enters rooms displayed at round 2 or later,
writes the available partial native replay to `work/watch/` by default as
`BattleID-rN.grbr`, and leaves immediately. `--output-dir` accepts a relative
or absolute directory. Duplicate rounds are skipped and rooms cool down for
60 seconds after leaving. `apply_layout` and a recording of the scene remain
the way to fight a layout a replay cannot state and to record a video.

A [fight](../document/fight.md) document is recorded as its projection is,
with the seed it states, so one file both records a fight and, once its result
is read from that recording, is what [`verify`](#verify) checks the simulator
against. Its `layout_input` is the projection.

Three more belong to the session rather than the game:
[session.md](session.md) defines `launch`, `attach` and `detach`, their
`--level` and what each refuses. **Acquiring the game is an operation, not an
option.** A shell takes the game by naming one of those three. A command is
one operation and then an exit, so `game launch [--gui] [--online]` starts
a game, headless and offline unless `--gui` asks for a window or `--online`
for the network, answers once it stands at the main menu, and leaves it to
linger for the commands after it; every other command joins a game somebody
started, including one a launch or a shell left to linger. So a command takes
`--level <0-4>`, which orders it against other clients, and nothing else; one
that reaches no game refuses with `unavailable` rather than starting one, and
`--launch` names `game launch`. `attach` and `detach` hold a game for longer
than one command, so only a shell takes them.

That is why `launch`, `attach` and `detach` are verbs of this namespace and not
of a session's own: the object is the game either way, and what differs is
whether the caller lives long enough to hold it.

This namespace is the one place the running game is driven. Everything that
reaches the game reaches it here, rather than around it.

## `shell`

`shell` opens an interactive prompt whose every line is a command with the
program name dropped, so a line in the shell and a command are the same text.
It takes no operands and no options; a prompt is a session, and a session acquires
a game by saying so with `game launch [--level 0-4]` or `game attach
[--level 0-4]`. A shell opens without a game and refuses `game` operations
until it holds one, while standalone file commands (`verify`, `convert`,
`diff`, `play`, `format`, `preview`) run without acquiring a game.

In the prompt a braced payload or a quoted word stays one argument:
`convert match.yaml --to layout` splits at whitespace, while a quoted path with
spaces keeps its spaces and drops its quotes, and `{...}` / `[...]` arguments
keep their internal whitespace.

## Unresolved

None.
