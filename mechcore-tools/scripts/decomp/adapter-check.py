#!/usr/bin/env python3
"""Static check of Adapter IL2CPP class, field, method, and container lookups against dump.cs.

    python3 mechcore-tools/scripts/decomp/adapter-check.py [--build BUILD] [--json]

Reads `mechcore-tools/crates/adapter/src/**/*.rs` and checks every literal class,
field, method, and Dictionary/SyncDictionary lookup against
`work/decomp/<build>/il2cppdumper/dump.cs` so IL2CPP layout drift (renamed
fields, Dictionary -> SyncDictionary swaps, removed classes or property setters)
is caught before launching the game.
"""

from __future__ import annotations

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[3]
ADAPTER_SRC = ROOT / "mechcore-tools" / "crates" / "adapter" / "src"

CLASS_RE = re.compile(
    r'\.class\(\s*"([^"]+)"\s*,\s*"([^"]*)"\s*,\s*"([^"]+)"\s*\)',
    re.MULTILINE,
)
# Direct Api::field(class_expr, "fieldName") — first argument has no nested parens/semicolons
API_FIELD_RE = re.compile(
    r'\.field\(\s*[^,();]+,\s*"([^"]+)"\s*\)',
    re.MULTILINE,
)
# File-local field helpers: buff_field(api, obj, "name"), own_field(api, obj, "name"),
# tournament::field::<T>(api, obj, "name") (3-arg form where 3rd arg is string literal)
LOCAL_FIELD_3_RE = re.compile(
    r'\b(?:buff_field|own_field|field)(?:::<[^>]+>)?\(\s*[^,();]+,\s*[^,();]+,\s*"([^"]+)"\s*\)',
    re.MULTILINE,
)
# Api::method / invoke / invoke_static / invoke_value / invoke_void / call0 / class_method_with_parameter_types
API_METHOD_RE = re.compile(
    r'\.(?:method|invoke|invoke_static|invoke_value|invoke_void|call0|'
    r'method_with_parameter_types|class_method_with_parameter_types)(?:::<[^>]+>)?'
    r'\(\s*[^,();]+,\s*"([^"]+)"',
    re.MULTILINE,
)
# File-local invoke_object(api, obj, "method") / invoke_value::<T>(api, obj, "method")
LOCAL_METHOD_3_RE = re.compile(
    r'\b(?:invoke_object|invoke_value)(?:::<[^>]+>)?\(\s*[^,();]+,\s*[^,();]+,\s*"([^"]+)"\s*\)',
    re.MULTILINE,
)

# Metadata struct field binding: `durations: api.field(system, "siegeModeOwnerDurations")...`
META_FIELD_RE = re.compile(
    r'\b(\w+)\s*:\s*[^,;{}]*?\.field\(\s*[^,();]+,\s*"([^"]+)"\s*\)',
    re.MULTILINE,
)
# Local variable loaded via metadata field: `let durations: *mut Object = api.field_value(system, metadata.durations ...)`
VAR_FROM_META_RE = re.compile(
    r'let\s+(\w+)\s*(?::[^=]+)?=\s*[^;]*?\.field_value(?:<[^>]+>)?\([^;]*?\.(\w+)\b[^;]*?;',
    re.MULTILINE,
)
# Local variable loaded via direct field literal: `let x = ... field(api, obj, "fieldName")`
VAR_FROM_LIT_RE = re.compile(
    r'let\s+(\w+)\s*(?::[^=]+)?=\s*[^;]*?\b(?:field|own_field|buff_field)(?:::<[^>]+>)?\([^;]*?"([^"]+)"[^;]*?;',
    re.MULTILINE,
)
# Usage in dictionary_entries or sync_dictionary_entries
DICT_USE_RE = re.compile(
    r'\.(dictionary_entries|sync_dictionary_entries)(?:::<[^>]+>)?\(\s*(\w+)\s*\)',
    re.MULTILINE,
)

# IL2CPP runtime internal fields on System.Collections.Generic.Dictionary / SyncDictionary
IGNORE_FIELDS = {"_entries", "_count", "keyList", "valueList"}
IGNORE_METHODS = {".ctor"}

DUMP_NS_RE = re.compile(r"^// Namespace:\s*(.*)$")
DUMP_TYPE_RE = re.compile(
    r"^\s*(?:public|private|internal|protected|sealed|abstract|static|\s)*"
    r"\b(?:class|struct|interface|enum)\s+([^\s:<{]+)"
)
DUMP_FIELD_RE = re.compile(
    r"^\t(?:public|private|internal|protected|static|readonly|const|volatile|\s)+"
    r"(.+?)\s+([A-Za-z_<>][A-Za-z0-9_<>`]*)\s*(?:=\s*[^;]+)?;\s*//\s*0x"
)
DUMP_METHOD_RE = re.compile(
    r"^\t(?:public|private|internal|protected|static|virtual|override|abstract|extern|sealed|new|unsafe|\s)+"
    r"[^\s(]+\s+([A-Za-z_.<>][A-Za-z0-9_.<>`]*)\s*(?:<[^>]+>)?\s*\("
)


def parse_dump(dump_path: Path) -> tuple[set[tuple[str, str]], dict[str, set[str]], set[str]]:
    """Parse dump.cs into (classes, field_name -> set of declared type strings, method_names)."""
    classes: set[tuple[str, str]] = set()
    fields: dict[str, set[str]] = defaultdict(set)
    methods: set[str] = set()

    current_ns = ""
    section = None
    with dump_path.open("r", encoding="utf-8", errors="ignore") as f:
        for line in f:
            m = DUMP_NS_RE.match(line)
            if m:
                current_ns = m.group(1).strip()
                section = None
                continue
            if line.startswith("\t// Fields"):
                section = "fields"
                continue
            if line.startswith("\t// Methods"):
                section = "methods"
                continue
            if line.startswith("\t// Properties"):
                section = "properties"
                continue
            if line.startswith("}"):
                section = None
                continue
            if not line.startswith("\t"):
                tm = DUMP_TYPE_RE.match(line)
                if tm:
                    raw_name = tm.group(1)
                    classes.add((current_ns, raw_name))
                    if "`" in raw_name:
                        classes.add((current_ns, raw_name.split("`", 1)[0]))
                    if "." in raw_name:
                        classes.add((current_ns, raw_name.replace(".", "+")))
                        classes.add((current_ns, raw_name.rsplit(".", 1)[-1]))
                continue
            if section == "fields":
                fm = DUMP_FIELD_RE.match(line)
                if fm:
                    ftype, fname = fm.group(1).strip(), fm.group(2)
                    fields[fname].add(ftype)
            elif section == "methods":
                mm = DUMP_METHOD_RE.match(line)
                if mm:
                    mname = mm.group(1)
                    methods.add(mname)
                    if "." in mname:
                        methods.add(mname.rsplit(".", 1)[-1])
    return classes, fields, methods


def strip_tests(source: str) -> str:
    """Drop #[cfg(test)] tail so synthetic test fixtures do not cause false positives."""
    marker = "\n#[cfg(test)]"
    idx = source.find(marker)
    return source[:idx] if idx != -1 else source


def scan_adapter(
    src_dir: Path,
    classes: set[tuple[str, str]],
    fields: dict[str, set[str]],
    methods: set[str],
) -> dict:
    checked_classes: set[tuple[str, str, str]] = set()
    checked_fields: set[str] = set()
    checked_methods: set[str] = set()
    checked_containers: list[dict] = []
    errors: list[dict] = []

    for rs in sorted(src_dir.rglob("*.rs")):
        rel = str(rs.relative_to(ROOT))
        src = strip_tests(rs.read_text(encoding="utf-8"))

        for m in CLASS_RE.finditer(src):
            image, ns, name = m.groups()
            checked_classes.add((image, ns, name))
            if (ns, name) not in classes:
                line = src.count("\n", 0, m.start()) + 1
                errors.append(
                    {
                        "kind": "missing_class",
                        "file": rel,
                        "line": line,
                        "image": image,
                        "namespace": ns,
                        "name": name,
                    }
                )

        for rx in (API_FIELD_RE, LOCAL_FIELD_3_RE):
            for m in rx.finditer(src):
                fname = m.group(1)
                if fname in IGNORE_FIELDS:
                    continue
                checked_fields.add(fname)
                if fname not in fields:
                    line = src.count("\n", 0, m.start()) + 1
                    errors.append(
                        {
                            "kind": "missing_field",
                            "file": rel,
                            "line": line,
                            "name": fname,
                        }
                    )

        for rx in (API_METHOD_RE, LOCAL_METHOD_3_RE):
            for m in rx.finditer(src):
                mname = m.group(1)
                if mname in IGNORE_METHODS:
                    continue
                checked_methods.add(mname)
                if mname not in methods:
                    line = src.count("\n", 0, m.start()) + 1
                    errors.append(
                        {
                            "kind": "missing_method",
                            "file": rel,
                            "line": line,
                            "name": mname,
                        }
                    )

        # Track metadata struct field -> il2cpp field name, and local var -> il2cpp field name
        meta_to_field: dict[str, str] = {}
        for m in META_FIELD_RE.finditer(src):
            meta_to_field[m.group(1)] = m.group(2)

        var_to_field: dict[str, str] = {}
        for m in VAR_FROM_LIT_RE.finditer(src):
            var_to_field[m.group(1)] = m.group(2)
        for m in VAR_FROM_META_RE.finditer(src):
            var_name, meta_field = m.groups()
            if meta_field in meta_to_field:
                var_to_field[var_name] = meta_to_field[meta_field]

        for m in DICT_USE_RE.finditer(src):
            helper, var = m.groups()
            fname = var_to_field.get(var)
            if not fname or fname not in fields:
                continue
            declared = sorted(fields[fname])
            checked_containers.append(
                {"file": rel, "field": fname, "helper": helper, "types": declared}
            )
            has_sync = any("SyncDictionary" in t for t in declared)
            has_plain = any(
                "Dictionary<" in t and "SyncDictionary" not in t for t in declared
            )
            if helper == "dictionary_entries" and has_sync and not has_plain:
                line = src.count("\n", 0, m.start()) + 1
                errors.append(
                    {
                        "kind": "container_mismatch",
                        "file": rel,
                        "line": line,
                        "field": fname,
                        "helper": helper,
                        "declared": declared,
                    }
                )
            elif helper == "sync_dictionary_entries" and has_plain and not has_sync:
                line = src.count("\n", 0, m.start()) + 1
                errors.append(
                    {
                        "kind": "container_mismatch",
                        "file": rel,
                        "line": line,
                        "field": fname,
                        "helper": helper,
                        "declared": declared,
                    }
                )

    return {
        "checked": {
            "classes": len(checked_classes),
            "fields": len(checked_fields),
            "methods": len(checked_methods),
            "containers": len(checked_containers),
        },
        "errors": errors,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--build",
        help="build directory under work/decomp/ (defaults to GAME_VERSION)",
    )
    parser.add_argument("--json", action="store_true", help="emit JSON report")
    args = parser.parse_args(argv)

    build = args.build or (ROOT / "GAME_VERSION").read_text(encoding="utf-8").strip()
    dump_path = ROOT / "work" / "decomp" / build / "il2cppdumper" / "dump.cs"
    if not dump_path.is_file():
        print(f"adapter-check: missing {dump_path}", file=sys.stderr)
        return 2

    classes, fields, methods = parse_dump(dump_path)
    report = scan_adapter(ADAPTER_SRC, classes, fields, methods)
    report["build"] = build

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        c = report["checked"]
        print(
            f"adapter-check ({build}): checked {c['classes']} classes, "
            f"{c['fields']} fields, {c['methods']} methods, "
            f"{c['containers']} dictionary containers"
        )
        for err in report["errors"]:
            kind = err["kind"]
            loc = f"{err['file']}:{err['line']}"
            if kind == "missing_class":
                print(
                    f"  ERROR {loc}: class {err['namespace']}.{err['name']} ({err['image']}) not found in dump.cs"
                )
            elif kind == "missing_field":
                print(f"  ERROR {loc}: field {err['name']} not found in dump.cs")
            elif kind == "missing_method":
                print(f"  ERROR {loc}: method {err['name']} not found in dump.cs")
            elif kind == "container_mismatch":
                print(
                    f"  ERROR {loc}: {err['field']} uses {err['helper']} but dump.cs declares {err['declared']}"
                )
        if not report["errors"]:
            print("adapter-check: OK")

    return 0 if not report["errors"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
