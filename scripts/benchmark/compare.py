"""Compare two existing mechcore binaries on the same local input.

    python3 scripts/benchmark/compare.py ./before ./after convert fight.yaml --write
    python3 scripts/benchmark/compare.py ./before ./after convert layout.yaml --seed 7 --after-parallel 8
    python3 scripts/benchmark/compare.py ./before ./after convert fight.mcfr --to fight
    python3 scripts/benchmark/compare.py ./before ./after simulate match.yaml --round 3 --parallel 8 --batch 16
    python3 scripts/benchmark/compare.py ./before ./after simulate state.yaml --preview
    python3 scripts/benchmark/compare.py ./before ./after simulate fight.yaml --fight

Redirect stdout to keep the JSON report. Each binary warms up once. Timed
runs alternate order and include process startup for convert. RPC uses two
persistent processes and measures sending the requests through receiving
all replies. For simulate, --round uses a match's deployment after its
recorded actions. --fight uses a pinned fight's deployment. By default,
RPC convert reads a standalone state or a match's last opening.
Projection happens before timing. Every reply, including warmups and
concurrent replies, must match before a speedup is reported. Conversion
reports exclude profiling and destination paths.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import mechcore_rpc


def positive(text):
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return value


class ResultMismatch(ValueError):
    """The binaries did not simulate the same input or return the same answer."""


def arguments(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--runs", type=positive, default=5, help="timed runs per binary")
    modes = parser.add_subparsers(dest="mode", required=True)
    convert = modes.add_parser("convert")
    convert.add_argument("--to", choices=["mcfr", "fight"], default="mcfr")
    convert.add_argument("--seed", type=int)
    convert.add_argument("--write", action="store_true", help="include publishing a temporary MCFR")
    simulate = modes.add_parser("simulate")
    simulate.add_argument("--batch", type=positive, default=1, help="simultaneous requests per sample")
    stop = simulate.add_mutually_exclusive_group()
    stop.add_argument("--ticks", type=int)
    stop.add_argument("--preview", action="store_true", help="collect only the tick-zero preview")
    for mode in [convert, simulate]:
        mode.add_argument("input", type=Path)
        source = mode.add_mutually_exclusive_group()
        source.add_argument("--round", type=positive, help="select a match round and apply its actions")
        if mode is simulate:
            source.add_argument("--fight", action="store_true", help="use a pinned fight")
        mode.add_argument(
            "--parallel", type=positive, help="worker count for both binaries, default one"
        )
        mode.add_argument(
            "--after-parallel", type=positive, help="override worker count for the second binary"
        )
    args = parser.parse_args(argv)
    if args.mode == "convert" and args.write and args.to != "mcfr":
        parser.error("--write requires --to mcfr")
    if args.mode == "simulate" and args.ticks is not None and args.ticks < 0:
        parser.error("--ticks must be nonnegative")
    return args


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def conversion(binary, workers, args):
    pack = str(mechcore_rpc.find_pack())
    command = [binary, "--profile", pack, "convert", args.input, "--to", args.to]
    for option, value in [("--parallel", workers), ("--seed", args.seed), ("--round", args.round)]:
        if value is not None:
            command.extend([option, str(value)])

    def sample():
        with ExitStack() as files:
            output = []
            if args.write:
                output = [Path(files.enter_context(tempfile.TemporaryDirectory())) / "fight.mcfr"]
            start = time.perf_counter_ns()
            data = subprocess.check_output(command + output)
            elapsed = time.perf_counter_ns() - start
            if args.to == "fight":
                return elapsed, data, {}
            report = json.loads(data)
            if report["seed_source"] == "generated":
                raise ValueError("supply --seed for a layout without a seed")
            report.pop("output", None)
            phases = report.pop("profiling")["phases_milliseconds"]
            return elapsed, encode(report), phases

    return sample


def request(method, params, index):
    return encode(dict(jsonrpc="2.0", method=method, params=params, id=index)) + b"\n"


def reply(line):
    if not line:
        raise ValueError("RPC closed before replying")
    message = json.loads(line)
    if "error" in message:
        raise ValueError(f"RPC error {message['error']}")
    return message["id"], message["result"]


def fight_state(fight):
    """Supply the state-only fields needed to simulate a fixed deployment without actions."""
    if not isinstance(fight, dict) or fight.get("kind") != "fight":
        raise ValueError("--fight requires a fight document")
    state = dict(kind="state", round=fight["round"], seed=fight["seed"])
    if "game_build" in fight:
        state["build"] = fight["game_build"]
    if "map_id" in fight:
        state["map_id"] = fight["map_id"]
    for color in ("blue", "red"):
        side = dict(fight[color])
        # Indices can have gaps after a sale. No purchases or other actions
        # use the economy fields during this benchmark.
        side.update(reactor_core=4500, supply=0, next_index={
            kind: 1 + max((item["index"] for item in side.get(kind + "s", [])), default=-1)
            for kind in ("unit", "contraption")
        })
        if "battle_skills" in side:
            releases = []
            for order, skill in enumerate(side["battle_skills"]):
                if set(skill) != {"name", "positions"}:
                    raise ValueError("--fight supports only this round's area releases")
                release = dict(order=order, target={"area": skill["positions"]})
                releases.append(dict(index=order, name=skill["name"], cooldown=0, release=release))
            side["battle_skills"] = releases
        state[color] = side
    return state


def read_fight(text, binaries):
    last_error = None
    seen = []
    for candidate in binaries:
        path = Path(candidate).resolve()
        if path in seen:
            continue
        seen.append(path)
        try:
            return mechcore_rpc.convert_document(path, text, "fight", expanded=False)["fight"]
        except (OSError, ValueError, mechcore_rpc.RpcCallError) as error:
            last_error = error
    raise ValueError(f"cannot read fight via mechcore rpc: {last_error}") from last_error


def check_fight(fight, result):
    if result["stop"] != "fight_end" or result["tick"] != fight["ticks"]:
        raise ResultMismatch("RPC did not finish at the pinned tick")
    for color in ("blue", "red"):
        damage = result["collect"]["outcome"][color]["core_damage"]
        if damage != fight["outcome"][color]["core_damage"]:
            raise ResultMismatch(f"RPC disagreed with the pinned {color} core damage")


def simulation(binary, workers, args, stack, *, fight=None):
    if fight is not None:
        document = json.dumps(fight_state(fight))
    else:
        document = args.input.read_text(encoding="utf-8")
    pack = str(mechcore_rpc.find_pack())
    process = stack.enter_context(
        subprocess.Popen(
            [binary, "--profile", pack, "rpc", "--parallel", str(workers or 1)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
    )

    def send(data):
        process.stdin.write(data)
        process.stdin.flush()

    params = dict(input=document, to="state", expanded=False)
    if args.round is not None:
        params.update(round=args.round, apply_actions=True)
    send(request("convert", params, 0))
    index, result = reply(process.stdout.readline())
    if index != 0:
        raise ValueError("unexpected RPC conversion reply ID")
    params = dict(context={"state": result["state"]})
    if args.preview:
        params.update(until={"tick": 0}, collect={"board": "preview"})
    elif args.ticks is not None:
        params.update(until={"tick": args.ticks})
    ids = range(1, args.batch + 1)
    payload = b"".join(request("simulate", params, i) for i in ids)
    # A large request batch and its replies can fill both pipes at once.
    sender = stack.enter_context(ThreadPoolExecutor(1)) if args.batch > 1 else None

    def sample():
        start = time.perf_counter_ns()
        if sender:
            sent = sender.submit(send, payload)
        else:
            send(payload)
        lines = [process.stdout.readline() for _ in ids]
        if sender:
            sent.result()
        elapsed = time.perf_counter_ns() - start
        answers = dict(map(reply, lines))
        if answers.keys() != set(ids):
            raise ValueError("missing, duplicate or unexpected RPC reply IDs")
        if args.fight and not args.preview and args.ticks is None:
            check_fight(fight, answers[1])
        first = encode(answers[1])
        if any(encode(answers[i]) != first for i in ids if i != 1):
            raise ResultMismatch(f"{binary} disagreed with itself inside a batch")
        return elapsed, first, {}

    return sample, payload


def compare(args):
    results = {"before": [], "after": []}
    samples = {}
    reference = None
    fight = None
    if args.mode == "simulate" and args.fight:
        fight = read_fight(args.input.read_text(encoding="utf-8"), (args.after, args.before))
    with ExitStack() as stack:
        for key in results:
            binary = str(getattr(args, key).resolve(strict=True))
            workers = args.parallel
            if key == "after" and args.after_parallel:
                workers = args.after_parallel
            if args.mode == "convert":
                samples[key] = conversion(binary, workers, args)
            else:
                samples[key], payload = simulation(binary, workers, args, stack, fight=fight)
                if key == "before":
                    original = payload
                elif payload != original:
                    raise ResultMismatch("RPC projections produced different inputs")
        for run in range(args.runs + 1):
            for key in (reversed(results) if run % 2 else results):
                elapsed, answer, phases = samples[key]()
                digest = hashlib.sha256(answer).hexdigest()
                if reference is None:
                    reference = digest
                elif digest != reference:
                    raise ResultMismatch(f"{key} run {run} result differs ({digest} versus {reference})")
                if run:
                    results[key].append((elapsed / 1e6, phases))

    report = {"options": vars(args), "answer_sha256": reference}
    for key, rows in results.items():
        times = [ms for ms, _ in rows]
        summary = {"samples_ms": times, "median_ms": median(times)}
        if args.mode == "simulate":
            summary["requests_per_second"] = args.batch * 1000 / median(times)
        elif rows[0][1]:
            summary["median_phases_ms"] = {
                phase: median(values[phase] for _, values in rows) for phase in rows[0][1]
            }
        report[key] = summary
    report["speedup"] = report["before"]["median_ms"] / report["after"]["median_ms"]
    return report


if __name__ == "__main__":
    try:
        print(json.dumps(compare(arguments()), indent=2, default=str))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from error
