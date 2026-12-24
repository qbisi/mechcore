"""Verify CLI commands and relative links cited in `mechcore-tools/skills/*/SKILL.md`.

    mct check skills [--skills-dir DIR]

Checks every skill under `mechcore-tools/skills/*/SKILL.md`:
1. YAML frontmatter defines `name` and `description`.
2. Every relative markdown link (and optional `#anchor`) resolves.
3. Every cited `mct <group> <subcmd>` (or `python3 -m mct.cli ...`) exists in
   `mct.cli.COMMANDS`.
4. Every cited `mechcore-tools <subcmd>` (including `game <verb>`,
   `game tournament <action>`, `capture`, and `fixtures <action>`) exists in
   `mechcore-tools/crates/mechcore-tools/src/main.rs`.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import shlex
import sys

from .. import cli, env

LINK_RE = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
FENCE_RE = re.compile(r"^\s*```")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.*?)\s*$")
INLINE_CODE_RE = re.compile(r"`([^`\n]+)`")

# Fallback command tree when main.rs is absent (e.g. wheel-only installation).
FALLBACK_TOOLS_COMMANDS: dict[str, set[str] | dict[str, set[str]]] = {
    "game": {
        "start": set(),
        "status": set(),
        "stop": set(),
        "watch": set(),
        "tournament": {"list", "page", "download"},
    },
    "capture": set(),
    "probe": {"query"},
    "fixtures": {"plan", "run", "retry", "status", "diff", "review", "apply", "gc"},
}


def slug(title: str) -> str:
    """GitHub heading anchor: lowercased, punctuation dropped, spaces hyphened."""
    text = title.replace("`", "")
    text = re.sub(r"[^\w\s-]", "", text, flags=re.UNICODE)
    return re.sub(r"\s+", "-", text.strip()).lower()


def outside_fences(text: str):
    """Yield `(line_number, line)` for lines outside fenced code blocks."""
    fenced = False
    for number, line in enumerate(text.splitlines(), 1):
        if FENCE_RE.match(line):
            fenced = not fenced
            continue
        if not fenced:
            yield number, line


def headings(path: Path) -> set[str]:
    text = path.read_text(encoding="utf-8")
    return {
        slug(m.group(2))
        for _, line in outside_fences(text)
        for m in [HEADING_RE.match(line)]
        if m
    }


def load_mechcore_tools_commands(tools_root: Path) -> dict[str, dict[str, set[str]]]:
    """Parse valid `mechcore-tools` CLI commands from `crates/mechcore-tools/src/main.rs`."""
    main_rs = tools_root / "crates" / "mechcore-tools" / "src" / "main.rs"
    if not main_rs.is_file():
        return {
            cmd: (val if isinstance(val, dict) else {sub: set() for sub in val})
            for cmd, val in FALLBACK_TOOLS_COMMANDS.items()
        }

    text = main_rs.read_text(encoding="utf-8")
    top_commands: set[str] = set()
    dispatch_match = re.search(r"fn dispatch\b.*?\{(.*?)\n\}", text, flags=re.S)
    if dispatch_match:
        top_commands.update(re.findall(r'"([a-z][a-z0-9_-]*)"\s*=>', dispatch_match.group(1)))

    tree: dict[str, dict[str, set[str]]] = {cmd: {} for cmd in top_commands}
    # Extract subcommands from usage() lines such as:
    #   {program} game start ...
    #   {program} game tournament <list|page|download> ...
    #   {program} fixtures <plan|run|retry|status|diff|review|apply|gc> ...
    for line in re.findall(r'\{program\}\s+([^"]+)"', text):
        tokens = line.split()
        if not tokens or tokens[0] not in tree:
            continue
        cmd = tokens[0]
        if len(tokens) < 2:
            continue
        sub = tokens[1]
        if sub.startswith("<") and sub.endswith(">") and "|" in sub:
            for choice in sub[1:-1].split("|"):
                tree[cmd].setdefault(choice, set())
        elif re.fullmatch(r"[a-z][a-z0-9_-]*", sub):
            sub_children = tree[cmd].setdefault(sub, set())
            if len(tokens) >= 3 and tokens[2].startswith("<") and tokens[2].endswith(">") and "|" in tokens[2]:
                for choice in tokens[2][1:-1].split("|"):
                    sub_children.add(choice)
    return tree


def _split_shell_segments(text: str) -> list[list[str]]:
    """Split a command line into tokenized simple-command segments."""
    segments: list[list[str]] = []
    for raw_seg in re.split(r"(?:&&|\|\||;|\|)", text):
        raw_seg = raw_seg.strip()
        if not raw_seg or raw_seg.startswith("#"):
            continue
        try:
            tokens = shlex.split(raw_seg, comments=True)
        except ValueError:
            tokens = raw_seg.split()
        if tokens:
            segments.append(tokens)
    return segments


def _is_placeholder(token: str) -> bool:
    return (
        token.startswith(("<", "[", "{", "$", "-"))
        or token.endswith((">", "]"))
        or token in ("...", "…")
    )


def _check_mct_invocation(tokens: list[str], where: str, fail) -> None:
    """Validate `mct [--data-root PATH] <group> [<subcmd>]`."""
    idx = 0
    while idx < len(tokens):
        tok = tokens[idx]
        if tok == "--data-root":
            idx += 2
            continue
        if tok.startswith("--data-root="):
            idx += 1
            continue
        if tok in ("-h", "--help"):
            return
        break
    if idx >= len(tokens) or _is_placeholder(tokens[idx]):
        return
    group = tokens[idx]
    if group not in cli.COMMANDS:
        fail(f"{where}: unknown mct command group {group!r}")
        return
    if idx + 1 >= len(tokens) or _is_placeholder(tokens[idx + 1]):
        return
    subcmd = tokens[idx + 1]
    if subcmd not in cli.COMMANDS[group]:
        fail(f"{where}: unknown mct subcommand `mct {group} {subcmd}`")


def _check_tools_invocation(
    tokens: list[str],
    tools_tree: dict[str, dict[str, set[str]]],
    where: str,
    fail,
) -> None:
    """Validate `mechcore-tools <cmd> [<subcmd> [<action>]]`."""
    if not tokens or _is_placeholder(tokens[0]):
        return
    cmd = tokens[0]
    if cmd not in tools_tree:
        fail(f"{where}: unknown mechcore-tools subcommand `mechcore-tools {cmd}`")
        return
    sub_map = tools_tree[cmd]
    if not sub_map or len(tokens) < 2 or _is_placeholder(tokens[1]):
        return
    sub = tokens[1]
    if sub not in sub_map:
        fail(f"{where}: unknown mechcore-tools subcommand `mechcore-tools {cmd} {sub}`")
        return
    actions = sub_map[sub]
    if not actions or len(tokens) < 3 or _is_placeholder(tokens[2]):
        return
    action = tokens[2]
    if action not in actions:
        fail(f"{where}: unknown mechcore-tools subcommand `mechcore-tools {cmd} {sub} {action}`")


def _inspect_command_tokens(
    tokens: list[str],
    tools_vars: set[str],
    tools_tree: dict[str, dict[str, set[str]]],
    where: str,
    fail,
) -> None:
    if not tokens:
        return
    # Skip leading environment assignments (KEY=VAL) and wrapper prefixes.
    idx = 0
    while idx < len(tokens) and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=.*", tokens[idx]):
        idx += 1
    if idx >= len(tokens):
        return

    head = tokens[idx]
    rest = tokens[idx + 1 :]

    # Handle `nix-shell -p potrace --run '<inner>'`
    if head == "nix-shell" and "--run" in rest:
        run_idx = rest.index("--run")
        if run_idx + 1 < len(rest):
            for seg in _split_shell_segments(rest[run_idx + 1]):
                _inspect_command_tokens(seg, tools_vars, tools_tree, where, fail)
        return

    # Handle `uv run ... mct ...`
    if head == "uv" and rest and rest[0] == "run":
        pos = 1
        while pos < len(rest):
            tok = rest[pos]
            if tok in ("--project", "--extra", "--with", "--directory", "-C"):
                pos += 2
                continue
            if tok.startswith("-"):
                pos += 1
                continue
            break
        if pos < len(rest):
            _inspect_command_tokens(rest[pos:], tools_vars, tools_tree, where, fail)
        return

    # Handle `python3 -m mct.cli ...`
    if head in ("python", "python3") and len(rest) >= 2 and rest[0] == "-m" and rest[1] == "mct.cli":
        _check_mct_invocation(rest[2:], where, fail)
        return

    # Handle direct `mct ...`
    if head == "mct":
        _check_mct_invocation(rest, where, fail)
        return

    # Handle `mechcore-tools ...`, `.../mechcore-tools ...`, or `$tools ...`
    is_tools_bin = (
        head == "mechcore-tools"
        or head.endswith("/mechcore-tools")
        or (head.startswith("$") and head.lstrip("${}") in tools_vars)
    )
    if is_tools_bin:
        _check_tools_invocation(rest, tools_tree, where, fail)


def check_frontmatter(path: Path, text: str, where_rel: str, fail) -> None:
    if not text.startswith("---\n"):
        fail(f"{where_rel}: missing YAML frontmatter")
        return
    end = text.find("\n---\n", 4)
    if end == -1:
        fail(f"{where_rel}: unterminated YAML frontmatter")
        return
    body = text[4:end]
    fields: dict[str, str] = {}
    for line in body.splitlines():
        if ":" in line and not line[0].isspace():
            key, val = line.split(":", 1)
            fields[key.strip()] = val.strip()
    if not fields.get("name"):
        fail(f"{where_rel}: frontmatter missing `name`")
    if not fields.get("description"):
        fail(f"{where_rel}: frontmatter missing `description`")


def check_skill_file(
    skill_path: Path,
    *,
    rel_base: Path,
    tools_tree: dict[str, dict[str, set[str]]],
    heading_cache: dict[Path, set[str]],
    fail,
) -> None:
    rel = str(skill_path.relative_to(rel_base)) if skill_path.is_relative_to(rel_base) else str(skill_path)
    text = skill_path.read_text(encoding="utf-8")
    check_frontmatter(skill_path, text, rel, fail)

    # 1. Check relative links and anchors outside code fences.
    for number, line in outside_fences(text):
        for match in LINK_RE.finditer(line):
            target = match.group(1).strip()
            if target.startswith(("http://", "https://", "mailto:")):
                continue
            file_part, _, anchor = target.partition("#")
            where = f"{rel}:{number}"
            if not file_part:
                if anchor:
                    own_headings = heading_cache.setdefault(skill_path, headings(skill_path))
                    if anchor not in own_headings:
                        fail(f"{where}: no heading for anchor #{anchor}")
                continue
            resolved = (skill_path.parent / file_part).resolve()
            if not resolved.exists():
                fail(f"{where}: broken relative link {target}")
                continue
            if anchor and resolved.suffix.lower() == ".md":
                target_headings = heading_cache.setdefault(resolved, headings(resolved))
                if anchor not in target_headings:
                    fail(f"{where}: {file_part} has no heading for #{anchor}")

    # 2. Check cited `mct` and `mechcore-tools` commands in fenced blocks and inline code.
    fenced = False
    tools_vars: set[str] = set()
    lines = text.splitlines()
    continued = ""
    continued_line = 0
    for number, line in enumerate(lines, 1):
        if FENCE_RE.match(line):
            if fenced and continued:
                for seg in _split_shell_segments(continued):
                    _inspect_command_tokens(seg, tools_vars, tools_tree, f"{rel}:{continued_line}", fail)
                continued = ""
            fenced = not fenced
            if not fenced:
                tools_vars.clear()
            continue

        if fenced:
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            # Track shell aliases like `tools=mechcore-tools/target/release/mechcore-tools`
            var_match = re.fullmatch(r"([A-Za-z_][A-Za-z0-9_]*)=(.+)", stripped)
            if var_match and "mechcore-tools" in var_match.group(2):
                tools_vars.add(var_match.group(1))
                continue
            if continued:
                continued += " " + stripped
            else:
                continued = stripped
                continued_line = number
            if continued.endswith("\\"):
                continued = continued[:-1].rstrip()
                continue
            for seg in _split_shell_segments(continued):
                _inspect_command_tokens(seg, tools_vars, tools_tree, f"{rel}:{continued_line}", fail)
            continued = ""
        else:
            for code in INLINE_CODE_RE.findall(line):
                for seg in _split_shell_segments(code):
                    _inspect_command_tokens(seg, set(), tools_tree, f"{rel}:{number}", fail)


def check_skills(skills_dir: Path | None = None, *, tools_root: Path | None = None) -> tuple[int, list[str]]:
    """Run all checks over `skills_dir/*/SKILL.md`. Returns `(checked_count, problems)`."""
    troot = (tools_root or env.tools_root()).resolve()
    sdir = (skills_dir or (troot / "skills")).resolve()
    problems: list[str] = []
    if not sdir.is_dir():
        problems.append(f"skills directory does not exist: {sdir}")
        return 0, problems

    skill_files = sorted(sdir.glob("*/SKILL.md"))
    if not skill_files:
        problems.append(f"no */SKILL.md files found under {sdir}")
        return 0, problems

    tools_tree = load_mechcore_tools_commands(troot)
    heading_cache: dict[Path, set[str]] = {}
    for skill_path in skill_files:
        check_skill_file(
            skill_path,
            rel_base=troot,
            tools_tree=tools_tree,
            heading_cache=heading_cache,
            fail=problems.append,
        )
    return len(skill_files), problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument(
        "--skills-dir",
        type=Path,
        default=None,
        help="skills directory to check (defaults to <tools_root>/skills)",
    )
    args = parser.parse_args(argv)
    count, problems = check_skills(args.skills_dir)
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print(f"{count} skill files checked")
    return 1 if problems else 0


if __name__ == "__main__":
    raise SystemExit(main())
