"""Run the PR comparison using synthetic reference fights or optional corpus fixtures.

    python3 scripts/benchmark/suite.py ./before ./after results.json
    python3 scripts/benchmark/suite.py --profile packs/mechabellum ./before ./after results.json
    python3 scripts/benchmark/suite.py --profile packs/mechabellum --suite corpus ./before ./after results.json

Print a Markdown table and keep the checked samples and phase timings in JSON.
A failed case leaves the other comparisons usable and never gets a speedup.
"""

import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

from compare import ResultMismatch, arguments, compare


RUNS = 5
CORPUS_FIGHTS = ("67158166-r5", "1572-r11")
FIGHTS = CORPUS_FIGHTS
REFERENCE_FIGHTS = ("ref-skirmish-r3", "ref-heavy-r6")

# Synthetic reference-pack fights built strictly from packs/reference/ units
# (trooper, sniper, brawler, tank, gunship, guardian) and 10m-aligned coordinates
# on default map 1021.
SYNTHETIC_SCENARIOS = {
    "ref-skirmish-r3": {
        "round": 3,
        "seed": 4242,
        "map_id": 1021,
        "blue": {
            "units": [
                {"name": "trooper", "index": 0, "position": {"x": -105, "y": -120}},
                {"name": "trooper", "index": 1, "position": {"x": 105, "y": -120}},
                {"name": "brawler", "index": 2, "position": {"x": -45, "y": -65}},
                {"name": "brawler", "index": 3, "position": {"x": 45, "y": -65}},
                {"name": "sniper", "index": 4, "position": {"x": -60, "y": -200}},
                {"name": "sniper", "index": 5, "position": {"x": 60, "y": -200}},
                {"name": "tank", "index": 6, "position": {"x": -175, "y": -120}},
                {"name": "gunship", "index": 7, "position": {"x": 100, "y": -245}},
            ],
        },
        "red": {
            "units": [
                {"name": "trooper", "index": 0, "position": {"x": -105, "y": -120}},
                {"name": "trooper", "index": 1, "position": {"x": 105, "y": -120}},
                {"name": "brawler", "index": 2, "position": {"x": -45, "y": -65}},
                {"name": "brawler", "index": 3, "position": {"x": 45, "y": -65}},
                {"name": "sniper", "index": 4, "position": {"x": -60, "y": -200}},
                {"name": "sniper", "index": 5, "position": {"x": 60, "y": -200}},
                {"name": "tank", "index": 6, "position": {"x": 175, "y": -120}},
                {"name": "gunship", "index": 7, "position": {"x": -100, "y": -245}},
            ],
        },
    },
    "ref-heavy-r6": {
        "round": 6,
        "seed": 9001,
        "map_id": 1021,
        "blue": {
            "units": [
                {"name": "trooper", "index": 0, "position": {"x": -105, "y": -120}},
                {"name": "trooper", "index": 1, "position": {"x": -55, "y": -120}},
                {"name": "trooper", "index": 2, "position": {"x": 55, "y": -120}},
                {"name": "trooper", "index": 3, "position": {"x": 105, "y": -120}},
                {"name": "brawler", "index": 4, "position": {"x": -45, "y": -65}},
                {"name": "brawler", "index": 5, "position": {"x": 45, "y": -65}},
                {"name": "guardian", "index": 6, "position": {"x": 0, "y": -120}},
                {"name": "tank", "index": 7, "position": {"x": -175, "y": -120}},
                {"name": "tank", "index": 8, "position": {"x": 175, "y": -120}},
                {"name": "sniper", "index": 9, "position": {"x": -60, "y": -200}},
                {"name": "sniper", "index": 10, "position": {"x": 60, "y": -200}},
                {"name": "gunship", "index": 11, "position": {"x": -100, "y": -245}},
                {"name": "gunship", "index": 12, "position": {"x": 100, "y": -245}},
            ],
            "constructions": [
                {"name": "defensive_wall", "index": 0, "position": {"x": 140, "y": -105}},
            ],
            "contraptions": [
                {"name": "shield", "index": 0, "position": {"x": 0, "y": -140}},
                {"name": "interceptor", "index": 1, "position": {"x": 5, "y": -55}},
            ],
        },
        "red": {
            "units": [
                {"name": "trooper", "index": 0, "position": {"x": -105, "y": -120}},
                {"name": "trooper", "index": 1, "position": {"x": -55, "y": -120}},
                {"name": "trooper", "index": 2, "position": {"x": 55, "y": -120}},
                {"name": "trooper", "index": 3, "position": {"x": 105, "y": -120}},
                {"name": "brawler", "index": 4, "position": {"x": -45, "y": -65}},
                {"name": "brawler", "index": 5, "position": {"x": 45, "y": -65}},
                {"name": "guardian", "index": 6, "position": {"x": 0, "y": -120}},
                {"name": "tank", "index": 7, "position": {"x": -175, "y": -120}},
                {"name": "tank", "index": 8, "position": {"x": 175, "y": -120}},
                {"name": "sniper", "index": 9, "position": {"x": -60, "y": -200}},
                {"name": "sniper", "index": 10, "position": {"x": 60, "y": -200}},
                {"name": "gunship", "index": 11, "position": {"x": -100, "y": -245}},
                {"name": "gunship", "index": 12, "position": {"x": 100, "y": -245}},
            ],
            "constructions": [
                {"name": "defensive_wall", "index": 0, "position": {"x": 140, "y": -105}},
            ],
            "contraptions": [
                {"name": "shield", "index": 0, "position": {"x": 0, "y": -140}},
                {"name": "interceptor", "index": 1, "position": {"x": 5, "y": -55}},
            ],
        },
    },
}


def _case_specs(names):
    specs = {}
    for fight in names:
        specs[f"convert · {fight} · hash"] = ("convert", None)
        specs[f"convert · {fight} · write"] = ("convert", None)
        specs[f"rpc simulate · {fight} · single"] = ("simulate", 1)
        specs[f"rpc simulate · {fight} · 4 requests / 4 workers"] = ("simulate", 4)
    return specs


CORPUS_CASE_SPECS = _case_specs(CORPUS_FIGHTS)
REFERENCE_CASE_SPECS = _case_specs(REFERENCE_FIGHTS)


def _build_corpus_cases():
    cases = {}
    for fight in CORPUS_FIGHTS:
        fixture = f"tests/corpus/{fight}.yaml"
        convert = ("convert", fixture)
        simulate = ("simulate", fixture, "--fight")
        cases[f"convert · {fight} · hash"] = convert
        cases[f"convert · {fight} · write"] = (*convert, "--write")
        cases[f"rpc simulate · {fight} · single"] = simulate
        cases[f"rpc simulate · {fight} · 4 requests / 4 workers"] = (
            *simulate, "--batch", "4", "--parallel", "4"
        )
    return cases


CASES = _build_corpus_cases()


def _read_pack_manifest_scalars(pack_path: Path) -> dict[str, str]:
    manifest_path = pack_path / "pack.yaml"
    if not manifest_path.is_file():
        return {}
    fields: dict[str, str] = {}
    for raw_line in manifest_path.read_text(encoding="utf-8").splitlines():
        if not raw_line or raw_line[0].isspace() or raw_line.lstrip().startswith("#"):
            continue
        key, sep, rest = raw_line.partition(":")
        if not sep:
            continue
        val = rest.strip()
        if not val or val.startswith("#"):
            continue
        if len(val) >= 2 and val[0] == val[-1] and val[0] in ("'", '"'):
            val = val[1:-1]
        elif " #" in val:
            val = val.split(" #", 1)[0].strip()
        fields[key.strip()] = val
    return fields


def _pack_compat_build(pack_path: Path) -> str:
    manifest = _read_pack_manifest_scalars(pack_path)
    build = manifest.get("compat_build") or manifest.get("version")
    if isinstance(build, str) and build:
        return build
    return "1.0.0"


def _inspect_profile(binary: str, profile_target: str) -> tuple[str, str]:
    """Return `(pack_id, compat_build)` for any profile target (path, .json, .mpack, or store ref)."""
    try:
        raw = subprocess.check_output(
            [binary, "pack", "profile", "show", profile_target],
            stderr=subprocess.DEVNULL,
        )
        info = json.loads(raw)["pack_info"]
        return info["id"], info["compat_build"]
    except (OSError, subprocess.CalledProcessError, KeyError, ValueError):
        pack_path = Path(profile_target)
        manifest = _read_pack_manifest_scalars(pack_path)
        build = manifest.get("compat_build") or manifest.get("version") or "1.0.0"
        pack_id = manifest.get("id") or pack_path.name
        return pack_id, build


def _write_synthetic_fixtures(workdir: Path, build: str) -> dict[str, tuple[str, ...]]:
    cases: dict[str, tuple[str, ...]] = {}
    for name in REFERENCE_FIGHTS:
        spec = SYNTHETIC_SCENARIOS[name]
        layout_doc = {
            "kind": "layout",
            "game_build": build,
            "seed": spec["seed"],
            "round": spec["round"],
            "sides": {
                "north": {"team": "red", **spec["red"]},
                "south": {"team": "blue", **spec["blue"]},
            },
        }
        state_doc = {
            "kind": "state",
            "build": build,
            "reinforce": False,
            "map_id": spec["map_id"],
            "seed": spec["seed"],
            "round": spec["round"],
        }
        for color in ("blue", "red"):
            side = dict(spec[color])
            side.update(
                reactor_core=4000,
                supply=0,
                next_index={
                    "unit": 1 + max((u["index"] for u in side.get("units", [])), default=-1),
                    "contraption": 1 + max((c["index"] for c in side.get("contraptions", [])), default=-1),
                },
            )
            state_doc[color] = side

        layout_path = workdir / f"{name}.layout.json"
        state_path = workdir / f"{name}.state.json"
        layout_path.write_text(json.dumps(layout_doc, indent=2) + "\n", encoding="utf-8")
        state_path.write_text(json.dumps(state_doc, indent=2) + "\n", encoding="utf-8")

        convert = ("convert", str(layout_path))
        simulate = ("simulate", str(state_path))
        cases[f"convert · {name} · hash"] = convert
        cases[f"convert · {name} · write"] = (*convert, "--write")
        cases[f"rpc simulate · {name} · single"] = simulate
        cases[f"rpc simulate · {name} · 4 requests / 4 workers"] = (
            *simulate, "--batch", "4", "--parallel", "4"
        )
    return cases


def _has_corpus_fixtures() -> bool:
    return all(Path(f"tests/corpus/{fight}.yaml").is_file() for fight in CORPUS_FIGHTS)


def _select_suite(suite: str, pack_id: str) -> str:
    if suite != "auto":
        return suite
    if pack_id == "reference" or not _has_corpus_fixtures():
        return "reference"
    return "corpus"


def default_profile() -> str:
    return os.environ.get("MECHCORE_PROFILE") or "packs/mechabellum"


def _normalize_profile_target(raw: str | Path) -> str:
    text = str(raw)
    if Path(text).exists():
        return os.path.abspath(text)
    return text


def measure(before, after, *, pack: str | Path | None = None, suite: str = "auto"):
    profile_target = _normalize_profile_target(pack if pack is not None else default_profile())
    pack_id, compat_build = _inspect_profile(after, profile_target)
    chosen = _select_suite(suite, pack_id)
    prev_profile_env = os.environ.get("MECHCORE_PROFILE")
    os.environ["MECHCORE_PROFILE"] = profile_target
    try:
        with tempfile.TemporaryDirectory(prefix="mechcore-bench-") as tmp:
            cases: dict[str, tuple[str, ...]] = {}
            if chosen in ("reference", "all"):
                cases.update(_write_synthetic_fixtures(Path(tmp), compat_build))
            if chosen in ("corpus", "all"):
                if not _has_corpus_fixtures():
                    raise FileNotFoundError("tests/corpus/ fixtures are absent; use --suite reference")
                cases.update(_build_corpus_cases())

            results = {}
            for name, case in cases.items():
                print(name, file=sys.stderr, flush=True)
                argv = [before, after, "--runs", str(RUNS), *case]
                try:
                    results[name] = compare(arguments(argv))
                except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
                    print(f"{name} failed: {error}", file=sys.stderr)
                    results[name] = "mismatch" if isinstance(error, ResultMismatch) else "failed"
            return results
    finally:
        if prev_profile_env is None:
            os.environ.pop("MECHCORE_PROFILE", None)
        else:
            os.environ["MECHCORE_PROFILE"] = prev_profile_env


def duration(report, side):
    samples = report[side]["samples_ms"]
    if not isinstance(samples, list) or len(samples) != RUNS or not all(
        type(ms) in (int, float) and 1e-6 <= ms <= 3_600_000 for ms in samples
    ):
        raise ValueError("invalid timing samples")
    return median(samples)


def _known_specs_for(results):
    has_ref = any(name in results for name in REFERENCE_CASE_SPECS)
    has_corpus = any(name in results for name in CORPUS_CASE_SPECS)
    if has_ref and has_corpus:
        return {**REFERENCE_CASE_SPECS, **CORPUS_CASE_SPECS}
    if has_ref:
        return REFERENCE_CASE_SPECS
    return CORPUS_CASE_SPECS


def table(results):
    # The comment workflow reads a PR-controlled artifact. Only render known
    # labels and validated numbers, never its text, paths or error messages.
    specs = _known_specs_for(results)
    lines = [
        "| Workload | Base (ms) | PR (ms) | Time change | Speedup | Base → PR (req/s) |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for name, (mode, batch) in specs.items():
        report = results.get(name)
        try:
            before, after = duration(report, "before"), duration(report, "after")
        except (KeyError, TypeError, ValueError):
            status = "Results differ" if report == "mismatch" else "Unavailable"
            lines.append(f"| {name} | — | — | **{status}** | — | — |")
            continue
        rate = "—"
        if mode == "simulate" and batch is not None:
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
    parser.add_argument(
        "--profile",
        type=str,
        default=None,
        help="ModPack profile target: named profile, *.json file, pack dir, .mpack, or <id>[@<ver>] (defaults to MECHCORE_PROFILE or packs/mechabellum)",
    )
    parser.add_argument(
        "--suite",
        choices=("auto", "reference", "corpus", "all"),
        default="auto",
        help="benchmark fixture suite (default: auto selects reference for packs/reference or when tests/corpus/ is absent)",
    )
    args = parser.parse_args()
    results = measure(args.before, args.after, pack=args.profile, suite=args.suite)
    args.output.write_text(json.dumps(results, indent=2, default=str) + "\n", encoding="utf-8")
    print(table(results))
    if any(isinstance(report, str) for report in results.values()):
        raise SystemExit(1)
