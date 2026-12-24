"""Hold every rules document's anchors to the game version it describes.

    mct decomp rules-anchors                 every anchor resolves in this version's dump
    mct decomp rules-anchors --since OLD     which claims a move from OLD may have changed

A rules document ends in `## 锚点` (optionally followed by `## 未确立`), where
each bullet lists the build members a rule rests on as ``Class.member`` in
backticks (``Outer.Inner.member`` for a nested class): a method, a field or a
property the class itself declares, not a class nested in it. During migration
from legacy English rules documents, `## Evidence` / `### Read` bullets are
also parsed. Those symbols are the document's anchors — what a claim read from
the build rests on, and what can move under it when the game updates.
Namespace prefixes and explicit interface member names keep their dots;
generic arity in the dump's filename is not part of the anchor.

Without arguments every anchor has to resolve in `work/decomp/<version>/`, the
version `GAME_VERSION` names. With `--since OLD` each anchor is compared with
the same member in `work/decomp/<OLD>/`: a method whose normalized arm64
instructions differ (from `zword-manifest.json` + `zword/meta.sqlite`), a field
or property whose declaration differs, or a member that is gone. Each claim
resting on a moved anchor is listed for re-reading; inspect the full C diff
with `mct decomp query c Class.Method --since OLD`.

`mct decomp run` generates the installed version's dump locally.
"""

from __future__ import annotations

import argparse
import collections
import functools
import re
import sys

from .. import build_data, env
from . import dump_cs, zword as zword_tool

ANCHOR = re.compile(r"`([A-Z][A-Za-z0-9_]*(?:\.[A-Z][A-Za-z0-9_]*)*)\.([A-Za-z_][A-Za-z0-9_]*)`")
DECLARATION = re.compile(r"^\t(?:public|private|protected|internal)\b")


def read_items(path):
    """(claim, [(class, member)]) for every anchor bullet in `## 锚点` or legacy `## Evidence` / `### Read`."""
    lines = path.read_text(encoding="utf-8").splitlines()
    items, section, active = [], None, False
    for line in lines:
        if line.startswith("## "):
            heading = line[3:].strip()
            if heading == "锚点":
                section, active = "锚点", True
            elif heading == "Evidence":
                section, active = "Evidence", False
            else:
                section, active = None, False
            continue
        if section == "Evidence" and line.startswith("### "):
            active = line[4:].strip() == "Read"
            continue
        if not active:
            continue
        if line.startswith("- "):
            items.append([line[2:], ANCHOR.findall(line)])
        elif line.startswith("  ") and items:
            items[-1][0] += " " + line.strip()
            items[-1][1] += ANCHOR.findall(line)
    return [(text, anchors) for text, anchors in items]


class Dump:
    """One version's `dump.cs` declarations and optional arm64 body index."""

    def __init__(self, version: str, *, load_arm64: bool = False):
        self.version = version
        work = env.work_root()
        dump_path = work / "decomp" / version / "il2cppdumper" / "dump.cs"
        if not dump_path.is_file():
            sys.exit(
                f"rules-anchors: no il2cppdumper/dump.cs for {version}; run "
                "`mct decomp run` on a machine with that game version installed"
            )
        self.lines, _, types = dump_cs.parse_dump(dump_path, parse_methods=False)
        self.by_key = collections.defaultdict(list)
        for dt in types:
            parts = dt.namespace.split(".") if dt.namespace else []
            for start in range(len(parts) + 1):
                self.by_key[".".join([*parts[start:], dt.plain_name])].append(dt)
        self.arm64 = None
        if load_arm64:
            try:
                self.arm64 = zword_tool.Arm64BodyIndex(version, work=work)
            except (FileNotFoundError, ValueError) as err:
                sys.exit(
                    f"rules-anchors: {version} lacks arm64 metadata ({err}); run "
                    "`mct decomp zword prepare` for that build"
                )

    def close(self) -> None:
        if self.arm64 is not None:
            self.arm64.close()

    @functools.cache
    def resolve(self, cls: str, member: str):
        """Separate the declaring type from an explicit interface member."""
        parts = cls.split(".")
        for split in range(len(parts), 0, -1):
            owners = self.by_key.get(".".join(parts[:split]))
            if owners:
                return tuple(owners), ".".join([*parts[split:], member])
        return (), member

    @functools.cache
    def declarations(self, cls: str, member: str):
        found = []
        owners, member = self.resolve(cls, member)
        boundary = r"(?<![\w.])" if "." in member else r"\b"
        member_pat = re.compile(
            rf"{boundary}(?:get_|set_)?{re.escape(member)}\b(?:\s*<[^()]*>)?\s*[(;{{=]"
        )
        ctor_pat = re.compile(r"\.c?ctor\b\s*\(")
        enum_pat = re.compile(rf"^\t(?:public\s+const\s+\S+\s+)?{re.escape(member)}\s*=")
        for dt in owners:
            is_ctor = "." not in member and member == dt.plain_name.rsplit(".", 1)[-1]
            for idx in range(dt.header_line, dt.end_line - 1):
                line = self.lines[idx]
                code = line.split("//")[0]
                if DECLARATION.match(line) and (
                    member_pat.search(code) or (is_ctor and ctor_pat.search(code))
                ):
                    found.append(" ".join(code.split()))
                elif dt.kind == "enum" and enum_pat.match(code):
                    found.append(" ".join(code.split()))
        return found

    @functools.cache
    def arm64_bodies(self, cls: str, member: str):
        """Normalized arm64 instruction streams for all overloads matching `(cls, member)`."""
        if self.arm64 is None:
            return None
        owners, member = self.resolve(cls, member)
        base_exact = {member, f"get_{member}", f"set_{member}"}
        suffixes = (f".{member}", f".get_{member}", f".set_{member}")
        found = []
        for dt in owners:
            fq = f"{dt.namespace}.{dt.plain_name}" if dt.namespace else dt.plain_name
            exact = set(base_exact)
            if "." not in member and member == dt.plain_name.rsplit(".", 1)[-1]:
                exact.update({".ctor", ".cctor"})
            for mname, addr in self.arm64.owner_methods.get(fq, ()):
                if mname in exact or mname.endswith(suffixes):
                    found.append((f"{fq}$${mname}", self.arm64.normalized_body(addr)))
        return found


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--since", help="an older version under work/decomp to compare every anchor with")
    arguments = parser.parse_args(argv)
    data = env.data_root()
    rules = data / "docs" / "rules"
    version = build_data.build()
    compare = bool(arguments.since)
    new = Dump(version, load_arm64=compare)
    old = Dump(arguments.since, load_arm64=True) if compare else None
    try:
        unresolved, moved, counted = [], [], 0
        for path in sorted(rules.rglob("*.md")):
            if path.name == "README.md":
                continue
            for claim, anchors in read_items(path):
                for cls, member in anchors:
                    counted += 1
                    declared = new.declarations(cls, member)
                    if not declared:
                        unresolved.append(f"{path.relative_to(data)}: `{cls}.{member}` is not declared in {version}")
                        continue
                    if not old:
                        continue
                    if old.declarations(cls, member) != declared:
                        moved.append((path.relative_to(data), f"{cls}.{member}", claim))
                        continue
                    if old.arm64_bodies(cls, member) != new.arm64_bodies(cls, member):
                        moved.append((path.relative_to(data), f"{cls}.{member}", claim))

        for line in unresolved:
            print(f"error: {line}", file=sys.stderr)
        if old:
            for path, anchor, claim in moved:
                print(f"{path}: `{anchor}` moved since {arguments.since}: {claim[:120]}")
            print(f"{counted} anchors; {len(moved)} moved since {arguments.since}")
        else:
            print(
                f"{counted} anchors resolve in {version}"
                if not unresolved
                else f"{len(unresolved)} of {counted} anchors do not resolve"
            )
        return 1 if unresolved else 0
    finally:
        new.close()
        if old is not None:
            old.close()


if __name__ == "__main__":
    raise SystemExit(main())
