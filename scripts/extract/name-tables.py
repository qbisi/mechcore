#!/usr/bin/env python3
"""Write the name tables of docs/rules/ and docs/terminology/ from catalogs/<GAME_VERSION>.json.

    python3 scripts/extract/name-tables.py            rewrite every table
    python3 scripts/extract/name-tables.py --check    exit 1 when one is stale

A rules document that names units, officers, commander skills, equipment or
technologies carries a table of their official English names and the names a
document writes for them, so a reader can find each one in the game. A
terminology document carries the same table with the official Simplified
Chinese name beside the English one; docs/terminology/ is where Chinese is
written. The table sits between two markers and is generated, never edited:

    <!-- names: officers -->
    ...
    <!-- /names -->

The kinds are `units`, `officers`, `commander_skills`, `equipment`,
`technologies`, `blueprints`, `energy_tower_skills` and `maps`. Each row gives
the ID, the English name, the Chinese one in a terminology document, and the
name a document writes, from `catalogs/<GAME_VERSION>.json`. A map has no
document name: a document writes its ID. Only the standard library is used, so
scripts/check/check-docs.py can run it wherever it runs.
"""

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# Each directory with tables, and whether its tables carry the Chinese name.
DIRECTORIES = ((ROOT / "docs" / "rules", False), (ROOT / "docs" / "terminology", True))
BLOCK = re.compile(r"(<!-- names: (\w+) -->\n)(.*?)(<!-- /names -->)", re.S)
KINDS = ("units", "officers", "commander_skills", "equipment", "technologies",
         "blueprints", "energy_tower_skills", "maps")


def load_catalog():
    build = (ROOT / "GAME_VERSION").read_text(encoding="utf-8").strip()
    path = ROOT / "catalogs" / f"{build}.json"
    return json.loads(path.read_text(encoding="utf-8"))


def catalog_tables():
    """Return (localized, named) tables extracted from catalogs/<GAME_VERSION>.json."""
    cat = load_catalog()
    localized = {kind: {} for kind in KINDS}
    named = {kind: {} for kind in KINDS}

    for doc_name, unit in cat["units"].items():
        loc = unit.get("localization")
        if loc is None:
            continue
        uid = int(unit["id"])
        localized["units"][uid] = (loc["en"], loc["zh"])
        named["units"][uid] = (doc_name, None)

    for kind, key in (
        ("officers", "officers"),
        ("commander_skills", "commander_skills"),
        ("equipment", "equipments"),
        ("blueprints", "blueprints"),
        ("energy_tower_skills", "energy_tower_skills"),
    ):
        for doc_name, entry in cat[key].items():
            eid = int(entry["id"])
            loc = entry["localization"]
            localized[kind][eid] = (loc["en"], loc["zh"])
            named[kind][eid] = (doc_name, None)

    for unit_name, techs in cat["technologies"].items():
        for doc_name, tech in techs.items():
            tid = int(tech["id"])
            loc = tech["localization"]
            localized["technologies"][tid] = (loc["en"], loc["zh"])
            named["technologies"][tid] = (doc_name, unit_name)

    for map_id, loc in cat["maps"].get("localization", {}).items():
        localized["maps"][int(map_id)] = (loc["en"], loc["zh"])

    return localized, named


def cell(text):
    return text.replace("|", "\\|")


def table(kind, localized, named, chinese):
    rows = localized.get(kind, {})
    zh = ["中文"] if chinese else []

    def line(cells):
        return "| " + " | ".join(cells) + " |"

    def names(row):
        en, zh_name = rows[row]
        return [cell(en)] + ([cell(zh_name)] if chinese else [])

    if kind == "technologies":
        lines = [line(["Unit", "ID", "English", *zh, "Document name"]),
                 line(["---", "---:", "---", *["---"] * len(zh), "---"])]
        ordered = sorted(rows, key=lambda row: (named["technologies"].get(row, ("", ""))[1] or "", row))
        for row in ordered:
            document, unit = named["technologies"].get(row, ("", ""))
            lines.append(line([f"`{unit}`", str(row), *names(row), f"`{document}`"]))
        return lines
    if kind == "maps":
        lines = [line(["ID", "English", *zh]), line(["---:", "---", *["---"] * len(zh)])]
        return lines + [line([str(row), *names(row)]) for row in sorted(rows)]
    lines = [line(["ID", "English", *zh, "Document name"]),
             line(["---:", "---", *["---"] * len(zh), "---"])]
    for row in sorted(rows):
        document = named.get(kind, {}).get(row, ("", ""))[0]
        lines.append(line([str(row), *names(row), f"`{document}`"]))
    return lines


def render(text, localized, named, chinese):
    def replace(match):
        kind = match.group(2)
        if kind not in KINDS:
            raise SystemExit(f"unknown name table kind {kind!r}; the kinds are {', '.join(KINDS)}")
        return match.group(1) + "\n".join(table(kind, localized, named, chinese)) + "\n" + match.group(4)

    return BLOCK.sub(replace, text)


def stale():
    """Every document whose tables differ from what catalogs/<GAME_VERSION>.json gives, with the new text."""
    localized, named = catalog_tables()
    changed = {}
    for directory, chinese in DIRECTORIES:
        for path in sorted(directory.glob("*.md")):
            text = path.read_text(encoding="utf-8")
            updated = render(text, localized, named, chinese)
            if updated != text:
                changed[path] = updated
    return changed


def main():
    changed = stale()
    if "--check" in sys.argv[1:]:
        for path in changed:
            print(f"error: {path.relative_to(ROOT)}: a name table is stale; run scripts/extract/name-tables.py")
        return 1 if changed else 0
    for path, text in changed.items():
        path.write_text(text, encoding="utf-8")
        print(f"wrote {path.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
