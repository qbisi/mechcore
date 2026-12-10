#!/usr/bin/env python3
"""Record fight documents with the game and optionally update fixtures after verifying 0 SIM_DIFF.

Recording mode (default): records each fight document in the headless game to
`<out>/<name>.mcfr` (resumable; skips files already on disk unless `--force`).

    scripts/record-fights.py --instrument skill_attackable_checker \
        --out /tmp/mechcore/wraith/slots tests/wraith/*.yaml

Update / upgrade triage mode (`--update`): reads fight documents from arguments
or `--from-failures work/check/fixtures/run.XXXXXX/failures.jsonl`, records
both the live game (`--level 0`) and the simulator, checks `mechcore diff` for
`0 SIM_DIFF` before touching the fixture YAML, and preserves dual `.mcfr` files
on any real divergence or failing assert:

    scripts/record-fights.py --update \
        --from-failures work/check/fixtures/<run>/failures.jsonl
    scripts/record-fights.py --update --strip-asserts \
        --from-failures work/check/fixtures/<run>/failures.jsonl
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent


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
        help="compare game vs simulator and update outcome/ticks on 0 SIM_DIFF",
    )
    parser.add_argument(
        "--strip-asserts",
        action="store_true",
        help="with --update: drop cross-version broken asserts when 0 SIM_DIFF holds",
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
    return parser.parse_args(argv)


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
        resolved = path if path.is_absolute() else (ROOT / path)
        if resolved not in seen:
            seen.add(resolved)
            unique.append(resolved)
    return unique


def record(
    mechcore: Path,
    fight: Path,
    output: Path,
    *,
    backend: str = "game",
    level: int | None = 0,
    instrument: str | None = None,
) -> dict | None:
    command = [
        str(mechcore),
        "convert",
        str(fight),
        "--to",
        "mcfr",
        "--backend",
        backend,
        str(output),
        "--force",
    ]
    if backend == "game" and level is not None:
        command += ["--level", str(level)]
    if instrument:
        command += ["--instrument", instrument]
    result = run(command)
    if result.returncode == 0:
        return None
    return refusal(result)


def split_sections(text: str) -> tuple[str, str, str, str, str]:
    lines = text.splitlines(keepends=True)
    i = 0
    while i < len(lines) and (lines[i].startswith("#") or lines[i].strip() == ""):
        i += 1
    leading = "".join(lines[:i])
    rest = lines[i:]
    idx_outcome = next((idx for idx, line in enumerate(rest) if line.startswith("outcome:")), None)
    idx_asserts = next((idx for idx, line in enumerate(rest) if line.startswith("asserts:")), None)
    idx_ticks = next((idx for idx, line in enumerate(rest) if line.startswith("ticks:")), None)
    if idx_outcome is None or idx_ticks is None:
        raise ValueError("Missing outcome: or ticks:")
    before_outcome = "".join(rest[:idx_outcome])
    outcome_end = idx_asserts if idx_asserts is not None else idx_ticks
    outcome_block = "".join(rest[idx_outcome:outcome_end])
    asserts_block = "".join(rest[idx_asserts:idx_ticks]) if idx_asserts is not None else ""
    tail = "".join(rest[idx_ticks:])
    return leading, before_outcome, outcome_block, asserts_block, tail


def is_expanded_outcome(outcome_block: str) -> bool:
    first_line = outcome_block.splitlines()[0].strip() if outcome_block else ""
    return first_line == "outcome:"


def extract_outcome_and_tail(fresh_yaml: str) -> tuple[str, str]:
    lines = fresh_yaml.splitlines(keepends=True)
    idx_outcome = next((idx for idx, line in enumerate(lines) if line.startswith("outcome:")), None)
    idx_ticks = next((idx for idx, line in enumerate(lines) if line.startswith("ticks:")), None)
    if idx_outcome is None or idx_ticks is None:
        raise ValueError("Fresh fight YAML missing outcome: or ticks:")
    return "".join(lines[idx_outcome:idx_ticks]), "".join(lines[idx_ticks:])


def rel_key(path: Path) -> str:
    try:
        return str(path.resolve().relative_to(ROOT.resolve()))
    except ValueError:
        return str(path)


def slug_for(rel: str) -> str:
    return rel.replace("/", "__").removesuffix(".yaml")


def save_state(state_path: Path | None, state: dict) -> None:
    if state_path is None:
        return
    state_path.parent.mkdir(parents=True, exist_ok=True)
    state_path.write_text(json.dumps(state, indent=2) + "\n", encoding="utf-8")


def update_fixtures(arguments: argparse.Namespace, fights: list[Path]) -> int:
    state_path = None if arguments.no_state else arguments.state
    state: dict = (
        json.loads(state_path.read_text(encoding="utf-8"))
        if state_path and state_path.is_file() and not arguments.force
        else {}
    )
    done_statuses = {"UPDATED_OK", "UPDATED_OK_STRIPPED_ASSERTS"}
    arguments.out.mkdir(parents=True, exist_ok=True)

    # First handle already-recorded ASSERT_FAILED entries when --strip-asserts is set.
    if arguments.strip_asserts:
        for rel, info in list(state.items()):
            if info.get("status") != "ASSERT_FAILED":
                continue
            fpath = ROOT / rel if not Path(rel).is_absolute() else Path(rel)
            leading, before_outcome, outcome_block, asserts_block, tail = split_sections(
                fpath.read_text(encoding="utf-8")
            )
            if asserts_block:
                fpath.write_text(leading + before_outcome + outcome_block + tail, encoding="utf-8")
            ver = run([str(arguments.mechcore), "verify", str(fpath)])
            if ver.returncode == 0:
                if not arguments.keep_mcfr:
                    slug = slug_for(rel)
                    (arguments.out / f"{slug}.game.mcfr").unlink(missing_ok=True)
                    (arguments.out / f"{slug}.sim.mcfr").unlink(missing_ok=True)
                state[rel] = {"status": "UPDATED_OK_STRIPPED_ASSERTS"}
                print(f"{rel}: UPDATED_OK_STRIPPED_ASSERTS")
            else:
                state[rel] = {"status": "VERIFY_ERR", "error": (ver.stdout or ver.stderr)[-400:]}
                print(f"{rel}: VERIFY_ERR after stripping asserts")
        save_state(state_path, state)

    total = len(fights)
    for idx, fpath in enumerate(fights, 1):
        rel = rel_key(fpath)
        if not arguments.force and state.get(rel, {}).get("status") in done_statuses:
            print(f"[{idx}/{total}] {rel}: {state[rel]['status']} (cached)")
            continue
        slug = slug_for(rel)
        game_mcfr = arguments.out / f"{slug}.game.mcfr"
        sim_mcfr = arguments.out / f"{slug}.sim.mcfr"

        err = record(
            arguments.mechcore,
            fpath.resolve(),
            game_mcfr,
            backend="game",
            level=arguments.level,
            instrument=arguments.instrument,
        )
        if err is not None:
            state[rel] = {"status": "GAME_ERR", "error": err.get("reason", err)}
            save_state(state_path, state)
            print(f"[{idx}/{total}] {rel}: GAME_ERR: {state[rel]['error']}")
            continue

        err = record(arguments.mechcore, fpath.resolve(), sim_mcfr, backend="simulator")
        if err is not None:
            state[rel] = {"status": "SIM_ERR", "error": err.get("reason", err)}
            save_state(state_path, state)
            print(f"[{idx}/{total}] {rel}: SIM_ERR: {state[rel]['error']}")
            continue

        diff = run([str(arguments.mechcore), "diff", str(game_mcfr), str(sim_mcfr)])
        if diff.returncode != 0:
            state[rel] = {"status": "SIM_DIFF", "diff": (diff.stdout or diff.stderr)[:600]}
            save_state(state_path, state)
            print(f"[{idx}/{total}] {rel}: SIM_DIFF ({game_mcfr} vs {sim_mcfr})")
            continue

        orig_text = fpath.read_text(encoding="utf-8")
        leading, before_outcome, old_outcome, asserts_block, _ = split_sections(orig_text)
        to_fight_cmd = [str(arguments.mechcore), "convert", str(game_mcfr), "--to", "fight"]
        if is_expanded_outcome(old_outcome):
            to_fight_cmd.append("--expanded")
        fight_res = run(to_fight_cmd)
        if fight_res.returncode != 0:
            state[rel] = {"status": "CONVERT_ERR", "error": (fight_res.stderr or fight_res.stdout)[-400:]}
            save_state(state_path, state)
            print(f"[{idx}/{total}] {rel}: CONVERT_ERR")
            continue

        outcome_block, tail = extract_outcome_and_tail(fight_res.stdout)
        fpath.write_text(leading + before_outcome + outcome_block + asserts_block + tail, encoding="utf-8")
        ver = run([str(arguments.mechcore), "verify", str(fpath)])
        if ver.returncode == 0:
            if not arguments.keep_mcfr:
                game_mcfr.unlink(missing_ok=True)
                sim_mcfr.unlink(missing_ok=True)
            state[rel] = {"status": "UPDATED_OK"}
            print(f"[{idx}/{total}] {rel}: UPDATED_OK")
        elif asserts_block:
            if arguments.strip_asserts:
                fpath.write_text(leading + before_outcome + outcome_block + tail, encoding="utf-8")
                ver2 = run([str(arguments.mechcore), "verify", str(fpath)])
                if ver2.returncode == 0:
                    if not arguments.keep_mcfr:
                        game_mcfr.unlink(missing_ok=True)
                        sim_mcfr.unlink(missing_ok=True)
                    state[rel] = {"status": "UPDATED_OK_STRIPPED_ASSERTS"}
                    print(f"[{idx}/{total}] {rel}: UPDATED_OK_STRIPPED_ASSERTS")
                else:
                    state[rel] = {"status": "VERIFY_ERR", "verify": (ver2.stdout or ver2.stderr)[:600]}
                    print(f"[{idx}/{total}] {rel}: VERIFY_ERR")
            else:
                if not arguments.keep_mcfr:
                    sim_mcfr.unlink(missing_ok=True)
                state[rel] = {"status": "ASSERT_FAILED", "verify": (ver.stdout or ver.stderr)[:600]}
                print(f"[{idx}/{total}] {rel}: ASSERT_FAILED (0 SIM_DIFF; rerun with --strip-asserts to clear)")
        else:
            state[rel] = {"status": "VERIFY_ERR", "verify": (ver.stdout or ver.stderr)[:600]}
            print(f"[{idx}/{total}] {rel}: VERIFY_ERR")
        save_state(state_path, state)

    counts: dict[str, int] = {}
    for rel in (rel_key(f) for f in fights):
        st = state.get(rel, {}).get("status", "UNKNOWN")
        counts[st] = counts.get(st, 0) + 1
    print(f"Summary: {counts}")
    bad = sum(c for st, c in counts.items() if st not in done_statuses)
    return 1 if bad else 0


def main(argv: list[str] | None = None) -> int:
    arguments = parse_arguments(argv)
    fights = resolve_fights(arguments)
    if not fights:
        print("no fight documents given (pass paths or --from-failures)", file=sys.stderr)
        return 2
    if arguments.update:
        return update_fixtures(arguments, fights)

    arguments.out.mkdir(parents=True, exist_ok=True)
    failed = 0
    for fight in fights:
        output = arguments.out / f"{fight.stem}.mcfr"
        if output.exists() and not arguments.force:
            status = "kept"
        else:
            answer = record(
                arguments.mechcore,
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
