#!/usr/bin/env python3
"""Hold every rules document's anchors to the game version it describes.

    python3 mechcore-tools/scripts/decomp/rules-anchors.py                 every anchor resolves in this version's dump
    python3 mechcore-tools/scripts/decomp/rules-anchors.py --since OLD     which read claims a move from OLD may have changed

A rules document ends in `## Evidence`, and each item under its `### Read`
names the build members the claim was read from, as `Class.member` in
backticks, `Outer.Inner.member` for a nested class: a method, a field or a
property the class itself declares, not a class nested in it. Those are the
document's anchors. They are what a claim read from the build rests on, and
what can move under it when the game does.
Namespace prefixes and explicit interface member names keep their dots;
generic arity in the dump's filename is not part of the anchor.

Without arguments every anchor has to resolve in `work/decomp/<version>/`, the
version `GAME_VERSION` names. With `--since OLD` each anchor is compared with
the same member in `work/decomp/<OLD>/`: a method whose normalized arm64
instructions differ (from `zword-manifest.json` + `zword/meta.sqlite`), a field
or property whose declaration differs, or a member that is gone. When either
build lacks zword metadata, method comparison falls back to `DiffableCs`
`[Calls]` attributes. Each claim resting on a moved anchor is listed for
re-reading; inspect the full C diff with `query.py c Class.Method --since OLD`.

`mechcore-tools/scripts/decomp/decompile.py` generates the installed version's
dump locally.
"""

import argparse
import collections
import functools
import pathlib
import re
import sys

SCRIPTS_DIR = pathlib.Path(__file__).resolve().parents[1]
DECOMP_DIR = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS_DIR))
sys.path.insert(0, str(DECOMP_DIR))
import build_data  # noqa: E402
import zword as zword_tool  # noqa: E402

ROOT = SCRIPTS_DIR.parents[1]
RULES = ROOT / "docs" / "rules"
ANCHOR = re.compile(r"`([A-Z][A-Za-z0-9_]*(?:\.[A-Z][A-Za-z0-9_]*)*)\.([A-Za-z_][A-Za-z0-9_]*)`")
DECLARATION = re.compile(r"^\s*(?:public|private|protected|internal)\b")
CALL_ATTR = re.compile(r"^\s*\[(Calls\(|CallsDeduplicatedMethods\(|CallsUnknownMethods\()")


def read_items(path):
    """(claim, [(class, member)]) for every item under the document's `### Read`."""
    lines = path.read_text().splitlines()
    items, section, current = [], None, None
    for line in lines:
        if line.startswith("## "):
            section = line[3:].strip() if line[3:].strip() == "Evidence" else None
            current = None
            continue
        if section != "Evidence":
            continue
        if line.startswith("### "):
            section_part = line[4:].strip()
            current = [] if section_part == "Read" else None
            continue
        if current is None:
            continue
        if line.startswith("- "):
            items.append([line[2:], ANCHOR.findall(line)])
        elif line.startswith("  ") and items:
            items[-1][0] += " " + line.strip()
            items[-1][1] += ANCHOR.findall(line)
    return [(text, anchors) for text, anchors in items]


class Dump:
    """One version's C# stubs and optional arm64 body index, by class name."""

    def __init__(self, version):
        self.version = version
        base = ROOT / "work" / "decomp" / version / "cpp2il"
        if not (base / "DiffableCs").is_dir():
            sys.exit(
                f"rules-anchors: no dump of {version}; run mechcore-tools/scripts/decomp/decompile.py "
                "on a machine with that game version installed"
            )
        self.stubs = collections.defaultdict(list)
        for stub in sorted((base / "DiffableCs").rglob("*.cs")):
            # Generic arity is in the filename, but not the C# type declaration.
            outer = re.sub(r"`\d+", "", stub.stem.split("_NestedType_")[0])
            namespace = re.search(r"^namespace ([\w.]+);", stub.read_text(errors="replace"), re.MULTILINE)
            parts = namespace.group(1).split(".") if namespace else []
            for start in range(len(parts) + 1):
                self.stubs[".".join([*parts[start:], outer])].append(stub)
        self.base = base
        self.arm64 = None
        try:
            self.arm64 = zword_tool.Arm64BodyIndex(version, work=ROOT / "work")
        except (FileNotFoundError, ValueError):
            self.arm64 = None

    def close(self):
        if self.arm64 is not None:
            self.arm64.close()

    @functools.cache
    def members(self, cls):
        """(fq_type_name, declaration line, member lines) of each type `cls` names."""
        parts = cls.split(".")
        split = next((i for i in range(len(parts), 0, -1) if ".".join(parts[:i]) in self.stubs), None)
        if split is None:
            return []
        outer, nested = parts[split - 1], parts[split:]
        found = []
        for stub in self.stubs[".".join(parts[:split])]:
            text = stub.read_text(errors="replace")
            ns_match = re.search(r"^namespace ([\w.]+);", text, re.MULTILINE)
            namespace = ns_match.group(1) if ns_match else ""
            lines, head = text.splitlines(), None
            for depth, name in enumerate([outer, *nested]):
                indent = "\t" * depth
                start = next(
                    (
                        i
                        for i, line in enumerate(lines)
                        if re.match(
                            rf"{indent}(?!\t).*\b(class|struct|enum|interface) {re.escape(name)}\b",
                            line,
                        )
                    ),
                    None,
                )
                if start is None:
                    lines = None
                    break
                end = next((i for i in range(start + 1, len(lines)) if lines[i] == indent + "}"), len(lines))
                head, lines = lines[start], lines[start + 1 : end]
            if lines is not None:
                own = [line for line in lines if re.match(rf"\t{{{len(nested) + 1}}}(?!\t)", line)]
                type_path = ".".join([outer, *nested])
                fq = f"{namespace}.{type_path}" if namespace else type_path
                found.append((fq, head, own))
        return found

    @functools.cache
    def resolve(self, cls, member):
        """Separate the declaring type from an explicit interface member."""
        parts = cls.split(".")
        for split in range(len(parts), 0, -1):
            owners = self.members(".".join(parts[:split]))
            if owners:
                return owners, ".".join([*parts[split:], member])
        return [], member

    @functools.cache
    def declarations(self, cls, member):
        found = []
        owners, member = self.resolve(cls, member)
        boundary = r"(?<![\w.])" if "." in member else r"\b"
        for _, head, lines in owners:
            enum = re.search(r"\benum\b", head)
            for line in lines:
                code = line.split("//")[0]
                if DECLARATION.match(line) and re.search(
                    rf"{boundary}(get_|set_)?{re.escape(member)}\b\s*[(;{{=]",
                    code,
                ) or enum and re.match(rf"\s*{re.escape(member)}\s*=", code):
                    found.append(" ".join(code.split()))
        return found

    @functools.cache
    def call_attributes(self, cls, member):
        """`DiffableCs` `[Calls]` summary per matching method, used if arm64 index is unavailable."""
        found = []
        owners, member = self.resolve(cls, member)
        boundary = r"(?<![\w.])" if "." in member else r"\b"
        for fq, _, lines in owners:
            attrs = []
            for line in lines:
                if CALL_ATTR.match(line):
                    attrs.append(" ".join(line.split()))
                    continue
                if line.lstrip().startswith("["):
                    continue
                code = line.split("//")[0]
                if DECLARATION.match(line) and re.search(
                    rf"{boundary}(get_|set_)?{re.escape(member)}\b\s*\(",
                    code,
                ):
                    found.append((fq, " ".join(code.split()), tuple(attrs)))
                attrs = []
        return found

    @functools.cache
    def arm64_bodies(self, cls, member):
        """Normalized arm64 instruction streams for all overloads matching `(cls, member)`."""
        if self.arm64 is None:
            return None
        owners, member = self.resolve(cls, member)
        exact = {member, f"get_{member}", f"set_{member}"}
        suffixes = (f".{member}", f".get_{member}", f".set_{member}")
        found = []
        for fq, _, _ in owners:
            for mname, addr in self.arm64.owner_methods.get(fq, ()):
                if mname in exact or mname.endswith(suffixes):
                    found.append((f"{fq}$${mname}", self.arm64.normalized_body(addr)))
        return found


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--since", help="an older version under work/decomp to compare every anchor with")
    arguments = parser.parse_args()
    version = build_data.build()
    new = Dump(version)
    old = Dump(arguments.since) if arguments.since else None
    try:
        use_arm64 = bool(old and new.arm64 is not None and old.arm64 is not None)
        if old and not use_arm64:
            missing = [d.version for d in (old, new) if d.arm64 is None]
            print(
                f"note: {', '.join(missing)} lacks zword arm64 metadata; "
                "comparing DiffableCs declarations and [Calls] attributes",
                file=sys.stderr,
            )

        unresolved, moved, counted = [], [], 0
        for path in sorted(RULES.glob("*.md")):
            for claim, anchors in read_items(path):
                for cls, member in anchors:
                    counted += 1
                    declared = new.declarations(cls, member)
                    if not declared:
                        unresolved.append(f"{path.relative_to(ROOT)}: `{cls}.{member}` is not declared in {version}")
                        continue
                    if not old:
                        continue
                    if old.declarations(cls, member) != declared:
                        moved.append((path.relative_to(ROOT), f"{cls}.{member}", claim))
                        continue
                    if use_arm64:
                        body_changed = old.arm64_bodies(cls, member) != new.arm64_bodies(cls, member)
                    else:
                        body_changed = old.call_attributes(cls, member) != new.call_attributes(cls, member)
                    if body_changed:
                        moved.append((path.relative_to(ROOT), f"{cls}.{member}", claim))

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
    sys.exit(main())
