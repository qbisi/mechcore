"""Run the PR comparison from the checkout supplying the fight fixtures.

    uv run --with pyyaml python scripts/benchmark_ci.py ./before ./after results.json

Print a Markdown table and keep the checked samples and phase timings in JSON.
A failed case leaves the other comparisons usable and never gets a speedup.
"""

import argparse
import json
from pathlib import Path
from statistics import median
import subprocess
import sys

import benchmark


RUNS = 5
FIGHTS = ("67158166-r5", "1572-r11")
CASES = {}
for fight in FIGHTS:
    fixture = f"tests/corpus/{fight}.yaml"
    convert = ("convert", fixture)
    simulate = ("simulate", fixture, "--fight")
    CASES[f"convert · {fight} · hash"] = convert
    CASES[f"convert · {fight} · write"] = (*convert, "--write")
    CASES[f"rpc simulate · {fight} · single"] = simulate
    CASES[f"rpc simulate · {fight} · 4 requests / 4 workers"] = (
        *simulate, "--batch", "4", "--parallel", "4"
    )
    CASES[f"rpc simulate · {fight} · preview"] = (*simulate, "--preview")


def measure(before, after):
    results = {}
    for name, case in CASES.items():
        print(name, file=sys.stderr, flush=True)
        argv = [before, after, "--runs", str(RUNS), *case]
        try:
            results[name] = benchmark.compare(benchmark.arguments(argv))
        except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
            print(f"{name} failed: {error}", file=sys.stderr)
            results[name] = "mismatch" if isinstance(error, benchmark.ResultMismatch) else "failed"
    return results


def duration(report, side):
    samples = report[side]["samples_ms"]
    if not isinstance(samples, list) or len(samples) != RUNS or not all(
        type(ms) in (int, float) and 1e-6 <= ms <= 3_600_000 for ms in samples
    ):
        raise ValueError("invalid timing samples")
    return median(samples)


def table(results):
    # The comment workflow reads a PR-controlled artifact. Only render known
    # labels and validated numbers, never its text, paths or error messages.
    lines = [
        "| Workload | Base (ms) | PR (ms) | Time change | Speedup | Base → PR (req/s) |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for name, case in CASES.items():
        report = results.get(name)
        try:
            before, after = duration(report, "before"), duration(report, "after")
        except (KeyError, TypeError, ValueError):
            status = "Results differ" if report == "mismatch" else "Unavailable"
            lines.append(f"| {name} | — | — | **{status}** | — | — |")
            continue
        rate = "—"
        if case[0] == "simulate":
            batch = int(case[case.index("--batch") + 1]) if "--batch" in case else 1
            rate = f"{batch * 1000 / before:.2f} → {batch * 1000 / after:.2f}"
        lines.append(
            f"| {name} | {before:.2f} | {after:.2f} | {after / before - 1:+.1%} "
            f"| {before / after:.2f}× | {rate} |"
        )
    lines.append("")
    lines.append(
        "Both commands use the same fights. RPC state preparation is outside the timed interval. "
        f"One warmup, then {RUNS} alternating runs per binary on the same runner. "
        "Times are medians per sample, including the whole batch. Lower is faster. "
        "Only matching results are compared."
    )
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before")
    parser.add_argument("after")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    results = measure(args.before, args.after)
    args.output.write_text(json.dumps(results, indent=2, default=str) + "\n", encoding="utf-8")
    print(table(results))
    if any(isinstance(report, str) for report in results.values()):
        raise SystemExit(1)
