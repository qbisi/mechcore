#!/usr/bin/env python3
"""Decompile and inspect Mechabellum's arm64 binary with zword.

    python3 mechcore-tools/scripts/decomp/zword.py prepare [--game APP] [--build BUILD] [--slice PATH] [--force]
    python3 mechcore-tools/scripts/decomp/zword.py decompile [--build BUILD] [--out DIR] [--stdout] [--no-types] [--force] METHOD...
    python3 mechcore-tools/scripts/decomp/zword.py callers [--build BUILD] [--limit N] [--json] METHOD
    python3 mechcore-tools/scripts/decomp/zword.py callees [--build BUILD] [--limit N] [--json] METHOD
    python3 mechcore-tools/scripts/decomp/zword.py diff [--build BUILD] --since OLD [--raw] [--json] METHOD

`prepare` extracts the arm64 slice of `GameAssembly.dylib`, runs Il2CppDumper
for `dump.cs`, `script.json`, and `il2cpp.h`, flattens the IL2CPP C structs
against `dump.cs` offsets into a fast SQLite type index, imports the slice and
all IL2CPP symbols into the shared zword store (`work/decomp/zword-store-0.2.4/`),
and prepares zword's function and reference indexes.

`decompile` lazily loads the transitive type closure of each requested method
into zword, applies its C signature (with the unused trailing `MethodInfo *`
parameter trimmed so `__this->fields.*` resolves cleanly), decompiles it,
annotates IL2CPP interface vtable dispatches from `dump.cs`, and caches the
result under `work/decomp/<build>/zword/c/`.

zword, Il2CppDumper and its private .NET runtime are pinned by version and
SHA-256 below and fetched into `work/tools/` on first use.
"""

from __future__ import annotations

import argparse
import collections
import difflib
import hashlib
import json
import os
import pathlib
import plistlib
import re
import shutil
import sqlite3
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile

SCRIPTS_DIR = pathlib.Path(__file__).resolve().parents[1]
ROOT = SCRIPTS_DIR.parents[1]
sys.path.insert(0, str(SCRIPTS_DIR))
import build_data  # noqa: E402

DEFAULT_GAME = pathlib.Path.home() / (
    "Library/Application Support/Steam/steamapps/common/Mechabellum/Mechabellum.app"
)
BINARY = "Contents/Frameworks/GameAssembly.dylib"
METADATA = "Contents/Resources/Data/il2cpp_data/Metadata/global-metadata.dat"
SLICE_NAME = "GameAssembly-arm64.dylib"

ZWORD = {
    "name": "zword",
    "version": "0.2.4",
    "url": "https://github.com/sai2fast/zword/releases/download/v0.2.4/zword-v0.2.4-aarch64-apple-darwin.tar.gz",
    "sha256": "ed4fc73bfc40b5ebf6b3590a2a4677ba171c714743fe470ae47fe666f948d067",
    "file": "zword-v0.2.4-aarch64-apple-darwin.tar.gz",
    "subdir": "zword-v0.2.4-aarch64-apple-darwin",
}
IL2CPPDUMPER = {
    "name": "Il2CppDumper",
    "version": "6.7.46",
    "url": "https://github.com/Perfare/Il2CppDumper/releases/download/v6.7.46/Il2CppDumper-net6-v6.7.46.zip",
    "sha256": "db9bbbc538e33abfb057c7757ae5d6c1f16a05fdc0d13af8a5a67ea31faaba0c",
    "file": "Il2CppDumper-net6-v6.7.46.zip",
}

DOTNET = {
    "name": ".NET Runtime",
    "version": "8.0.34",
    "url": "https://builds.dotnet.microsoft.com/dotnet/Runtime/8.0.34/dotnet-runtime-8.0.34-osx-arm64.tar.gz",
    "sha256": "000fdfe324acbc9175577fbf2b8f57f6e38334546dacdd3ceaf41e94caf1de9c",
    "file": "dotnet-runtime-8.0.34-osx-arm64.tar.gz",
}

# Scalar field sizes in il2cpp.h; any other field is a pointer or a value type's `_o`.
SCALARS = {
    "bool": 1, "int8_t": 1, "uint8_t": 1, "int16_t": 2, "uint16_t": 2,
    "int32_t": 4, "uint32_t": 4, "float": 4, "int64_t": 8, "uint64_t": 8,
    "double": 8, "intptr_t": 8, "uintptr_t": 8,
}
THREAD_STATIC = 0x80000000

STRUCT_RE = re.compile(r"^struct (\w+)(?: : (\w+))? \{\n(.*?)^\};\n", re.M | re.S)
MEMBER_RE = re.compile(r"^\t(.+?)\s*\b(\w+);$", re.M)
BLOCK_RE = re.compile(
    r"^(?:#pragma pack\(push,\s*\d+\)\n)?(struct|union)\s+(\w+)\s*(?:\n)?\{.*?\n\};(?:\n#pragma pack\(pop\))?",
    re.M | re.S,
)
FIELD_TYPE_RE = re.compile(
    r"^\s*(?:const\s+)?(?:struct\s+|union\s+)?([A-Za-z_]\w*)(\s*\*+)?\s+",
    re.M,
)
IDENT_RE = re.compile(r"\b([A-Za-z_]\w*)\b")

# Per-build volatile tokens normalized when diffing zword pseudocode across builds.
C_NORMALIZE_PATTERNS = (
    (re.compile(r"\bsub_[0-9a-f]+\b"), "sub_ADDR"),
    (re.compile(r"\bg_[0-9a-f]+\b"), "g_ADDR"),
    (re.compile(r"\bs_[0-9a-f]+_(\d+)\b"), r"s_ADDR_\1"),
    (re.compile(r"\bL_[0-9a-f]+\b"), "L_ADDR"),
    (re.compile(r"\b0x[0-9a-fA-F]{4,}\b"), "0xADDR"),
)


def say(message: str) -> None:
    print(f"zword: {message}", flush=True)


def fail(message: str) -> None:
    print(f"zword: {message}", file=sys.stderr)
    sys.exit(1)


def work_root() -> pathlib.Path:
    """The main checkout's `work/`, whichever worktree this runs from."""
    try:
        common = subprocess.run(
            ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
            cwd=pathlib.Path(__file__).resolve().parent,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
        return pathlib.Path(common).parent / "work"
    except (OSError, subprocess.CalledProcessError):
        return ROOT / "work"


def store_path(work: pathlib.Path | None = None) -> pathlib.Path:
    base = work or work_root()
    return base / "decomp" / f"zword-store-{ZWORD['version']}"


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def build_of(app: pathlib.Path) -> str:
    plist = app / "Contents/Info.plist"
    if not plist.is_file():
        fail(f"{app}: no Contents/Info.plist")
    info = plistlib.loads(plist.read_bytes())
    build = info.get("CFBundleShortVersionString")
    if not build or not re.fullmatch(r"[0-9]+(\.[0-9]+)+", build):
        fail(f"{app}: no build number in CFBundleShortVersionString ({build!r})")
    return build


def fetch_tool(work: pathlib.Path, tool: dict[str, str]) -> pathlib.Path:
    tools = work / "tools"
    target = tools / tool["file"]
    if target.exists() and sha256(target) == tool["sha256"]:
        return target
    tools.mkdir(parents=True, exist_ok=True)
    say(f"downloading {tool['name']} {tool['version']}")
    partial = target.with_name(target.name + ".part")
    for attempt in range(5):
        try:
            with urllib.request.urlopen(tool["url"], timeout=120) as response, open(partial, "wb") as out:
                while block := response.read(1 << 20):
                    out.write(block)
            break
        except (urllib.error.URLError, OSError) as error:
            if attempt == 4:
                fail(f"cannot download {tool['url']}: {error}")
            time.sleep(3)
    if sha256(partial) != tool["sha256"]:
        partial.unlink(missing_ok=True)
        fail(f"{tool['url']} does not have the pinned SHA-256 {tool['sha256']}")
    os.replace(partial, target)
    return target


def zword_binary(work: pathlib.Path | None = None) -> pathlib.Path:
    base = work or work_root()
    directory = base / "tools" / f"zword-v{ZWORD['version']}"
    binary = directory / ZWORD["subdir"] / "zword"
    stamp = directory / ".sha256"
    if binary.is_file() and stamp.is_file() and stamp.read_text().strip() == ZWORD["sha256"]:
        return binary
    archive = fetch_tool(base, ZWORD)
    if not binary.is_file() or not stamp.is_file() or stamp.read_text().strip() != ZWORD["sha256"]:
        directory.mkdir(parents=True, exist_ok=True)
        if not binary.is_file():
            with tarfile.open(archive, "r:gz") as tar:
                tar.extractall(directory, filter="data")
        binary.chmod(0o755)
        stamp.write_text(ZWORD["sha256"] + "\n")
    return binary


def dotnet_binary(work: pathlib.Path) -> pathlib.Path:
    directory = work / "tools" / DOTNET["file"].removesuffix(".tar.gz")
    binary = directory / "dotnet"
    stamp = directory / ".sha256"
    if binary.is_file() and stamp.is_file() and stamp.read_text().strip() == DOTNET["sha256"]:
        return binary
    archive = fetch_tool(work, DOTNET)
    stamp.unlink(missing_ok=True)
    with tarfile.open(archive, "r:gz") as tar:
        tar.extractall(directory, filter="data")
    binary.chmod(0o755)
    stamp.write_text(DOTNET["sha256"] + "\n")
    return binary


def il2cppdumper(work: pathlib.Path | None = None) -> pathlib.Path:
    base = work or work_root()
    archive = fetch_tool(base, IL2CPPDUMPER)
    directory = base / "tools" / f"Il2CppDumper-v{IL2CPPDUMPER['version']}"
    stamp = directory / ".sha256"
    if not stamp.exists() or stamp.read_text().strip() != IL2CPPDUMPER["sha256"]:
        with zipfile.ZipFile(archive) as zipped:
            zipped.extractall(directory)
        config = directory / "config.json"
        settings = json.loads(config.read_text(encoding="utf-8-sig"))
        settings["RequireAnyKey"] = False
        config.write_text(json.dumps(settings, indent=2))
        stamp.write_text(IL2CPPDUMPER["sha256"] + "\n")
    return directory / "Il2CppDumper.dll"


def run_zword(args: list[str], *, work: pathlib.Path | None = None, text_only: bool = False) -> object:
    binary = zword_binary(work)
    store = store_path(work)
    command = [str(binary), *args, "--store", str(store)]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise RuntimeError(f"zword {' '.join(args[:2])} failed (rc={result.returncode}): {detail[:400]}")
    if text_only:
        return result.stdout
    return json.loads(result.stdout)


# --- flattened il2cpp.h layout ----------------------------------------------

def fixed(name: str) -> str:
    """A C# name as Il2CppDumper writes it in C."""
    return re.sub(r"\W", "_", name)


class FieldOffsets:
    """`dump.cs`'s field offsets, looked up by il2cpp.h's struct name."""

    TYPE = re.compile(r"^(?:[a-z]+ )*(class|struct) (\S+) (?::.*)?// TypeDefIndex")
    FIELD = re.compile(r"^\t(.*?) (\S+); // 0x([0-9A-F]+)$")

    def __init__(self, dump: pathlib.Path):
        self.named: dict[str, list[dict]] = {}
        self.nested: dict[str, list[dict]] = {}
        pending: dict[str, list[tuple[str, dict]]] = {}
        namespace = None
        found = None
        with open(dump, encoding="utf-8") as lines:
            for line in lines:
                if line.startswith("// Namespace: "):
                    namespace = line[len("// Namespace: "):].strip()
                elif (match := self.TYPE.match(line)) is not None:
                    kind, name = match.groups()
                    if re.search(r"\w<", name):
                        continue
                    found = {"class": kind == "class", "instance": [], "static": []}
                    if namespace or "." not in name:
                        for inner, nested in pending.pop(name, []) + [(name, found)]:
                            key = fixed(f"{namespace}.{inner}" if namespace else inner)
                            self.named.setdefault(key, []).append(nested)
                    else:
                        pending.setdefault(name.split(".")[0], []).append((name, found))
                elif line.startswith("}"):
                    found = None
                elif found is not None and (field := self.FIELD.match(line)) is not None:
                    modifiers, name, offset = field.groups()
                    kind = "static" if re.search(r"\bstatic\b", modifiers) else "instance"
                    found[kind].append((fixed(name), int(offset, 16)))
        for nested in pending.values():
            for name, found in nested:
                self.nested.setdefault(fixed(name), []).append(found)

    def of(self, struct_name: str, members: list[tuple[str, str]]) -> list[int] | None:
        if struct_name.endswith("_StaticFields"):
            name, kind = struct_name[: -len("_StaticFields")], "static"
        elif struct_name.endswith("_Fields"):
            name, kind = struct_name[: -len("_Fields")], "instance"
        else:
            return None
        names = [member for _, member in members]
        answers = set()
        for found in self.candidates(name):
            fields = found[kind]
            if len(fields) == len(names) and all(
                member in (field, "_" + field) for (field, _), member in zip(fields, names)
            ):
                base = 0x10 if found["class"] and kind == "instance" else 0
                answers.add(tuple(offset - base for _, offset in fields))
        return list(answers.pop()) if len(answers) == 1 else None

    def candidates(self, name: str):
        names = [name]
        if (numbered := re.fullmatch(r"(\w+)_\d+", name)) is not None:
            names.append(numbered.group(1))
        for candidate in names:
            yield from self.named.get(candidate, [])
            parts = candidate.split("_")
            for start in range(1, len(parts)):
                yield from self.nested.get("_".join(parts[start:]), [])


class Layout:
    """Where C puts a struct's members, and the struct's size and alignment."""

    def __init__(self, offsets, size, align, pack=None):
        self.offsets, self.size, self.align, self.pack = offsets, size, align, pack

    @staticmethod
    def natural(members):
        offsets, end, align = [], 0, 1
        for *_, size, alignment in members:
            end = -(-end // alignment) * alignment
            offsets.append(end)
            end += size
            align = max(align, alignment)
        return Layout(offsets, -(-end // align) * align, align)

    @staticmethod
    def place(members):
        items, end = [], 0
        for index, (kind, member, offset, size, align) in enumerate(members):
            if offset is None:
                offset = -(-end // align) * align
            items.append((offset, index, f"{kind} {member};", size, align))
            end = offset + size
        items.sort()
        for pack in (8, 4, 2, 1):
            written = Layout.struct(items, 0, pack, "\t")
            if written is not None:
                lines, size, align = written
                offsets = [offset for offset, *_ in sorted(items, key=lambda item: item[1])]
                return "".join(lines), Layout(offsets, size, align, None if pack == 8 else pack)
        return None

    @staticmethod
    def struct(items, start, pack, indent):
        lines, end, align = [], 0, 1
        for cluster in Layout.clusters(items):
            at = cluster[0][0] - start
            if len(cluster) == 1:
                _, _, line, size, alignment = cluster[0]
                written = [indent + line + "\n"]
                alignment = min(alignment, pack)
            else:
                union = Layout.union(cluster, pack, indent)
                if union is None:
                    return None
                written, size, alignment = union
            if at < end or at % alignment:
                return None
            if at > end:
                lines.append(f"{indent}uint8_t _gap_{start + end:x}[{at - end}];\n")
            lines += written
            end = at + size
            align = max(align, alignment)
        return lines, -(-end // align) * align, align

    @staticmethod
    def union(cluster, pack, indent):
        start = cluster[0][0]
        runs = []
        for item in cluster:
            for run in runs:
                if run[-1][0] + run[-1][3] <= item[0]:
                    run.append(item)
                    break
            else:
                runs.append([item])
        lines, size, align = [f"{indent}union {{\n"], 0, 1
        for run in runs:
            if len(run) == 1 and run[0][0] == start:
                _, _, line, length, alignment = run[0]
                lines.append(f"{indent}\t{line}\n")
                alignment = min(alignment, pack)
            else:
                written = Layout.struct(run, start, pack, indent + "\t\t")
                if written is None:
                    return None
                body, length, alignment = written
                name = run[0][2].rstrip(";").split()[-1]
                lines += [f"{indent}\tstruct {{\n", *body, f"{indent}\t}} as_{name};\n"]
            size, align = max(size, length), max(align, alignment)
        lines.append(f"{indent}}} at_{start:x};\n")
        return lines, -(-size // align) * align, align

    @staticmethod
    def clusters(items):
        cluster, end = [], None
        for item in items:
            if cluster and item[0] >= end:
                yield cluster
                cluster = []
            if not cluster:
                end = item[0] + item[3]
            cluster.append(item)
            end = max(end, item[0] + item[3])
        if cluster:
            yield cluster


class Header:
    """il2cpp.h's structs, flattened and laid out as `dump.cs` has them."""

    def __init__(self, source: str, offsets: FieldOffsets):
        self.offsets = offsets
        self.structs = {
            name: (base or None, MEMBER_RE.findall(body))
            for name, base, body in STRUCT_RE.findall(source)
        }
        self.flat: dict[str, list] = {}
        self.bodies: dict[str, str] = {}
        self.layouts: dict[str, Layout] = {}
        self.checked = 0
        self.moved: list[str] = []
        self.unplaced: list[str] = []

    def write(self, found: re.Match) -> str:
        name = found.group(1)
        if not name.endswith("Fields"):
            return f"struct {name} {{\n{found.group(3)}}};\n"
        return self.body(name)

    def members(self, name: str):
        if name in self.flat:
            return self.flat[name]
        base, own = self.structs[name]
        offsets = self.offsets.of(name, own) or [None] * len(own)
        members = [(kind, member, offset) for (kind, member), offset in zip(own, offsets)]
        if base is not None:
            if base not in self.structs:
                fail(f"il2cpp.h: {name} derives from {base}, which it does not define")
            names = {member for _, member in own}
            taken = names | {member for _, member, _ in self.members(base)}
            inherited = []
            for kind, member, offset in self.members(base):
                if member in names:
                    renamed = f"base_{member}"
                    while renamed in taken:
                        renamed = f"base_{renamed}"
                    taken.add(renamed)
                    member = renamed
                inherited.append((kind, member, offset))
            members = inherited + members
        members = [member for member in members if (member[2] or 0) < THREAD_STATIC]
        if not members and self.is_value_type(name):
            members = [("uint8_t", "_empty", None)]
        self.flat[name] = members
        return members

    def is_value_type(self, name: str) -> bool:
        if not name.endswith("_Fields"):
            return False
        boxed = self.structs.get(name[: -len("_Fields")] + "_o")
        return boxed is not None and all(member != "klass" for _, member in boxed[1])

    def body(self, name: str) -> str:
        if name in self.bodies:
            return self.bodies[name]
        members = self.members(name)
        sized = [(kind, member, offset) + self.size(kind) for kind, member, offset in members]
        natural = Layout.natural(sized)
        wanted = [offset for _, _, offset, _, _ in sized]
        if any(offset is not None for offset in wanted):
            self.checked += 1
        if all(want in (None, have) for want, have in zip(wanted, natural.offsets)):
            text = "".join(f"\t{kind} {member};\n" for kind, member, *_ in sized)
            layout = natural
        else:
            placed = Layout.place(sized)
            if placed is None:
                self.unplaced.append(name)
                text = "".join(f"\t{kind} {member};\n" for kind, member, *_ in sized)
                layout = natural
            else:
                self.moved.append(name)
                text, layout = placed
        pack = "" if layout.pack is None else f"#pragma pack(push, {layout.pack})\n"
        self.bodies[name] = (
            f"{pack}struct {name} {{\n{text}}};\n" + ("#pragma pack(pop)\n" if pack else "")
        )
        self.layouts[name] = layout
        return self.bodies[name]

    def size(self, kind: str) -> tuple[int, int]:
        if kind.endswith("*"):
            return 8, 8
        if kind in SCALARS:
            return SCALARS[kind], SCALARS[kind]
        name = kind.removeprefix("struct ").strip()
        if name not in self.layouts:
            if name not in self.structs:
                fail(f"il2cpp.h: a field has type {kind}, which it does not define")
            if name.endswith("Fields"):
                self.body(name)
            else:
                members = self.structs[name][1]
                self.layouts[name] = Layout.natural(
                    [(kind, member, None) + self.size(kind) for kind, member in members]
                )
        layout = self.layouts[name]
        return layout.size, layout.align


def build_flattened_header(dumper_dir: pathlib.Path, target: pathlib.Path) -> str:
    """Flatten `il2cpp.h` against `dump.cs` offsets for zword's C parser."""
    source = (dumper_dir / "il2cpp.h").read_text(encoding="utf-8", errors="replace")
    header = Header(source, FieldOffsets(dumper_dir / "dump.cs"))
    flattened = STRUCT_RE.sub(header.write, source)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(flattened, encoding="utf-8")
    say(
        f"{header.checked} structs checked against dump.cs, {len(header.moved)} laid out at its offsets"
        + (f", {len(header.unplaced)} unplaced: {', '.join(header.unplaced[:5])}" if header.unplaced else "")
    )
    return flattened


# --- interface slots from dump.cs -------------------------------------------

def parse_interface_slots(dump: pathlib.Path) -> dict[tuple[str, int], str]:
    """Map `(interface_key, slot)` -> `method_name` from `dump.cs`.

    Stores both plain names (`GameRiver.Fight.IFightGroup`) and generic arity
    keys (`System.Collections.Generic.IReadOnlyCollection`1` for `<T>`).
    """
    type_re = re.compile(r"^(?:[a-z]+ )*interface ([^\s:<{]+)(?:<([^>]+)>)?")
    slot_re = re.compile(r"Slot: (\d+)")
    slots: dict[tuple[str, int], str] = {}
    namespace = None
    interface_key = None
    pending = None
    with open(dump, encoding="utf-8", errors="replace") as lines:
        for line in lines:
            if line.startswith("// Namespace: "):
                namespace = line[len("// Namespace: "):].strip()
                continue
            if (found := type_re.match(line)) is not None:
                raw_name, generic_args = found.groups()
                fq = f"{namespace}.{raw_name}" if namespace else raw_name
                if generic_args:
                    arity = generic_args.count(",") + 1
                    interface_key = f"{fq}`{arity}"
                else:
                    interface_key = fq
                continue
            if interface_key is None:
                continue
            if line.startswith("}"):
                interface_key = None
                pending = None
                continue
            if (slot := slot_re.search(line)) is not None:
                pending = int(slot.group(1))
                continue
            if pending is not None and "(" in line:
                method = line.strip().split("(", 1)[0].split()[-1]
                slots[(interface_key, pending)] = method
                pending = None
    return slots


def _split_generic_args(text: str) -> list[str]:
    parts, depth, start = [], 0, 0
    for idx, ch in enumerate(text):
        if ch == "<":
            depth += 1
        elif ch == ">":
            depth -= 1
        elif ch == "," and depth == 0:
            parts.append(text[start:idx].strip())
            start = idx + 1
    parts.append(text[start:].strip())
    return [p for p in parts if p]


def normalize_interface_key(typeinfo_prefix: str) -> str:
    """Convert `System.Collections.Generic.IReadOnlyCollection<Foo>` -> `...IReadOnlyCollection`1`."""
    if "<" not in typeinfo_prefix or not typeinfo_prefix.endswith(">"):
        return typeinfo_prefix
    base, rest = typeinfo_prefix.split("<", 1)
    args = _split_generic_args(rest[:-1])
    return f"{base}`{len(args)}"


class InterfaceAnnotator:
    """Annotate zword's slow-path and inline IL2CPP interface vtable dispatches."""

    BIND_RE = re.compile(
        r"\b(?:uint64_t\s+)?(v\d+)\s*=\s*([A-Za-z_][\w.<>, \[\]`$+]*?)_TypeInfo\s*;"
    )
    SLOW_RE = re.compile(
        r"(sub_[0-9a-f]+\(\s*[^,()]+,\s*([A-Za-z_][\w.<>, \[\]`$+]*?)\s*,\s*(0x[0-9a-fA-F]+|\d+)\s*\))"
    )
    INLINE_CMP_RE = re.compile(
        r"if\s*\(\s*\*\(uint64_t\*\)\w+\s*==\s*([A-Za-z_][\w.<>, \[\]`$+]*?)\s*\)"
    )
    INLINE_SLOT_RE = re.compile(
        r"\+\s*8\)(?:\s*\+\s*(0x[0-9a-fA-F]+|\d+)\s*\))?\s*<<\s*4\)"
    )
    INLINE_VTABLE_RE = re.compile(
        r"\*\(uint64_t\*\)\(\w+\s*\+\s*(0x[0-9a-fA-F]+)\)\)\("
    )
    INLINE_REACH = 4
    VTABLE_BASE = 0x138

    def __init__(self, slots: dict[tuple[str, int], str]):
        self.slots = slots

    def lookup(self, raw_iface: str, slot: int) -> str | None:
        key = normalize_interface_key(raw_iface)
        method = self.slots.get((key, slot))
        if method is not None:
            return f"{raw_iface}.{method}"
        # Try matching with underscores replaced by dots when sanitized.
        return None

    def annotate(self, text: str) -> str:
        lines = text.splitlines()
        bound: dict[str, str] = {}
        out: list[str] = []
        pending_iface: tuple[str, int] | None = None  # (iface_name, expires_at_idx)

        for idx, line in enumerate(lines):
            if (m := self.BIND_RE.search(line)) is not None:
                bound[m.group(1)] = m.group(2).strip()

            def slow_sub(match: re.Match) -> str:
                call_text, arg2, slot_str = match.group(1), match.group(2).strip(), match.group(3)
                iface = arg2[:-len("_TypeInfo")] if arg2.endswith("_TypeInfo") else bound.get(arg2)
                if not iface:
                    return call_text
                resolved = self.lookup(iface, int(slot_str, 0))
                if resolved is None or f"/* {resolved} */" in line:
                    return call_text
                return f"{call_text} /* {resolved} */"

            line = self.SLOW_RE.sub(slow_sub, line)

            if (cmp_m := self.INLINE_CMP_RE.search(line)) is not None:
                rhs = cmp_m.group(1).strip()
                iface = rhs[:-len("_TypeInfo")] if rhs.endswith("_TypeInfo") else bound.get(rhs)
                if iface:
                    pending_iface = (iface, idx + self.INLINE_REACH)
            elif pending_iface is not None:
                iface, expires = pending_iface
                if idx > expires:
                    pending_iface = None
                elif (slot_m := self.INLINE_SLOT_RE.search(line)) is not None:
                    slot = int(slot_m.group(1), 0) if slot_m.group(1) else 0
                    resolved = self.lookup(iface, slot)
                    if resolved is not None and f"/* {resolved} */" not in line:
                        line = f"{line} /* {resolved} */"
                    pending_iface = None
                elif (vt_m := self.INLINE_VTABLE_RE.search(line)) is not None:
                    offset = int(vt_m.group(1), 16)
                    if offset >= self.VTABLE_BASE and (offset - self.VTABLE_BASE) % 0x10 == 0:
                        slot = (offset - self.VTABLE_BASE) // 0x10
                        resolved = self.lookup(iface, slot)
                        if resolved is not None and f"/* {resolved} */" not in line:
                            line = f"{line} /* {resolved} */"
                    pending_iface = None

            out.append(line)
        return "\n".join(out) + ("\n" if text.endswith("\n") else "")


# --- per-build meta.sqlite --------------------------------------------------

def method_short_name(full_name: str) -> str:
    """`GameRiver.Fight.FightCoreSystem$$IsStepFinish` -> `FightCoreSystem.IsStepFinish`."""
    if "$$" not in full_name:
        return full_name
    owner, member = full_name.split("$$", 1)
    short_owner = owner.rsplit(".", 1)[-1]
    return f"{short_owner}.{member}"


def build_meta_db(
    dumper_dir: pathlib.Path,
    flattened_h: str,
    meta_db_path: pathlib.Path,
    script: dict,
) -> None:
    """Build `zword/meta.sqlite` for millisecond lookups of types, methods, and slots."""
    partial = meta_db_path.with_name(meta_db_path.name + ".part")
    partial.unlink(missing_ok=True)
    meta_db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(partial)
    conn.executescript("""
        CREATE TABLE types (
            name TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            body TEXT NOT NULL,
            value_deps TEXT NOT NULL,
            ptr_deps TEXT NOT NULL
        );
        CREATE TABLE methods (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            short_name TEXT NOT NULL,
            address INTEGER NOT NULL,
            signature TEXT NOT NULL
        );
        CREATE TABLE interface_slots (
            iface TEXT NOT NULL,
            slot INTEGER NOT NULL,
            method TEXT NOT NULL,
            PRIMARY KEY (iface, slot)
        );
        CREATE TABLE defined_types (name TEXT PRIMARY KEY);
        CREATE TABLE applied_sigs (address INTEGER PRIMARY KEY, signature TEXT NOT NULL);
    """)

    # Index struct/union blocks and their direct value/pointer dependencies.
    blocks: dict[str, tuple[str, str]] = {}
    for match in BLOCK_RE.finditer(flattened_h):
        blocks[match.group(2)] = (match.group(1), match.group(0))

    type_rows = []
    for name, (kind, body) in blocks.items():
        inner = body.split("{", 1)[1]
        vdeps: list[str] = []
        pdeps: list[str] = []
        vseen: set[str] = set()
        pseen: set[str] = set()
        for fm in FIELD_TYPE_RE.finditer(inner):
            dep, stars = fm.group(1), fm.group(2)
            if dep == name or dep not in blocks:
                continue
            if stars:
                if dep not in pseen:
                    pseen.add(dep)
                    pdeps.append(dep)
            else:
                if dep not in vseen:
                    vseen.add(dep)
                    vdeps.append(dep)
        type_rows.append((name, kind, body, json.dumps(vdeps), json.dumps(pdeps)))
    conn.executemany("INSERT OR REPLACE INTO types VALUES (?,?,?,?,?)", type_rows)

    method_rows = [
        (
            m["Name"],
            method_short_name(m["Name"]),
            int(m["Address"]),
            m.get("Signature", ""),
        )
        for m in script.get("ScriptMethod", [])
        if m.get("Address")
    ]
    conn.executemany(
        "INSERT INTO methods (name, short_name, address, signature) VALUES (?,?,?,?)",
        method_rows,
    )

    slots = parse_interface_slots(dumper_dir / "dump.cs")
    conn.executemany(
        "INSERT OR REPLACE INTO interface_slots VALUES (?,?,?)",
        [(iface, slot, method) for (iface, slot), method in slots.items()],
    )

    conn.executescript("""
        CREATE INDEX methods_name ON methods(name);
        CREATE INDEX methods_short_name ON methods(short_name);
        CREATE INDEX methods_address ON methods(address);
    """)
    conn.commit()
    conn.close()
    os.replace(partial, meta_db_path)


def write_symbols_nm(script: dict, target: pathlib.Path) -> int:
    """Write an nm-style symbol list for `zword interop-import --format symbols`."""
    seen: set[int] = set()
    lines: list[str] = []
    for entry in script.get("ScriptMethod", []):
        addr = entry.get("Address")
        if addr and addr not in seen:
            seen.add(addr)
            lines.append(f"{addr:016x} T {entry['Name'].replace(' ', '_')}")
    for section in ("ScriptMetadata", "ScriptMetadataMethod"):
        for entry in script.get(section, []):
            addr = entry.get("Address")
            name = entry.get("Name")
            if addr and name and addr not in seen:
                seen.add(addr)
                lines.append(f"{addr:016x} D {name.replace(' ', '_')}")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return len(lines)


# --- prepare ----------------------------------------------------------------

def prepare_build(
    *,
    app: pathlib.Path | None = None,
    build_dir: pathlib.Path,
    slice_path: pathlib.Path | None = None,
    work: pathlib.Path | None = None,
    force: bool = False,
) -> dict:
    """Extract arm64 slice (if needed), run Il2CppDumper, import & prepare in zword."""
    base_work = work or work_root()
    build = build_dir.name
    dumper_dir = build_dir / "il2cppdumper"
    zword_dir = build_dir / "zword"
    manifest_path = build_dir / "zword-manifest.json"
    meta_db_path = zword_dir / "meta.sqlite"

    if slice_path is None:
        slice_path = base_work / "inputs" / build / SLICE_NAME
    if force or not slice_path.is_file():
        if app is None or not (app / BINARY).is_file():
            fail(f"no arm64 slice at {slice_path} and no game binary under {app}")
        say("extracting arm64 slice")
        slice_path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            ["lipo", str(app / BINARY), "-thin", "arm64", "-output", str(slice_path)],
            check=True,
        )

    if force or not all((dumper_dir / name).is_file() for name in ("script.json", "il2cpp.h", "dump.cs")):
        if app is None or not (app / METADATA).is_file():
            fail(f"no Il2CppDumper output in {dumper_dir} and no game metadata under {app}")
        say("running Il2CppDumper")
        dumper_dir.mkdir(parents=True, exist_ok=True)
        dll = il2cppdumper(base_work)
        dotnet = dotnet_binary(base_work)
        subprocess.run(
            [str(dotnet), str(dll), str(slice_path), str(app / METADATA), str(dumper_dir) + "/"],
            check=True,
            cwd=dumper_dir,
            env=dict(os.environ, DOTNET_ROLL_FORWARD="Major"),
            stdout=subprocess.DEVNULL,
        )

    script = json.loads((dumper_dir / "script.json").read_text(encoding="utf-8"))
    flat_h_path = zword_dir / "il2cpp_zword.h"
    if force or not flat_h_path.is_file() or not meta_db_path.is_file():
        say("flattening il2cpp.h and building zword/meta.sqlite")
        flattened = build_flattened_header(dumper_dir, flat_h_path)
        build_meta_db(dumper_dir, flattened, meta_db_path, script)

    symbols_path = zword_dir / "symbols.nm"
    symbols_count = write_symbols_nm(script, symbols_path)

    say("importing arm64 slice into zword store")
    imp = run_zword(["import", str(slice_path)], work=base_work)
    assert isinstance(imp, dict)
    binary_id = imp["binary_id"]

    say(f"importing {symbols_count} IL2CPP symbols into zword")
    run_zword(
        [
            "interop-import",
            binary_id,
            str(symbols_path),
            "--format",
            "symbols",
            "--on-conflict",
            "overwrite",
            "--allow-other-binary",
        ],
        work=base_work,
    )

    say("preparing zword function and reference indexes")
    run_zword(["prepare", binary_id, "--wait", "--no-strings"], work=base_work)

    # Clear cached decompiled files and applied-type tracking when re-preparing.
    if force:
        shutil.rmtree(zword_dir / "c", ignore_errors=True)
        conn = sqlite3.connect(meta_db_path)
        conn.execute("DELETE FROM defined_types")
        conn.execute("DELETE FROM applied_sigs")
        conn.commit()
        conn.close()

    rel_slice: str
    try:
        rel_slice = str(slice_path.resolve().relative_to(base_work.resolve()))
    except ValueError:
        rel_slice = str(slice_path.resolve())

    manifest = {
        "build": build,
        "zword_version": ZWORD["version"],
        "il2cppdumper_version": IL2CPPDUMPER["version"],
        "binary_id": binary_id,
        "slice_path": rel_slice,
        "slice_sha256": sha256(slice_path),
        "symbols_count": symbols_count,
    }
    manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    say(f"ready: {build} (binary_id={binary_id[:16]}...)")
    return manifest


def load_manifest(build: str, *, work: pathlib.Path | None = None) -> tuple[pathlib.Path, dict]:
    base_work = work or work_root()
    build_dir = base_work / "decomp" / build
    manifest_path = build_dir / "zword-manifest.json"
    if not manifest_path.is_file():
        fail(
            f"no zword-manifest.json for build {build} at {manifest_path}; "
            f"run `python3 mechcore-tools/scripts/decomp/zword.py prepare` first"
        )
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    return build_dir, manifest


def open_meta(build_dir: pathlib.Path, *, readonly: bool = True) -> sqlite3.Connection:
    db_path = build_dir / "zword" / "meta.sqlite"
    if not db_path.is_file():
        fail(f"no zword/meta.sqlite at {db_path}; rerun `zword.py prepare`")
    if readonly:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    else:
        conn = sqlite3.connect(db_path)
    conn.row_factory = sqlite3.Row
    return conn


# --- method resolution & lazy typing ----------------------------------------

def resolve_methods(conn: sqlite3.Connection, spec: str) -> list[dict]:
    """Resolve `0xADDR`, `Namespace.Class$$Method`, `Namespace.Class.Method`, or `Class.Method`."""
    if re.fullmatch(r"0x[0-9a-fA-F]+", spec):
        addr = int(spec, 16)
        rows = conn.execute(
            "SELECT name, address, signature FROM methods WHERE address = ? ORDER BY id",
            (addr,),
        ).fetchall()
        if rows:
            return [dict(r) for r in rows]
        return [{"name": f"sub_{addr:x}", "address": addr, "signature": ""}]

    if "$$" in spec:
        rows = conn.execute(
            "SELECT name, address, signature FROM methods WHERE name = ? ORDER BY id",
            (spec,),
        ).fetchall()
        return [dict(r) for r in rows]

    if "." in spec:
        owner, member = spec.rsplit(".", 1)
        exact = f"{owner}$${member}"
        rows = conn.execute(
            "SELECT name, address, signature FROM methods WHERE name = ? OR name LIKE ? ORDER BY name, id",
            (exact, f"%.{exact}"),
        ).fetchall()
        if rows:
            return [dict(r) for r in rows]
        rows = conn.execute(
            "SELECT name, address, signature FROM methods WHERE short_name = ? ORDER BY name, id",
            (spec,),
        ).fetchall()
        return [dict(r) for r in rows]

    rows = conn.execute(
        "SELECT name, address, signature FROM methods WHERE name LIKE ? ORDER BY name, id",
        (f"%$${spec}",),
    ).fetchall()
    return [dict(r) for r in rows]


def sanitize_signature(raw_sig: str) -> str | None:
    """Trim trailing `const MethodInfo* method` and name any anonymous parameters."""
    sig = raw_sig.strip().rstrip(";").strip()
    if not sig or "(" not in sig or not sig.endswith(")"):
        return None
    head, params_str = sig.split("(", 1)
    params_str = params_str[:-1].strip()
    if not params_str:
        return f"{head.strip()}(void)"
    raw_params = [p.strip() for p in params_str.split(",") if p.strip()]
    # Drop trailing unused `const MethodInfo* method` so zword maps `__this` cleanly.
    if raw_params and re.fullmatch(r"const\s+MethodInfo\s*\*\s*\w*", raw_params[-1]):
        raw_params.pop()
    if not raw_params:
        return f"{head.strip()}(void)"
    cleaned = []
    for idx, param in enumerate(raw_params):
        # Detect unnamed parameter like `uint8_t` or `System_Byte_array*`.
        if re.search(r"(\*|\b(?:bool|void|float|double|int\d+_t|uint\d+_t|intptr_t|uintptr_t|size_t|_o|_c|_array))$", param):
            cleaned.append(f"{param} arg_{idx}")
        elif len(param.split()) == 1:
            cleaned.append(f"{param} arg_{idx}")
        else:
            cleaned.append(param)
    return f"{head.strip()}({', '.join(cleaned)})"


def build_type_closure(
    conn: sqlite3.Connection,
    root_names: list[str],
    *,
    max_ptr_depth: int = 1,
) -> tuple[str, list[str]]:
    """Query `meta.sqlite` for the minimal C header defining `root_names`."""
    needed: dict[str, int] = {}
    rows_cache: dict[str, tuple[str, str, list[str], list[str]]] = {}
    forward: set[str] = set()

    def fetch_type(name: str):
        if name in rows_cache:
            return rows_cache[name]
        row = conn.execute(
            "SELECT kind, body, value_deps, ptr_deps FROM types WHERE name = ?",
            (name,),
        ).fetchone()
        if row is None:
            return None
        val = (row["kind"], row["body"], json.loads(row["value_deps"]), json.loads(row["ptr_deps"]))
        rows_cache[name] = val
        return val

    queue: collections.deque[tuple[str, int]] = collections.deque()
    for name in root_names:
        if fetch_type(name) is not None:
            queue.append((name, 0))

    while queue:
        name, depth = queue.popleft()
        if name in needed and needed[name] <= depth:
            continue
        needed[name] = depth
        entry = fetch_type(name)
        if entry is None:
            continue
        _, _, vdeps, pdeps = entry
        for dep in vdeps:
            if fetch_type(dep) is not None:
                queue.append((dep, depth))
        for dep in pdeps:
            if fetch_type(dep) is None:
                continue
            if depth < max_ptr_depth:
                queue.append((dep, depth + 1))
            else:
                forward.add(dep)

    if not needed:
        return "", []

    # Topological sort on by-value dependencies.
    visited: set[str] = set()
    order: list[str] = []

    def visit(name: str) -> None:
        if name in visited:
            return
        visited.add(name)
        entry = rows_cache.get(name)
        if entry is not None:
            for dep in entry[2]:
                if dep in needed and dep != name:
                    visit(dep)
        order.append(name)

    for name in sorted(needed):
        visit(name)

    out = [
        "typedef void(*Il2CppMethodPointer)();",
        "typedef void*(*InvokerMethod)(Il2CppMethodPointer, const void*, void*, void**);",
    ]
    for name in sorted(set(order) | forward):
        entry = fetch_type(name)
        if entry is not None:
            out.append(f"typedef {entry[0]} {name} {name};")
    for name in order:
        out.append(rows_cache[name][1])
    return "\n".join(out) + "\n", order


def ensure_method_typed(
    build_dir: pathlib.Path,
    binary_id: str,
    method: dict,
    *,
    work: pathlib.Path | None = None,
    force: bool = False,
) -> None:
    """Lazily define transitive struct closure and apply method signature in zword."""
    sig = sanitize_signature(method.get("signature", ""))
    if not sig:
        return
    addr = int(method["address"])
    conn = open_meta(build_dir, readonly=False)
    try:
        if not force:
            applied = conn.execute(
                "SELECT signature FROM applied_sigs WHERE address = ?",
                (addr,),
            ).fetchone()
            if applied is not None and applied["signature"] == sig:
                return

        candidates = list(dict.fromkeys(IDENT_RE.findall(sig)))
        c_header, defined_names = build_type_closure(conn, candidates, max_ptr_depth=1)
        if defined_names:
            already = {
                r[0]
                for r in conn.execute(
                    f"SELECT name FROM defined_types WHERE name IN ({','.join('?' * len(defined_names))})",
                    defined_names,
                ).fetchall()
            }
            if force or len(already) < len(defined_names):
                with tempfile.NamedTemporaryFile("w", suffix=".h", delete=False, encoding="utf-8") as tmp:
                    tmp.write(c_header)
                    tmp_path = pathlib.Path(tmp.name)
                try:
                    run_zword(
                        ["types-define", binary_id, "--file", str(tmp_path), "--replace"],
                        work=work,
                    )
                    conn.executemany(
                        "INSERT OR REPLACE INTO defined_types VALUES (?)",
                        [(n,) for n in defined_names],
                    )
                    conn.commit()
                finally:
                    tmp_path.unlink(missing_ok=True)

        run_zword(
            ["types-apply", binary_id, "--address", f"0x{addr:x}", "--signature", sig],
            work=work,
        )
        conn.execute(
            "INSERT OR REPLACE INTO applied_sigs VALUES (?, ?)",
            (addr, sig),
        )
        conn.commit()
    except RuntimeError as err:
        print(f"zword: warning: typing {method['name']} skipped ({err})", file=sys.stderr)
    finally:
        conn.close()


def safe_filename(name: str) -> str:
    return re.sub(r"[^A-Za-z0-9_.$-]+", "_", name)


def load_annotator(build_dir: pathlib.Path) -> InterfaceAnnotator:
    conn = open_meta(build_dir, readonly=True)
    try:
        rows = conn.execute("SELECT iface, slot, method FROM interface_slots").fetchall()
    finally:
        conn.close()
    return InterfaceAnnotator({(r["iface"], int(r["slot"])): r["method"] for r in rows})


def decompile_build_methods(
    build: str,
    wanted: list[str],
    *,
    work: pathlib.Path | None = None,
    use_types: bool = True,
    force: bool = False,
) -> tuple[list[dict], list[str]]:
    """Decompile `wanted` methods in `build`, returning `([entry...], unknown)`."""
    build_dir, manifest = load_manifest(build, work=work)
    binary_id = manifest["binary_id"]
    cache_dir = build_dir / "zword" / "c"
    cache_dir.mkdir(parents=True, exist_ok=True)

    conn = open_meta(build_dir, readonly=True)
    resolved: list[dict] = []
    unknown: list[str] = []
    seen_addrs: set[int] = set()
    try:
        for spec in wanted:
            matches = resolve_methods(conn, spec)
            if not matches:
                unknown.append(spec)
                continue
            for m in matches:
                if m["address"] not in seen_addrs:
                    seen_addrs.add(m["address"])
                    resolved.append(m)
    finally:
        conn.close()

    annotator = load_annotator(build_dir)
    # Disambiguate overloads with the same Name by 1-based index.
    counts = collections.Counter(m["name"] for m in resolved)
    seen_name_idx: dict[str, int] = {}
    results: list[dict] = []

    for m in resolved:
        base = safe_filename(m["name"])
        if counts[m["name"]] > 1:
            idx = seen_name_idx.get(m["name"], 0) + 1
            seen_name_idx[m["name"]] = idx
            cache_file = cache_dir / f"{base}.{idx}.c"
        else:
            cache_file = cache_dir / f"{base}.c"

        cached = False
        if use_types and not force and cache_file.is_file():
            text = cache_file.read_text(encoding="utf-8")
            cached = True
        else:
            if use_types:
                ensure_method_typed(build_dir, binary_id, m, work=work, force=force)
            zword_args = [
                "decompile",
                binary_id,
                f"0x{m['address']:x}",
                "--text",
                "--max-bytes",
                "1048576",
            ]
            if not use_types:
                zword_args.append("--no-types")
            raw_text = run_zword(zword_args, work=work, text_only=True)
            assert isinstance(raw_text, str)
            text = annotator.annotate(raw_text)
            if use_types:
                cache_file.write_text(text, encoding="utf-8")

        results.append(
            {
                "name": m["name"],
                "address": f"0x{m['address']:x}",
                "signature": m["signature"],
                "cache_path": cache_file,
                "cached": cached,
                "text": text,
            }
        )
    return results, unknown


# --- cross-build diff & fast ARM64 body fingerprinting ----------------------

def normalize_c(text: str) -> list[str]:
    out: list[str] = []
    for line in text.splitlines():
        if line.startswith("// assumes:"):
            continue
        norm = line
        for pattern, repl in C_NORMALIZE_PATTERNS:
            norm = pattern.sub(repl, norm)
        out.append(norm)
    return out


def diff_build_methods(
    old_build: str,
    new_build: str,
    target: str,
    *,
    work: pathlib.Path | None = None,
    raw: bool = False,
    use_types: bool = True,
) -> list[dict]:
    """Decompile matching methods in `old_build` and `new_build` and emit unified diffs."""
    new_items, new_unknown = decompile_build_methods(new_build, [target], work=work, use_types=use_types)
    if not new_items:
        fail(f"no method matching {target!r} in {new_build} ({', '.join(new_unknown)})")
    old_items, _ = decompile_build_methods(old_build, [target], work=work, use_types=use_types)
    old_by_key: dict[tuple[str, int], dict] = {}
    old_idx: dict[str, int] = {}
    for item in old_items:
        i = old_idx.get(item["name"], 0)
        old_idx[item["name"]] = i + 1
        old_by_key[(item["name"], i)] = item

    diffs = []
    new_idx: dict[str, int] = {}
    for item in new_items:
        i = new_idx.get(item["name"], 0)
        new_idx[item["name"]] = i + 1
        old_item = old_by_key.get((item["name"], i))
        new_lines = item["text"].splitlines() if raw else normalize_c(item["text"])
        if old_item is None:
            old_lines: list[str] = []
            old_label = f"{old_build}:<missing>"
        else:
            old_lines = old_item["text"].splitlines() if raw else normalize_c(old_item["text"])
            old_label = f"{old_build}:{old_item['name']}@{old_item['address']}"
        new_label = f"{new_build}:{item['name']}@{item['address']}"
        delta = list(difflib.unified_diff(old_lines, new_lines, fromfile=old_label, tofile=new_label, lineterm=""))
        diffs.append(
            {
                "name": item["name"],
                "old_address": old_item["address"] if old_item else None,
                "new_address": item["address"],
                "diff": delta,
            }
        )
    return diffs


def macho_text_mapping(slice_path: pathlib.Path) -> tuple[int, int, int]:
    """Return `(vmaddr, fileoff, filesize)` of `__TEXT` from a 64-bit Mach-O binary."""
    with open(slice_path, "rb") as f:
        header = f.read(32)
        magic, _cputype, _cpusub, _ftype, ncmds, sizeofcmds, _flags, _res = struct.unpack("<IIIIIIII", header)
        if magic != 0xFEEDFACF:
            raise ValueError(f"{slice_path}: expected 64-bit Mach-O (0xfeedfacf), got 0x{magic:x}")
        cmds = f.read(sizeofcmds)
    offset = 0
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", cmds, offset)
        if cmd == 0x19:  # LC_SEGMENT_64
            segname = cmds[offset + 8 : offset + 24].split(b"\x00", 1)[0].decode("ascii", "replace")
            if segname == "__TEXT":
                vmaddr, _vmsize, fileoff, filesize = struct.unpack_from("<QQQQ", cmds, offset + 24)
                return vmaddr, fileoff, filesize
        offset += cmdsize
    raise ValueError(f"{slice_path}: no __TEXT segment found")


class Arm64BodyIndex:
    """Fast normalized ARM64 instruction-stream fingerprint per IL2CPP method.

    Used by `rules-anchors.py --since OLD` to compare thousands of methods
    across builds in milliseconds without invoking the decompiler on unchanged
    methods.
    """

    NOP = 0xD503201F

    def __init__(self, build: str, *, work: pathlib.Path | None = None):
        self.work = work or work_root()
        self.build_dir = self.work / "decomp" / build
        manifest_path = self.build_dir / "zword-manifest.json"
        if not manifest_path.is_file():
            raise FileNotFoundError(manifest_path)
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        raw_slice = pathlib.Path(manifest["slice_path"])
        self.slice_path = raw_slice if raw_slice.is_absolute() else (self.work / raw_slice)
        if not self.slice_path.is_file():
            raise FileNotFoundError(self.slice_path)
        self.vmaddr, self.fileoff, self.filesize = macho_text_mapping(self.slice_path)
        self._file = open(self.slice_path, "rb")

        conn = open_meta(self.build_dir, readonly=True)
        try:
            rows = conn.execute("SELECT name, address FROM methods ORDER BY address, id").fetchall()
        finally:
            conn.close()

        self.addr_to_name: dict[int, str] = {}
        self.name_to_addrs: dict[str, list[int]] = collections.defaultdict(list)
        self.owner_methods: dict[str, list[tuple[str, int]]] = collections.defaultdict(list)
        unique_addrs: list[int] = []
        for r in rows:
            addr = int(r["address"])
            name = r["name"]
            if addr not in self.addr_to_name:
                self.addr_to_name[addr] = name
                unique_addrs.append(addr)
            self.name_to_addrs[name].append(addr)
            if "$$" in name:
                owner, member = name.split("$$", 1)
                self.owner_methods[owner].append((member, addr))

        self.bounds: dict[int, int] = {}
        text_end = self.vmaddr + self.filesize
        for i, addr in enumerate(unique_addrs):
            nxt = unique_addrs[i + 1] if i + 1 < len(unique_addrs) else text_end
            # Cap runaway range at the end of __TEXT (64 KiB max per method safety cap).
            self.bounds[addr] = min(nxt, addr + 65536, text_end)

    def close(self) -> None:
        self._file.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def normalized_body(self, addr: int) -> tuple | None:
        end = self.bounds.get(addr)
        if end is None or addr < self.vmaddr or end <= addr:
            return None
        length = (end - addr) & ~3
        if length <= 0:
            return ()
        self._file.seek(self.fileoff + (addr - self.vmaddr))
        raw = self._file.read(length)
        words = list(struct.unpack(f"<{len(raw) // 4}I", raw))
        # Strip trailing NOP / zero alignment padding.
        while words and words[-1] in (self.NOP, 0):
            words.pop()

        tokens: list[object] = []
        prev_adrp_rd: int | None = None
        for idx, word in enumerate(words):
            if word == self.NOP:
                prev_adrp_rd = None
                continue
            pc = addr + idx * 4
            # BL / B imm26
            if (word & 0x7C000000) == 0x14000000:
                imm26 = word & 0x03FFFFFF
                if imm26 & 0x02000000:
                    imm26 -= 0x04000000
                target = pc + imm26 * 4
                op = "BL" if (word & 0x80000000) else "B"
                if addr <= target < end:
                    tokens.append((op, "LOCAL", (target - pc) // 4))
                else:
                    tokens.append((op, self.addr_to_name.get(target)))
                prev_adrp_rd = None
                continue
            # ADRP Rd, imm
            if (word & 0x9F000000) == 0x90000000:
                prev_adrp_rd = word & 0x1F
                tokens.append(word & 0x9F00001F)
                continue
            # ADR Rd, imm
            if (word & 0x9F000000) == 0x10000000:
                prev_adrp_rd = None
                tokens.append(word & 0x9F00001F)
                continue
            # ADD (immediate) right after ADRP to same register -> page offset
            if prev_adrp_rd is not None and (word & 0x7F800000) == 0x11000000:
                rn = (word >> 5) & 0x1F
                if rn == prev_adrp_rd:
                    tokens.append(word & 0xFFC003FF)
                    prev_adrp_rd = None
                    continue
            # LDR (literal) PC-relative
            if (word & 0x3B000000) == 0x18000000:
                prev_adrp_rd = None
                tokens.append(word & 0xFF00001F)
                continue
            # LDR / STR unsigned offset (normalizes struct field offsets and ADRP page loads)
            if (word & 0x3B000000) == 0x39000000:
                prev_adrp_rd = None
                tokens.append(word & 0xFFC003FF)
                continue
            prev_adrp_rd = None
            tokens.append(word)
        return tuple(tokens)


# --- CLI commands -----------------------------------------------------------

def cmd_prepare(args: argparse.Namespace) -> int:
    work = work_root()
    app = args.game
    if args.build:
        build = args.build
    else:
        app = app or DEFAULT_GAME
        build = build_of(app)
    build_dir = work / "decomp" / build
    prepare_build(
        app=app,
        build_dir=build_dir,
        slice_path=args.slice,
        work=work,
        force=args.force,
    )
    return 0


def cmd_decompile(args: argparse.Namespace) -> int:
    work = work_root()
    build = args.build or build_data.configured_build()
    items, unknown = decompile_build_methods(
        build,
        args.methods,
        work=work,
        use_types=not args.no_types,
        force=args.force,
    )
    for spec in unknown:
        print(f"zword: no method named {spec}", file=sys.stderr)
    for item in items:
        if args.stdout:
            print(f"// {item['name']} @ {item['address']}")
            print(item["text"])
        else:
            target = item["cache_path"]
            if args.out is not None and args.out.resolve() != target.parent.resolve():
                args.out.mkdir(parents=True, exist_ok=True)
                target = args.out / target.name
                target.write_text(item["text"], encoding="utf-8")
            say(f"{'cached' if item['cached'] else 'wrote'} {target}")
    return 1 if unknown or not items else 0


def cmd_xref(args: argparse.Namespace, direction: str) -> int:
    work = work_root()
    build = args.build or build_data.configured_build()
    build_dir, manifest = load_manifest(build, work=work)
    binary_id = manifest["binary_id"]
    conn = open_meta(build_dir, readonly=True)
    try:
        matches = resolve_methods(conn, args.method)
    finally:
        conn.close()
    if not matches:
        print(f"zword: no method matching {args.method!r} in {build}", file=sys.stderr)
        return 1

    payload = []
    for m in matches[:10]:
        res = run_zword(
            [direction, binary_id, f"0x{m['address']:x}", "--limit", str(args.limit)],
            work=work,
        )
        assert isinstance(res, dict)
        entries = res.get(direction, [])
        payload.append(
            {
                "method": m["name"],
                "address": f"0x{m['address']:x}",
                direction: entries,
                "total": res.get("total", len(entries)),
            }
        )

    if args.json:
        print(json.dumps(payload, indent=2))
        return 0
    for item in payload:
        print(f"=== {item['method']} ({item['address']}) — {item['total']} {direction} ===")
        for entry in item[direction]:
            ann = entry.get("annotation") or {}
            name = ann.get("name") or entry.get("name") or entry.get("address")
            via = entry.get("via", "")
            print(f"  {name} ({entry.get('address')}) [{via}]")
    return 0


def cmd_diff(args: argparse.Namespace) -> int:
    work = work_root()
    build = args.build or build_data.configured_build()
    diffs = diff_build_methods(
        args.since,
        build,
        args.method,
        work=work,
        raw=args.raw,
        use_types=not args.no_types,
    )
    if args.json:
        print(json.dumps(diffs, indent=2))
        return 0
    for item in diffs:
        if item["diff"]:
            print("\n".join(item["diff"]))
        else:
            print(f"(unchanged normalized C) {item['name']} ({item['old_address']} -> {item['new_address']})")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=__doc__.split("\n")[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_prep = sub.add_parser("prepare", help="prepare Il2CppDumper + zword store for a build")
    p_prep.add_argument("--game", type=pathlib.Path, default=None, metavar="APP")
    p_prep.add_argument("--build", default=None, help="explicit build directory name under work/decomp/")
    p_prep.add_argument("--slice", type=pathlib.Path, default=None, help="existing arm64 dylib slice")
    p_prep.add_argument("--force", action="store_true", help="redo every step")
    p_prep.set_defaults(func=cmd_prepare)

    p_dec = sub.add_parser("decompile", help="decompile named methods to typed, annotated C")
    p_dec.add_argument("--build", default=None, help="build under work/decomp (defaults to GAME_VERSION)")
    p_dec.add_argument("--out", type=pathlib.Path, default=None, help="also copy each method's C here")
    p_dec.add_argument("--stdout", action="store_true", help="print decompiled C to stdout")
    p_dec.add_argument("--no-types", action="store_true", help="skip lazy struct/signature typing")
    p_dec.add_argument("--force", action="store_true", help="bypass cached C files and reapply types")
    p_dec.add_argument("methods", nargs="+", metavar="METHOD")
    p_dec.set_defaults(func=cmd_decompile)

    p_callers = sub.add_parser("callers", help="list native arm64 callers of a method via zword")
    p_callers.add_argument("--build", default=None)
    p_callers.add_argument("--limit", type=int, default=64)
    p_callers.add_argument("--json", action="store_true")
    p_callers.add_argument("method", metavar="METHOD")
    p_callers.set_defaults(func=lambda a: cmd_xref(a, "callers"))

    p_callees = sub.add_parser("callees", help="list native arm64 callees of a method via zword")
    p_callees.add_argument("--build", default=None)
    p_callees.add_argument("--limit", type=int, default=64)
    p_callees.add_argument("--json", action="store_true")
    p_callees.add_argument("method", metavar="METHOD")
    p_callees.set_defaults(func=lambda a: cmd_xref(a, "callees"))

    p_diff = sub.add_parser("diff", help="diff normalized zword C of a method against an older build")
    p_diff.add_argument("--build", default=None)
    p_diff.add_argument("--since", required=True, help="older build under work/decomp/")
    p_diff.add_argument("--raw", action="store_true", help="do not normalize volatile addresses/names")
    p_diff.add_argument("--no-types", action="store_true", help="compare untyped pseudocode")
    p_diff.add_argument("--json", action="store_true")
    p_diff.add_argument("method", metavar="METHOD")
    p_diff.set_defaults(func=cmd_diff)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
