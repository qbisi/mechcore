#!/usr/bin/env python3
"""Enforce workspace Rust test governance and anti-bloat guardrails.

Matches the three-layer testing rules in AGENTS.md and crates/README.md:

Hard-fail categories (must always be 0):
  - retired_reference_pack: non-comment string literal naming `packs/reference`
    anywhere under `crates/**/*.rs`.
  - unscoped_disk_pack: non-comment string literal naming a workspace-relative
    `../../packs/` path outside `#[cfg(feature = "mechabellum-tests")]` (forces
    new unit tests onto in-memory `mechcore_modpack::testing` builders and new
    pack checks onto runtime-parameterized `pack_conformance`).

Monotonic ratchet categories (must never exceed the committed ceilings):
  - test_too_many_lines: `clippy::too_many_lines` suppressions inside test
    files (`*_tests.rs`, `tests.rs`, `*/tests/*.rs`) or `#[cfg(test)]` blocks.
  - review_regression_tests: chronological `review_regression(s)` or
    `roundN_...review` test function names.
  - mechabellum_tests_gates: `feature = "mechabellum-tests"` compile-time gates
    (quarantined legacy commercial tests; new pack checks belong in
    `crates/engine/tests/pack_conformance.rs`).

Modes:
  default                  Fail on any hard-fail violation or ratchet increase.
  --report                 Print current counts (and optional details with -v)
                           and exit 0.
  --strict                 Fail if ANY hard-fail or ratchet category is non-zero.

Run from the repository root:
  python3 scripts/check/check-test-hygiene.py
  python3 scripts/check/check-test-hygiene.py --report -v
"""

from __future__ import annotations

import argparse
import re
import sys
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

HARD_FAIL_CATEGORIES = (
    "retired_reference_pack",
    "unscoped_disk_pack",
)

RATCHET_CATEGORIES = (
    "test_too_many_lines",
    "review_regression_tests",
    "mechabellum_tests_gates",
)

ALL_CATEGORIES = HARD_FAIL_CATEGORIES + RATCHET_CATEGORIES

# Monotonic ceilings: lower these whenever legacy test debt is cleaned up,
# never raise them.
BASELINE: dict[str, int] = {
    "test_too_many_lines": 58,
    "review_regression_tests": 2,
    "mechabellum_tests_gates": 106,
}

SKIP_DIRS = {"target", ".git", ".venv", "work", "node_modules", "__pycache__"}

RETIRED_REF_PACK_RE = re.compile(r"(?:^|/)packs/reference(?:/|$)")
DISK_PACK_REL_RE = re.compile(r"(?:\.\./)+packs/")
TOO_MANY_LINES_RE = re.compile(r"\bclippy::too_many_lines\b")
REVIEW_REGRESSION_FN_RE = re.compile(
    r"\bfn\s+([a-zA-Z0-9_]*(?:review_regressions?|round\d+[a-zA-Z0-9_]*review)[a-zA-Z0-9_]*)\b"
)
MECHABELLUM_TESTS_GATE_RE = re.compile(r'feature\s*=\s*"mechabellum-tests"')
CFG_MECHABELLUM_ATTR_RE = re.compile(
    r'#!?\[\s*cfg\s*\([^]]*feature\s*=\s*"mechabellum-tests"[^]]*\)\s*\]'
)
CFG_TEST_ATTR_RE = re.compile(r"#!?\[\s*cfg\s*\([^]]*\btest\b[^]]*\)\s*\]")


@dataclass
class LexState:
    """Minimal cross-line Rust lexer state (comments + normal/raw strings)."""

    block_comment_depth: int = 0
    in_string: bool = False
    raw_hashes: int | None = None  # None when not inside a raw string


@dataclass
class LineAnalysis:
    code: str
    literals: list[str]
    opens: int
    closes: int


def _raw_string_start(line: str, i: int) -> tuple[int, int] | None:
    """If `line[i:]` begins a Rust raw string (`r"..."`, `r#"..."#`, `br#"..."#`,
    `cr#"..."#`), return `(content_start_index, hash_count)`."""
    n = len(line)
    j = i
    if line[j] in ("b", "c") and j + 1 < n and line[j + 1] == "r":
        j += 1
    elif line[j] != "r":
        return None
    # Guard against identifiers like `foo_r"..."` or `bar"..."`.
    if i > 0 and (line[i - 1].isalnum() or line[i - 1] == "_"):
        return None
    j += 1
    hashes = 0
    while j < n and line[j] == "#":
        hashes += 1
        j += 1
    if j < n and line[j] == '"':
        return j + 1, hashes
    return None


def lex_line(line: str, state: LexState) -> LineAnalysis:
    """Strip comments, extract string-literal slices on this line, and count
    structural `{`/`}` braces outside comments and string/char literals."""
    code_chars: list[str] = []
    literals: list[str] = []
    cur_lit: list[str] = []
    opens = 0
    closes = 0

    i = 0
    n = len(line)
    escaped = False

    while i < n:
        ch = line[i]

        if state.block_comment_depth > 0:
            if line.startswith("/*", i):
                state.block_comment_depth += 1
                i += 2
            elif line.startswith("*/", i):
                state.block_comment_depth -= 1
                i += 2
            else:
                i += 1
            continue

        if state.raw_hashes is not None:
            end_marker = '"' + ("#" * state.raw_hashes)
            if line.startswith(end_marker, i):
                literals.append("".join(cur_lit))
                cur_lit = []
                code_chars.append(end_marker)
                state.raw_hashes = None
                i += len(end_marker)
            else:
                cur_lit.append(ch)
                code_chars.append(ch)
                i += 1
            continue

        if state.in_string:
            code_chars.append(ch)
            if escaped:
                cur_lit.append(ch)
                escaped = False
            elif ch == "\\":
                cur_lit.append(ch)
                escaped = True
            elif ch == '"':
                literals.append("".join(cur_lit))
                cur_lit = []
                state.in_string = False
            else:
                cur_lit.append(ch)
            i += 1
            continue

        # Normal code context
        if line.startswith("//", i):
            break
        if line.startswith("/*", i):
            state.block_comment_depth += 1
            i += 2
            continue

        raw_start = _raw_string_start(line, i)
        if raw_start is not None:
            content_start, hashes = raw_start
            code_chars.append(line[i:content_start])
            state.raw_hashes = hashes
            cur_lit = []
            i = content_start
            continue

        if ch == '"':
            state.in_string = True
            cur_lit = []
            code_chars.append(ch)
            i += 1
            continue

        if ch == "'":
            # Skip char literal like `'{'` or `'\''` without confusing lifetimes.
            if i + 2 < n and line[i + 1] != "\\" and line[i + 2] == "'":
                code_chars.append(line[i : i + 3])
                i += 3
                continue
            if i + 3 < n and line[i + 1] == "\\" and line[i + 3] == "'":
                code_chars.append(line[i : i + 4])
                i += 4
                continue

        if ch == "{":
            opens += 1
        elif ch == "}":
            closes += 1
        code_chars.append(ch)
        i += 1

    if cur_lit:
        literals.append("".join(cur_lit))

    return LineAnalysis(
        code="".join(code_chars),
        literals=literals,
        opens=opens,
        closes=closes,
    )


def is_dedicated_test_file(rel: Path) -> bool:
    """True when `rel` (relative to repo root) is a test-only Rust file."""
    parts = rel.parts
    if len(parts) >= 3 and parts[0] == "crates" and parts[2] == "tests":
        return True
    name = rel.name
    if name == "tests.rs" or name.endswith("_tests.rs"):
        return True
    if "tests" in parts[2:-1]:
        return True
    return False


def scan_file(
    source: Path,
    text: str,
    *,
    repo: Path = REPO,
) -> dict[str, list[str]]:
    """Scan one Rust file and return findings per category."""
    rel = source.relative_to(repo)
    rel_posix = rel.as_posix()
    file_is_test = is_dedicated_test_file(rel)

    findings: dict[str, list[str]] = {cat: [] for cat in ALL_CATEGORIES}

    lex_state = LexState()
    brace_depth = 0
    cfg_test_depths: list[int] = []
    cfg_mech_depths: list[int] = []
    pending_cfg_test = False
    pending_cfg_mech = False
    file_cfg_test = False
    file_cfg_mech = False

    for lineno, raw_line in enumerate(text.splitlines(), start=1):
        was_in_str = lex_state.in_string or lex_state.raw_hashes is not None
        analysis = lex_line(raw_line, lex_state)
        code = analysis.code
        stripped = code.strip()

        if not was_in_str:
            if stripped.startswith("#!["):
                if CFG_TEST_ATTR_RE.search(stripped):
                    file_cfg_test = True
                if CFG_MECHABELLUM_ATTR_RE.search(stripped):
                    file_cfg_mech = True

            if stripped.startswith("#["):
                if CFG_TEST_ATTR_RE.search(stripped):
                    pending_cfg_test = True
                if CFG_MECHABELLUM_ATTR_RE.search(stripped):
                    pending_cfg_mech = True

        in_test_scope = (
            file_is_test or file_cfg_test or pending_cfg_test or bool(cfg_test_depths)
        )
        in_mech_scope = file_cfg_mech or pending_cfg_mech or bool(cfg_mech_depths)

        # 1. Hard-fail: retired packs/reference literals & unscoped ../../packs/ literals
        for literal in analysis.literals:
            if RETIRED_REF_PACK_RE.search(literal):
                findings["retired_reference_pack"].append(
                    f"{rel_posix}:{lineno}: retired reference pack literal {literal!r}"
                )
            elif DISK_PACK_REL_RE.search(literal) and not in_mech_scope:
                findings["unscoped_disk_pack"].append(
                    f"{rel_posix}:{lineno}: unscoped workspace pack literal {literal!r}"
                )

        if not was_in_str:
            # 2. Ratchet: clippy::too_many_lines in tests
            if in_test_scope and TOO_MANY_LINES_RE.search(code):
                findings["test_too_many_lines"].append(
                    f"{rel_posix}:{lineno}: {stripped}"
                )

            # 3. Ratchet: review_regressions / roundN_...review test names
            if in_test_scope:
                match = REVIEW_REGRESSION_FN_RE.search(code)
                if match:
                    findings["review_regression_tests"].append(
                        f"{rel_posix}:{lineno}: fn {match.group(1)}"
                    )

            # 4. Ratchet: feature = "mechabellum-tests" gates
            for _ in MECHABELLUM_TESTS_GATE_RE.finditer(code):
                findings["mechabellum_tests_gates"].append(
                    f"{rel_posix}:{lineno}: {stripped}"
                )

        # Advance brace depth and attach pending #[cfg(...)] scopes
        if analysis.opens > 0:
            if pending_cfg_test:
                cfg_test_depths.append(brace_depth)
                pending_cfg_test = False
            if pending_cfg_mech:
                cfg_mech_depths.append(brace_depth)
                pending_cfg_mech = False
        elif not was_in_str and stripped.endswith(";") and not stripped.startswith("#["):
            pending_cfg_test = False
            pending_cfg_mech = False

        brace_depth = max(0, brace_depth + analysis.opens - analysis.closes)
        while cfg_test_depths and brace_depth <= cfg_test_depths[-1]:
            cfg_test_depths.pop()
        while cfg_mech_depths and brace_depth <= cfg_mech_depths[-1]:
            cfg_mech_depths.pop()

    return findings


def scan_repo(repo: Path = REPO) -> dict[str, list[str]]:
    totals: dict[str, list[str]] = {cat: [] for cat in ALL_CATEGORIES}
    crates_dir = repo / "crates"
    if not crates_dir.exists():
        return totals
    for source in sorted(crates_dir.rglob("*.rs")):
        rel = source.relative_to(repo)
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        file_findings = scan_file(source, source.read_text(encoding="utf-8"), repo=repo)
        for cat in ALL_CATEGORIES:
            totals[cat].extend(file_findings[cat])
    return totals


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check workspace Rust test hygiene.")
    parser.add_argument(
        "--report",
        action="store_true",
        help="Print current counts for all categories and exit 0.",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Fail if ANY hard-fail or ratchet category is non-zero.",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="store_true",
        help="Print individual findings for every non-empty category.",
    )
    args = parser.parse_args(argv)

    findings = scan_repo(REPO)

    print("Hard-fail categories:")
    for cat in HARD_FAIL_CATEGORIES:
        print(f"  {cat}: {len(findings[cat])}")
    print("Ratchet categories:")
    for cat in RATCHET_CATEGORIES:
        ceiling = BASELINE[cat]
        print(f"  {cat}: {len(findings[cat])} (ceiling: {ceiling})")

    if args.verbose:
        for cat in ALL_CATEGORIES:
            if findings[cat]:
                print(f"\n[{cat}]")
                for line in findings[cat]:
                    print(f"  {line}")

    if args.report:
        return 0

    failed = False
    for cat in HARD_FAIL_CATEGORIES:
        if findings[cat]:
            failed = True
            print(
                f"\nERROR: hard-fail category `{cat}` has {len(findings[cat])} finding(s):",
                file=sys.stderr,
            )
            for line in findings[cat]:
                print(f"  {line}", file=sys.stderr)

    for cat in RATCHET_CATEGORIES:
        count = len(findings[cat])
        ceiling = 0 if args.strict else BASELINE[cat]
        if count > ceiling:
            failed = True
            print(
                f"\nERROR: ratchet category `{cat}` regressed ({count} > ceiling {ceiling}):",
                file=sys.stderr,
            )
            for line in findings[cat]:
                print(f"  {line}", file=sys.stderr)

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
