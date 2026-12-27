# Scripts

Repository verification, performance benchmarking, and reference arena bots
for `mechcore`. Game-alignment tooling (`mechtools` and `mct`) lives in the
external `mechtools` repository.

Each script says in its own docstring how to run it. Scripts are Python 3 from
the standard library unless the docstring names the packages to run it with
through `uv run --with`. `check/check-scripts.sh` is POSIX `sh`.

| Directory | Scripts | What they work on |
| --- | --- | --- |
| [`arena/`](arena/) | `random-player.py`, `game-ai-player.py`, `bot_round.py` | Two reference bots and their shared pure-stdlib Python 3 JSON-RPC 2.0 client. The random bot buys legal placements; the game AI models the game's computer opponent over expanded pure-JSON `problem` inputs. |
| [`check/`](check/) | `check-core-clean.py`, `check-docs.py`, `check-fixture-readers.py`, `check-scripts.sh`, `staged-gate.txt` | the repository itself: core cleanliness / leak checks (`--report`, `--baseline`, `--strict`), doc/pack validation (auto-skipping optional commercial checks when absent), `check-fixture-readers.py` holding that no crate reads root `tests/`, fixture verification (`--manifest` / `--expect-refused`), and the ratcheting staged-gate manifest |
| this directory | `mechcore_rpc.py` | pure-stdlib JSON-RPC 2.0 client for `mechcore rpc` |
| [`benchmark/`](benchmark/) | `compare.py`, `suite.py`, `comment.py` | [performance comparisons](#performance-comparisons) for local binaries and the optional PR report |

`check/check-scripts.sh` verifies every tracked fight fixture in parallel (or
only the tracked paths matching optional pathspec arguments) with default
concurrency capped at `min(nproc, 16)` (overridable via `JOBS` or
`MECHCORE_JOBS`). During staged refactors it also supports `--manifest <file>`
to require 100% passes on an active subset (such as `check/staged-gate.txt`)
and `--expect-refused <file> [<pathspec>...]` to assert that every unlisted
tracked `kind: fight` fixture fails closed with a structured simulator refusal
(failing on unexpected passes, diffs, or panics to enforce a monotonic ratchet).
It keeps a report for every fixture under a fresh run directory in
`work/check/fixtures/`, or `FIXTURE_REPORT_DIR` when set. It prints complete
JSON reports in fixture-path order after the workers finish. `results.jsonl`
holds every report, `failures.jsonl` the failed ones, and `status.tsv` and
`stderr.log` keep process failures that produced no verification report. The
per-fixture files preserve stdout, stderr and the exit code separately.
CI uploads the complete run as its `fixture-verify` artifact on success or
failure. A fight document can report every outcome, assert, tick-count and
hash difference; a hash alone cannot locate a differing tick. Comparing
per-tick fields still needs the game's recording and `mechcore diff`.

## Performance comparisons

From the repository root, pass two release binaries in base, head order.

```sh
python3 scripts/benchmark/suite.py ./before ./after /tmp/mechcore-perf.json
python3 scripts/benchmark/suite.py --profile packs/mechabellum --suite corpus ./before ./after /tmp/mechcore-perf.json
python3 scripts/benchmark/compare.py ./before ./after convert tests/corpus/1572-r11.yaml --write
python3 scripts/benchmark/compare.py ./before ./after simulate tests/corpus/1572-r11.yaml --fight
```

The first two commands run the PR suite. By default it uses `MECHCORE_PROFILE`
or `packs/reference`. It selects synthetic fights for the reference pack or
when corpus fixtures are missing. The second command requires the corpus
fixtures. The last two commands select individual cases.

Each fight supplies five rows in the report. `convert` hashes
the fight and writes MCFR in separate runs. Warm `rpc simulate` measures a
single request, four requests on four workers and a tick-zero preview.

Before timing, `simulate --fight` turns the same fight into a standalone
deployment, preserving the seed, map, round, formations and ordered skill
targets. It fills in the state-only economy and allocator fields and sends
no deployment actions. The reader supports this round's area releases.
Full simulations must match the fixture's end tick and both core damage
values.

After one warmup per binary, five samples alternate order. The table uses
median elapsed time per sample and the JSON keeps the individual timings.
A different answer or input suppresses the comparison for that row.

The [perf workflow](../.github/workflows/perf.yml) uses separate release builds
of the PR base and head on one x86_64 Linux runner. Both read the base checkout's
fixtures. The [comment workflow](../.github/workflows/perf-comment.yml) runs
from the default branch and formats the uploaded numbers after checking
that the PR still has the measured head. If auto-merge finishes first, the
comment still shows the original base and head on the merged PR. Closed
unmerged PRs are skipped. Neither workflow participates in `gate`.
