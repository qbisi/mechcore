#!/usr/bin/env python3
"""Verify collected or exported match documents and summarize transition/fight coverage.

Runs `mechcore verify` in parallel batches (reading paths on stdin so large
corpora never exceed argv limits) over `work/replay/tournaments` + `work/replay/matches`
by default, or `--match-dir <dir>` recursively. Outputs transition coverage per
field group, any unequal leaves, how many leading rounds fought to agreement,
any diverging or refused rounds, and per-build pass counts.

Examples:

    cargo build --release -p mechcore
    python3 scripts/corpus/replay.py sync
    python3 scripts/corpus/verify-matches.py
    python3 scripts/corpus/verify-matches.py --build <build> --only 20261024-
    python3 scripts/corpus/verify-matches.py --match-dir work/replay/tournaments --json-out coverage.json
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import Any
import unicodedata

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import build_data  # noqa: E402


CLASSES = ("equal", "unequal", "unimplemented", "fight")


def parse_arguments(root: Path) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--mechcore", type=Path, default=root / "target/release/mechcore")
    parser.add_argument(
        "--match-dir",
        type=Path,
        action="append",
        help="directory of match YAML files scanned recursively (may be repeated; "
        "default: work/replay/tournaments and work/replay/matches, or work/match/<GAME_VERSION>)",
    )
    parser.add_argument(
        "--build",
        default="all",
        help="filter matches by header `build` (`current` for GAME_VERSION, `all` for any; default: all)",
    )
    parser.add_argument("--only", help="only matches whose relative path contains this text")
    parser.add_argument(
        "--jobs",
        type=int,
        default=os.cpu_count() or 4,
        help="parallel `mechcore verify` workers (default: CPU count)",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="print the summary as one JSON object instead of tables",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="also write the summary as JSON to this file, beside the tables",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=50,
        help="unequal leaves and per-file rows limit, 0 for all (default: 50)",
    )
    return parser.parse_args()


def match_header_build(path: Path) -> str | None:
    """Read optional `build:` from a match document header without external YAML parsers."""
    with path.open(encoding="utf-8", errors="replace") as handle:
        for _ in range(32):
            line = handle.readline()
            if not line:
                break
            stripped = line.strip()
            if stripped == "---":
                break
            if stripped.startswith("build:"):
                val = stripped.split(":", 1)[1].strip().strip("\"'")
                return val or None
    return None


def discover_matches(root: Path, match_dirs: list[Path] | None, build_filter: str, only: str | None) -> tuple[list[Path], dict[Path, str | None]]:
    if match_dirs:
        roots = [d.resolve() for d in match_dirs]
    else:
        replay = root / "work" / "replay"
        candidates = [d for d in (replay / "tournaments", replay / "matches") if d.is_dir()]
        roots = candidates or [root / "work" / "match" / build_data.configured_build()]

    seen: set[Path] = set()
    files: list[Path] = []
    for folder in roots:
        if not folder.is_dir():
            continue
        for path in sorted(folder.rglob("*.yaml")):
            resolved = path.resolve()
            if resolved in seen:
                continue
            seen.add(resolved)
            if only:
                rel = str(resolved.relative_to(root)) if resolved.is_relative_to(root) else str(resolved)
                if only not in rel:
                    continue
            files.append(resolved)

    want_build = None if build_filter == "all" else (
        build_data.configured_build() if build_filter == "current" else build_filter
    )
    builds: dict[Path, str | None] = {}
    filtered: list[Path] = []
    for path in files:
        build = match_header_build(path)
        if want_build is not None and build != want_build:
            continue
        builds[path] = build
        filtered.append(path)
    return filtered, builds


def verify_chunk(executable: Path, chunk: list[Path]) -> list[dict[str, Any]]:
    result = subprocess.run(
        [str(executable), "verify"],
        input="".join(f"{path}\n" for path in chunk),
        text=True,
        capture_output=True,
        check=False,
    )
    reports = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
    if len(reports) != len(chunk):
        raise RuntimeError(
            f"mechcore verify printed {len(reports)} reports for {len(chunk)} matches:\n"
            f"{result.stderr}"
        )
    return reports


def verify(executable: Path, matches: list[Path], jobs: int) -> list[dict[str, Any]]:
    """One report per match, in the order named."""
    if not matches:
        return []
    workers = max(1, min(jobs, len(matches)))
    if workers == 1:
        return verify_chunk(executable, matches)
    chunk_size = (len(matches) + workers - 1) // workers
    chunks = [matches[i : i + chunk_size] for i in range(0, len(matches), chunk_size)]
    reports: list[dict[str, Any]] = []
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for chunk_reports in pool.map(lambda c: verify_chunk(executable, c), chunks):
            reports.extend(chunk_reports)
    return reports


def last_round(path: Path) -> int | None:
    """The match's last round, which no position follows, unless settled or conceded."""
    text = path.read_text(encoding="utf-8", errors="replace")
    if re.search(r"^kind: result$", text, flags=re.MULTILINE):
        return None  # mechcore verify already compares the final core settlement.
    stated = sum(1 for line in text.splitlines() if line == "kind: state")
    for segment in re.split(r"^---$", text, flags=re.MULTILINE):
        found = re.match(r"\s*kind: action\nround: (\d+)$", segment, flags=re.MULTILINE)
        if (
            found
            and int(found.group(1)) == stated
            and re.search(r"^- \{type: concede\}$", segment, flags=re.MULTILINE)
        ):
            return None
    return stated or None


def fight_last_round(executable: Path, path: Path, room: Path) -> dict[str, Any] | None:
    """The last round fought on its own when no result segment follows it."""
    round_number = last_round(path)
    if round_number is None:
        return None
    with tempfile.TemporaryDirectory(dir=room) as slot:
        layout = Path(slot) / "last-round.yaml"
        projected = subprocess.run(
            [str(executable), "convert", str(path), "--to", "layout", "--round", str(round_number),
             str(layout), "--force"],
            text=True,
            capture_output=True,
            check=False,
        )
        if projected.returncode != 0:
            return {"round": round_number, "result": "not_projected", "reason": reason_of(projected.stderr)}
        fought = subprocess.run(
            [str(executable), "convert", str(layout), "--to", "mcfr"],
            text=True,
            capture_output=True,
            check=False,
        )
        if fought.returncode != 0:
            return {"round": round_number, "result": "unsupported", "reason": reason_of(fought.stderr)}
    return None


def reason_of(stderr: str) -> str:
    for line in reversed(stderr.splitlines()):
        try:
            return json.loads(line)["reason"]
        except (ValueError, KeyError, TypeError):
            continue
    return stderr.strip()


def add(total: dict[str, int], counts: dict[str, Any]) -> None:
    for name in CLASSES:
        total[name] = total.get(name, 0) + int(counts.get(name, 0))


def match_id(path: Path) -> str:
    return path.stem.split("--", 1)[-1].split("_", 1)[0]


def pinned(path: Path, round_number: int) -> bool:
    root = Path(__file__).resolve().parents[2]
    return (root / "tests/corpus" / f"{match_id(path)}-r{round_number}.yaml").is_file()


def refusal(path: Path, fought: dict[str, Any]) -> dict[str, Any]:
    return {
        "match": path.name,
        "id": match_id(path),
        "round": fought["round"],
        "result": fought["result"],
        "reason": fought["reason"],
    }


def summarize(
    matches: list[Path],
    builds: dict[Path, str | None],
    reports: list[dict[str, Any]],
    last: list[dict[str, Any] | None],
) -> dict[str, Any]:
    total: dict[str, int] = {}
    fields: dict[str, dict[str, int]] = {}
    by_build: dict[str, dict[str, int]] = {}
    files = []
    unequal = []
    equal = 0
    differing = []
    refused = []
    warnings = []
    for path, report, last_fought in zip(matches, reports, last):
        bkey = builds.get(path) or "unspecified"
        bstat = by_build.setdefault(bkey, {"matches": 0, "valid": 0})
        bstat["matches"] += 1
        if report.get("valid"):
            bstat["valid"] += 1
        coverage = report.get("coverage") or {}
        counts = coverage.get("total") or {}
        add(total, counts)
        for group, group_counts in (coverage.get("fields") or {}).items():
            add(fields.setdefault(group, {}), group_counts)
        for difference in coverage.get("unequal") or []:
            unequal.append({"match": path.name, **difference})
        rounds = (report.get("fights") or {}).get("rounds") or []
        stopped = next(
            (fought for fought in rounds if fought["result"] not in ("equal", "warning")), None
        )
        leading = next(
            (at for at, fought in enumerate(rounds)
             if fought["result"] not in ("equal", "warning")), len(rounds)
        )
        leading = sum(fought["result"] == "equal" for fought in rounds[:leading])
        for fought in rounds:
            if fought["result"] == "equal":
                equal += 1
            elif fought["result"] == "warning":
                warnings.append({"match": path.name, **fought})
            elif fought["result"] == "differs":
                differing.append(
                    {
                        "match": path.name,
                        "id": match_id(path),
                        "round": fought["round"],
                        "pinned": pinned(path, fought["round"]),
                        "differences": [
                            f"{difference['side']} {difference['path']}"
                            for difference in fought["differences"]
                        ],
                    }
                )
            elif fought["result"] in ("unsupported", "not_projected"):
                refused.append(refusal(path, fought))
        if last_fought:
            refused.append(refusal(path, last_fought))
        files.append(
            {
                "match": path.name,
                "build": bkey,
                "valid": bool(report.get("valid")),
                "error": report.get("error"),
                **{name: int(counts.get(name, 0)) for name in CLASSES},
                "fought": leading,
                "stopped": f"{stopped['result']} r{stopped['round']}" if stopped else "",
            }
        )
    stops: dict[str, int] = {}
    for file in files:
        if file["stopped"]:
            result = file["stopped"].split()[0]
            stops[result] = stops.get(result, 0) + 1
    return {
        "matches": len(matches),
        "valid": sum(file["valid"] for file in files),
        "builds": dict(sorted(by_build.items())),
        "fought": sum(file["fought"] for file in files),
        "stops": dict(sorted(stops.items())),
        "total": {name: total.get(name, 0) for name in CLASSES},
        "fields": dict(sorted(fields.items())),
        "files": files,
        "unequal": unequal,
        "equal": equal,
        "differing": differing,
        "refused": refused,
        "warnings": warnings,
    }


def width(text: str) -> int:
    return sum(2 if unicodedata.east_asian_width(char) in "WF" else 1 for char in text)


def pad(text: str, columns: int, right: bool) -> str:
    fill = " " * (columns - width(text))
    return fill + text if right else text + fill


def table(rows: list[list[str]], right: set[int]) -> str:
    widths = [max(width(row[at]) for row in rows) for at in range(len(rows[0]))]
    lines = []
    for number, row in enumerate(rows):
        cells = [pad(cell, widths[at], at in right) for at, cell in enumerate(row)]
        lines.append("  ".join(cells).rstrip())
        if number == 0:
            lines.append("  ".join("-" * columns for columns in widths))
    return "\n".join(lines)


def counted(name: str, counts: dict[str, int]) -> list[str]:
    return [name, *(str(counts[key]) for key in CLASSES)]


def print_summary(summary: dict[str, Any], limit: int) -> None:
    numbers = set(range(1, len(CLASSES) + 1))
    header = ["field", *CLASSES]
    rows = [header]
    rows += [counted(group, counts) for group, counts in summary["fields"].items()]
    rows.append(counted("total", summary["total"]))
    print(table(rows, numbers))
    print()

    if len(summary["builds"]) > 1 or summary["builds"]:
        b_rows = [["build", "matches", "valid"]]
        for build, stat in summary["builds"].items():
            b_rows.append([build, str(stat["matches"]), str(stat["valid"])])
        print(table(b_rows, {1, 2}))
        print()

    bad_files = [f for f in summary["files"] if not f["valid"]]
    shown_files = bad_files if limit == 0 else bad_files[:limit]
    if shown_files:
        rows = [["match", "build", *CLASSES, "fought", "stopped", "error"]]
        for file in shown_files:
            rows.append([
                file["match"],
                file["build"],
                *(str(file[k]) for k in CLASSES),
                str(file["fought"]),
                file["stopped"],
                file["error"] or "",
            ])
        print(table(rows, set(range(2, len(CLASSES) + 3))))
        if len(shown_files) < len(bad_files):
            print(f"... {len(bad_files) - len(shown_files)} more failing matches; --limit 0 lists all")
        print()

    unequal = summary["unequal"]
    if unequal:
        shown = unequal if limit == 0 else unequal[:limit]
        rows = [["match", "round", "side", "path", "predicted", "recorded"]]
        for difference in shown:
            rows.append(
                [
                    difference["match"],
                    str(difference["round"]),
                    difference["side"],
                    difference["path"],
                    str(difference["predicted"]),
                    str(difference["recorded"]),
                ]
            )
        print(table(rows, {1}))
        if len(shown) < len(unequal):
            print(f"... {len(unequal) - len(shown)} more unequal leaves; --limit 0 lists all")
        print()

    differing = summary["differing"]
    fought = summary["equal"] + len(differing)
    print("rounds the simulator fights whose result differs from the match")
    if differing:
        rows = [["match", "round", "pinned", "differences"]]
        for found in differing[:limit] if limit else differing:
            leaves = found["differences"]
            shown = ", ".join(leaves[:4]) + (f", +{len(leaves) - 4} more" if len(leaves) > 4 else "")
            rows.append([found["id"], str(found["round"]), "yes" if found["pinned"] else "no", shown])
        print(table(rows, {1}))
    print()

    refused = summary["refused"]
    print("rounds the simulator refuses, or that do not project onto a layout")
    if refused:
        rows = [["match", "round", "result", "reason"]]
        for found in refused[:limit] if limit else refused:
            rows.append([found["id"], str(found["round"]), found["result"], found["reason"]])
        print(table(rows, {1}))
    print()

    for warning in summary["warnings"]:
        for reason in warning["warnings"]:
            print(f"warning: {warning['match']}: {reason}")
    print(f"{len(summary['warnings'])} round comparisons skipped with warnings")
    stops = ", ".join(f"{count} {result}" for result, count in summary["stops"].items())
    print(f"{summary['fought']} rounds fought as the match says before the first that is not"
          + (f"; stopped: {stops}" if stops else ""))
    print(
        f"{summary['equal']} of {fought} rounds the simulator fights come out as the match says;"
        f" {len(differing)} differ"
    )
    print(f"{len(refused)} rounds refused")
    print(f"{summary['valid']}/{summary['matches']} matches verify")


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    args = parse_arguments(root)
    executable = args.mechcore.resolve()
    if not executable.is_file():
        print(
            f"mechcore executable does not exist: {executable}\n"
            "build it with: cargo build --release -p mechcore",
            file=sys.stderr,
        )
        return 2
    matches, builds = discover_matches(root, args.match_dir, args.build, args.only)
    if not matches:
        print(
            "no matching corpus YAML found; run `python3 scripts/corpus/replay.py sync` "
            "or pass `--match-dir <dir>`",
            file=sys.stderr,
        )
        return 2

    with tempfile.TemporaryDirectory() as room:
        last = [fight_last_round(executable, path, Path(room)) for path in matches]
    summary = summarize(matches, builds, verify(executable, matches, args.jobs), last)
    if args.json_out:
        args.json_out.write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n")
    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print_summary(summary, args.limit)
    complete = summary["valid"] == summary["matches"] and not summary["refused"]
    return 0 if complete else 1


if __name__ == "__main__":
    raise SystemExit(main())
