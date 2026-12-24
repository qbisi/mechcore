"""What changed between two decompiled builds, declaration by declaration.

    mct decomp diff OLD NEW [--assembly NAME ...] [--config]

OLD and NEW are builds generated locally under work/decomp by
`mct decomp run`. Each build's `il2cppdumper/dump.cs` is compared per assembly
and type with attribute lines, per-build RVAs, and `TypeDefIndex` comments
dropped, so what remains is declarations: types, fields with their arm64
offsets, properties, enum values, and method signatures. A type present in one
build only is reported whole; a type in both lists the declarations each side
lacks.

`--config` compares the two `config-data-container.json` instead: which tables
appeared or went, and for each table in both, which rows (by `id`) appeared or
went and which fields of a surviving row changed.

It reads, never writes. The default assemblies are the three the fight and the
match live in.
"""

from __future__ import annotations

import argparse
import collections
import json
import sys

from .. import env
from . import dump_cs

DEFAULT_ASSEMBLIES = ("GRFight", "GRCore", "GRUtility")


def load_assembly_types(build: str, assemblies: tuple[str, ...] | list[str]):
    dump_path = env.decomp_root() / build / "il2cppdumper" / "dump.cs"
    if not dump_path.is_file():
        print(
            f"decomp-diff: missing {dump_path}; run `mct decomp run`",
            file=sys.stderr,
        )
        sys.exit(2)
    lines, _, types = dump_cs.parse_dump(dump_path, assemblies=set(assemblies), parse_methods=False)
    by_assembly = collections.defaultdict(dict)
    for dt in types:
        ns_prefix = dt.namespace.replace(".", "/")
        key = f"{ns_prefix}/{dt.type_name}" if ns_prefix else dt.type_name
        decls = dump_cs.extract_declarations(lines, dt)
        if key in by_assembly[dt.assembly]:
            key = f"{key}#{dt.typedef_index}"
        by_assembly[dt.assembly][key] = decls
    return by_assembly


def compare_stubs(old: str, new: str, assemblies: tuple[str, ...] | list[str]) -> None:
    old_by_asm = load_assembly_types(old, assemblies)
    new_by_asm = load_assembly_types(new, assemblies)
    for assembly in assemblies:
        old_types = old_by_asm.get(assembly, {})
        new_types = new_by_asm.get(assembly, {})
        old_keys = set(old_types)
        new_keys = set(new_types)
        print(f"# {assembly}")
        for key in sorted(new_keys - old_keys):
            print(f"\n+ {key}")
            for line in new_types[key]:
                print(f"    {line}")
        for key in sorted(old_keys - new_keys):
            print(f"\n- {key}")
        for key in sorted(old_keys & new_keys):
            before = old_types[key]
            after = new_types[key]
            if before == after:
                continue
            removed = [line for line in before if line not in set(after)]
            added = [line for line in after if line not in set(before)]
            if not removed and not added:
                continue
            print(f"\n~ {key}")
            for line in removed:
                print(f"    - {line}")
            for line in added:
                print(f"    + {line}")
        print()


def rows(table):
    if isinstance(table, list) and all(isinstance(row, dict) and "id" in row for row in table):
        return {row["id"]: row for row in table}
    return None


def compare_config(old: str, new: str) -> None:
    decomp = env.decomp_root()
    before = json.loads((decomp / old / "config-data-container.json").read_text(encoding="utf-8"))["m_Structure"]
    after = json.loads((decomp / new / "config-data-container.json").read_text(encoding="utf-8"))["m_Structure"]
    for name in sorted(set(after) - set(before)):
        size = len(after[name]) if isinstance(after[name], list) else "-"
        print(f"+ table {name} ({size} rows)")
    for name in sorted(set(before) - set(after)):
        print(f"- table {name}")
    for name in sorted(set(before) & set(after)):
        if before[name] == after[name]:
            continue
        old_rows, new_rows = rows(before[name]), rows(after[name])
        if old_rows is None or new_rows is None:
            print(f"~ table {name} (not keyed by id; changed)")
            continue
        added = sorted(set(new_rows) - set(old_rows))
        removed = sorted(set(old_rows) - set(new_rows))
        changed = [key for key in sorted(set(old_rows) & set(new_rows)) if old_rows[key] != new_rows[key]]
        print(f"~ table {name}: {len(added)} rows added, {len(removed)} removed, {len(changed)} changed")
        for key in added:
            print(f"    + {key} {new_rows[key].get('name', '')}")
        for key in removed:
            print(f"    - {key} {old_rows[key].get('name', '')}")
        for key in changed:
            fields = sorted(
                field for field in set(old_rows[key]) | set(new_rows[key])
                if old_rows[key].get(field) != new_rows[key].get(field)
            )
            print(f"    ~ {key} {new_rows[key].get('name', '')}: {', '.join(fields)}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("old")
    parser.add_argument("new")
    parser.add_argument("--assembly", action="append")
    parser.add_argument("--config", action="store_true")
    arguments = parser.parse_args(argv)
    decomp = env.decomp_root()
    for build in (arguments.old, arguments.new):
        if not (decomp / build).is_dir():
            print(f"decomp-diff: no build {build} under {decomp}", file=sys.stderr)
            return 2
    if arguments.config:
        compare_config(arguments.old, arguments.new)
    else:
        compare_stubs(arguments.old, arguments.new, arguments.assembly or DEFAULT_ASSEMBLIES)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
