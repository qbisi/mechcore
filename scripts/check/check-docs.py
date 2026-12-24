#!/usr/bin/env python3
"""Check what a machine can check about the documents.

Relative links resolve, section anchors exist, readmes are spelled README.md,
no document repeats a paragraph unintentionally, packs/reference/ satisfies the
ModPack manifest and shard contract, and no tracked file carries stray 5-part
version pins. When the optional commercial alignment directories
(packs/mechabellum/, docs/rules/, docs/terminology/, mechcore-tools/) are
present, this script also validates generated name tables, Mechabellum pack
alignment to GAME_VERSION, player HUD assets, and docs/rules/ build anchors;
when those directories are absent (such as in a clean reference-pack-only core
export), the commercial checks auto-skip cleanly.

Run from the repository root: python3 scripts/check/check-docs.py
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

CATALOG_SHARDS = (
    "meta.json",
    "units.json",
    "technologies.json",
    "maps.json",
    "commander_skills.json",
    "equipments.json",
    "officers.json",
    "reinforcements.json",
)

SKIP_WALK_DIRS = {"target", ".git", ".venv", "work", "node_modules"}

# Optional commercial alignment roots that may be absent in a stripped
# reference-pack-only core export. When one of these roots is present in the
# repository, links pointing into it are validated strictly; when absent, links
# targeting that omitted subtree are skipped cleanly.
OPTIONAL_COMMERCIAL_ROOTS = (
    Path("packs") / "mechabellum",
    Path("docs") / "rules",
    Path("docs") / "terminology",
    Path("mechcore-tools"),
    Path("tests"),
    Path("GAME_VERSION"),
)

LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
FENCE = re.compile(r"^\s*```")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*$")


def tracked_markdown(root=REPO):
    if (root / ".git").exists():
        out = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "*.md"],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
        )
        return sorted({Path(line) for line in out.stdout.split() if line and (root / line).exists()})
    return sorted(
        path.relative_to(root)
        for path in root.rglob("*.md")
        if not any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts)
    )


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


def headings(path, root=REPO):
    text = (root / path).read_text(encoding="utf-8")
    return [(len(m.group(1)), m.group(2)) for _, line in outside_fences(text)
            for m in [HEADING.match(line)] if m]


def check_links(paths, fail, root=REPO):
    anchors = {str(p): {slug(t) for _, t in headings(p, root)} for p in paths}
    for path in paths:
        text = (root / path).read_text(encoding="utf-8")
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
                resolved = ((root / path).parent / file_part).resolve()
                try:
                    rel_target = resolved.relative_to(root.resolve())
                except ValueError:
                    fail(f"{where}: link escapes repository root: {target}")
                    continue
                if not resolved.exists():
                    if any(
                        (rel_target == opt or opt in rel_target.parents)
                        and not (root / opt).exists()
                        for opt in OPTIONAL_COMMERCIAL_ROOTS
                    ):
                        continue
                    fail(f"{where}: broken link {target}")
                    continue
                key = str(rel_target)
                if anchor and key in anchors and anchor not in anchors[key]:
                    fail(f"{where}: {file_part} has no heading for #{anchor}")


def check_readme_naming(fail, root=REPO):
    for path in root.rglob("readme*.md"):
        if any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts):
            continue
        fail(f"{path.relative_to(root)}: readmes are spelled README.md")


def check_repeated_paragraphs(paths, fail, root=REPO):
    """Refuse a document that says the same paragraph twice.

    A document is prose written once. The same paragraph appearing again is a
    paste gone wrong, or a script's replacement that matched more than it
    meant to: an empty search string replaced into every gap of a file once
    turned a 101-line readme into 55,000 lines of its own paragraphs, and the
    link check had nothing to say about it. Short lines and fenced code are
    left alone, because a table row or a snippet can honestly repeat.
    """
    for path in paths:
        text = (root / path).read_text(encoding="utf-8")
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


def rules_markdown(root=REPO):
    rules_dir = root / "docs" / "rules"
    if not rules_dir.is_dir():
        return []
    return [
        path
        for path in sorted(rules_dir.rglob("*.md"))
        if path.name != "README.md"
    ]


NAME_TABLE_MARKER = re.compile(r"^<!-- names:\s+\w+\s+-->", re.M)


def check_rules_evidence(fail, root=REPO, skipped=None):
    rules = rules_markdown(root)
    if not rules:
        if skipped is not None:
            skipped.append("docs-rules")
        return
    for path in rules:
        text = path.read_text(encoding="utf-8")
        if NAME_TABLE_MARKER.search(text):
            fail(f"{path.relative_to(root)}: generated name tables belong only in docs/terminology/")
        for number, line in outside_fences(text):
            for pattern, why in UNREPRODUCIBLE:
                if pattern.search(line):
                    fail(f"{path.relative_to(root)}:{number}: cites {why}")


# A rules document ends in `## 锚点` (optionally followed by `## 未确立`),
# listing the `Class.member` build anchors each rule rests on for
# `mct decomp rules-anchors`.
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


def check_rules_evidence_sections(fail, root=REPO):
    for path in rules_markdown(root):
        name = path.relative_to(root)
        text = path.read_text(encoding="utf-8")
        tail = parse_anchor_tail(text)
        if tail is None:
            fail(f"{name}: must end in `## 锚点` (with optional `## 未确立`)")
            continue
        anchors, unresolved = tail
        if not anchors:
            fail(f"{name}: `## 锚点` must contain at least one bullet with a `Class.member` anchor")
        for item in anchors:
            if not ANCHOR.search(item):
                fail(f"{name}: an anchor item names no `Class.member` it rests on: {item[:80]}")
        if unresolved is not None and not unresolved:
            fail(f"{name}: `## 未确立` is empty; omit it when nothing is unresolved")


# The game version is written once, in GAME_VERSION; everything else reads it.
# A five-part version string, or a build named by number, anywhere else is a
# second pin that nothing keeps in step.
VERSION_PIN = re.compile(r"\b[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\b|\b[Bb]uild[- ][0-9]{3,}\b")
VERSION_WRITERS = {"GAME_VERSION"}


def check_version_pins(fail, root=REPO):
    if (root / ".git").exists():
        listed = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            cwd=root,
            check=True,
            capture_output=True,
        ).stdout.decode().split("\0")
        names = [name for name in listed if name]
    else:
        names = [
            str(path.relative_to(root))
            for path in sorted(root.rglob("*"))
            if path.is_file()
            and not any(part in SKIP_WALK_DIRS for part in path.relative_to(root).parts)
        ]
    for name in names:
        if name in VERSION_WRITERS or name in {
            "packs/mechabellum/pack.json",
            "packs/mechabellum/data/meta.json",
        }:
            continue
        try:
            text = (root / name).read_text(encoding="utf-8")
        except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
            continue
        for number, line in enumerate(text.splitlines(), 1):
            match = VERSION_PIN.search(line)
            if match and not match.group(0).startswith("0.0.0.0."):
                fail(f"{name}:{number}: names a game version ({match.group(0)}); GAME_VERSION is the only place")


def _ensure_mct_path(root=REPO):
    tools_python = str(root / "mechcore-tools" / "python")
    if tools_python not in sys.path:
        sys.path.insert(0, tools_python)


def check_reference_pack(fail, root=REPO):
    """Validate packs/reference/ ModPack manifest and 8-shard consistency (core check)."""
    ref_dir = root / "packs" / "reference"
    manifest_path = ref_dir / "pack.json"
    if not manifest_path.is_file():
        fail("packs/reference/pack.json: missing synthetic reference pack manifest")
        return

    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        fail(f"packs/reference/pack.json: invalid JSON ({exc})")
        return

    if not isinstance(manifest, dict):
        fail("packs/reference/pack.json: manifest must be a JSON object")
        return

    if manifest.get("schema_version") != 1:
        fail(f"packs/reference/pack.json: schema_version is {manifest.get('schema_version')!r}, expected 1")
    if manifest.get("kind", "pack") != "pack":
        fail(f"packs/reference/pack.json: kind is {manifest.get('kind')!r}, expected 'pack'")
    if manifest.get("id") != "reference":
        fail(f"packs/reference/pack.json: id is {manifest.get('id')!r}, expected 'reference'")
    version = manifest.get("version")
    if not isinstance(version, str) or not version.strip():
        fail("packs/reference/pack.json: missing or empty version")
        return
    compat_build = manifest.get("compat_build", version)
    data_dir_rel = manifest.get("data_dir", "data")
    data_dir = ref_dir / data_dir_rel

    seen_keys = {}
    for name in CATALOG_SHARDS:
        shard_path = data_dir / name
        if not shard_path.is_file():
            fail(f"packs/reference/{data_dir_rel}/{name}: missing required synthetic reference shard")
            continue
        try:
            shard = json.loads(shard_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            fail(f"packs/reference/{data_dir_rel}/{name}: invalid JSON ({exc})")
            continue
        if not isinstance(shard, dict):
            fail(f"packs/reference/{data_dir_rel}/{name}: shard must be a JSON object")
            continue
        for key in shard:
            if key in seen_keys:
                fail(
                    f"packs/reference/{data_dir_rel}/{name}: duplicate top-level key {key!r} "
                    f"(already defined in {seen_keys[key]})"
                )
            else:
                seen_keys[key] = name
        if name == "meta.json":
            if shard.get("schema_version") != 1:
                fail(
                    f"packs/reference/{data_dir_rel}/meta.json: schema_version is "
                    f"{shard.get('schema_version')!r}, expected 1"
                )
            if shard.get("build") != compat_build:
                fail(
                    f"packs/reference/{data_dir_rel}/meta.json: build is {shard.get('build')!r}, "
                    f"expected manifest compat_build {compat_build!r}"
                )

    assets_manifest_rel = manifest.get("assets_manifest")
    if assets_manifest_rel is not None:
        if not isinstance(assets_manifest_rel, str) or not assets_manifest_rel.strip():
            fail("packs/reference/pack.json: assets_manifest must be a non-empty relative path string")
            return
        assets_manifest_path = ref_dir / assets_manifest_rel
        if not assets_manifest_path.is_file():
            fail(f"packs/reference/{assets_manifest_rel}: missing declared assets manifest")
            return
        try:
            assets_manifest = json.loads(assets_manifest_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            fail(f"packs/reference/{assets_manifest_rel}: invalid JSON ({exc})")
            return
        if not isinstance(assets_manifest, dict):
            fail(f"packs/reference/{assets_manifest_rel}: assets manifest must be a JSON object")
            return
        if assets_manifest.get("schema_version") != 1:
            fail(
                f"packs/reference/{assets_manifest_rel}: schema_version is "
                f"{assets_manifest.get('schema_version')!r}, expected 1"
            )
        i18n_map = assets_manifest.get("i18n")
        if i18n_map is not None:
            if not isinstance(i18n_map, dict):
                fail(f"packs/reference/{assets_manifest_rel}: i18n must be a JSON object")
            else:
                manifest_dir = assets_manifest_path.parent
                for locale, rel_path in i18n_map.items():
                    if not isinstance(rel_path, str) or not rel_path.strip():
                        fail(f"packs/reference/{assets_manifest_rel}: i18n.{locale} must be a relative path")
                        continue
                    locale_path = manifest_dir / rel_path
                    if not locale_path.is_file():
                        fail(f"packs/reference/{assets_manifest_rel}: missing i18n.{locale} file {rel_path}")
                        continue
                    try:
                        locale_data = json.loads(locale_path.read_text(encoding="utf-8"))
                    except json.JSONDecodeError as exc:
                        fail(f"{locale_path.relative_to(root)}: invalid JSON ({exc})")
                        continue
                    if not isinstance(locale_data, dict):
                        fail(f"{locale_path.relative_to(root)}: i18n table must be a JSON object")


def check_name_tables(fail, root=REPO, skipped=None):
    """The name tables of docs/terminology/ match packs/mechabellum/ (optional commercial check)."""
    if not (
        (root / "docs" / "terminology").is_dir()
        and (root / "packs" / "mechabellum").is_dir()
        and (root / "mechcore-tools" / "python").is_dir()
    ):
        if skipped is not None:
            skipped.append("name-tables")
        return
    _ensure_mct_path(root)
    from mct.pack import name_tables

    for path in name_tables.stale(root):
        fail(f"{path.relative_to(root)}: a name table is stale; run `mct pack rules`")


def check_mechabellum_pack(fail, root=REPO, skipped=None):
    """Verify packs/mechabellum/ alignment to GAME_VERSION (optional commercial check)."""
    if not (
        (root / "packs" / "mechabellum").is_dir()
        and (root / "GAME_VERSION").is_file()
        and (root / "mechcore-tools" / "python").is_dir()
    ):
        if skipped is not None:
            skipped.append("mechabellum-pack")
        return
    _ensure_mct_path(root)
    from mct import build_data

    version = (root / "GAME_VERSION").read_text(encoding="utf-8").strip()
    builder = root / "mechcore-tools" / "python" / "mct" / "pack" / "build_catalog.py"
    if not builder.is_file():
        fail("packs/README.md: mechcore-tools/python/mct/pack/build_catalog.py does not exist")

    if (root / ".git").exists():
        mech_tracked = {
            p
            for p in subprocess.run(
                ["git", "ls-files", "--cached", "--others", "--exclude-standard", "packs/mechabellum"],
                cwd=root,
                capture_output=True,
                text=True,
                check=True,
            ).stdout.split()
            if (root / p).exists()
        }
    else:
        mech_tracked = {
            str(p.relative_to(root))
            for p in (root / "packs" / "mechabellum").rglob("*")
            if p.is_file()
        }
    mech_allowed = (
        {"packs/mechabellum/pack.json"}
        | {f"packs/mechabellum/data/{name}" for name in build_data.CATALOG_SHARDS}
        | {f"packs/mechabellum/compat/{name}" for name in build_data.CATALOG_COMPAT_FILES}
    )
    for path in sorted(mech_allowed - mech_tracked):
        fail(f"packs/mechabellum/: missing required file {path}")
    for path in sorted(mech_tracked - mech_allowed):
        fail(f"{path}: unexpected file under packs/mechabellum/")

    meta_path = root / "packs" / "mechabellum" / "data" / "meta.json"
    if meta_path.is_file():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        if meta.get("build") != version:
            fail(f"packs/mechabellum/data/meta.json: build is {meta.get('build')!r}, expected GAME_VERSION {version!r}")
    manifest_path = root / "packs" / "mechabellum" / "pack.json"
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        if manifest.get("version") != version:
            fail(f"packs/mechabellum/pack.json: version is {manifest.get('version')!r}, expected GAME_VERSION {version!r}")
        if manifest.get("compat_build", manifest.get("version")) != version:
            fail(f"packs/mechabellum/pack.json: compat_build does not match GAME_VERSION {version!r}")


def check_player_hud_assets(fail, root=REPO, skipped=None):
    """Player HUD JSON assets cover every entity in packs/mechabellum/ (optional commercial check)."""
    data_dir = root / "packs" / "mechabellum" / "data"
    web = root / "apps" / "mechbench" / "web" / "public" / "player"
    if not (
        (data_dir / "meta.json").is_file()
        and (root / "mechcore-tools" / "python").is_dir()
        and (web / "officers.json").is_file()
    ):
        if skipped is not None:
            skipped.append("player-hud-assets")
        return
    _ensure_mct_path(root)
    from mct import build_data

    cat = build_data.load_catalog(data_dir)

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


def main(argv=None):
    parser = argparse.ArgumentParser(description="Check repository documentation and pack invariants.")
    parser.add_argument("--root", type=Path, default=REPO, help="repository root directory")
    args = parser.parse_args(argv)
    root = args.root.resolve()

    problems = []
    skipped = []
    paths = tracked_markdown(root)
    check_links(paths, problems.append, root)
    check_readme_naming(problems.append, root)
    check_repeated_paragraphs(paths, problems.append, root)
    check_reference_pack(problems.append, root)
    check_version_pins(problems.append, root)

    check_name_tables(problems.append, root, skipped)
    check_mechabellum_pack(problems.append, root, skipped)
    check_player_hud_assets(problems.append, root, skipped)
    check_rules_evidence(problems.append, root, skipped)
    check_rules_evidence_sections(problems.append, root)

    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    if skipped:
        print(
            f"{len(paths)} markdown files checked "
            f"({len(skipped)} optional commercial check(s) skipped: {', '.join(skipped)})"
        )
    else:
        print(f"{len(paths)} markdown files checked")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
