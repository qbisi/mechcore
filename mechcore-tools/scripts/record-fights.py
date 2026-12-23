#!/usr/bin/env python3
"""Record fight documents with the game and optionally update fixtures after verifying 0 SIM_DIFF.

Recording mode (default): records each fight document in the headless game to
`<out>/<name>.mcfr` (resumable; skips files already on disk unless `--force`).

    scripts/record-fights.py --instrument skill_attackable_checker \
        --out /tmp/mechcore/wraith/slots tests/wraith/*.yaml

Update / upgrade triage mode (`--update`): reads fight documents from arguments
or `--from-failures work/check/fixtures/run.XXXXXX/failures.jsonl`, records
both the live game (`--level 0`) and the simulator, checks `mechcore diff`,
then verifies a candidate made from that game's answers. Failures keep the
original YAML and both recordings. Review NEEDS_REVIEW entries in their
review.json before passing the printed digest for that specific change.

    scripts/record-fights.py --update \
        --from-failures work/check/fixtures/<run>/failures.jsonl
    scripts/record-fights.py --update --accept <digest> tests/topic/fight.yaml

Rerun with the same arguments to resume. --force starts a separate attempt.
Before the first new game recording in an update, game launch checks that
a lingering game has the installed Adapter. A failed launch stops the batch
at that checkpoint. A cached review needs no game.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def parse_arguments(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("fights", nargs="*", type=Path, help="fight documents (or `-` for stdin)")
    parser.add_argument(
        "--from-failures",
        type=Path,
        help="JSONL failures report (e.g. from check-scripts.sh) or plain path list",
    )
    parser.add_argument("--mechcore", type=Path, default=ROOT / "target/release/mechcore")
    parser.add_argument(
        "--mechcore-tools",
        type=Path,
        default=ROOT / "mechcore-tools/target/release/mechcore-tools",
    )
    parser.add_argument("--out", type=Path, default=Path("/tmp/mechcore/record-fights"))
    parser.add_argument("--instrument", help="instrument channels, comma separated")
    parser.add_argument(
        "--level",
        type=int,
        default=0,
        help="adapter scheduler priority 0-4 (default: 0)",
    )
    parser.add_argument("--force", action="store_true", help="re-record completed entries")
    parser.add_argument(
        "--update",
        action="store_true",
        help="compare game vs simulator and verify the game's fight before replacing the fixture",
    )
    parser.add_argument(
        "--accept",
        action="append",
        default=[],
        metavar="DIGEST",
        help="with --update: approve one reviewed change by digest (repeatable)",
    )
    parser.add_argument(
        "--keep-mcfr",
        action="store_true",
        help="with --update: retain .game.mcfr and .sim.mcfr even after successful update",
    )
    parser.add_argument(
        "--state",
        type=Path,
        default=ROOT / "work/check/rerecord-state.json",
        help="with --update: checkpoint JSON path (default: work/check/rerecord-state.json)",
    )
    parser.add_argument(
        "--no-state",
        action="store_true",
        help="with --update: disable checkpoint state file",
    )
    arguments = parser.parse_args(argv)
    if arguments.accept and not arguments.update:
        parser.error("--accept requires --update")
    arguments.mechcore = arguments.mechcore.resolve()
    arguments.mechcore_tools = arguments.mechcore_tools.resolve()
    arguments.out = arguments.out.resolve()
    return arguments


def run(command: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, capture_output=True, text=True, cwd=ROOT)


def refusal(result: subprocess.CompletedProcess[str]) -> dict:
    for stream in (result.stdout, result.stderr):
        for line in reversed(stream.strip().splitlines()):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                continue
    return {"reason": (result.stdout + result.stderr)[-400:]}


def resolve_fights(arguments: argparse.Namespace) -> list[Path]:
    raw_paths: list[Path] = []
    if arguments.from_failures:
        text = arguments.from_failures.read_text(encoding="utf-8")
        for line in text.splitlines():
            stripped = line.strip()
            if not stripped:
                continue
            if stripped.startswith("{"):
                item = json.loads(stripped)
                if not item.get("valid", False) and item.get("path"):
                    raw_paths.append(Path(item["path"]))
            else:
                raw_paths.append(Path(stripped))
    for path in arguments.fights:
        if str(path) == "-":
            for line in sys.stdin:
                stripped = line.strip()
                if stripped:
                    raw_paths.append(Path(stripped))
        else:
            raw_paths.append(path)

    seen: set[Path] = set()
    unique: list[Path] = []
    for path in raw_paths:
        resolved = (ROOT / path).resolve()
        if resolved not in seen:
            seen.add(resolved)
            unique.append(resolved)
    return unique


def record(
    binary: Path,
    fight: Path,
    output: Path,
    *,
    backend: str = "game",
    level: int | None = 0,
    instrument: str | None = None,
) -> dict | None:
    command = [
        str(binary),
        "convert",
        str(fight),
        "--to",
        "mcfr",
        str(output),
        "--force",
    ]
    if backend == "game" and level is not None:
        command += ["--level", str(level)]
    if backend == "game" and instrument:
        command += ["--instrument", instrument]
    result = run(command)
    if result.returncode == 0:
        return None
    return refusal(result)


def rel_key(path: Path) -> str:
    try:
        return str(path.relative_to(ROOT))
    except ValueError:
        return str(path)


def digest(path: Path) -> str:
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


@lru_cache(maxsize=8)
def tool_digest(path: Path, metadata: os.stat_result) -> str:
    # Large binaries can be shared by a batch until the file changes.
    return digest(path)


def tool_key(mechcore: Path, mechcore_tools: Path) -> dict:
    libraries = (mechcore_tools.parent, mechcore_tools.parent.parent / "lib")
    adapter = next(
        (lib for directory in libraries
         if (lib := directory / "libmechcore_adapter.dylib").is_file()), None
    )
    return {
        "binary_sha256": tool_digest(mechcore, mechcore.stat()),
        "tools_sha256": tool_digest(mechcore_tools, mechcore_tools.stat()),
        "adapter_sha256": tool_digest(adapter, adapter.stat()) if adapter else None,
        "version": (ROOT / "GAME_VERSION").read_text(encoding="utf-8").strip(),
    }


@contextmanager
def staged(path: Path, data: bytes):
    """Close the complete file beside its destination before checking it."""
    path.parent.mkdir(parents=True, exist_ok=True)
    output = tempfile.NamedTemporaryFile(dir=path.parent, suffix=path.suffix, delete=False)
    temp = Path(output.name)
    try:
        with output:
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
        if path.exists():
            temp.chmod(stat.S_IMODE(path.stat().st_mode))
        yield temp
    finally:
        temp.unlink(missing_ok=True)


def save_state(path: Path | None, state: dict) -> None:
    if path is not None:
        with staged(path, (json.dumps(state, indent=2) + "\n").encode()) as temp:
            os.replace(temp, path)


class Refused(Exception):
    def __init__(self, status: str, message):
        super().__init__(str(message))
        self.status = status


def verify(binary: Path, path: Path, *options: str) -> dict:
    result = run([str(binary), "verify", *options, str(path)])
    if result.returncode:
        raise Refused("CANDIDATE_ERR" if options else "VERIFY_ERR",
                      (result.stdout or result.stderr)[-800:])
    report = json.loads(result.stdout)
    if (report.get("schema") != "mechcore.verify-result" or report.get("valid") is not True
            or report.get("kind") != "fight" or report.get("source") != "game"):
        raise Refused("VERIFY_ERR", "expected a valid game fight report")
    return report


def update_one(args, path: Path, entry: dict, checkpoint, prepare_game) -> bool:
    """Return True for a new publication, False for a matching checkpoint."""
    tools = tool_key(args.mechcore, args.mechcore_tools)
    rel = rel_key(path)
    original = digest(path)
    template = verify(args.mechcore, path, "--candidate")["template"]
    if not all(template.get(k) for k in ("game_build", "mcfr_format", "hash_profile", "sql_blake3")):
        raise Refused("CANDIDATE_ERR", "missing template metadata")
    if template["game_build"] != tools["version"]:
        raise Refused("BUILD_ERR", "binary and GAME_VERSION disagree")
    key = {
        "template": template,
        "tools": tools,
        "instrument": args.instrument,
        "input_sha256": original,
    }
    # An interruption immediately after rename can leave the final checkpoint
    # pending. The exact verified output identifies a completed replacement.
    if not args.force and entry.get("status") in ("PUBLISHING", "UPDATED_OK"):
        if entry.get("published_key") == key:
            return False

    if args.force or entry.get("key") != key or entry.get("out") != str(args.out):
        entry.clear()
    if not entry.get("attempt"):
        attempt = Path(tempfile.mkdtemp(dir=args.out, prefix=path.stem[:48] + "-"))
        entry.update(key=key, out=str(args.out), attempt=attempt.name, recordings={})
    else:
        attempt = (args.out / entry["attempt"]).resolve()
        if attempt.parent != args.out:
            raise Refused("STATE_ERR", "invalid recording directory")
        attempt.mkdir(exist_ok=True)

    game = attempt / "fight.game.mcfr"
    simulator = attempt / "fight.sim.mcfr"
    for backend, output in (("game", game), ("simulator", simulator)):
        previous = entry["recordings"].get(backend)
        if previous and output.is_file() and digest(output) == previous:
            continue
        if output.exists():
            raise Refused("STATE_ERR", f"{output} is unverified or changed, retry with --force")
        if backend == "game":
            prepare_game(tools)
        binary = args.mechcore_tools if backend == "game" else args.mechcore
        err = record(binary, path, output, backend=backend, level=args.level,
                     instrument=args.instrument if backend == "game" else None)
        if err is not None:
            raise Refused("GAME_ERR" if backend == "game" else "SIM_ERR", err)
        entry["recordings"][backend] = digest(output)
        entry["status"] = "RECORDED_" + backend.upper()
        checkpoint()

    diff = run([str(args.mechcore), "diff", str(game), str(simulator)])
    if diff.returncode:
        raise Refused("SIM_DIFF" if diff.returncode == 1 else "DIFF_ERR",
                      (diff.stdout or diff.stderr)[:800])

    report = verify(args.mechcore, path, "--candidate", "--game-recording", str(game),
                    "--simulator-recording", str(simulator))
    if report["template"] != template or not isinstance(report["differences"], list):
        raise Refused("CANDIDATE_ERR", "the template or its assertions changed")
    if not isinstance(report.get("candidate"), str) or not report["candidate"]:
        raise Refused("CANDIDATE_ERR", "empty candidate")
    candidate = report["candidate"].encode()
    published = hashlib.sha256(candidate).hexdigest()
    with staged(path, candidate) as temp:
        verify(args.mechcore, temp)
        if tool_key(args.mechcore, args.mechcore_tools) != tools or digest(temp) != published or digest(path) != original:
            raise Refused("INPUT_ERR", "tools, fixture or candidate changed during verification")
        if {"game": digest(game), "simulator": digest(simulator)} != entry["recordings"]:
            raise Refused("INPUT_ERR", "a recording changed during verification")
        if report["differences"]:
            review = {"path": rel, "key": key, "candidate_sha256": published,
                      "differences": report["differences"]}
            token = hashlib.sha256(json.dumps(review, sort_keys=True).encode()).hexdigest()
            save_state(attempt / "review.json", {**review, "candidate": report["candidate"]})
            entry["review"] = token
            if token not in args.accept:
                raise Refused("NEEDS_REVIEW", f"{attempt / 'review.json'} (--accept {token})")

        entry.update(status="PUBLISHING", published_key={**key, "input_sha256": published})
        checkpoint()
        if published != original:
            if digest(path) != original:
                raise Refused("INPUT_ERR", "the original changed before replacement")
            os.replace(temp, path)

    return True


def update_fixtures(arguments: argparse.Namespace, fights: list[Path]) -> int:
    state_path = None if arguments.no_state else arguments.state
    if state_path and state_path.resolve() in fights:
        raise ValueError("--state cannot name an input fight")
    state = (json.loads(state_path.read_text(encoding="utf-8"))
             if state_path and state_path.is_file() else {})
    arguments.out.mkdir(parents=True, exist_ok=True)

    def checkpoint():
        save_state(state_path, state)

    # convert joins any listening game. After a rebuild only launch checks
    # the library loaded in a lingering process against the one on disk.
    prepared = None
    launch_failed = False

    def prepare_game(tools):
        nonlocal prepared, launch_failed
        if prepared != tools:
            launch = run([str(arguments.mechcore_tools), "game", "launch", "--level", str(arguments.level)])
            if launch.returncode:
                launch_failed = True
                raise Refused("GAME_ERR", refusal(launch))
            prepared = tools

    failed = 0
    for index, path in enumerate(fights, 1):
        rel = rel_key(path)
        entry = state.setdefault(rel, {})
        entry.pop("error", None)
        published = False
        try:
            published = update_one(arguments, path, entry, checkpoint, prepare_game)
            entry["status"] = "UPDATED_OK"
        except (Refused, OSError, ValueError, KeyError) as error:
            entry["status"] = error.status if isinstance(error, Refused) else "TOOL_ERR"
            entry["error"] = str(error)
            failed += 1
        checkpoint()
        if published and not arguments.keep_mcfr:
            attempt = arguments.out / entry["attempt"]
            for name in ("fight.game.mcfr", "fight.sim.mcfr"):
                (attempt / name).unlink(missing_ok=True)
            if not any(attempt.iterdir()):
                attempt.rmdir()
        detail = entry.get("error", "" if published else "(cached)")
        print(f"[{index}/{len(fights)}] {rel}: {entry['status']} {detail}")
        if launch_failed:
            # This precondition is shared by all subsequent fresh recordings.
            # Leave their checkpoints untouched so the same command can resume.
            print(f"Game launch failed. Stopped with {len(fights) - index} fights unprocessed.")
            return 1
    print(f"{len(fights) - failed} of {len(fights)} fights updated")
    return 1 if failed else 0


def main(argv: list[str] | None = None) -> int:
    arguments = parse_arguments(argv)
    fights = resolve_fights(arguments)
    if not fights:
        print("no fight documents given (pass paths or --from-failures)", file=sys.stderr)
        return 2
    if arguments.update:
        try:
            return update_fixtures(arguments, fights)
        except (ValueError, OSError) as error:
            print(f"update failed: {error}", file=sys.stderr)
            return 2

    if len({path.stem for path in fights}) != len(fights):
        print("same-named recordings require separate --out directories", file=sys.stderr)
        return 2
    arguments.out.mkdir(parents=True, exist_ok=True)
    failed = 0
    for fight in fights:
        output = arguments.out / f"{fight.stem}.mcfr"
        if output.exists() and not arguments.force:
            status = "kept"
        else:
            answer = record(
                arguments.mechcore_tools,
                fight.resolve(),
                output,
                backend="game",
                level=arguments.level,
                instrument=arguments.instrument,
            )
            if answer is not None:
                print(f"{fight}: refused: {answer.get('reason', answer)}")
                failed += 1
                continue
            status = "recorded"
        print(f"{fight}: {status}")
    print(f"{len(fights) - failed} of {len(fights)} fights recorded")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
