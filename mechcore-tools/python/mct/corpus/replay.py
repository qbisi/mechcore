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


def _scan_flow_scalar(text: str, start: int) -> tuple[str, int]:
    """Read one YAML flow scalar starting at `start`, returning (decoded, end_index)."""
    i = start
    while i < len(text) and text[i] in (" ", "\t"):
        i += 1
    if i >= len(text):
        return "", i
    if text[i] == '"':
        chars: list[str] = []
        i += 1
        while i < len(text):
            ch = text[i]
            if ch == "\\" and i + 1 < len(text):
                nxt = text[i + 1]
                escapes = {"n": "\n", "r": "\r", "t": "\t", '"': '"', "\\": "\\", "/": "/"}
                if nxt == "u" and i + 5 < len(text):
                    try:
                        chars.append(chr(int(text[i + 2:i + 6], 16)))
                        i += 6
                        continue
                    except ValueError:
                        pass
                chars.append(escapes.get(nxt, nxt))
                i += 2
                continue
            if ch == '"':
                return "".join(chars), i + 1
            chars.append(ch)
            i += 1
        return "".join(chars), i
    if text[i] == "'":
        chars = []
        i += 1
        while i < len(text):
            if text[i] == "'":
                if i + 1 < len(text) and text[i + 1] == "'":
                    chars.append("'")
                    i += 2
                    continue
                return "".join(chars), i + 1
            chars.append(text[i])
            i += 1
        return "".join(chars), i
    end = i
    while end < len(text) and text[end] not in (",", "}"):
        end += 1
    return text[i:end].strip(), end


def _find_flow_key_span(mapping: str, target_key: str) -> tuple[str, int, int] | None:
    """Locate a top-level key in a single-line flow mapping `{...}`.

    Returns `(decoded_value, value_start, value_end)` relative to `mapping`,
    or `None` when `target_key` is absent.
    """
    if not mapping.startswith("{"):
        return None
    i = 1
    depth = 0
    while i < len(mapping):
        while i < len(mapping) and mapping[i] in (" ", "\t", ","):
            i += 1
        if i >= len(mapping) or mapping[i] == "}":
            break
        key_start = i
        if mapping[i] in ('"', "'"):
            key, i = _scan_flow_scalar(mapping, i)
        else:
            while i < len(mapping) and mapping[i] not in (":", ",", "}"):
                i += 1
            key = mapping[key_start:i].strip()
        while i < len(mapping) and mapping[i] in (" ", "\t"):
            i += 1
        if i >= len(mapping) or mapping[i] != ":":
            break
        i += 1
        while i < len(mapping) and mapping[i] in (" ", "\t"):
            i += 1
        val_start = i
        if i < len(mapping) and mapping[i] in ("{", "["):
            depth = 1
            i += 1
            while i < len(mapping) and depth > 0:
                if mapping[i] in ('"', "'"):
                    _, i = _scan_flow_scalar(mapping, i)
                    continue
                if mapping[i] in ("{", "["):
                    depth += 1
                elif mapping[i] in ("}", "]"):
                    depth -= 1
                i += 1
            val_end = i
            decoded = mapping[val_start:val_end]
        else:
            decoded, val_end = _scan_flow_scalar(mapping, val_start)
            i = val_end
        if key == target_key:
            return decoded, val_start, val_end
    return None


def header_side_names(text: str) -> dict[str, str | None]:
    """Read `blue.name` and `red.name` from the match header segment."""
    header = re.split(r"^---\s*$", text, maxsplit=1, flags=re.MULTILINE)[0]
    lines = header.splitlines()
    names: dict[str, str | None] = {"blue": None, "red": None}
    i = 0
    while i < len(lines):
        line = lines[i]
        matched_side = None
        for side in ("blue", "red"):
            if line.startswith(f"{side}:"):
                matched_side = side
                break
        if matched_side is None:
            i += 1
            continue
        rest = line.split(":", 1)[1].strip()
        if rest.startswith("{"):
            found = _find_flow_key_span(rest, "name")
            names[matched_side] = found[0] if found is not None else None
            i += 1
            continue
        i += 1
        while i < len(lines) and (not lines[i].strip() or lines[i][0] in (" ", "\t")):
            sub = lines[i]
            name_match = re.match(r"^  name\s*:\s*(.*)$", sub)
            if name_match:
                decoded, _ = _scan_flow_scalar(name_match.group(1), 0)
                names[matched_side] = decoded
                break
            i += 1
    return names


def anonymize_match_header(text: str) -> str:
    """Replace `blue.name` and `red.name` in a match document header with `blue`/`red`."""
    separator = re.search(r"^---\s*(?:\n|$)", text, flags=re.MULTILINE)
    header_text = text[:separator.start()] if separator else text
    tail_text = text[separator.start():] if separator else ""
    lines = header_text.splitlines()
    out: list[str] = []
    seen: set[str] = set()
    i = 0
    while i < len(lines):
        line = lines[i]
        matched_side = None
        for side in ("blue", "red"):
            if line.startswith(f"{side}:") and side not in seen:
                matched_side = side
                break
        if matched_side is None:
            out.append(line)
            i += 1
            continue
        seen.add(matched_side)
        prefix, raw_rest = line.split(":", 1)
        rest = raw_rest.strip()
        if rest.startswith("{") and rest.endswith("}"):
            found = _find_flow_key_span(rest, "name")
            if found is not None:
                _, val_start, val_end = found
                updated_rest = rest[:val_start] + matched_side + rest[val_end:]
            elif rest == "{}":
                updated_rest = f"{{name: {matched_side}}}"
            else:
                updated_rest = f"{{name: {matched_side}, " + rest[1:].lstrip()
            out.append(f"{prefix}: {updated_rest}")
            i += 1
            continue
        out.append(line)
        i += 1
        block_lines: list[str] = []
        replaced = False
        while i < len(lines) and (not lines[i].strip() or lines[i][0] in (" ", "\t")):
            sub = lines[i]
            if not replaced and re.match(r"^  name\s*:", sub):
                block_lines.append(f"  name: {matched_side}")
                replaced = True
            else:
                block_lines.append(sub)
            i += 1
        if not replaced:
            block_lines.insert(0, f"  name: {matched_side}")
        out.extend(block_lines)
    if seen != {"blue", "red"}:
        missing = sorted({"blue", "red"} - seen)
        raise RuntimeError(f"match header missing side section(s): {', '.join(missing)}")
    updated_header = "\n".join(out)
    if header_text.endswith("\n"):
        updated_header += "\n"
    updated = updated_header + tail_text
    if header_side_names(updated) != {"blue": "blue", "red": "red"}:
        raise RuntimeError("failed to anonymize match header player names")
    return updated


def anonymize_match(match: Path) -> None:
    """Anonymize player names in a match YAML file in place."""
    text = match.read_text(encoding="utf-8")
    updated = anonymize_match_header(text)
    if updated != text:
        match.write_text(updated, encoding="utf-8")


def require_anonymized_names(match: Path, segments: list[dict], text: str) -> None:
    """Refuse to publish a match whose player names are not anonymized to blue/red."""
    header = segments[0] if segments and isinstance(segments[0], dict) else {}
    if isinstance(header.get("blue"), dict) and isinstance(header.get("red"), dict):
        names = {
            "blue": header["blue"].get("name"),
            "red": header["red"].get("name"),
        }
    else:
        names = header_side_names(text)
    for side in ("blue", "red"):
        actual = names.get(side)
        if actual != side:
            fail(
                f"{match.name} has non-anonymized {side}.name {actual!r} "
                f"(expected {side!r}); anonymize via mct corpus before publishing"
            )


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
            require_anonymized_names(match, segments, text)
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
