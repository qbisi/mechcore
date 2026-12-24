"""Fetch the corpus and publish collected match documents.

    mct corpus replay sync
    mct corpus replay path [VERSION]
    mct corpus replay publish [--source work/watch] [--dry-run]

The public qbisi/mechcore-replay repository is read at master
under work/replay. New data is match YAML under matches/<build>/,
including partial matches collected by `mct corpus collect`. Native GRBR files
are not uploaded; the earlier native archive remains in Git history.

Publish reads only BattleID-rN.yaml files in the source directory. Their match
header's build selects matches/<build>/, defaulting to this checkout's version
when absent; a different version warns. The final captured state must be round N.
An existing name must hold identical bytes; it is never replaced. --dry-run validates and reports without fetching, committing or
pushing. Publication fetches over HTTPS and pushes over SSH port 443.
"""

from __future__ import annotations

import argparse
import filecmp
import re
import shutil
import subprocess
import sys
from pathlib import Path

from .. import build_data, env
from . import rpc as mechcore_rpc

REPOSITORY = "https://github.com/qbisi/mechcore-replay"
# Pushes go over SSH on port 443, which networks that block port 22 still let through.
PUSH_URL = "ssh://git@ssh.github.com:443/qbisi/mechcore-replay.git"


def destination() -> Path:
    return env.work_root() / "replay"


def fail(message: str) -> None:
    print(f"replay: {message}", file=sys.stderr)
    sys.exit(1)


def git(*arguments, cwd: Path | None = None) -> str:
    target = destination() if cwd is None else cwd
    result = subprocess.run(["git", *arguments], cwd=target, text=True, capture_output=True)
    if result.returncode != 0:
        fail(f"git {' '.join(arguments)} failed:\n{result.stderr.strip()}")
    return result.stdout.strip()


def sync() -> None:
    dest = destination()
    if not (dest / ".git").exists():
        dest.mkdir(parents=True, exist_ok=True)
        git("init", "-q", cwd=dest)
        git("remote", "add", "origin", REPOSITORY, cwd=dest)
    git("fetch", "-q", "--depth", "1", "origin", "master", cwd=dest)
    git("checkout", "-q", "--detach", "FETCH_HEAD", cwd=dest)
    print(f"work/replay is at {git('rev-parse', '--short', 'HEAD', cwd=dest)}")


def path(version: str | None) -> None:
    version = version or build_data.configured_build()
    directory = destination() / "matches" / version
    if not directory.is_dir():
        fail(f"no matches of {version} under work/replay; run `mct corpus replay sync`")
    print(directory)


def _unquote(scalar: str) -> str:
    scalar = scalar.strip()
    if len(scalar) >= 2 and scalar[0] == scalar[-1] and scalar[0] in ("'", '"'):
        return scalar[1:-1]
    return scalar


def header_fields(text: str) -> tuple[str | None, str | None]:
    """Read top-level `kind` and `build` from the first YAML segment."""
    header = re.split(r"^---\s*$", text, maxsplit=1, flags=re.MULTILINE)[0]
    kind = build = None
    for line in header.splitlines():
        if not line.strip() or line[0] in (" ", "\t", "#"):
            continue
        stripped = line.split("#", 1)[0].strip()
        if stripped.startswith("kind:"):
            kind = _unquote(stripped.split(":", 1)[1])
        elif stripped.startswith("build:"):
            build = _unquote(stripped.split(":", 1)[1])
    return kind, build


def header_build(match_path: Path) -> str | None:
    """Read optional `build:` from the first 32 lines of a match YAML file."""
    head_lines: list[str] = []
    with match_path.open(encoding="utf-8", errors="replace") as handle:
        for _ in range(32):
            line = handle.readline()
            if not line or line.strip() == "---":
                break
            head_lines.append(line)
    _, build = header_fields("".join(head_lines))
    return build or None


def _match_segments(converted):
    m = converted["match"]
    segments = [m["header"]]
    if m["opening_state"] is not None:
        segments.append(m["opening_state"])
    if m["opening"] is not None:
        segments.append(m["opening"])
    for rnd in m["rounds"]:
        segments.append(rnd["state"])
        if rnd["actions"] is not None:
            segments.append(rnd["actions"])
    if m["result"] is not None:
        result = dict(m["result"])
        result.setdefault("kind", "result")
        segments.append(result)
    return segments


def _historical_segments(formatted_text):
    raw_segments = [part for part in re.split(r"^---\s*$", formatted_text, flags=re.MULTILINE) if part.strip()]
    segments = []
    for raw in raw_segments:
        entry = {}
        for line in raw.splitlines():
            if not line.strip() or line[0] in (" ", "\t", "#"):
                continue
            stripped = line.split("#", 1)[0].strip()
            if stripped.startswith("kind:"):
                entry["kind"] = _unquote(stripped.split(":", 1)[1])
            elif stripped.startswith("round:"):
                entry["round"] = int(_unquote(stripped.split(":", 1)[1]))
            elif stripped.startswith("build:"):
                entry["build"] = _unquote(stripped.split(":", 1)[1])
        segments.append(entry)
    return segments


def read_match(match, *, mechcore=None, rpc=None):
    """Read a generated match and its declared build for either corpus collection."""
    version = build_data.configured_build()
    try:
        text = match.read_text(encoding="utf-8")
    except (OSError, UnicodeError) as error:
        fail(f"cannot read {match.name}: {error}")
    kind, stated_build = header_fields(text)
    if kind != "match":
        fail(f"{match.name} is not a match document")
    build = version if stated_build is None else stated_build
    if not isinstance(build, str) or not re.fullmatch(r"[A-Za-z0-9_.-]+", build) or build in {".", ".."}:
        fail(f"{match.name} has an invalid build directory name")
    binary = mechcore_rpc.find_binary(mechcore)
    if build == version:
        try:
            if rpc is not None:
                converted = rpc.convert(text, "match")
            else:
                converted = mechcore_rpc.convert_document(binary, text, "match")
        except (OSError, ValueError, mechcore_rpc.RpcCallError) as error:
            fail(f"cannot read {match.name}: {error}")
        return _match_segments(converted), build

    result = subprocess.run(
        [str(binary), *mechcore_rpc.pack_args(), "format", str(match)],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        detail = result.stderr.strip() or result.stdout.strip()
        fail(f"cannot read {match.name}: {detail}")
    segments = _historical_segments(result.stdout)
    if not segments or segments[0].get("kind") != "match":
        fail(f"{match.name} is not a match document")
    print(f"warning: {match.name} names game build {build}, not this checkout's {version}", file=sys.stderr)
    return segments, build


def publish_files(matches, description):
    """Append validated (source, corpus-relative destination) pairs in one commit."""
    if not matches:
        print("nothing new to publish")
        return
    dest = destination()
    if not (dest / ".git").exists():
        sync()
    if git("status", "--porcelain", cwd=dest):
        fail("corpus checkout has local changes; preserve them before publishing")
    git("fetch", "-q", "--depth", "1", "origin", "master", cwd=dest)
    git("checkout", "-q", "-B", "master", "FETCH_HEAD", cwd=dest)
    added = []
    for match, relative in matches:
        kept = dest / relative
        if kept.exists():
            if not filecmp.cmp(match, kept, shallow=False):
                fail(f"{relative} is already in the corpus with other bytes")
            continue
        added.append((match, kept))
    if not added:
        print("nothing new to publish")
        return
    for source_match, kept in added:
        kept.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source_match, kept)
    git("add", "--", *(str(kept.relative_to(dest)) for _, kept in added), cwd=dest)
    git("commit", "-q", "-m", f"data: add {len(added)} {description}", cwd=dest)
    git("push", "-q", PUSH_URL, "HEAD:master", cwd=dest)
    print(f"{len(added)} {description} published at {git('rev-parse', '--short', 'HEAD', cwd=dest)}")


def publish(source, dry_run, *, mechcore=None):
    version = build_data.configured_build()
    if not source.is_dir():
        fail(f"match source is not a directory: {source}")
    names = re.compile(r"^[A-Za-z0-9_.-]+-r([1-9][0-9]*)\.yaml$")
    matches = sorted(source.glob("*.yaml"))
    versions = {}
    rpc = None
    try:
        for match in matches:
            identity = names.fullmatch(match.name)
            if identity is None:
                fail(f"match name is not BattleID-rN.yaml: {match.name}")
            text = match.read_text(encoding="utf-8") if match.is_file() else ""
            _, stated = header_fields(text)
            if rpc is None and (stated is None or stated == version):
                binary = mechcore_rpc.find_binary(mechcore)
                rpc = mechcore_rpc.MechcoreRpc(binary)
                rpc.__enter__()
            segments, build = read_match(match, mechcore=mechcore, rpc=rpc)
            versions[match] = build
            states = [segment for segment in segments[1:]
                      if isinstance(segment, dict) and segment.get("kind") == "state"]
            if not states or states[-1].get("round") != int(identity[1]):
                fail(f"{match.name} does not end on its named captured round")
    finally:
        if rpc is not None:
            rpc.__exit__(None, None, None)
    if dry_run:
        for build in sorted(set(versions.values()) or {version}):
            count = sum(value == build for value in versions.values())
            print(f"{count} matches of {build} ready for matches/{build}/")
        return
    builds = ", ".join(sorted(set(versions.values())))
    publish_files([(match, Path("matches") / versions[match] / match.name) for match in matches],
                  f"matches of {builds}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("sync")
    directory = commands.add_parser("path")
    directory.add_argument("version", nargs="?")
    publication = commands.add_parser("publish")
    publication.add_argument("--source", type=Path, default=None)
    publication.add_argument("--dry-run", action="store_true")
    publication.add_argument("--mechcore", type=Path)
    arguments = parser.parse_args(argv)
    if arguments.command == "sync":
        sync()
    elif arguments.command == "publish":
        source = arguments.source or (env.work_root() / "watch")
        publish(source.resolve(), arguments.dry_run, mechcore=arguments.mechcore)
    else:
        path(arguments.version)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
