#!/usr/bin/env python3
"""Check that core engine crates, Nix builds, and core specs stay clean of
embedded commercial game data, version pins, and reverse-engineering leaks.

Modes:
  default                  Fail on any hard-fail violation; print ratchet counts.
  --report                 Print current counts for all categories and exit 0.
  --baseline <path.json>   Fail on any hard-fail violation or ratchet regression
                           above the committed baseline counts.
  --strict                 Fail if ANY hard-fail or ratchet category is non-zero.

Run from the repository root:
  python3 scripts/check/check-core-clean.py --report
  python3 scripts/check/check-core-clean.py --strict
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Iterable

REPO = Path(__file__).resolve().parents[2]

HARD_FAIL_CATEGORIES = (
    "embedded_include",
    "game_version_ref",
    "catalog_embedded_call",
    "commercial_pack_literal",
)

RATCHET_CATEGORIES = (
    "hardcoded_commercial_ids",
    "docs_rules_refs",
    "reverse_engineering_refs",
)

ALL_CATEGORIES = HARD_FAIL_CATEGORIES + RATCHET_CATEGORIES

SKIP_DIRS = {"target", ".git", ".venv", "work", "node_modules", "__pycache__"}

# Hard-fail patterns
EMBEDDED_INCLUDE_RE = re.compile(
    r"""include_(?:str|bytes)!\s*\(\s*"[^"]*(?:packs/|catalogs/|GAME_VERSION|default-loadout\.yaml)[^"]*"\s*\)""",
    re.DOTALL,
)
GAME_VERSION_RE = re.compile(r"\bGAME_VERSION\b")
CATALOG_EMBEDDED_CALL_RE = re.compile(
    r"\b(?:BuildCatalog|CompiledCatalog|SimulationCatalog|Economy|AliasesCatalog|RetiredCatalog)"
    r"\s*::\s*(?:embedded|current)\s*\("
)
COMMERCIAL_PACK_LITERAL_RE = re.compile(r"""["'][^"']*packs/mechabellum(?:/[^"']*)?["']""")
OPT_IN_MECHABELLUM_CFG_RE = re.compile(
    r"""#!?\[\s*cfg\s*\([^)]*feature\s*=\s*"mechabellum-tests"[^)]*\)\s*\]"""
)
OPT_IN_MECHABELLUM_IGNORE_RE = re.compile(
    r"""#\[\s*ignore(?:\s*=\s*"[^"]*packs/mechabellum[^"]*")?\s*\]"""
)

# Ratchet patterns
COMMERCIAL_UNIT_SLUGS = (
    "abyss",
    "arclight",
    "centurion",
    "crawler",
    "fang",
    "farseer",
    "fire_badger",
    "fortress",
    "hacker",
    "hound",
    "marksman",
    "melting_point",
    "mountain",
    "mustang",
    "overlord",
    "phantom_ray",
    "phoenix",
    "raiden",
    "rhino",
    "sabertooth",
    "sandworm",
    "scorpion",
    "sledgehammer",
    "steel_ball",
    "stormcaller",
    "tarantula",
    "typhoon",
    "void_eye",
    "vortex",
    "vulcan",
    "war_factory",
    "wasp",
    "wraith",
)
COMMERCIAL_SKILL_SLUGS = (
    "shield_airdrop",
    "sticky_oil_bomb",
    "field_recovery",
    "intensive_training",
    "mobile_beacon",
    "orbital_bombardment",
    "lightning_storm",
    "orbital_javelin",
    "underground_threat",
    "dominion_core",
    "photon_coating",
    "rapid_resupply",
)
HARDCODED_MAGIC_CONST_RE = re.compile(
    r"\b(?:DEFAULT_MAP_ID|SHIELD_AIRDROP_SKILL|STICKY_OIL_BOMB_SKILL|"
    r"FIELD_RECOVERY_SKILL|RANGE_ENHANCEMENT_SKILL|MOVEMENT_ENHANCEMENT_SKILL|"
    r"FIGHT_VISIBLE_ENERGY_TOWER_SKILLS)\b"
)
COMMERCIAL_SLUG_LITERAL_RE = re.compile(
    r'"(?:' + "|".join(COMMERCIAL_UNIT_SLUGS + COMMERCIAL_SKILL_SLUGS) + r')"'
)
DOCS_RULES_REF_RE = re.compile(r"(?:docs/rules/|\.\./\.\./rules/)")
REVERSE_ENGINEERING_RE = re.compile(
    r"\b(?:Unity|UnityEngine|IL2CPP|Il2Cpp|BinaryFormatter|GRBR|GameRiver|GRCore|"
    r"GRClient|Mechabellum|FPCSMath|decompile|dump\.cs|AssetRipper)\b",
    re.IGNORECASE,
)


def strip_rust_line_comment(line: str) -> str:
    """Return the portion of a Rust line before `//`, preserving string literals."""
    in_string = False
    escaped = False
    i = 0
    n = len(line)
    while i < n:
        ch = line[i]
        if escaped:
            escaped = False
        elif ch == "\\" and in_string:
            escaped = True
        elif ch == '"':
            in_string = not in_string
        elif not in_string and line.startswith("//", i):
            return line[:i]
        i += 1
    return line


def count_braces(code: str) -> tuple[int, int]:
    """Count `{` and `}` outside string and char literals."""
    opens = 0
    closes = 0
    in_string = False
    escaped = False
    for ch in code:
        if escaped:
            escaped = False
            continue
        if ch == "\\" and in_string:
            escaped = True
            continue
        if ch == '"':
            in_string = not in_string
            continue
        if not in_string:
            if ch == "{":
                opens += 1
            elif ch == "}":
                closes += 1
    return opens, closes


def iter_rust_lines_with_scope(text: str) -> Iterable[tuple[int, str, str, bool, bool]]:
    """Yield `(line_no, raw_line, code_line, in_cfg_test, in_mechabellum_opt_in)`.

    Tracks `#[cfg(test)]` and `#[cfg(feature = "mechabellum-tests")]` blocks
    using brace depth, as well as file-level `#![cfg(feature = "mechabellum-tests")]`
    and `#[ignore = "...packs/mechabellum..."]` annotated test functions.
    """
    lines = text.splitlines()
    file_opt_in = any(
        re.search(r'#!\[\s*cfg\s*\([^)]*feature\s*=\s*"mechabellum-tests"', l)
        for l in lines[:40]
    )
    depth = 0
    pending_cfg_test = False
    cfg_test_depth: int | None = None
    pending_opt_in = False
    opt_in_depth: int | None = None

    for lineno, raw in enumerate(lines, 1):
        code = strip_rust_line_comment(raw)
        stripped = code.strip()

        if re.search(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]", stripped):
            pending_cfg_test = True
        if OPT_IN_MECHABELLUM_CFG_RE.search(stripped) or OPT_IN_MECHABELLUM_IGNORE_RE.search(stripped):
            pending_opt_in = True

        in_test = cfg_test_depth is not None or pending_cfg_test
        in_opt_in = file_opt_in or opt_in_depth is not None or pending_opt_in

        yield lineno, raw, code, in_test, in_opt_in

        opens, closes = count_braces(code)
        if pending_cfg_test:
            if opens > 0:
                cfg_test_depth = depth
                pending_cfg_test = False
            elif stripped.endswith(";"):
                pending_cfg_test = False
        if pending_opt_in:
            if opens > 0:
                opt_in_depth = depth
                pending_opt_in = False
            elif stripped.endswith(";"):
                pending_opt_in = False

        depth += opens - closes
        if cfg_test_depth is not None and depth <= cfg_test_depth:
            cfg_test_depth = None
        if opt_in_depth is not None and depth <= opt_in_depth:
            opt_in_depth = None


def iter_files(root: Path, subpaths: Iterable[str], suffixes: tuple[str, ...]) -> list[Path]:
    found: list[Path] = []
    for rel in subpaths:
        target = root / rel
        if target.is_file():
            found.append(target)
        elif target.is_dir():
            for path in sorted(target.rglob("*")):
                if not path.is_file():
                    continue
                rel_parts = path.relative_to(root).parts
                if any(part in SKIP_DIRS for part in rel_parts):
                    continue
                if path.suffix in suffixes:
                    found.append(path)
    return found


def is_test_source_path(rel_path: Path) -> bool:
    parts = rel_path.parts
    if "tests" in parts:
        return True
    name = rel_path.name
    return name.endswith("_test.rs") or name == "tests.rs"


def scan_repo(root: Path) -> dict[str, list[str]]:
    findings: dict[str, list[str]] = {cat: [] for cat in ALL_CATEGORIES}

    # 1. Hard-fail scan: crates/, apps/mechbench/crates/, package.nix, apps/mechbench/package.nix
    rust_files = iter_files(root, ("crates", "apps/mechbench/crates"), (".rs",))
    nix_files = iter_files(root, ("package.nix", "apps/mechbench/package.nix"), (".nix",))
    web_files = iter_files(root, ("apps/mechbench/web/src", "apps/mechbench/web/tests"), (".ts", ".tsx", ".js", ".mjs"))

    for path in rust_files:
        rel = path.relative_to(root)
        text = path.read_text(encoding="utf-8", errors="replace")
        in_core_src = (
            len(rel.parts) >= 3
            and rel.parts[0] == "crates"
            and rel.parts[2] == "src"
            and not is_test_source_path(rel)
        )
        code_lines: list[str] = []
        for lineno, raw, code, in_test, in_opt_in in iter_rust_lines_with_scope(text):
            code_lines.append(code)
            loc = f"{rel}:{lineno}"
            if GAME_VERSION_RE.search(code):
                findings["game_version_ref"].append(f"{loc}: {raw.strip()}")
            if CATALOG_EMBEDDED_CALL_RE.search(code):
                findings["catalog_embedded_call"].append(f"{loc}: {raw.strip()}")
            if COMMERCIAL_PACK_LITERAL_RE.search(code) and not in_opt_in:
                findings["commercial_pack_literal"].append(f"{loc}: {raw.strip()}")

            # Ratchet checks on non-test crates/*/src/
            if in_core_src and not in_test:
                if HARDCODED_MAGIC_CONST_RE.search(code) or COMMERCIAL_SLUG_LITERAL_RE.search(code):
                    findings["hardcoded_commercial_ids"].append(f"{loc}: {raw.strip()}")
                if DOCS_RULES_REF_RE.search(raw):
                    findings["docs_rules_refs"].append(f"{loc}: {raw.strip()}")
                if REVERSE_ENGINEERING_RE.search(raw):
                    findings["reverse_engineering_refs"].append(f"{loc}: {raw.strip()}")

        full_code = "\n".join(code_lines)
        for match in EMBEDDED_INCLUDE_RE.finditer(full_code):
            lineno = full_code.count("\n", 0, match.start()) + 1
            snippet = " ".join(match.group(0).split())
            findings["embedded_include"].append(f"{rel}:{lineno}: {snippet}")

    for path in nix_files:
        rel = path.relative_to(root)
        text = path.read_text(encoding="utf-8", errors="replace")
        for lineno, raw in enumerate(text.splitlines(), 1):
            code = raw.split("#", 1)[0]
            if GAME_VERSION_RE.search(code):
                findings["game_version_ref"].append(f"{rel}:{lineno}: {raw.strip()}")

    for path in web_files:
        rel = path.relative_to(root)
        text = path.read_text(encoding="utf-8", errors="replace")
        for lineno, raw in enumerate(text.splitlines(), 1):
            if GAME_VERSION_RE.search(raw):
                findings["game_version_ref"].append(f"{rel}:{lineno}: {raw.strip()}")

    # 2. Ratchet scan on docs/spec/
    spec_files = iter_files(root, ("docs/spec",), (".md",))
    for path in spec_files:
        rel = path.relative_to(root)
        text = path.read_text(encoding="utf-8", errors="replace")
        for lineno, raw in enumerate(text.splitlines(), 1):
            loc = f"{rel}:{lineno}"
            if DOCS_RULES_REF_RE.search(raw):
                findings["docs_rules_refs"].append(f"{loc}: {raw.strip()}")
            if REVERSE_ENGINEERING_RE.search(raw):
                findings["reverse_engineering_refs"].append(f"{loc}: {raw.strip()}")

    return findings


def counts_of(findings: dict[str, list[str]]) -> dict[str, int]:
    return {cat: len(findings[cat]) for cat in ALL_CATEGORIES}


def evaluate(
    findings: dict[str, list[str]],
    *,
    report: bool = False,
    strict: bool = False,
    baseline: dict[str, int] | None = None,
) -> tuple[int, list[str]]:
    errors: list[str] = []
    counts = counts_of(findings)
    if report:
        return 0, errors

    for cat in HARD_FAIL_CATEGORIES:
        if counts[cat] > 0:
            errors.append(f"hard-fail category `{cat}` has {counts[cat]} violation(s) (must be 0)")

    if strict:
        for cat in RATCHET_CATEGORIES:
            if counts[cat] > 0:
                errors.append(f"strict category `{cat}` has {counts[cat]} violation(s) (must be 0)")
    elif baseline is not None:
        for cat in RATCHET_CATEGORIES:
            allowed = int(baseline.get(cat, 0))
            if counts[cat] > allowed:
                errors.append(
                    f"ratchet category `{cat}` regressed: {counts[cat]} > baseline {allowed}"
                )

    return (1 if errors else 0), errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=REPO, help="repository root directory")
    parser.add_argument(
        "--report",
        action="store_true",
        help="print current counts per category and exit 0",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        help="JSON file holding maximum allowed counts for ratchet categories",
    )
    parser.add_argument(
        "--write-baseline",
        type=Path,
        help="write current counts JSON to this path and exit 0",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="require 0 violations across all hard-fail and ratchet categories",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="output machine-readable JSON summary",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="store_true",
        help="print matching file:line locations",
    )
    args = parser.parse_args(argv)

    root = args.root.resolve()
    findings = scan_repo(root)
    counts = counts_of(findings)

    if args.write_baseline is not None:
        args.write_baseline.write_text(json.dumps(counts, indent=2) + "\n", encoding="utf-8")
        print(f"wrote baseline to {args.write_baseline}")
        return 0

    baseline_data: dict[str, int] | None = None
    if args.baseline is not None:
        baseline_data = json.loads(args.baseline.read_text(encoding="utf-8"))

    code, errors = evaluate(
        findings,
        report=args.report,
        strict=args.strict,
        baseline=baseline_data,
    )

    if args.as_json:
        payload: dict[str, object] = {"counts": counts, "errors": errors, "ok": code == 0}
        if args.verbose:
            payload["findings"] = findings
        print(json.dumps(payload, indent=2))
    else:
        print("Hard-fail categories:")
        for cat in HARD_FAIL_CATEGORIES:
            print(f"  {cat}: {counts[cat]}")
        print("Ratchet categories:")
        for cat in RATCHET_CATEGORIES:
            suffix = ""
            if baseline_data is not None and cat in baseline_data:
                suffix = f" (baseline: {baseline_data[cat]})"
            print(f"  {cat}: {counts[cat]}{suffix}")
        if args.verbose:
            for cat in ALL_CATEGORIES:
                if findings[cat]:
                    print(f"\n[{cat}]")
                    for entry in findings[cat][:50]:
                        print(f"  {entry}")
                    if len(findings[cat]) > 50:
                        print(f"  ... ({len(findings[cat]) - 50} more)")
        for err in errors:
            print(f"error: {err}", file=sys.stderr)

    return code


if __name__ == "__main__":
    sys.exit(main())
