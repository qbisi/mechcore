"""Static check of Adapter IL2CPP class, field, method, and container lookups against dump.cs.

    mct decomp adapter-check [--build BUILD] [--json]

Reads `mechcore-tools/crates/adapter/src/**/*.rs` and checks every literal class,
field, method, and Dictionary/SyncDictionary lookup against
`work/decomp/<build>/il2cppdumper/dump.cs` so IL2CPP layout drift (renamed
fields, Dictionary -> SyncDictionary swaps, removed classes or property setters)
is caught before launching the game.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys

from .. import env
from . import dump_cs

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
    *,
    rel_base: Path | None = None,
) -> dict:
    checked_classes: set[tuple[str, str, str]] = set()
    checked_fields: set[str] = set()
    checked_methods: set[str] = set()
    checked_containers: list[dict] = []
    errors: list[dict] = []
    base = rel_base or env.tools_root()

    for rs in sorted(src_dir.rglob("*.rs")):
        rel = str(rs.relative_to(base)) if rs.is_relative_to(base) else str(rs)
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

    build = args.build or env.game_version()
    dump_path = env.decomp_root() / build / "il2cppdumper" / "dump.cs"
    if not dump_path.is_file():
        print(f"adapter-check: missing {dump_path}", file=sys.stderr)
        return 2

    adapter_src = env.tools_root() / "crates" / "adapter" / "src"
    classes, fields, methods = dump_cs.adapter_symbols(dump_path)
    report = scan_adapter(adapter_src, classes, fields, methods, rel_base=env.tools_root())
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
