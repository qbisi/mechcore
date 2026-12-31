#!/usr/bin/env python3
"""Check what a machine can check about the documents and ModPack v2 packs.

Relative links resolve, section anchors exist, readmes are spelled README.md,
no document repeats a paragraph unintentionally, no redundant version pins appear,
ModPack v2 manifest and zero-ID rules/ contract, and no tracked file carries
stray 5-part version pins. When the optional commercial alignment directory
(`packs/mechabellum/`) is present, this script also validates Mechabellum pack
v2 structure and alignment to GAME_VERSION; when absent (such as in a clean
reference-pack-only core export), the commercial check auto-skips cleanly.

Run from the repository root: python3 scripts/check/check-docs.py
"""

import argparse
import json
import math
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

SLUG_RE = re.compile(r"^[a-z][a-z0-9_]{0,63}$")
RESERVED_SLUGS = frozenset({"true", "false", "null"})

MODE_FILES = (
    "mode.yaml",
    "economy.yaml",
    "opening.yaml",
    "reinforcements.yaml",
)

COMPAT_V2_FILES = ("native_ids.yaml", "aliases.yaml")


def _is_valid_slug(name: str) -> bool:
    return bool(SLUG_RE.fullmatch(name)) and name not in RESERVED_SLUGS

SKIP_WALK_DIRS = {"target", ".git", ".venv", "work", "node_modules"}

# Optional commercial alignment roots that may be absent in a stripped
# reference-pack-only core export. When one of these roots is present in the
# repository, links pointing into it are validated strictly; when absent, links
# targeting that omitted subtree are skipped cleanly.
OPTIONAL_COMMERCIAL_ROOTS = (
    Path("packs") / "mechabellum",
    Path("tests"),
    Path("GAME_VERSION"),
)

LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
FENCE = re.compile(r"^\s*```")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*$")


def tracked_markdown(root=REPO):
    if (root / ".git").exists():
        out = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "*.md"],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
        )
        return sorted({Path(line) for line in out.stdout.split() if line and (root / line).exists()})
    return sorted(
        path.relative_to(root)
        for path in root.rglob("*.md")
        if not any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts)
    )


def outside_fences(text):
    """Yield (line number, line) for lines that are not inside a code fence."""
    fenced = False
    for number, line in enumerate(text.split("\n"), 1):
        if FENCE.match(line):
            fenced = not fenced
            continue
        if not fenced:
            yield number, line


def slug(title):
    """GitHub's heading anchor: lowercased, punctuation dropped, spaces hyphened."""
    text = title.replace("`", "")
    text = re.sub(r"[^\w\s-]", "", text, flags=re.UNICODE)
    return re.sub(r"\s+", "-", text.strip()).lower()


def headings(path, root=REPO):
    text = (root / path).read_text(encoding="utf-8")
    return [(len(m.group(1)), m.group(2)) for _, line in outside_fences(text)
            for m in [HEADING.match(line)] if m]


def check_links(paths, fail, root=REPO):
    anchors = {str(p): {slug(t) for _, t in headings(p, root)} for p in paths}
    for path in paths:
        text = (root / path).read_text(encoding="utf-8")
        for number, line in outside_fences(text):
            for match in LINK.finditer(line):
                target = match.group(1).strip()
                if target.startswith(("http://", "https://", "mailto:")):
                    continue
                file_part, _, anchor = target.partition("#")
                where = f"{path}:{number}"
                if not file_part:
                    if anchor and anchor not in anchors[str(path)]:
                        fail(f"{where}: no heading for anchor #{anchor}")
                    continue
                resolved = ((root / path).parent / file_part).resolve()
                try:
                    rel_target = resolved.relative_to(root.resolve())
                except ValueError:
                    fail(f"{where}: link escapes repository root: {target}")
                    continue
                if not resolved.exists():
                    if any(
                        (rel_target == opt or opt in rel_target.parents)
                        and not (root / opt).exists()
                        for opt in OPTIONAL_COMMERCIAL_ROOTS
                    ):
                        continue
                    fail(f"{where}: broken link {target}")
                    continue
                key = str(rel_target)
                if anchor and key in anchors and anchor not in anchors[key]:
                    fail(f"{where}: {file_part} has no heading for #{anchor}")


def check_readme_naming(fail, root=REPO):
    for path in root.rglob("readme*.md"):
        if any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts):
            continue
        fail(f"{path.relative_to(root)}: readmes are spelled README.md")


def check_repeated_paragraphs(paths, fail, root=REPO):
    """Refuse a document that says the same paragraph twice."""
    for path in paths:
        text = (root / path).read_text(encoding="utf-8")
        seen = set()
        fenced = False
        paragraph = []
        blocks = []
        for line in text.splitlines() + [""]:
            if line.startswith("```"):
                fenced = not fenced
                paragraph = []
                continue
            if fenced:
                continue
            if line.strip():
                paragraph.append(line.strip())
            elif paragraph:
                blocks.append(" ".join(paragraph))
                paragraph = []
        for block in blocks:
            if len(block) < 80 or block.startswith("|"):
                continue
            if block in seen:
                fail(f"{path}: a paragraph appears twice: {block[:60]}...")
                break
            seen.add(block)


# The game version is written once, in GAME_VERSION; everything else reads it.
# A five-part version string, or a build named by number, anywhere else is a
# second pin that nothing keeps in step.
VERSION_PIN = re.compile(r"\b[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\b|\b[Bb]uild[- ][0-9]{3,}\b")
VERSION_WRITERS = {"GAME_VERSION", "packs/mechabellum/pack.yaml"}


def check_version_pins(fail, root=REPO):
    if (root / ".git").exists():
        listed = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            cwd=root,
            check=True,
            capture_output=True,
        ).stdout.decode().split("\0")
        names = [name for name in listed if name]
    else:
        names = [
            str(path.relative_to(root))
            for path in sorted(root.rglob("*"))
            if path.is_file()
            and not any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts)
        ]
    for name in names:
        if name in VERSION_WRITERS:
            continue
        try:
            text = (root / name).read_text(encoding="utf-8")
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
        for number, line in enumerate(text.splitlines(), 1):
            match = VERSION_PIN.search(line)
            if match and not match.group(0).startswith("0.0.0.0."):
                fail(f"{name}:{number}: names a game version ({match.group(0)}); GAME_VERSION is the only place")


_YAML_INT_RE = re.compile(r"^-?(?:0|[1-9][0-9]*)$")
_YAML_FLOAT_RE = re.compile(
    r"^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+(?:[eE][+-]?[0-9]+)?|[eE][+-]?[0-9]+)$"
)
_YAML_NON_FINITE_RE = re.compile(r"^[+-]?(?:\.(?:nan|inf)|nan|inf)$", re.IGNORECASE)
_BLOCK_SCALAR_RE = re.compile(r"^([|>])([+-]?)([1-9]?)$")


def _strip_yaml_comment(text: str) -> str:
    in_single = False
    in_double = False
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if in_single:
            if ch == "'":
                if i + 1 < n and text[i + 1] == "'":
                    i += 2
                    continue
                in_single = False
        elif in_double:
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                in_double = False
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch == "#" and (i == 0 or text[i - 1] in " \t"):
                return text[:i].rstrip()
        i += 1
    return text.rstrip()


def _decode_double_quoted(text: str) -> str:
    try:
        val, end = json.JSONDecoder().raw_decode(text)
    except json.JSONDecodeError as exc:
        raise ValueError(f"invalid double-quoted string: {exc}") from exc
    if not isinstance(val, str) or end != len(text):
        raise ValueError(f"unexpected trailing characters in double-quoted string: {text!r}")
    return val


def _decode_single_quoted(text: str) -> str:
    if len(text) < 2 or not (text.startswith("'") and text.endswith("'")):
        raise ValueError(f"unterminated single-quoted string: {text!r}")
    inner = text[1:-1]
    out: list[str] = []
    i = 0
    n = len(inner)
    while i < n:
        if inner[i] == "'":
            if i + 1 < n and inner[i + 1] == "'":
                out.append("'")
                i += 2
                continue
            raise ValueError(f"unescaped single quote in scalar: {text!r}")
        out.append(inner[i])
        i += 1
    return "".join(out)


def _parse_yaml_scalar(text: str, *, as_key: bool = False):
    s = text.strip()
    if not s:
        raise ValueError("implicit empty scalar is forbidden")
    if s[0] == '"':
        return _decode_double_quoted(s)
    if s[0] == "'":
        return _decode_single_quoted(s)
    if s[0] in "&*!":
        raise ValueError(f"anchors, aliases, and tags are forbidden: {s!r}")
    if as_key:
        if s == "<<":
            raise ValueError("merge key '<<' is forbidden")
        return s
    if s == "null":
        return None
    if s == "true":
        return True
    if s == "false":
        return False
    if _YAML_INT_RE.fullmatch(s):
        return int(s)
    if _YAML_FLOAT_RE.fullmatch(s):
        val = float(s)
        if not math.isfinite(val):
            raise ValueError(f"numeric overflow/non-finite float: {s!r}")
        return val
    if _YAML_NON_FINITE_RE.fullmatch(s):
        raise ValueError(f"non-finite numeric spelling is forbidden: {s!r}")
    return s


def _find_mapping_colon(text: str) -> int | None:
    n = len(text)
    if n == 0 or text[0] in "[{":
        return None
    if text[0] == '"':
        i = 1
        while i < n:
            if text[i] == "\\":
                i += 2
                continue
            if text[i] == '"':
                j = i + 1
                while j < n and text[j] in " \t":
                    j += 1
                if j < n and text[j] == ":" and (j + 1 == n or text[j + 1] in " \t"):
                    return j
                return None
            i += 1
        return None
    if text[0] == "'":
        i = 1
        while i < n:
            if text[i] == "'":
                if i + 1 < n and text[i + 1] == "'":
                    i += 2
                    continue
                j = i + 1
                while j < n and text[j] in " \t":
                    j += 1
                if j < n and text[j] == ":" and (j + 1 == n or text[j + 1] in " \t"):
                    return j
                return None
            i += 1
        return None
    for i, ch in enumerate(text):
        if ch == ":" and (i + 1 == n or text[i + 1] in " \t"):
            return i
    return None


class _FlowParser:
    def __init__(self, text: str) -> None:
        self.text = text
        self.n = len(text)
        self.pos = 0

    def skip_ws(self) -> None:
        while self.pos < self.n and self.text[self.pos] in " \t\r\n":
            self.pos += 1

    def parse(self):
        self.skip_ws()
        val = self.parse_value()
        self.skip_ws()
        if self.pos != self.n:
            raise ValueError(f"unexpected trailing flow token at {self.text[self.pos:]!r}")
        return val

    def parse_value(self):
        self.skip_ws()
        if self.pos >= self.n:
            raise ValueError("unexpected end of flow collection")
        ch = self.text[self.pos]
        if ch == "[":
            return self.parse_seq()
        if ch == "{":
            return self.parse_map()
        if ch == '"':
            return self.parse_double()
        if ch == "'":
            return self.parse_single()
        start = self.pos
        while self.pos < self.n and self.text[self.pos] not in ",]}":
            self.pos += 1
        raw = self.text[start:self.pos].strip()
        if not raw:
            raise ValueError("implicit empty value in flow collection")
        return _parse_yaml_scalar(raw, as_key=False)

    def parse_double(self) -> str:
        try:
            val, end = json.JSONDecoder().raw_decode(self.text, self.pos)
        except json.JSONDecodeError as exc:
            raise ValueError(f"invalid double-quoted flow string: {exc}") from exc
        if not isinstance(val, str):
            raise ValueError("expected string")
        self.pos = end
        return val

    def parse_single(self) -> str:
        start = self.pos
        self.pos += 1
        while self.pos < self.n:
            if self.text[self.pos] == "'":
                if self.pos + 1 < self.n and self.text[self.pos + 1] == "'":
                    self.pos += 2
                    continue
                self.pos += 1
                return _decode_single_quoted(self.text[start:self.pos])
            self.pos += 1
        raise ValueError("unterminated single-quoted string in flow collection")

    def parse_seq(self) -> list:
        self.pos += 1  # '['
        items = []
        while True:
            self.skip_ws()
            if self.pos >= self.n:
                raise ValueError("unterminated flow sequence '['")
            if self.text[self.pos] == "]":
                self.pos += 1
                return items
            items.append(self.parse_value())
            self.skip_ws()
            if self.pos < self.n and self.text[self.pos] == ",":
                self.pos += 1
                continue
            if self.pos < self.n and self.text[self.pos] == "]":
                self.pos += 1
                return items
            raise ValueError(f"expected ',' or ']' in flow sequence near {self.text[self.pos:self.pos+16]!r}")

    def parse_map(self) -> dict:
        self.pos += 1  # '{'
        out = {}
        while True:
            self.skip_ws()
            if self.pos >= self.n:
                raise ValueError("unterminated flow mapping '{'")
            if self.text[self.pos] == "}":
                self.pos += 1
                return out
            ch = self.text[self.pos]
            if ch == '"':
                key = self.parse_double()
            elif ch == "'":
                key = self.parse_single()
            else:
                if ch in "[{":
                    raise ValueError("container keys are forbidden")
                start = self.pos
                while self.pos < self.n:
                    c = self.text[self.pos]
                    if c == ":" and (
                        self.pos + 1 == self.n or self.text[self.pos + 1] in " \t\r\n,}]"
                    ):
                        break
                    if c in ",}]":
                        raise ValueError("missing ':' in flow mapping")
                    self.pos += 1
                key = _parse_yaml_scalar(self.text[start:self.pos], as_key=True)
            self.skip_ws()
            if self.pos >= self.n or self.text[self.pos] != ":":
                raise ValueError(f"expected ':' after flow mapping key {key!r}")
            self.pos += 1
            self.skip_ws()
            if self.pos >= self.n or self.text[self.pos] in ",}":
                raise ValueError(f"implicit empty value for key {key!r}")
            val = self.parse_value()
            if key in out:
                raise ValueError(f"duplicate mapping key {key!r}")
            out[key] = val
            self.skip_ws()
            if self.pos < self.n and self.text[self.pos] == ",":
                self.pos += 1
                continue
            if self.pos < self.n and self.text[self.pos] == "}":
                self.pos += 1
                return out
            raise ValueError(f"expected ',' or '}}' in flow mapping near {self.text[self.pos:self.pos+16]!r}")


class _RestrictedYamlParser:
    """Pure-stdlib restricted YAML 1.2 parser for ModPack v2 source files."""

    def __init__(self, text: str) -> None:
        if text.startswith("\ufeff"):
            raise ValueError("UTF-8 BOM is forbidden")
        self.raw_lines = text.splitlines()
        self.n = len(self.raw_lines)
        self.idx = 0

    def _next_content(self) -> tuple[int, str] | None:
        while self.idx < self.n:
            raw = self.raw_lines[self.idx]
            stripped = raw.lstrip(" ")
            if "\t" in raw[: len(raw) - len(stripped)]:
                raise ValueError(f"line {self.idx + 1}: tabs are forbidden in indentation")
            content = _strip_yaml_comment(stripped)
            if not content:
                self.idx += 1
                continue
            return len(raw) - len(stripped), content
        return None

    def parse(self):
        first = self._next_content()
        if first is None:
            raise ValueError("empty YAML document")
        indent, content = first
        if content == "---":
            self.idx += 1
            first = self._next_content()
            if first is None:
                raise ValueError("empty YAML document")
            indent, content = first
        val = self._parse_block(indent)
        rem = self._next_content()
        if rem is not None:
            if rem[1] == "...":
                self.idx += 1
                rem = self._next_content()
            if rem is not None:
                raise ValueError(f"line {self.idx + 1}: unexpected trailing content or second document")
        return val

    def _parse_block(self, min_indent: int):
        nxt = self._next_content()
        if nxt is None or nxt[0] < min_indent:
            raise ValueError(f"line {self.idx + 1}: expected indented value")
        indent, content = nxt
        if content in ("---", "..."):
            raise ValueError(f"line {self.idx + 1}: unexpected document marker {content!r}")
        if content == "-" or content.startswith("- "):
            return self._parse_seq(indent)
        if content[0] in "[{":
            return self._parse_flow_from(content)
        if _find_mapping_colon(content) is not None:
            return self._parse_map(indent)
        self.idx += 1
        return _parse_yaml_scalar(content, as_key=False)

    def _parse_flow_from(self, first_fragment: str):
        fragments = [first_fragment]
        self.idx += 1
        depth = 0
        in_single = False
        in_double = False
        frag_idx = 0
        while True:
            part = fragments[frag_idx]
            i = 0
            plen = len(part)
            while i < plen:
                ch = part[i]
                if in_single:
                    if ch == "'":
                        if i + 1 < plen and part[i + 1] == "'":
                            i += 2
                            continue
                        in_single = False
                elif in_double:
                    if ch == "\\":
                        i += 2
                        continue
                    if ch == '"':
                        in_double = False
                else:
                    if ch == "'":
                        in_single = True
                    elif ch == '"':
                        in_double = True
                    elif ch in "[{":
                        depth += 1
                    elif ch in "]}":
                        depth -= 1
                i += 1
            if depth <= 0 and not in_single and not in_double:
                break
            nxt = self._next_content()
            if nxt is None:
                raise ValueError("unterminated multiline flow collection")
            fragments.append(nxt[1])
            self.idx += 1
            frag_idx += 1
        return _FlowParser(" ".join(fragments)).parse()

    def _parse_block_scalar(self, header: str, parent_indent: int) -> str:
        m = _BLOCK_SCALAR_RE.fullmatch(header)
        if not m:
            raise ValueError(f"line {self.idx}: invalid block scalar header {header!r}")
        style, chomp, explicit_indent = m.groups()
        body_indent = parent_indent + int(explicit_indent) if explicit_indent else None
        collected: list[str] = []
        while self.idx < self.n:
            raw = self.raw_lines[self.idx]
            if not raw.strip():
                collected.append("")
                self.idx += 1
                continue
            lead = len(raw) - len(raw.lstrip(" "))
            if body_indent is None:
                if lead <= parent_indent:
                    break
                body_indent = lead
            if lead < body_indent:
                break
            collected.append(raw[body_indent:])
            self.idx += 1
        trailing_blanks = 0
        while collected and collected[-1] == "":
            collected.pop()
            trailing_blanks += 1
        if not collected:
            return "\n" * trailing_blanks if chomp == "+" else ""
        if style == "|":
            body = "\n".join(collected)
        else:
            parts: list[str] = []
            for idx_line, line in enumerate(collected):
                if idx_line > 0:
                    prev = collected[idx_line - 1]
                    if line == "" or prev == "" or line.startswith(" ") or prev.startswith(" "):
                        parts.append("\n")
                    else:
                        parts.append(" ")
                parts.append(line)
            body = "".join(parts)
        if chomp == "-":
            return body
        if chomp == "+":
            return body + "\n" * (1 + trailing_blanks)
        return body + "\n"

    def _parse_map(self, indent: int, first_line: str | None = None) -> dict:
        out = {}
        pending = first_line
        while True:
            if pending is not None:
                content = pending
                pending = None
            else:
                nxt = self._next_content()
                if nxt is None or nxt[0] < indent:
                    break
                if nxt[0] > indent:
                    raise ValueError(f"line {self.idx + 1}: unexpected indentation in mapping")
                content = nxt[1]
                if content in ("---", "...") or content == "-" or content.startswith("- "):
                    break
            colon = _find_mapping_colon(content)
            if colon is None:
                raise ValueError(f"line {self.idx + 1}: expected mapping entry near {content!r}")
            key = _parse_yaml_scalar(content[:colon], as_key=True)
            rest = content[colon + 1 :].strip()
            if rest:
                if rest[0] in "[{":
                    val = self._parse_flow_from(rest)
                elif rest[0] in "|>" and _BLOCK_SCALAR_RE.fullmatch(rest):
                    self.idx += 1
                    val = self._parse_block_scalar(rest, indent)
                else:
                    self.idx += 1
                    val = _parse_yaml_scalar(rest, as_key=False)
            else:
                self.idx += 1
                nxt = self._next_content()
                if nxt is None:
                    raise ValueError(f"line {self.idx}: implicit empty value for key {key!r}")
                child_indent, child_content = nxt
                if child_indent > indent:
                    val = self._parse_block(child_indent)
                elif child_indent == indent and (
                    child_content == "-" or child_content.startswith("- ")
                ):
                    val = self._parse_seq(indent)
                else:
                    raise ValueError(f"line {self.idx}: implicit empty value for key {key!r}")
            if key in out:
                raise ValueError(f"duplicate mapping key {key!r}")
            out[key] = val
        return out

    def _parse_seq(self, indent: int) -> list:
        items = []
        while True:
            nxt = self._next_content()
            if nxt is None or nxt[0] < indent:
                break
            if nxt[0] > indent:
                raise ValueError(f"line {self.idx + 1}: unexpected indentation in sequence")
            raw = self.raw_lines[self.idx]
            content = nxt[1]
            if not (content == "-" or content.startswith("- ")):
                break
            after_dash = content[1:]
            if not after_dash.strip():
                self.idx += 1
                child = self._next_content()
                if child is None or child[0] <= indent:
                    raise ValueError(f"line {self.idx}: implicit empty sequence item is forbidden")
                items.append(self._parse_block(child[0]))
                continue
            spaces_after_dash = len(after_dash) - len(after_dash.lstrip(" "))
            item_indent = indent + 1 + spaces_after_dash
            item_content = after_dash.lstrip(" ")
            if item_content[0] in "[{":
                items.append(self._parse_flow_from(item_content))
            elif item_content[0] in "|>" and _BLOCK_SCALAR_RE.fullmatch(item_content):
                self.idx += 1
                items.append(self._parse_block_scalar(item_content, indent))
            elif _find_mapping_colon(item_content) is not None:
                items.append(self._parse_map(item_indent, first_line=item_content))
            elif item_content == "-" or item_content.startswith("- "):
                # Inline nested sequence: rewrite virtual line into raw_lines copy not needed;
                # restricted packs only use block style, reject or handle simply.
                raise ValueError(f"line {self.idx + 1}: inline nested sequence '- -' unsupported")
            else:
                self.idx += 1
                items.append(_parse_yaml_scalar(item_content, as_key=False))
        return items


def _load_yaml_object(path: Path, label: str, fail):
    if not path.is_file():
        fail(f"{label}: missing required file")
        return None
    try:
        data = _RestrictedYamlParser(path.read_text(encoding="utf-8")).parse()
    except ValueError as exc:
        fail(f"{label}: invalid restricted YAML ({exc})")
        return None
    if not isinstance(data, dict):
        fail(f"{label}: expected YAML mapping object")
        return None
    return data


def _list_yaml_dir(dir_path: Path, rel_prefix: str, fail, *, allow_subdirs=()):
    if not dir_path.is_dir():
        return []
    files = []
    for entry in sorted(dir_path.iterdir()):
        if entry.is_dir():
            if entry.name in allow_subdirs:
                continue
            fail(f"{rel_prefix}/{entry.name}: unexpected subdirectory")
            continue
        if not entry.is_file() or entry.suffix != ".yaml":
            fail(f"{rel_prefix}/{entry.name}: expected lowercase .yaml source file")
            continue
        files.append(entry)
    return files


def _check_rules_purity(data, label: str, fail) -> None:
    forbidden_keys = {"localization", "unit_id", "building_type_id", "mech_type", "source_id"}

    def walk(obj, path_str: str):
        if isinstance(obj, dict):
            for key, value in obj.items():
                if key in forbidden_keys:
                    fail(f"{label}:{path_str}.{key}: forbidden v1/i18n/numeric-ID field in rules/")
                if key == "name":
                    fail(f"{label}:{path_str}.name: display name belongs in assets/i18n/, not rules/")
                walk(value, f"{path_str}.{key}")
        elif isinstance(obj, list):
            for item in obj:
                walk(item, f"{path_str}[]")

    walk(data, "")


def _check_assets(pack_dir: Path, pack_rel: str, manifest: dict, fail) -> None:
    assets_manifest_rel = manifest.get("assets_manifest")
    if assets_manifest_rel is None:
        return
    if not isinstance(assets_manifest_rel, str) or not assets_manifest_rel.strip():
        fail(f"{pack_rel}/pack.yaml: assets_manifest must be a non-empty relative path string")
        return
    if not assets_manifest_rel.endswith(".yaml"):
        fail(f"{pack_rel}/pack.yaml: assets_manifest must use lowercase .yaml suffix")
        return
    assets_manifest_path = pack_dir / assets_manifest_rel
    assets_manifest = _load_yaml_object(
        assets_manifest_path, f"{pack_rel}/{assets_manifest_rel}", fail
    )
    if assets_manifest is None:
        return
    if assets_manifest.get("schema_version") != 1:
        fail(
            f"{pack_rel}/{assets_manifest_rel}: schema_version is "
            f"{assets_manifest.get('schema_version')!r}, expected 1"
        )
    i18n_map = assets_manifest.get("i18n")
    if i18n_map is not None:
        if not isinstance(i18n_map, dict):
            fail(f"{pack_rel}/{assets_manifest_rel}: i18n must be a YAML mapping")
        else:
            manifest_dir = assets_manifest_path.parent
            for locale, rel_path in i18n_map.items():
                if not isinstance(rel_path, str) or not rel_path.strip():
                    fail(f"{pack_rel}/{assets_manifest_rel}: i18n.{locale} must be a relative path")
                    continue
                if not rel_path.endswith(".yaml"):
                    fail(
                        f"{pack_rel}/{assets_manifest_rel}: i18n.{locale} must use lowercase .yaml suffix"
                    )
                    continue
                locale_path = manifest_dir / rel_path
                _load_yaml_object(
                    locale_path, f"{pack_rel}/assets/{rel_path}", fail
                )


def _check_modpack_v2(
    pack_dir: Path,
    pack_rel: str,
    expected_id: str,
    fail,
    *,
    require_compat: bool,
    forbid_compat: bool,
):
    """Validate a ModPack v2 base pack directory (`pack.yaml`, `rules/`, `compat/`, `assets/`)."""
    if (pack_dir / "pack.json").exists():
        fail(f"{pack_rel}/pack.json: obsolete manifest; migrate to pack.yaml")
    manifest = _load_yaml_object(pack_dir / "pack.yaml", f"{pack_rel}/pack.yaml", fail)
    if manifest is None:
        return None

    if manifest.get("schema_version") != 2:
        fail(f"{pack_rel}/pack.yaml: schema_version is {manifest.get('schema_version')!r}, expected 2")
    if manifest.get("kind", "pack") != "pack":
        fail(f"{pack_rel}/pack.yaml: kind is {manifest.get('kind')!r}, expected 'pack'")
    if manifest.get("id") != expected_id:
        fail(f"{pack_rel}/pack.yaml: id is {manifest.get('id')!r}, expected {expected_id!r}")
    version = manifest.get("version")
    if not isinstance(version, str) or not version.strip():
        fail(f"{pack_rel}/pack.yaml: missing or empty version")

    for legacy in ("data", "behaviors"):
        if (pack_dir / legacy).exists():
            fail(f"{pack_rel}/{legacy}: obsolete ModPack v1 directory must not exist in v2 pack")

    caps = manifest.get("capabilities", ["builtin_v2"])
    if not isinstance(caps, list) or "builtin_v2" not in caps:
        fail(f"{pack_rel}/pack.yaml: capabilities must include 'builtin_v2'")
    elif any(cap != "builtin_v2" for cap in caps):
        fail(f"{pack_rel}/pack.yaml: unsupported capabilities {caps!r}; only 'builtin_v2' is allowed")

    rules_rel = manifest.get("rules_dir", "rules")
    rules_dir = pack_dir / rules_rel
    if not rules_dir.is_dir():
        fail(f"{pack_rel}/{rules_rel}: missing required rules directory")
        return manifest

    # 1. rules/world.yaml
    if (rules_dir / "world.json").exists():
        fail(f"{pack_rel}/{rules_rel}/world.json: obsolete; migrate to world.yaml")
    world = _load_yaml_object(rules_dir / "world.yaml", f"{pack_rel}/{rules_rel}/world.yaml", fail)
    if world is not None:
        _check_rules_purity(world, f"{pack_rel}/{rules_rel}/world.yaml", fail)
        for req in (
            "tick_rate",
            "max_fight_ticks",
            "default_research_limit",
            "super_deployment",
            "core_score_rates",
            "ground_fire",
            "experience",
        ):
            if req not in world:
                fail(f"{pack_rel}/{rules_rel}/world.yaml: missing required field {req!r}")
        for retired in ("tower_slots", "territories", "towers", "tower_levels", "tower_destroyed_buff"):
            if retired in world:
                fail(f"{pack_rel}/{rules_rel}/world.yaml: retired field {retired!r} must not exist")
        if "build" in world or "schema_version" in world:
            fail(f"{pack_rel}/{rules_rel}/world.yaml: must not duplicate pack manifest build/schema_version")

    # 2. rules/entities/units/*.yaml
    units_dir = rules_dir / "entities" / "units"
    unit_files = _list_yaml_dir(units_dir, f"{pack_rel}/{rules_rel}/entities/units", fail)
    if not unit_files:
        fail(f"{pack_rel}/{rules_rel}/entities/units/: missing unit definition files")
    for uf in unit_files:
        if not _is_valid_slug(uf.stem):
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: invalid unit slug")
        u_obj = _load_yaml_object(uf, f"{pack_rel}/{rules_rel}/entities/units/{uf.name}", fail)
        if u_obj is None:
            continue
        _check_rules_purity(u_obj, f"{pack_rel}/{rules_rel}/entities/units/{uf.name}", fail)
        main_weapon = u_obj.get("main_weapon")
        slots = u_obj.get("skill_slots")
        has_main = isinstance(main_weapon, dict)
        has_slot_main = isinstance(slots, dict) and isinstance(slots.get("main"), dict)
        if not has_main and not has_slot_main:
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: missing main_weapon or skill_slots.main")
        if has_main and has_slot_main:
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: duplicate main weapon in main_weapon and skill_slots")
        weapon_entries = []
        if has_main:
            weapon_entries.append(("main", main_weapon))
        if isinstance(slots, dict):
            for sid, slot in slots.items():
                if isinstance(slot, dict):
                    weapon_entries.append((sid, slot))
        techs = u_obj.get("technologies")
        if isinstance(techs, dict):
            for tid, tech in techs.items():
                if isinstance(tech, dict) and isinstance(tech.get("weapon"), dict):
                    weapon_entries.append((tid, tech["weapon"]))
        for sid, slot in weapon_entries:
            for legacy_k in ("topology", "cadence", "impact", "effects", "initial_state", "overrides", "skill"):
                if legacy_k in slot:
                    fail(
                        f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: "
                        f"slot {sid!r} uses retired legacy field {legacy_k!r}"
                    )
            if slot.get("scheduling") == "join_group":
                for forbidden in ("targets", "timing", "delivery", "damage", "on_hit", "on_cast"):
                    if forbidden in slot:
                        fail(
                            f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: "
                            f"join_group slot {sid!r} must omit {forbidden!r}"
                        )
        if "behaviors" in u_obj:
            fail(f"{pack_rel}/{rules_rel}/entities/units/{uf.name}: legacy unit behaviors[] must not exist")

    if (rules_dir / "modes").exists():
        fail(f"{pack_rel}/{rules_rel}/modes: modes/ belongs at the pack root")
    for base in ("equipments", "specialists", "powers", "facilities"):
        for ext in (".json", ".yaml"):
            retired = f"{base}{ext}"
            if (rules_dir / "tactics" / retired).exists():
                fail(f"{pack_rel}/{rules_rel}/tactics/{retired}: obsolete; migrate under rules/entities/")

    # 3. rules/entities/structures/*.yaml (+ optional templates/*.yaml)
    structures_dir = rules_dir / "entities" / "structures"
    struct_templates: dict[str, dict] = {}
    struct_tpl_dir = structures_dir / "templates"
    if struct_tpl_dir.is_dir():
        for tf in _list_yaml_dir(
            struct_tpl_dir, f"{pack_rel}/{rules_rel}/entities/structures/templates", fail
        ):
            rel = f"{pack_rel}/{rules_rel}/entities/structures/templates/{tf.name}"
            if not _is_valid_slug(tf.stem):
                fail(f"{rel}: invalid structure template slug")
            t_obj = _load_yaml_object(tf, rel, fail)
            if t_obj is not None:
                _check_rules_purity(t_obj, rel, fail)
                if "template" in t_obj:
                    fail(f"{rel}: structure template must not reference another template")
                struct_templates[tf.stem] = t_obj
    struct_files = _list_yaml_dir(
        structures_dir,
        f"{pack_rel}/{rules_rel}/entities/structures",
        fail,
        allow_subdirs=("templates",),
    )
    struct_by_slug = {}
    for sf in struct_files:
        if not _is_valid_slug(sf.stem):
            fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: invalid structure slug")
        s_obj = _load_yaml_object(sf, f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}", fail)
        if s_obj is not None:
            _check_rules_purity(s_obj, f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}", fail)
            tpl_name = s_obj.get("template")
            if tpl_name is not None:
                if not isinstance(tpl_name, str) or tpl_name not in struct_templates:
                    fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: unknown structure template {tpl_name!r}")
                else:
                    merged = dict(struct_templates[tpl_name])
                    merged.update({k: v for k, v in s_obj.items() if k != "template"})
                    s_obj = merged
            if s_obj.get("kind") == "tower":
                levels = s_obj.get("levels")
                if not isinstance(levels, list) or not levels:
                    fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: tower missing non-empty levels")
                if not isinstance(s_obj.get("destroyed_buff"), dict):
                    fail(f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: tower missing destroyed_buff")
                for act_slug, act in (s_obj.get("actions") or {}).items():
                    if isinstance(act, dict):
                        for retired in ("fight_visible", "mass_recruit"):
                            if retired in act:
                                fail(
                                    f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: "
                                    f"action {act_slug!r} uses retired field {retired!r}"
                                )
                for upg_slug, upg in (s_obj.get("upgrades") or {}).items():
                    if isinstance(upg, dict) and "grants_tactic" in upg:
                        fail(
                            f"{pack_rel}/{rules_rel}/entities/structures/{sf.name}: "
                            f"upgrade {upg_slug!r} uses retired field 'grants_tactic'"
                        )
            struct_by_slug[sf.stem] = s_obj

    # 4. rules/entities/contraptions/*.yaml (optional dir, validate if present)
    contraptions_dir = rules_dir / "entities" / "contraptions"
    if contraptions_dir.is_dir():
        for cf in _list_yaml_dir(
            contraptions_dir, f"{pack_rel}/{rules_rel}/entities/contraptions", fail
        ):
            if not _is_valid_slug(cf.stem):
                fail(f"{pack_rel}/{rules_rel}/entities/contraptions/{cf.name}: invalid contraption slug")
            c_obj = _load_yaml_object(cf, f"{pack_rel}/{rules_rel}/entities/contraptions/{cf.name}", fail)
            if c_obj is not None:
                _check_rules_purity(c_obj, f"{pack_rel}/{rules_rel}/entities/contraptions/{cf.name}", fail)

    for group in ("equipments", "specialists", "tactics"):
        group_dir = rules_dir / "entities" / group
        for path in _list_yaml_dir(group_dir, f"{pack_rel}/{rules_rel}/entities/{group}", fail):
            rel = f"{pack_rel}/{rules_rel}/entities/{group}/{path.name}"
            if not _is_valid_slug(path.stem):
                fail(f"{rel}: invalid entity slug")
            item = _load_yaml_object(path, rel, fail)
            if item is not None:
                _check_rules_purity(item, rel, fail)

    # 6. rules/maps/*.yaml (+ optional templates/*.yaml)
    maps_dir = rules_dir / "maps"
    map_templates: dict[str, dict] = {}
    map_tpl_dir = maps_dir / "templates"
    if map_tpl_dir.is_dir():
        for tf in _list_yaml_dir(map_tpl_dir, f"{pack_rel}/{rules_rel}/maps/templates", fail):
            rel = f"{pack_rel}/{rules_rel}/maps/templates/{tf.name}"
            if not _is_valid_slug(tf.stem):
                fail(f"{rel}: invalid map template slug")
            t_obj = _load_yaml_object(tf, rel, fail)
            if t_obj is not None:
                _check_rules_purity(t_obj, rel, fail)
                if "template" in t_obj:
                    fail(f"{rel}: map template must not reference another template")
                map_templates[tf.stem] = t_obj
    map_files = _list_yaml_dir(
        maps_dir, f"{pack_rel}/{rules_rel}/maps", fail, allow_subdirs=("templates",)
    )
    if not map_files:
        fail(f"{pack_rel}/{rules_rel}/maps/: missing map files")
    for mf in map_files:
        if not _is_valid_slug(mf.stem):
            fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: invalid map slug")
        m_obj = _load_yaml_object(mf, f"{pack_rel}/{rules_rel}/maps/{mf.name}", fail)
        if m_obj is None:
            continue
        _check_rules_purity(m_obj, f"{pack_rel}/{rules_rel}/maps/{mf.name}", fail)
        tpl_name = m_obj.get("template")
        if tpl_name is not None:
            if not isinstance(tpl_name, str) or tpl_name not in map_templates:
                fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: unknown map template {tpl_name!r}")
                continue
            merged = dict(map_templates[tpl_name])
            merged.update({k: v for k, v in m_obj.items() if k != "template"})
            m_obj = merged
        regions = m_obj.get("regions")
        slots = m_obj.get("slots")
        structures = m_obj.get("structures")
        if not isinstance(regions, dict) or not regions:
            fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: missing non-empty regions")
        if not isinstance(slots, dict) or not slots:
            fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: missing non-empty slots")
        if isinstance(structures, dict):
            for sid, placed in structures.items():
                stype = placed.get("type") if isinstance(placed, dict) else None
                if stype not in struct_by_slug or struct_by_slug[stype].get("kind") != "tower":
                    fail(
                        f"{pack_rel}/{rules_rel}/maps/{mf.name}: structure {sid!r} "
                        f"type {stype!r} missing or not kind='tower'"
                    )
        for idx, crystal in enumerate(m_obj.get("crystals", [])):
            if not isinstance(crystal.get("x"), int) or not isinstance(crystal.get("y"), int):
                fail(f"{pack_rel}/{rules_rel}/maps/{mf.name}: crystals[{idx}] x/y must be integer meters")

    # 7. modes/<mode>/{mode,economy,opening,reinforcements}.yaml
    modes_dir = pack_dir / "modes"
    if modes_dir.is_dir():
        for entry in sorted(modes_dir.iterdir()):
            if entry.is_file():
                if entry.suffix != ".yaml":
                    fail(f"{pack_rel}/modes/{entry.name}: expected lowercase .yaml source file")
                continue
            if not entry.is_dir():
                continue
            mode_sub = entry
            if not _is_valid_slug(mode_sub.name):
                fail(f"{pack_rel}/modes/{mode_sub.name}: invalid mode slug")
            for sub_entry in sorted(mode_sub.iterdir()):
                if not sub_entry.is_file() or sub_entry.suffix != ".yaml":
                    fail(
                        f"{pack_rel}/modes/{mode_sub.name}/{sub_entry.name}: "
                        "expected lowercase .yaml source file"
                    )
            for name in MODE_FILES:
                m_obj = _load_yaml_object(
                    mode_sub / name,
                    f"{pack_rel}/modes/{mode_sub.name}/{name}",
                    fail,
                )
                if m_obj is not None:
                    _check_rules_purity(
                        m_obj,
                        f"{pack_rel}/modes/{mode_sub.name}/{name}",
                        fail,
                    )
                    if name == "mode.yaml" and m_obj.get("driver") != "standard":
                        fail(
                            f"{pack_rel}/modes/{mode_sub.name}/mode.yaml: "
                            f"unsupported driver {m_obj.get('driver')!r}; expected 'standard'"
                        )

    # 8. Source layout only. The Rust pack loader validates FSM syntax and bindings.
    beh_dir = rules_dir / "behaviors"
    if beh_dir.exists() and not beh_dir.is_dir():
        fail(f"{pack_rel}/{rules_rel}/behaviors: expected directory")
    elif beh_dir.is_dir():
        for bf in sorted(beh_dir.iterdir()):
            label = f"{pack_rel}/{rules_rel}/behaviors/{bf.name}"
            if not bf.is_file() or bf.suffix != ".fsm" or not _is_valid_slug(bf.stem):
                fail(f"{label}: expected a flat <slug>.fsm source")

    # 9. compat/
    compat_dir = pack_dir / manifest.get("compat_dir", "compat")
    if forbid_compat and (compat_dir.exists() or "compat_dir" in manifest):
        fail(f"{pack_rel}: synthetic zero-ID pack must not declare compat/ directory")
    if require_compat:
        if not compat_dir.is_dir():
            fail(f"{pack_rel}/compat/: missing required compat directory")
        else:
            for obsolete in ("retired.json", "retired.yaml", "native_ids.json", "aliases.json"):
                if (compat_dir / obsolete).exists():
                    fail(f"{pack_rel}/compat/{obsolete}: obsolete compat file")
            for cname in COMPAT_V2_FILES:
                _load_yaml_object(compat_dir / cname, f"{pack_rel}/compat/{cname}", fail)

    # 10. assets/
    _check_assets(pack_dir, pack_rel, manifest, fail)
    return manifest


def check_mechabellum_pack(fail, root=REPO, skipped=None):
    """Verify packs/mechabellum/ ModPack v2 structure & alignment to GAME_VERSION."""
    mech_dir = root / "packs" / "mechabellum"
    if not (mech_dir.is_dir() and (root / "GAME_VERSION").is_file()):
        if skipped is not None:
            skipped.append("mechabellum-pack")
        return

    version = (root / "GAME_VERSION").read_text(encoding="utf-8").strip()
    manifest = _check_modpack_v2(
        mech_dir,
        "packs/mechabellum",
        "mechabellum",
        fail,
        require_compat=True,
        forbid_compat=False,
    )
    if manifest is None:
        return

    if manifest.get("version") != version:
        fail(
            f"packs/mechabellum/pack.yaml: version is {manifest.get('version')!r}, "
            f"expected GAME_VERSION {version!r}"
        )
    if manifest.get("compat_build", manifest.get("version")) != version:
        fail(
            f"packs/mechabellum/pack.yaml: compat_build does not match GAME_VERSION {version!r}"
        )


def main(argv=None):
    parser = argparse.ArgumentParser(description="Check repository documentation and pack invariants.")
    parser.add_argument("--root", type=Path, default=REPO, help="repository root directory")
    args = parser.parse_args(argv)
    root = args.root.resolve()

    problems = []
    skipped = []
    paths = tracked_markdown(root)
    check_links(paths, problems.append, root)
    check_readme_naming(problems.append, root)
    check_repeated_paragraphs(paths, problems.append, root)
    check_version_pins(problems.append, root)
    check_mechabellum_pack(problems.append, root, skipped)

    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if skipped:
        print(
            f"{len(paths)} markdown files checked "
            f"({len(skipped)} optional commercial check(s) skipped: {', '.join(skipped)})"
        )
    else:
        print(f"{len(paths)} markdown files checked")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
