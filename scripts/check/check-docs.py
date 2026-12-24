#!/usr/bin/env python3
"""Check what a machine can check about the documents.

Relative links resolve, section anchors exist, readmes are spelled README.md,
no document repeats a paragraph unintentionally, the name tables of
docs/terminology/ match catalogs/ (and docs/rules/ carries no duplicate tables),
catalogs/ carries the single active GAME_VERSION shards plus compatibility
manifests, its generator exists, GAME_VERSION remains the only version pin
outside catalogs/meta.json, and docs/rules/ anchor sections resolve their
`Class.member` build anchors. Nothing here judges whether a sentence is true;
that still needs a reader.

Run from the repository root: python3 scripts/check/check-docs.py
"""

import json
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
FENCE = re.compile(r"^\s*```")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*$")


def tracked_markdown():
    out = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "*.md"],
        cwd=REPO,
        capture_output=True,
        text=True,
        check=True,
    )
    return sorted({Path(line) for line in out.stdout.split() if line and (REPO / line).exists()})


def outside_fences(text):
    """Yield (line number, line) for lines that are not inside a code fence."""
    fenced = False
    for number, line in enumerate(text.split("\n"), 1):
        if FENCE.match(line):
            fenced = not fenced
            continue
        if not fenced:
            yield number, line


def slug(title):
    """GitHub's heading anchor: lowercased, punctuation dropped, spaces hyphened."""
    text = title.replace("`", "")
    text = re.sub(r"[^\w\s-]", "", text, flags=re.UNICODE)
    return re.sub(r"\s+", "-", text.strip()).lower()


def headings(path):
    text = (REPO / path).read_text()
    return [(len(m.group(1)), m.group(2)) for _, line in outside_fences(text)
            for m in [HEADING.match(line)] if m]


def check_links(paths, fail):
    anchors = {str(p): {slug(t) for _, t in headings(p)} for p in paths}
    for path in paths:
        text = (REPO / path).read_text()
        for number, line in outside_fences(text):
            for match in LINK.finditer(line):
                target = match.group(1).strip()
                if target.startswith(("http://", "https://", "mailto:")):
                    continue
                file_part, _, anchor = target.partition("#")
                where = f"{path}:{number}"
                if not file_part:
                    if anchor and anchor not in anchors[str(path)]:
                        fail(f"{where}: no heading for anchor #{anchor}")
                    continue
                resolved = ((REPO / path).parent / file_part).resolve()
                if not resolved.exists():
                    fail(f"{where}: broken link {target}")
                    continue
                key = str(resolved.relative_to(REPO))
                if anchor and key in anchors and anchor not in anchors[key]:
                    fail(f"{where}: {file_part} has no heading for #{anchor}")


def check_readme_naming(fail):
    for path in REPO.rglob("readme*.md"):
        if any(part in {"target", ".git", ".venv", "work", "node_modules"} for part in path.parts):
            continue
        fail(f"{path.relative_to(REPO)}: readmes are spelled README.md")


def check_repeated_paragraphs(paths, fail):
    """Refuse a document that says the same paragraph twice.

    A document is prose written once. The same paragraph appearing again is a
    paste gone wrong, or a script's replacement that matched more than it
    meant to: an empty search string replaced into every gap of a file once
    turned a 101-line readme into 55,000 lines of its own paragraphs, and the
    link check had nothing to say about it. Short lines and fenced code are
    left alone, because a table row or a snippet can honestly repeat.
    """
    for path in paths:
        text = (REPO / path).read_text(encoding="utf-8")
        seen = set()
        fenced = False
        paragraph = []
        blocks = []
        for line in text.splitlines() + [""]:
            if line.startswith("```"):
                fenced = not fenced
                paragraph = []
                continue
            if fenced:
                continue
            if line.strip():
                paragraph.append(line.strip())
            elif paragraph:
                blocks.append(" ".join(paragraph))
                paragraph = []
        for block in blocks:
            if len(block) < 80 or block.startswith("|"):
                continue
            if block in seen:
                fail(f"{path}: a paragraph appears twice: {block[:60]}...")
                break
            seen.add(block)


# What a rules document may not cite, by docs/README.md's "Evidence a rule may
# cite": an untracked path or an asset path id, both of which move between
# builds or machines.
UNREPRODUCIBLE = (
    (re.compile(r"(?<![\w/.-])work/"), "a path under work/, which is not tracked"),
    (re.compile(r"\bpath[ _]id\b", re.I), "an asset path id, which moves between builds"),
)


def rules_markdown():
    return [
        path
        for path in sorted((REPO / "docs" / "rules").rglob("*.md"))
        if path.name != "README.md"
    ]


NAME_TABLE_MARKER = re.compile(r"^<!-- names:\s+\w+\s+-->", re.M)


def check_rules_evidence(fail):
    for path in rules_markdown():
        text = path.read_text(encoding="utf-8")
        if NAME_TABLE_MARKER.search(text):
            fail(f"{path.relative_to(REPO)}: generated name tables belong only in docs/terminology/")
        for number, line in outside_fences(text):
            for pattern, why in UNREPRODUCIBLE:
                if pattern.search(line):
                    fail(f"{path.relative_to(REPO)}:{number}: cites {why}")


# A rules document ends in `## 锚点` (optionally followed by `## 未确立`),
# listing the `Class.member` build anchors each rule rests on for
# `mct decomp rules-anchors`. During migration from legacy English rules
# documents, `## Evidence` with `### Read` is also accepted; fixture paths are
# no longer required or coupled here.
LEGACY_EVIDENCE_PARTS = ("Recorded", "Replayed", "Read", "Not established")
REPLAY_SCRIPTS = (
    "mct corpus verify",
    "mct corpus match",
)
ANCHOR = re.compile(r"`[A-Z][A-Za-z0-9_]*(?:\.[A-Z][A-Za-z0-9_]*)*\.[A-Za-z_][A-Za-z0-9_]*`")


def parse_anchor_tail(text):
    """Parse trailing `## 锚点` (+ optional `## 未确立`), returning (anchors, unresolved) or None."""
    sections, current = [], None
    for line in text.splitlines():
        if line.startswith("## "):
            current = (line[3:].strip(), [])
            sections.append(current)
        elif current is not None:
            current[1].append(line)
    if not sections:
        return None
    if sections[-1][0] == "锚点":
        anchor_lines, unresolved_lines = sections[-1][1], None
    elif len(sections) >= 2 and sections[-2][0] == "锚点" and sections[-1][0] == "未确立":
        anchor_lines, unresolved_lines = sections[-2][1], sections[-1][1]
    else:
        return None

    def extract_bullets(lines):
        bullets = []
        for line in lines:
            if line.startswith("- "):
                bullets.append(line[2:])
            elif line.startswith("  ") and bullets:
                bullets[-1] += " " + line.strip()
        return bullets

    anchors = extract_bullets(anchor_lines)
    unresolved = extract_bullets(unresolved_lines) if unresolved_lines is not None else None
    return anchors, unresolved


def legacy_evidence_items(text):
    """{part: [item text]} for a trailing legacy `## Evidence` section, or None."""
    parts, section, part = {}, None, None
    for line in text.splitlines():
        if line.startswith("## "):
            if section == "Evidence":
                return None
            section = line[3:].strip()
            part = None
        elif section == "Evidence" and line.startswith("### "):
            part = line[4:].strip()
            parts.setdefault(part, [])
        elif section == "Evidence" and part and line.startswith("- "):
            parts[part].append(line[2:])
        elif section == "Evidence" and part and line.startswith("  ") and parts[part]:
            parts[part][-1] += " " + line.strip()
    return parts if any(line.strip() == "## Evidence" for line in text.splitlines()) else None


def check_rules_evidence_sections(fail):
    for path in rules_markdown():
        name = path.relative_to(REPO)
        text = path.read_text(encoding="utf-8")
        tail = parse_anchor_tail(text)
        if tail is not None:
            anchors, unresolved = tail
            if not anchors:
                fail(f"{name}: `## 锚点` must contain at least one bullet with a `Class.member` anchor")
            for item in anchors:
                if not ANCHOR.search(item):
                    fail(f"{name}: an anchor item names no `Class.member` it rests on: {item[:80]}")
            if unresolved is not None and not unresolved:
                fail(f"{name}: `## 未确立` is empty; omit it when nothing is unresolved")
            continue

        parts = legacy_evidence_items(text)
        order = [part for part in LEGACY_EVIDENCE_PARTS if part in (parts or {})]
        if not parts or list(parts) != order or any(not items for items in parts.values()):
            fail(
                f"{name}: must end in `## 锚点` (with optional `## 未确立`) "
                f"or legacy `## Evidence` (parts among ### {', ### '.join(LEGACY_EVIDENCE_PARTS)})"
            )
            continue
        for item in parts.get("Replayed", []):
            if not any(f"`{script}`" in item for script in REPLAY_SCRIPTS):
                fail(f"{name}: a replayed claim cites mct corpus verify or "
                     f"mct corpus match: {item[:80]}")
        for item in parts.get("Read", []):
            if not ANCHOR.search(item):
                fail(f"{name}: a read claim names no `Class.member` it rests on: {item[:80]}")


# The game version is written once, in GAME_VERSION; everything else reads it.
# A five-part version string, or a build named by number, anywhere else is a
# second pin that nothing keeps in step.
VERSION_PIN = re.compile(r"\b[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\b|\b[Bb]uild[- ][0-9]{3,}\b")
VERSION_WRITERS = {"GAME_VERSION"}


def check_version_pins(fail):
    listed = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
        cwd=REPO,
        check=True,
        capture_output=True,
    ).stdout.decode().split("\0")
    for name in filter(None, listed):
        if name in VERSION_WRITERS or name == "catalogs/meta.json":
            continue
        try:
            text = (REPO / name).read_text()
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
        for number, line in enumerate(text.splitlines(), 1):
            match = VERSION_PIN.search(line)
            if match and not match.group(0).startswith("0.0.0.0."):
                fail(f"{name}:{number}: names a game version ({match.group(0)}); GAME_VERSION is the only place")


def _ensure_mct_path():
    tools_python = str(REPO / "mechcore-tools" / "python")
    if tools_python not in sys.path:
        sys.path.insert(0, tools_python)


def check_name_tables(fail):
    """The name tables of docs/terminology/ are what catalogs/ gives."""
    _ensure_mct_path()
    from mct.pack import name_tables

    for path in name_tables.stale(REPO):
        fail(f"{path.relative_to(REPO)}: a name table is stale; run `mct pack rules`")


def check_catalogs(fail):
    """The single active GAME_VERSION catalog shards and compat manifests exist under catalogs/."""
    _ensure_mct_path()
    from mct import build_data

    version = (REPO / "GAME_VERSION").read_text(encoding="utf-8").strip()
    builder = REPO / "mechcore-tools" / "python" / "mct" / "pack" / "build_catalog.py"
    if not builder.is_file():
        fail("catalogs/README.md: mechcore-tools/python/mct/pack/build_catalog.py does not exist")
    tracked = {
        p
        for p in subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "catalogs"],
            cwd=REPO,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.split()
        if (REPO / p).exists()
    }
    allowed = {"catalogs/README.md"} | {
        f"catalogs/{name}" for name in (*build_data.CATALOG_SHARDS, *build_data.CATALOG_COMPAT_FILES)
    }
    for path in sorted(allowed - tracked):
        fail(f"catalogs/: missing required file {path}")
    for path in sorted(tracked - allowed):
        fail(f"{path}: unexpected file under catalogs/")
    meta_path = REPO / "catalogs" / "meta.json"
    if meta_path.is_file():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        if meta.get("build") != version:
            fail(f"catalogs/meta.json: build is {meta.get('build')!r}, expected GAME_VERSION {version!r}")


def check_player_hud_assets(fail):
    """Player HUD JSON assets cover every entity in catalogs/ and resolve every image key."""
    _ensure_mct_path()
    from mct import build_data

    if not (REPO / "catalogs" / "meta.json").is_file():
        return
    cat = build_data.load_catalog(REPO / "catalogs")
    web = REPO / "apps" / "mechbench" / "web" / "public" / "player"

    def load_web(name):
        path = web / name
        if not path.is_file():
            fail(f"apps/mechbench/web/public/player/{name}: file is missing; run `mct pack assets`")
            return None
        return json.loads(path.read_text(encoding="utf-8"))

    if (officers := load_web("officers.json")) is not None:
        expected = {str(entry["id"]) for entry in cat["officers"].values()}
        if set(officers) != expected:
            fail("apps/mechbench/web/public/player/officers.json: keys differ from active catalog; rerun `mct pack assets`")

    if (towers := load_web("tower-cards.json")) is not None:
        expected_energy = {str(entry["id"]) for entry in cat["energy_tower_skills"].values()}
        expected_blueprints = {str(entry["id"]) for entry in cat["blueprints"].values()}
        images = towers.get("images") or {}
        if set(towers.get("energy", {})) != expected_energy or set(towers.get("blueprints", {})) != expected_blueprints:
            fail("apps/mechbench/web/public/player/tower-cards.json: keys differ from active catalog; rerun `mct pack assets`")
        referenced = set(towers.get("energy", {}).values()) | set(towers.get("blueprints", {}).values())
        if missing := referenced - images.keys():
            fail(f"apps/mechbench/web/public/player/tower-cards.json: missing image keys {sorted(missing)[:5]}")

    if (arsenal := load_web("arsenal.json")) is not None:
        expected_skills = {str(entry["id"]) for entry in cat["commander_skills"].values()}
        expected_equip = {str(entry["id"]) for entry in cat["equipments"].values()}
        images = arsenal.get("images") or {}
        if set(arsenal.get("skills", {})) != expected_skills or set(arsenal.get("equipment", {})) != expected_equip:
            fail("apps/mechbench/web/public/player/arsenal.json: keys differ from active catalog; rerun `mct pack assets`")
        referenced = {row["icon"] for row in (*arsenal.get("skills", {}).values(), *arsenal.get("equipment", {}).values())}
        if missing := referenced - images.keys():
            fail(f"apps/mechbench/web/public/player/arsenal.json: missing image keys {sorted(missing)[:5]}")

    if (panels := load_web("unit-panels.json")) is not None:
        expected_units = set(cat["technologies"].keys())
        expected_techs = {str(t["id"]) for m in cat["technologies"].values() for t in m.values()}
        images = panels.get("images") or {}
        if set(panels.get("units", {})) != expected_units or set(panels.get("techs", {})) != expected_techs:
            fail("apps/mechbench/web/public/player/unit-panels.json: keys differ from active catalog; rerun `mct pack assets`")
        referenced = {u["portrait"] for u in panels.get("units", {}).values()} | {t["icon"] for t in panels.get("techs", {}).values()}
        if missing := referenced - images.keys():
            fail(f"apps/mechbench/web/public/player/unit-panels.json: missing image keys {sorted(missing)[:5]}")


def main():
    problems = []
    paths = tracked_markdown()
    check_links(paths, problems.append)
    check_readme_naming(problems.append)
    check_repeated_paragraphs(paths, problems.append)
    check_name_tables(problems.append)
    check_catalogs(problems.append)
    check_player_hud_assets(problems.append)
    check_rules_evidence(problems.append)
    check_version_pins(problems.append)
    check_rules_evidence_sections(problems.append)

    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    print(f"{len(paths)} markdown files checked")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
