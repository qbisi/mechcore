"""Shared parser for Il2CppDumper `dump.cs` and arm64 direct call edges.

Used by `decompile.py`, `query.py`, `decomp_diff.py`, `rules_anchors.py`, and
`adapter_check.py` to read C# declarations, fields, nested-type namespaces,
method RVAs, generic instantiations, and arm64 `BL`/`B` call edges without
Cpp2IL or `DiffableCs`.
"""

from __future__ import annotations

import array
import bisect
import collections
from dataclasses import dataclass, field
import pathlib
import re

from . import zword as zword_tool

IMAGE_RE = re.compile(r"^// Image (\d+): (.+?) - (\d+)$")
TYPE_RE = re.compile(
    r"^(?:(?:public|internal|private|protected|static|sealed|abstract|readonly|ref|unsafe|partial|new)\s+)*"
    r"(class|struct|interface|enum)\s+"
    r"(.+?)"
    r"(?:\s*:\s*.*?)?\s*//\s*TypeDefIndex:\s*(\d+)\s*$"
)
FIELD_RE = re.compile(
    r"^\t(?:public|private|internal|protected|static|readonly|const|volatile|\s)+"
    r"(.+?)\s+([A-Za-z_<>][A-Za-z0-9_<>`]*)\s*(?:=\s*[^;]+)?;\s*//\s*0x([0-9A-Fa-f]+)"
)
RVA_RE = re.compile(
    r"^\t// RVA: (0x[0-9A-Fa-f]+|-1) Offset: (?:0x[0-9A-Fa-f]+|-1)"
    r"(?: VA: (?:0x[0-9A-Fa-f]+|-1))?(?: Slot: (\d+))?\s*$"
)
GENERIC_INST_RVA_RE = re.compile(r"^\t\|-RVA: (0x[0-9A-Fa-f]+)\b")
GENERIC_ARGS_RE = re.compile(r"<[^>]*>")
TYPEDEF_COMMENT_RE = re.compile(r"\s*//\s*TypeDefIndex:\s*\d+\s*$")

# C# primitive type aliases that can appear as outer types for nested structs in mscorlib.
PRIMITIVE_OUTER_NS = {
    "string": "System",
    "object": "System",
}


@dataclass(slots=True)
class DumpField:
    type_name: str
    name: str
    offset: int
    line: int  # 1-based line number in dump.cs


@dataclass(slots=True)
class DumpMethod:
    name: str
    kind: str  # "method" or "constructor"
    signature: str
    params: str
    line: int  # 1-based line number in dump.cs
    rva: int | None
    slot: int | None
    generic_rvas: list[int] = field(default_factory=list)


@dataclass(slots=True)
class DumpType:
    assembly: str
    namespace: str
    kind: str  # "class" | "struct" | "interface" | "enum"
    raw_name: str  # e.g. "Outer.Inner<T>"
    type_name: str  # CLR nested separator '+', e.g. "Outer+Inner<T>"
    plain_name: str  # dot-separated without generic args, e.g. "Outer.Inner"
    short_name: str  # leaf name, e.g. "Inner<T>"
    typedef_index: int
    start_line: int  # 1-based start of block (including // Namespace and attributes)
    header_line: int  # 1-based line of `public class ...`
    end_line: int  # 1-based line of closing `}` or `{}`
    fields: list[DumpField] = field(default_factory=list)
    methods: list[DumpMethod] = field(default_factory=list)


def strip_generics(name: str) -> str:
    return GENERIC_ARGS_RE.sub("", name)


def _dot_to_plus_outside_generics(raw_name: str) -> str:
    """Convert nested-type `.` separators to `+` while leaving dots inside `<...>` untouched."""
    out: list[str] = []
    depth = 0
    for ch in raw_name:
        if ch == "<":
            depth += 1
            out.append(ch)
        elif ch == ">":
            depth = max(0, depth - 1)
            out.append(ch)
        elif ch == "." and depth == 0:
            out.append("+")
        else:
            out.append(ch)
    return "".join(out)


def parse_method_signature(line: str) -> tuple[str, str] | None:
    """Extract `(method_name, params)` from a `dump.cs` method declaration line."""
    s = line.strip()
    if s.endswith("{ }"):
        s = s[:-3].strip()
    elif s.endswith(";"):
        s = s[:-1].strip()
    depth = 0
    open_paren = -1
    close_paren = -1
    for idx in range(len(s) - 1, -1, -1):
        ch = s[idx]
        if ch == ")":
            if depth == 0:
                close_paren = idx
            depth += 1
        elif ch == "(":
            depth -= 1
            if depth == 0:
                open_paren = idx
                break
    if open_paren == -1 or close_paren == -1:
        return None
    before = s[:open_paren].strip()
    params = s[open_paren + 1 : close_paren]
    # Strip trailing generic method parameters such as `Foo<T, U>`
    if before.endswith(">"):
        gdepth = 0
        for idx in range(len(before) - 1, -1, -1):
            ch = before[idx]
            if ch == ">":
                gdepth += 1
            elif ch == "<":
                gdepth -= 1
                if gdepth == 0:
                    before = before[:idx].strip()
                    break
    # Split off the last token outside `<...>` (handles explicit interface generics like `IDict<int, string>.Get`).
    gdepth = 0
    split_at = -1
    for idx in range(len(before) - 1, -1, -1):
        ch = before[idx]
        if ch == ">":
            gdepth += 1
        elif ch == "<":
            gdepth -= 1
        elif ch.isspace() and gdepth == 0:
            split_at = idx
            break
    name = before[split_at + 1 :] if split_at >= 0 else before
    if not name:
        return None
    return name, params


def parse_dump(
    dump_path: pathlib.Path,
    *,
    assemblies: set[str] | None = None,
    parse_methods: bool = True,
    parse_fields: bool = False,
) -> tuple[list[str], list[str], list[DumpType]]:
    """Parse `il2cppdumper/dump.cs`.

    Returns `(lines, all_assemblies, types)`.
    When `assemblies` is given, only types belonging to those assemblies are returned.
    """
    lines = dump_path.read_text(encoding="utf-8", errors="replace").splitlines()
    images: list[tuple[int, str]] = []
    for line in lines:
        if not line.startswith("// Image "):
            if line.startswith("// Namespace:"):
                break
            continue
        m = IMAGE_RE.match(line)
        if m:
            asm = m.group(2).removesuffix(".dll")
            images.append((int(m.group(3)), asm))
    images.sort(key=lambda item: item[0])
    img_starts = [item[0] for item in images]
    all_assemblies = sorted({asm for _, asm in images})

    def asm_for_tdi(tdi: int) -> str:
        idx = bisect.bisect_right(img_starts, tdi) - 1
        return images[idx][1] if idx >= 0 else ""

    types: list[DumpType] = []
    outer_index: dict[tuple[str, str], list[tuple[int, str]]] = collections.defaultdict(list)
    cur_ns = ""
    i = 0
    n = len(lines)

    while i < n:
        line = lines[i]
        if line.startswith("// Namespace: "):
            cur_ns = line[len("// Namespace: ") :].strip()
            i += 1
            continue
        if "// TypeDefIndex:" in line:
            m = TYPE_RE.match(line)
            if m is None:
                i += 1
                continue
            kind, raw_name, tdi_str = m.groups()
            raw_name = raw_name.strip()
            tdi = int(tdi_str)
            asm = asm_for_tdi(tdi)

            # Find block start (include preceding attributes and // Namespace line)
            block_start = i
            j = i - 1
            while j >= 0 and (lines[j].startswith("[") or lines[j].startswith("// Namespace:")):
                block_start = j
                j -= 1

            # Find block end
            end = i + 1
            if end < n and lines[end] == "{}":
                end_idx = end
            else:
                while end < n and lines[end] != "}":
                    end += 1
                end_idx = min(end, n - 1)

            type_name = _dot_to_plus_outside_generics(raw_name)
            plain_name = strip_generics(type_name).replace("+", ".")
            if "+" not in type_name:
                outer_index[(asm, plain_name)].append((tdi, cur_ns))

            if assemblies is None or asm in assemblies:
                short_name = type_name.rsplit("+", 1)[-1]
                dt = DumpType(
                    assembly=asm,
                    namespace=cur_ns,
                    kind=kind,
                    raw_name=raw_name,
                    type_name=type_name,
                    plain_name=plain_name,
                    short_name=short_name,
                    typedef_index=tdi,
                    start_line=block_start + 1,
                    header_line=i + 1,
                    end_line=end_idx + 1,
                )
                if parse_fields or parse_methods:
                    _parse_type_members(
                        lines,
                        i + 1,
                        end_idx,
                        dt,
                        parse_fields=parse_fields,
                        parse_methods=parse_methods,
                    )
                types.append(dt)

            i = end_idx + 1
            continue
        i += 1

    # Resolve namespaces for nested types (Il2CppDumper emits empty `// Namespace: ` on them)
    # by matching the nearest enclosing outer type in the same assembly by TypeDefIndex.
    for dt in types:
        if not dt.namespace and "+" in dt.type_name:
            top = dt.plain_name.split(".", 1)[0]
            candidates = outer_index.get((dt.assembly, top))
            if candidates:
                dt.namespace = min(candidates, key=lambda item: abs(item[0] - dt.typedef_index))[1]
            elif top in PRIMITIVE_OUTER_NS:
                dt.namespace = PRIMITIVE_OUTER_NS[top]

    return lines, all_assemblies, types


def _parse_type_members(
    lines: list[str],
    start_idx: int,
    end_idx: int,
    dt: DumpType,
    *,
    parse_fields: bool,
    parse_methods: bool,
) -> None:
    section: str | None = None
    k = start_idx
    while k < end_idx:
        line = lines[k]
        if line == "\t// Fields":
            section = "fields"
            k += 1
            continue
        if line == "\t// Methods":
            section = "methods"
            k += 1
            continue
        if line in ("\t// Properties", "\t// Events"):
            section = "other"
            k += 1
            continue
        if section == "fields" and parse_fields:
            fm = FIELD_RE.match(line)
            if fm is not None:
                dt.fields.append(
                    DumpField(
                        type_name=fm.group(1).strip(),
                        name=fm.group(2),
                        offset=int(fm.group(3), 16),
                        line=k + 1,
                    )
                )
            k += 1
            continue
        if section == "methods" and parse_methods:
            rm = RVA_RE.match(line)
            if rm is None:
                k += 1
                continue
            rva_str, slot_str = rm.groups()
            rva = None if rva_str == "-1" else int(rva_str, 16)
            slot = int(slot_str) if slot_str is not None else None
            sig_idx = k + 1
            if sig_idx >= end_idx:
                break
            sig_line = lines[sig_idx]
            parsed = parse_method_signature(sig_line)
            k = sig_idx + 1

            # Collect any immediately following `/* GenericInstMethod : ... */` RVAs.
            generic_rvas: list[int] = []
            if k < end_idx and lines[k].startswith("\t/* GenericInstMethod"):
                k += 1
                while k < end_idx:
                    gl = lines[k]
                    if gl.strip() == "*/":
                        k += 1
                        break
                    gm = GENERIC_INST_RVA_RE.match(gl)
                    if gm:
                        generic_rvas.append(int(gm.group(1), 16))
                    k += 1

            if parsed is None:
                continue
            name, params = parsed
            kind = "constructor" if name in (".ctor", ".cctor") else "method"
            dt.methods.append(
                DumpMethod(
                    name=name,
                    kind=kind,
                    signature=sig_line.strip(),
                    params=params,
                    line=sig_idx + 1,
                    rva=rva,
                    slot=slot,
                    generic_rvas=generic_rvas,
                )
            )
            continue
        k += 1


def adapter_symbols(
    dump_path: pathlib.Path,
) -> tuple[set[tuple[str, str]], dict[str, set[str]], set[str]]:
    """Index `(classes, field_name -> declared_types, method_names)` via `parse_dump`."""
    _, _, types = parse_dump(dump_path, parse_methods=True, parse_fields=True)
    classes: set[tuple[str, str]] = set()
    fields: dict[str, set[str]] = collections.defaultdict(set)
    methods: set[str] = set()

    for dt in types:
        namespaces = {dt.namespace}
        if "+" in dt.type_name:
            namespaces.add("")
        names = {
            dt.raw_name,
            dt.plain_name,
            dt.type_name,
            dt.short_name,
            strip_generics(dt.short_name),
        }
        if "`" in dt.plain_name:
            names.add(dt.plain_name.split("`", 1)[0])
        if "." in dt.plain_name:
            names.add(dt.plain_name.replace(".", "+"))
            names.add(dt.plain_name.rsplit(".", 1)[-1])
        for ns in namespaces:
            for name in names:
                classes.add((ns, name))
        for fld in dt.fields:
            fields[fld.name].add(fld.type_name)
        for m in dt.methods:
            methods.add(m.name)
            if "." in m.name:
                methods.add(m.name.rsplit(".", 1)[-1])
    return classes, fields, methods


def extract_declarations(lines: list[str], dt: DumpType) -> list[str]:
    """Extract normalized C# declaration lines for `decomp_diff.py`.

    Retains the type declaration (without per-build `// TypeDefIndex`), fields
    with their arm64 offsets, properties, enum values, and method signatures.
    Drops attributes, `// RVA:` lines, section comments, braces, and
    `/* GenericInstMethod */` blocks.
    """
    out: list[str] = []
    header = TYPEDEF_COMMENT_RE.sub("", lines[dt.header_line - 1]).strip()
    if header:
        out.append(header)
    in_block_comment = False
    for idx in range(dt.header_line, dt.end_line):
        stripped = lines[idx].strip()
        if in_block_comment:
            if "*/" in stripped:
                in_block_comment = False
            continue
        if stripped.startswith("/*"):
            if "*/" not in stripped:
                in_block_comment = True
            continue
        if not stripped or stripped.startswith("[") or stripped.startswith("//"):
            continue
        if stripped in ("{", "}", "{}"):
            continue
        out.append(stripped)
    return out


def short_script_label(script_name: str) -> str:
    """`GameRiver.Fight.BuffManager$$Add` -> `BuffManager.Add`."""
    if "$$" not in script_name:
        return script_name
    owner, member = script_name.split("$$", 1)
    owner = strip_generics(owner)
    short_owner = owner.rsplit(".", 1)[-1]
    return f"{short_owner}.{member}"


def scan_arm64_calls(
    slice_path: pathlib.Path,
    script_methods: list[dict],
) -> tuple[dict[int, str], dict[int, list[int]]]:
    """Scan arm64 `__TEXT` for direct `BL` / `B` edges between IL2CPP methods.

    Returns `(addr_to_script_name, caller_addr -> sorted unique callee_addrs)`.
    Captures both standard calls (`BL`) and tail calls (`B`) whose targets land
    on a known `ScriptMethod` address outside the caller's own bounds.
    """
    vmaddr, fileoff, filesize = zword_tool.macho_text_mapping(slice_path)
    text_end = vmaddr + filesize

    addr_to_name: dict[int, str] = {}
    for entry in script_methods:
        addr = entry.get("Address")
        if addr and addr not in addr_to_name:
            addr_to_name[int(addr)] = entry["Name"]

    unique_addrs = sorted(addr_to_name)
    with open(slice_path, "rb") as f:
        f.seek(fileoff)
        raw = f.read(filesize)

    words = array.array("I")
    words.frombytes(raw[: len(raw) & ~3])

    edges: dict[int, list[int]] = {}
    num_addrs = len(unique_addrs)
    for i, addr in enumerate(unique_addrs):
        if addr < vmaddr or addr >= text_end:
            continue
        nxt = unique_addrs[i + 1] if i + 1 < num_addrs else text_end
        end = min(nxt, addr + 65536, text_end)
        start_w = (addr - vmaddr) >> 2
        end_w = (end - vmaddr) >> 2
        seen: set[int] = set()
        pc = addr
        for w in words[start_w:end_w]:
            # BL (0x94000000) or B (0x14000000) imm26
            if (w & 0x7C000000) == 0x14000000:
                imm26 = w & 0x03FFFFFF
                if imm26 & 0x02000000:
                    imm26 -= 0x04000000
                target = pc + (imm26 << 2)
                if (target < addr or target >= end) and target in addr_to_name:
                    seen.add(target)
            pc += 4
        if seen:
            edges[addr] = sorted(seen)

    return addr_to_name, edges
