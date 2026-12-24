"""Write the generated name tables of docs/terminology/ from catalogs/.

    mct pack rules            rewrite every table
    mct pack rules --check    exit 1 when one is stale

`docs/terminology/` is the single source of generated entity name tables: each
row gives the ID, the official English name, the official Simplified Chinese
name, and the snake_case document name from `catalogs/`. A map has no document
name: a document writes its ID. The table sits between two markers and is
generated, never edited:

    <!-- names: officers -->
    ...
    <!-- /names -->

The kinds are `units`, `officers`, `commander_skills`, `equipment`,
`technologies`, `blueprints`, `energy_tower_skills` and `maps`. Only the
standard library is used, so scripts/check/check-docs.py can run it wherever
it runs.
"""

import argparse
import re
import sys
from pathlib import Path

from .. import build_data, env

BLOCK = re.compile(r"(<!-- names: (\w+) -->\n)(.*?)(<!-- /names -->)", re.S)
KINDS = ("units", "officers", "commander_skills", "equipment", "technologies",
         "blueprints", "energy_tower_skills", "maps")


def _terminology_dir(data_root: Path | None = None) -> Path:
    return env.data_root(data_root) / "docs" / "terminology"


def load_catalog(data_root: Path | None = None):
    return build_data.load_catalog(env.catalogs_dir(data_root))


def catalog_tables(data_root: Path | None = None):
    """Return (localized, named) tables extracted from catalogs/."""
    cat = load_catalog(data_root)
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


def table(kind, localized, named):
    rows = localized.get(kind, {})

    def line(cells):
        return "| " + " | ".join(cells) + " |"

    def names(row):
        en, zh_name = rows[row]
        return [cell(en), cell(zh_name)]

    if kind == "technologies":
        lines = [line(["Unit", "ID", "English", "中文", "Document name"]),
                 line(["---", "---:", "---", "---", "---"])]
        ordered = sorted(rows, key=lambda row: (named["technologies"].get(row, ("", ""))[1] or "", row))
        for row in ordered:
            document, unit = named["technologies"].get(row, ("", ""))
            lines.append(line([f"`{unit}`", str(row), *names(row), f"`{document}`"]))
        return lines
    if kind == "maps":
        lines = [line(["ID", "English", "中文"]), line(["---:", "---", "---"])]
        return lines + [line([str(row), *names(row)]) for row in sorted(rows)]
    lines = [line(["ID", "English", "中文", "Document name"]),
             line(["---:", "---", "---", "---"])]
    for row in sorted(rows):
        document = named.get(kind, {}).get(row, ("", ""))[0]
        lines.append(line([str(row), *names(row), f"`{document}`"]))
    return lines


def render(text, localized, named):
    def replace(match):
        kind = match.group(2)
        if kind not in KINDS:
            raise SystemExit(f"unknown name table kind {kind!r}; the kinds are {', '.join(KINDS)}")
        return match.group(1) + "\n".join(table(kind, localized, named)) + "\n" + match.group(4)

    return BLOCK.sub(replace, text)


def stale(data_root: Path | None = None):
    """Every document whose tables differ from what catalogs/ gives, with the new text."""
    localized, named = catalog_tables(data_root)
    changed = {}
    directory = _terminology_dir(data_root)
    if directory.is_dir():
        for path in sorted(directory.glob("*.md")):
            text = path.read_text(encoding="utf-8")
            updated = render(text, localized, named)
            if updated != text:
                changed[path] = updated
    return changed


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="exit 1 when any name table is stale")
    args = parser.parse_args(argv)
    root = env.data_root()
    changed = stale(root)
    if args.check:
        for path in changed:
            print(f"error: {path.relative_to(root)}: a name table is stale; run `mct pack rules`")
        return 1 if changed else 0
    for path, text in changed.items():
        path.write_text(text, encoding="utf-8")
        print(f"wrote {path.relative_to(root)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
