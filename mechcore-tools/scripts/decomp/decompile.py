#!/usr/bin/env python3
"""Decompile the installed game into work/decomp/<build>, whatever its build.

    python3 mechcore-tools/scripts/decomp/decompile.py [--game APP] [--force STEP[,STEP...]]

It reads the build number from the game itself, fetches any tool it lacks
into `work/tools/`, and writes local artifacts in the shape every reader here
expects. Decompilation artifacts are not uploaded or synchronized through Git:

    work/decomp/<build>/il2cppdumper/             Il2CppDumper's dump.cs, script.json, il2cpp.h
    work/decomp/<build>/zword/                    flattened C header, meta.sqlite, cached C files
    work/decomp/<build>/zword-manifest.json       zword store binary_id and slice provenance
    work/decomp/<build>/config-data-container.json    GameRiver.ConfigDataContainer from level0
    work/decomp/<build>/<file>/<Class>.json       every other GameRiver data object, by the file it is in
    work/decomp/<build>/game-manifest.json        the game files and tools it came from
    work/decomp/<build>/index.sqlite              the C# symbol and arm64 call index

Each step is skipped when its output is already there; `--force` names the
steps to redo: `dylib`, `zword`, `config`, `manifest`, `index`, or `all`.

Choices a rerun must not change:

- **Single arm64 slice.** `GameAssembly.dylib` is universal. `Il2CppDumper`,
  `zword`, and the call-graph indexer all run on its arm64 slice — the one the
  game runs on Apple Silicon — so every field offset, symbol, call target, and
  address in decompiled C matches the running process.
- **AssetRipper reads the whole `.app`.** Given only `Contents/Resources/Data`
  it cannot find `Contents/Frameworks/GameAssembly.dylib`, reports an
  "Unknown" scripting backend, and exports every MonoBehaviour without its
  fields. Loading takes about ten minutes.

The tools are pinned by version and SHA-256 below (and in `zword.py`) and
downloaded from their GitHub releases on first use.
"""

import argparse
from contextlib import ExitStack
import hashlib
from html.parser import HTMLParser
import json
import os
import pathlib
import plistlib
import re
import signal
import socket
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[3]
TOOLS = ROOT / "work" / "tools"
DECOMP = ROOT / "work" / "decomp"
DEFAULT_GAME = pathlib.Path.home() / "Library/Application Support/Steam/steamapps/common/Mechabellum/Mechabellum.app"

ASSETRIPPER = {
    "name": "AssetRipper",
    "version": "2.0.0",
    "url": "https://github.com/AssetRipper/AssetRipper/releases/download/2.0.0/AssetRipper_mac_arm64.tar.xz",
    "sha256": "237a6da404bf089c5e5c71a5a9a698c2ea580872292dfa5ce21e25fd1dbe9045",
    "file": "AssetRipper_mac_arm64.tar.xz",
}
STEPS = ("dylib", "zword", "config", "manifest", "index")

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import dump_cs  # noqa: E402
import zword as zword_tool  # noqa: E402


def say(message):
    print(f"decompile: {message}", flush=True)


def fail(message):
    print(f"decompile: {message}", file=sys.stderr)
    sys.exit(1)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


# --- the game ---------------------------------------------------------------

def game_identity(app):
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    build = info.get("CFBundleShortVersionString")
    if not build or not re.fullmatch(r"[0-9]+(\.[0-9]+)+", build):
        fail(f"{app}: no build number in CFBundleShortVersionString ({build!r})")
    unity = re.search(r"Unity Player version (\S+)", info.get("CFBundleGetInfoString", ""))
    if not unity:
        fail(f"{app}: no Unity version in CFBundleGetInfoString")
    return build, unity.group(1)


def steam_build(app):
    """Steam's own identity for the installed game, when Steam installed it.

    The version string does not always move when the game does: an update can
    rebuild `GameAssembly.dylib` under the same `CFBundleShortVersionString`.
    Steam's `buildid` always moves, and it is one number for every platform of
    a branch, where each platform's files are a depot of their own.
    """
    steamapps = app.parent.parent.parent
    for acf in sorted(steamapps.glob("appmanifest_*.acf")):
        text = acf.read_text(errors="replace")
        fields = dict(re.findall(r'^\s*"(\w+)"\s+"([^"]*)"', text, re.M))
        if fields.get("installdir") == app.parent.name:
            return {"appid": fields.get("appid"), "buildid": fields.get("buildid"),
                    "branch": fields.get("BetaKey", "public")}
    return None


def artifacts(app):
    return {
        "native_binary": app / "Contents/Frameworks/GameAssembly.dylib",
        "global_metadata": app / "Contents/Resources/Data/il2cpp_data/Metadata/global-metadata.dat",
        "unity_version_source": app / "Contents/Resources/Data/globalgamemanagers",
    }


# --- tools ------------------------------------------------------------------

def fetch(tool):
    target = TOOLS / tool["file"]
    if target.exists() and sha256(target) == tool["sha256"]:
        return target
    TOOLS.mkdir(parents=True, exist_ok=True)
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
        partial.unlink()
        fail(f"{tool['url']} does not have the pinned SHA-256 {tool['sha256']}")
    os.replace(partial, target)
    return target


def assetripper():
    archive = fetch(ASSETRIPPER)
    directory = TOOLS / "AssetRipper"
    binary = directory / "AssetRipper.GUI.Free"
    stamp = directory / ".sha256"
    if not binary.exists() or not stamp.exists() or stamp.read_text().strip() != ASSETRIPPER["sha256"]:
        directory.mkdir(parents=True, exist_ok=True)
        with tarfile.open(archive, "r:xz") as tar:
            tar.extractall(directory, filter="data")
        binary.chmod(0o755)
        stamp.write_text(ASSETRIPPER["sha256"] + "\n")
    return binary


# --- steps ------------------------------------------------------------------

def step_dylib(app, work):
    arm = work / "GameAssembly-arm64.dylib"
    subprocess.run(
        ["lipo", str(artifacts(app)["native_binary"]), "-thin", "arm64", "-output", str(arm)],
        check=True,
    )
    return arm


def step_zword(app, work, out, force):
    return zword_tool.prepare_build(
        app=app,
        build_dir=out,
        slice_path=work / "GameAssembly-arm64.dylib",
        work=ROOT / "work",
        force=force,
    )


class Ripper:
    """A headless server whose executable and temporary files belong to one run."""

    def __init__(self):
        self.resources = ExitStack()
        try:
            binary = assetripper()
            # AssetRipper puts temp/ beside its executable, not in its cwd or
            # TMPDIR. Hard links isolate that location without copying the tool.
            self.directory = pathlib.Path(self.resources.enter_context(
                tempfile.TemporaryDirectory(prefix="assetripper-", dir=TOOLS),
            ))
            executable = self.directory / binary.name
            for source in (binary, *binary.parent.glob("*.dylib")):
                os.link(source, self.directory / source.name)
            with socket.socket() as probe:
                probe.bind(("127.0.0.1", 0))
                self.port = probe.getsockname()[1]
            self.base = f"http://127.0.0.1:{self.port}"
            self.log = self.resources.enter_context(open(TOOLS / "assetripper.log", "w"))
            self.process = subprocess.Popen(
                [str(executable), "--headless", "--port", str(self.port)],
                cwd=self.directory, stdout=self.log, stderr=subprocess.STDOUT,
            )
            # ExitStack stops and reaps the child before closing its log and
            # deleting this run's directory, including on startup failures.
            self.resources.callback(self.stop)
            for _ in range(120):
                if self.process.poll() is not None:
                    fail(f"AssetRipper exited before startup (status {self.process.returncode})")
                try:
                    with urllib.request.urlopen(self.base + "/openapi.json", timeout=2):
                        return
                except OSError:
                    time.sleep(1)
            fail("AssetRipper did not start")
        except BaseException:
            self.close()
            raise

    def stop(self):
        if self.process.poll() is None:
            self.process.terminate()
        try:
            self.process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def close(self):
        self.resources.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def load(self, folder):
        body = urllib.parse.urlencode({"Path": str(folder)}).encode()
        request = urllib.request.Request(self.base + "/LoadFolder", data=body)
        with urllib.request.urlopen(request, timeout=3600) as response:
            response.read()

    def collections(self):
        page = self.get("/Bundles/View?Path=" + urllib.parse.quote('{"P":[]}')).decode()
        page = page.replace("&quot;", '"')
        found = re.findall(r'href="/Collections/View\?Path=([^"]*)"[^>]*>([^<]*)<', page)
        return {name: json.loads(urllib.parse.unquote(path)) for path, name in found}

    def asset(self, collection, path_id):
        path = json.dumps({"C": collection, "D": path_id}, separators=(",", ":"))
        try:
            return self.get("/Assets/Json?Path=" + urllib.parse.quote(path))
        except urllib.error.HTTPError:
            return None

    def get(self, route):
        with urllib.request.urlopen(self.base + route, timeout=900) as response:
            return response.read()


# Only these original serialized files contribute configuration objects.
EXPORT_FILES = ("level0", "resources.assets", "sharedassets0.assets")
LANGUAGE_SOURCE = ("I2.Loc.LanguageSourceAsset", "I2LanguagesForConfigData")


class TableRows(HTMLParser):
    """HTML table cells with decoded text and links; no browser is needed."""

    def __init__(self, page):
        super().__init__()
        self.rows = []
        self.row = None
        self.cell = None
        self.feed(page)

    def handle_starttag(self, tag, attrs):
        if tag == "tr":
            self.row = []
        elif tag in ("td", "th") and self.row is not None:
            self.cell = [[], []]
        elif tag == "a" and self.cell is not None:
            href = dict(attrs).get("href")
            if href:
                self.cell[1].append(href)

    def handle_data(self, data):
        if self.cell is not None:
            self.cell[0].append(data)

    def handle_endtag(self, tag):
        if tag in ("td", "th") and self.cell is not None:
            text, links = self.cell
            self.row.append(("".join(text).strip(), links))
            self.cell = None
        elif tag == "tr" and self.row is not None:
            self.rows.append(self.row)
            self.row = None


def exported_objects(ripper, collections):
    """Read script types and original names from AssetRipper's loaded game.

    Collection HTML contains every object; pagination is client-side. Do not
    use GetBestName's display labels for paths: retain m_Name, falling back
    to the owning GameObject's m_Name for unnamed components.
    """
    found = []
    for name in EXPORT_FILES:
        if name not in collections:
            fail(f"AssetRipper found no {name}")
        collection = collections[name]
        path = urllib.parse.quote(json.dumps(collection, separators=(",", ":")))
        rows = TableRows(ripper.get("/Collections/View?Path=" + path).decode()).rows
        def read_object(row):
            if len(row) != 3 or row[1][0] != "MonoBehaviour":
                return None
            path_id = int(row[0][0])
            links = row[2][1]
            if len(links) != 1 or not links[0].startswith("/Assets/View?"):
                fail(f"AssetRipper has no object link for {name} path id {path_id}")
            details = TableRows(ripper.get(links[0]).decode()).rows
            fields = {row[0][0]: row[1] for row in details if len(row) == 2}
            if "Namespace" not in fields or "Class Name" not in fields:
                fail(f"AssetRipper has no script type for {name} path id {path_id}")
            kind = ".".join(filter(None, (fields["Namespace"][0], fields["Class Name"][0])))
            if not ((kind.startswith("GameRiver.") and not kind.startswith("GameRiver.Client."))
                    or kind == LANGUAGE_SOURCE[0]):
                return None
            raw = ripper.asset(collection, path_id)
            if raw is None:
                fail(f"AssetRipper cannot read {name} path id {path_id}")
            object_name = json.loads(raw)["m_Name"]
            if not object_name and "GameObject" in fields:
                owner_links = fields["GameObject"][1]
                if len(owner_links) != 1:
                    fail(f"AssetRipper has no GameObject link for {name} path id {path_id}")
                query = urllib.parse.urlsplit(owner_links[0]).query
                object_name = json.loads(ripper.get("/Assets/Json?" + query))["m_Name"]
            if kind == LANGUAGE_SOURCE[0] and object_name != LANGUAGE_SOURCE[1]:
                return None
            return {"file": name, "path_id": path_id, "name": object_name, "class": kind}
        # Query sequentially in serialized order: AssetRipper's
        # BaseManager.TryGetSerializableType mutates a non-thread-safe
        # Dictionary cache and throws duplicate-key HTTP 500s under
        # concurrent /Assets/View requests.
        found.extend(entry for row in rows if (entry := read_object(row)) is not None)
        say(f"enumerated {name}: {sum(entry['file'] == name for entry in found)} data objects")
    return found


def export_path(entry, counts):
    """`<file>/<Class>.json` for a class the file holds once, else `<file>/<Class>/<name>.json`.

    A component's name is its GameObject's, so a prefab's RVOControllerFixed
    is `sharedassets0/RVOControllerFixed/Mech_Default_2.json`.
    """
    if entry["class"] == "GameRiver.ConfigDataContainer":
        return pathlib.Path("config-data-container.json")
    directory = pathlib.Path(entry["file"].removesuffix(".assets"))
    short = entry["class"].rsplit(".", 1)[-1]
    if counts[(entry["file"], entry["class"])] == 1:
        return directory / f"{short}.json"
    stem = re.sub(r"[^A-Za-z0-9_.-]+", "_", entry["name"]) or str(entry["path_id"])
    return directory / short / f"{stem}.json"


def step_config(app, out):
    """Every data object of the build, as AssetRipper types it from the build's assemblies.

    AssetRipper enumerates MonoBehaviours and resolves their script types.
    `ConfigDataContainer` is `config-data-container.json`; the rest go under
    a directory per file.
    """
    with Ripper() as ripper:
        say("AssetRipper is loading the game; this takes a few minutes")
        ripper.load(app)
        collections = ripper.collections()
        objects = exported_objects(ripper, collections)
        counts = {}
        for entry in objects:
            key = (entry["file"], entry["class"])
            counts[key] = counts.get(key, 0) + 1
        paths = {}
        for entry in objects:
            path = export_path(entry, counts)
            if path in paths.values():
                path = path.with_name(f"{path.stem}_{entry['path_id']}.json")
            paths[(entry["file"], entry["path_id"])] = path
        for directory in ("level0", "resources", "sharedassets0"):
            subprocess.run(["rm", "-rf", str(out / directory)], check=True)
        exported = []
        for entry in objects:
            if entry["file"] not in collections:
                fail(f"AssetRipper found no {entry['file']}")
            raw = ripper.asset(collections[entry["file"]], entry["path_id"])
            if raw is None:
                fail(f"AssetRipper cannot export {entry['file']} path id {entry['path_id']} ({entry['class']})")
            target = out / paths[(entry["file"], entry["path_id"])]
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(raw)
            exported.append({**entry, "export": str(paths[(entry["file"], entry["path_id"])])})
        if not any(entry["class"] == "GameRiver.ConfigDataContainer" for entry in exported):
            fail("the build holds no GameRiver.ConfigDataContainer")
        say(f"exported {len(exported)} data objects")
        return exported


def step_manifest(app, build, unity, out, level0):
    root = app
    listed = []
    for role, path in artifacts(app).items():
        listed.append({
            "path": str(path.relative_to(root)),
            "role": role,
            "sha256": sha256(path),
            "size": path.stat().st_size,
        })
    identity = hashlib.sha256(
        "".join(f"{a['path']}\t{a['sha256']}\n" for a in sorted(listed, key=lambda a: a["path"])).encode()
    ).hexdigest()
    manifest = {
        "steam": steam_build(app),
        "artifacts": listed,
        "backend": "il2cpp",
        "build": build,
        "game_identity_sha256": identity,
        "schema": "unity-decomp-index/v3",
        "tools": {
            "il2cppdumper": {"version": zword_tool.IL2CPPDUMPER["version"],
                             "sha256": zword_tool.IL2CPPDUMPER["sha256"], "slice": "arm64"},
            "zword": {"version": zword_tool.ZWORD["version"],
                      "sha256": zword_tool.ZWORD["sha256"], "slice": "arm64"},
            "assetripper": {"version": ASSETRIPPER["version"], "sha256": ASSETRIPPER["sha256"]},
        },
        "exports": level0,
        "unity_version": unity,
        "warnings": [],
    }
    (out / "game-manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    return manifest


# --- index ------------------------------------------------------------------

def resolve_arm64_slice(out, work):
    zword_manifest = out / "zword-manifest.json"
    if zword_manifest.is_file():
        data = json.loads(zword_manifest.read_text(encoding="utf-8"))
        raw = pathlib.Path(data["slice_path"])
        candidate = raw if raw.is_absolute() else (ROOT / "work" / raw)
        if candidate.is_file():
            return candidate
    candidate = work / "GameAssembly-arm64.dylib"
    if candidate.is_file():
        return candidate
    fail(f"no arm64 slice for {out.name}; rerun with --force dylib,zword")


def step_index(out, work, manifest):
    dump_path = out / "il2cppdumper" / "dump.cs"
    script_path = out / "il2cppdumper" / "script.json"
    if not dump_path.is_file() or not script_path.is_file():
        fail(f"missing Il2CppDumper output under {out / 'il2cppdumper'}; rerun with --force zword")
    slice_path = resolve_arm64_slice(out, work)

    target = out / "index.sqlite"
    partial = target.with_name("index.sqlite.part")
    partial.unlink(missing_ok=True)
    database = sqlite3.connect(partial)
    database.executescript("""
        create table metadata (key text primary key, value text not null);
        create table sources (id integer primary key, path text not null unique, kind text not null,
                              sha256 text not null, size integer not null);
        create table symbols (id text primary key, assembly text not null, namespace text not null,
                              type_name text not null, name text not null, kind text not null,
                              signature text not null, source_id integer not null references sources(id),
                              start_line integer not null, end_line integer not null,
                              address integer);
        create table calls (caller_id text not null references symbols(id), target_label text not null,
                            target_id text,
                            resolution text not null check(resolution in ('resolved', 'ambiguous', 'external')));
    """)

    raw_dump = dump_path.read_bytes()
    cursor = database.execute(
        "insert into sources (path, kind, sha256, size) values (?,?,?,?)",
        ("il2cppdumper/dump.cs", "dump.cs", hashlib.sha256(raw_dump).hexdigest(), len(raw_dump)),
    )
    source_id = cursor.lastrowid

    _, assemblies, types = dump_cs.parse_dump(dump_path, parse_methods=True)

    symbol_rows = []
    # Map arm64 RVAs to (symbol_id, short_label) for exact overload resolution.
    rva_to_symbol: dict[int, tuple[str, str]] = {}
    generic_rva_to_symbol: dict[int, tuple[str, str]] = {}
    # (caller_symbol_id, list_of_code_addrs)
    callers: list[tuple[str, list[int]]] = []

    for dt in types:
        type_symbol = f"{dt.assembly}!{dt.namespace}.{dt.type_name}".replace("!.", "!")
        symbol_rows.append((
            type_symbol,
            dt.assembly,
            dt.namespace,
            dt.type_name,
            dt.short_name,
            "type",
            dt.short_name,
            source_id,
            dt.start_line,
            dt.end_line,
            None,
        ))
        label_owner = dump_cs.strip_generics(dt.short_name)
        for m in dt.methods:
            method_symbol = (
                f"{dt.assembly}!{dt.namespace}.{dt.type_name}::{m.name}({m.params})@cs:{m.line}"
            ).replace("!.", "!")
            symbol_rows.append((
                method_symbol,
                dt.assembly,
                dt.namespace,
                dt.type_name,
                m.name,
                m.kind,
                m.signature,
                source_id,
                m.line,
                m.line,
                m.rva,
            ))
            label = f"{label_owner}.{m.name}"
            if m.rva is not None:
                rva_to_symbol[m.rva] = (method_symbol, label)
                callers.append((method_symbol, [m.rva]))
            elif m.generic_rvas:
                for grva in m.generic_rvas:
                    generic_rva_to_symbol.setdefault(grva, (method_symbol, label))
                callers.append((method_symbol, m.generic_rvas))

    database.executemany(
        "insert or ignore into symbols values (?,?,?,?,?,?,?,?,?,?,?)",
        symbol_rows,
    )

    script = json.loads(script_path.read_text(encoding="utf-8"))
    addr_to_name, arm64_edges = dump_cs.scan_arm64_calls(slice_path, script.get("ScriptMethod", []))

    call_rows = []
    for caller_id, code_addrs in callers:
        seen_targets: set[tuple[str | None, str]] = set()
        for addr in code_addrs:
            for tgt in arm64_edges.get(addr, ()):
                resolved = rva_to_symbol.get(tgt)
                if resolved is not None:
                    target_id, label = resolved
                    key = (target_id, label)
                    if key not in seen_targets:
                        seen_targets.add(key)
                        call_rows.append((caller_id, label, target_id, "resolved"))
                    continue
                generic = generic_rva_to_symbol.get(tgt)
                if generic is not None:
                    target_id, fallback_label = generic
                    label = dump_cs.short_script_label(addr_to_name.get(tgt, "")) or fallback_label
                    key = (target_id, label)
                    if key not in seen_targets:
                        seen_targets.add(key)
                        call_rows.append((caller_id, label, target_id, "resolved"))
                    continue
                script_name = addr_to_name.get(tgt)
                if script_name:
                    label = dump_cs.short_script_label(script_name)
                    key = (None, label)
                    if key not in seen_targets:
                        seen_targets.add(key)
                        call_rows.append((caller_id, label, None, "external"))

    database.executemany("insert into calls values (?,?,?,?)", call_rows)
    database.executescript("""
        create index symbols_type on symbols(type_name);
        create index symbols_name on symbols(name);
        create index symbols_address on symbols(address);
        create index calls_caller on calls(caller_id);
        create index calls_target on calls(target_id);
        create index calls_label on calls(target_label);
    """)
    metadata = {
        "schema": "unity-decomp-index/v3",
        "decomp_root": str(out),
        "game_manifest": manifest,
        "tool": "Il2CppDumper+zword",
        "tool_version": f"{zword_tool.IL2CPPDUMPER['version']}+{zword_tool.ZWORD['version']}",
        "assemblies": assemblies,
    }
    database.executemany(
        "insert into metadata values (?,?)", [(k, json.dumps(v)) for k, v in metadata.items()]
    )
    database.commit()
    database.close()
    os.replace(partial, target)


# --- main -------------------------------------------------------------------

def exit_on_signal(signum, _frame):
    """Unwind resource-owning contexts when the CLI is terminated."""
    sys.exit(128 + signum)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--game", type=pathlib.Path, default=pathlib.Path(os.environ.get("MECHABELLUM_APP", DEFAULT_GAME)))
    parser.add_argument("--force", default="", help="steps to redo, comma separated, or all")
    arguments = parser.parse_args()
    app = arguments.game
    if not (app / "Contents/Info.plist").exists():
        fail(f"no game at {app}; pass --game or set MECHABELLUM_APP")
    force = set(STEPS) if arguments.force == "all" else set(filter(None, arguments.force.split(",")))
    if force - set(STEPS):
        fail(f"unknown steps {', '.join(sorted(force - set(STEPS)))}; the steps are {', '.join(STEPS)}")

    build, unity = game_identity(app)
    out = DECOMP / build
    work = ROOT / "work" / "inputs" / build
    # One version is one set of rules, so a version has one directory. Steam
    # can still ship new files under it; a directory made from other files is
    # not reused step by step, which would keep the old dump, but replaced
    # whole when asked to.
    manifest_path = out / "game-manifest.json"
    if manifest_path.exists() and force != set(STEPS):
        made = json.loads(manifest_path.read_text())
        made_from = {a["path"]: a["sha256"] for a in made["artifacts"]}
        installed = {str(path.relative_to(app)): sha256(path) for path in artifacts(app).values()}
        if made_from != installed:
            fail(f"{out} was made from other files of {build} (Steam build "
                 f"{(made.get('steam') or {}).get('buildid')}, installed "
                 f"{(steam_build(app) or {}).get('buildid')}); --force all replaces it")
    out.mkdir(parents=True, exist_ok=True)
    work.mkdir(parents=True, exist_ok=True)
    say(f"build {build}, Steam build {(steam_build(app) or {}).get('buildid')}, Unity {unity}, into {out}")

    if "dylib" in force or not (work / "GameAssembly-arm64.dylib").exists():
        step_dylib(app, work)
        say("arm64 slice extracted")
    if "zword" in force or not (out / "zword-manifest.json").is_file():
        step_zword(app, work, out, force="zword" in force or "dylib" in force)
        say("zword store and metadata prepared")
    level0 = None
    if manifest_path.exists():
        level0 = json.loads(manifest_path.read_text()).get("exports")
    if "config" in force or not (out / "config-data-container.json").exists() or not level0:
        level0 = step_config(app, out)
    if "manifest" in force or not manifest_path.exists() or force & {"dylib", "zword", "config"}:
        manifest = step_manifest(app, build, unity, out, level0)
        say("game-manifest.json written")
    else:
        manifest = json.loads(manifest_path.read_text())
    if "index" in force or not (out / "index.sqlite").exists() or force & {"dylib", "zword"}:
        say("building index.sqlite")
        step_index(out, work, manifest)
        say("index.sqlite written")
    say("done")


if __name__ == "__main__":
    # Turn termination into an exception so an active Ripper context unwinds.
    signal.signal(signal.SIGTERM, exit_on_signal)
    main()
