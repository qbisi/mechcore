#!/usr/bin/env python3
"""Extract the build's official English names (`names.json` & `localization.json`).

A match document names what a side holds rather than numbering it: an
officer, a unit's technologies, a blueprint, an energy tower skill, a
commander skill and an equipment item. The
names are the game's own English localization, the `I2LanguagesForConfigData`
language source in `resources.assets` as `scripts/build_data.py` reads it,
where each configuration row has a term `ConfigData/<Table>/name_<id>`. A name is spelled in snake case: lower case, apostrophes
dropped, and every run of other characters one underscore, so "Vulcan's
Descent" is `vulcans_descent` as a layout already spells it.

Which rows are named is what a standard 1v1 match can hold: the officers a
reinforcement card grants (`reinforce_items.json`) and the opening
specialists (`advance_teams.json`); the commander skills a card, one of
those officers or a blueprint grants, and the equipment a card or one of those
officers hands out; the technologies `unit_techs.json` lists per unit;
and the blueprints and energy tower skills `economy.json` lists.

Names within one kind have to be distinct, a technology's within its unit, and
a reinforcement card's across the officers, commander skills and equipment it
can grant, since a card is named by what it grants. One clash is resolved by
rule: a skill a card grants that shares its name with a skill a blueprint
grants takes a `_card` suffix, which makes the card's Mobile Beacon
`mobile_beacon_card`. Any other clash stops the extraction rather than
inventing a spelling.

    python3 scripts/extract/extract_names.py [--build BUILD]
"""

import collections
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402
import catalog_metadata  # noqa: E402
from extract_opening import MAPS  # noqa: E402

OUT = catalog_metadata.extract_dir()
OUTPUT = OUT / "names.json"
LOCALIZATION = OUT / "localization.json"
# Technologies are spread over every table whose rows are technologies; these
# two carry some without saying so in their names.
TECHNOLOGY_TABLES = ("SearchTargetSpecificData", "BurrowData")


def named(terms, table: str, row: int) -> str | None:
    value = terms.get(f"ConfigData/{table}/name_{row}")
    return build_data.snake(value[0]) if value and value[0] else None


def distinct(rows: dict[int, str], kind: str) -> dict[int, str]:
    """Refuses two rows of one kind that share a name."""
    clash = sorted(name for name, count in collections.Counter(rows.values()).items() if count > 1)
    if clash:
        raise SystemExit(f"{kind} names collide: {clash}")
    return rows


def official(terms, tables, row):
    """A row's official English and Simplified Chinese names, from whichever table localizes it."""
    for table in tables:
        value = terms.get(f"ConfigData/{table}/name_{row}")
        if value and value[0]:
            return value[0], value[1]
    raise SystemExit(f"row {row} has no official name in {tables}")


def write_localization(terms, officers, commander_skills, equipment, technologies,
                       skill_tables, equipment_tables, technology_tables, blueprints, skills):
    """The official English and Chinese names of what a match names, for readers."""
    cards = build_data.container()["cardDatas"]
    units = {
        card["mechID"]
        for card in cards
        if build_data.in_standard(card) and not card["isTestUnit"] and card["specialUnit"] <= 0
    }
    sections = [
        ("units", {unit: official(terms, ["MechData"], unit) for unit in units}),
        ("officers", {row: official(terms, ["OfficerData"], row) for row in officers}),
        ("commander_skills", {row: official(terms, skill_tables, row) for row in commander_skills}),
        ("equipment", {row: official(terms, equipment_tables, row) for row in equipment}),
        ("technologies", {row: official(terms, technology_tables, row)
                          for rows in technologies.values() for row in rows}),
        ("blueprints", {row: official(terms, ["BlueprintData"], row) for row in blueprints}),
        ("energy_tower_skills", {row: official(terms, ["EnergyTowerSkillData"], row) for row in skills}),
        ("maps", {row: official(terms, ["MatchSetting"], row) for row in MAPS}),
    ]
    doc = {"schema": "mechcore.localization"}
    for section, rows in sections:
        doc[section] = {
            str(row): {"en": en, "zh": zh}
            for row, (en, zh) in sorted(rows.items())
        }
    catalog_metadata.write_staging(LOCALIZATION, doc)


def main():
    build_data.arguments(__doc__)
    terms = build_data._terms()
    items = catalog_metadata.load_staging(OUT / "reinforce_items.json")["items"]
    held = {row["id"] for row in items if row["kind"] == "officer"} | {
        row["id"]
        for row in catalog_metadata.load_staging(OUT / "advance_teams.json")["teams"]
        if row["kind"] == "officer"
    }
    officers = {}
    for row in sorted(held):
        name = named(terms, "OfficerData", row)
        if name is None:
            raise SystemExit(f"officer {row} has no English name")
        officers[row] = name
    officers = distinct(officers, "officer")

    economy = catalog_metadata.load_staging(OUT / "economy.json")
    delivered = [
        row
        for row in catalog_metadata.load_staging(OUT / "officers.json")["officers"]
        if row["id"] in held
    ]
    by_blueprint = {row["grants_skill"] for row in economy["blueprints"] if "grants_skill" in row}
    by_card = {row["id"] for row in items if row["kind"] == "commander_skill"}
    skill_ids = by_blueprint | by_card | {
        skill for row in delivered for skill in row.get("commander_skills", [])
    }
    skill_tables = sorted({term.split("/")[1] for term in terms if term.startswith("ConfigData/CSD_")})
    skills_named = {}
    for skill in sorted(skill_ids):
        found = {named(terms, table, skill) for table in skill_tables} - {None}
        if len(found) != 1:
            raise SystemExit(f"commander skill {skill} has names {found}")
        skills_named[skill] = found.pop()
    blueprint_names = {skills_named[skill] for skill in by_blueprint}
    for skill in sorted(skill_ids - by_blueprint):
        if skill in by_card and skills_named[skill] in blueprint_names:
            skills_named[skill] += "_card"
    commander_skills = distinct(skills_named, "commander skill")

    equipment_ids = {row["id"] for row in items if row["kind"] == "equipment"} | {
        item for row in delivered for item in row.get("equipment", [])
    }
    equipment_tables = sorted(
        {term.split("/")[1] for term in terms if re.match(r"ConfigData/\w*EquipmentData/", term)}
    )
    equipment = {}
    for item in sorted(equipment_ids):
        found = {named(terms, table, item) for table in equipment_tables} - {None}
        if len(found) != 1:
            raise SystemExit(f"equipment {item} has names {found}")
        equipment[item] = found.pop()
    equipment = distinct(equipment, "equipment")
    distinct({**officers, **commander_skills, **equipment}, "reinforcement card")

    tables = [
        table.split("/")[1]
        for table in {"/".join(term.split("/")[:2]) for term in terms}
        if "Tech" in table or table.endswith(TECHNOLOGY_TABLES)
    ]
    technologies = {}
    for unit in catalog_metadata.load_staging(OUT / "unit_techs.json")["units"]:
        rows = {}
        for technology in unit["technologies"]:
            found = {named(terms, table, technology["id"]) for table in tables} - {None}
            if len(found) != 1:
                raise SystemExit(f"technology {technology['id']} has names {found}")
            rows[technology["id"]] = found.pop()
        technologies[unit["type"]] = distinct(rows, f"{unit['type']} technology")

    blueprints = {
        row["id"]: named(terms, "BlueprintData", row["id"]) for row in economy["blueprints"]
    }
    skills = {
        row["id"]: named(terms, "EnergyTowerSkillData", row["id"])
        for row in economy["energy_tower_skills"]
    }
    for kind, rows in (("blueprint", blueprints), ("energy tower skill", skills)):
        if None in rows.values():
            raise SystemExit(f"a {kind} has no English name: {rows}")
        distinct(rows, kind)

    catalog_metadata.write_staging(OUTPUT, {
        "schema": "mechcore.names",
        "officers": {str(row): name for row, name in sorted(officers.items())},
        "technologies": {
            unit: {str(row): name for row, name in sorted(rows.items())}
            for unit, rows in technologies.items()
        },
        "blueprints": {str(row): name for row, name in sorted(blueprints.items())},
        "energy_tower_skills": {str(row): name for row, name in sorted(skills.items())},
        "commander_skills": {str(row): name for row, name in sorted(commander_skills.items())},
        "equipment": {str(row): name for row, name in sorted(equipment.items())},
    })
    write_localization(terms, officers, commander_skills, equipment, technologies,
                       skill_tables, equipment_tables, tables, blueprints, skills)
    print(
        f"{len(officers)} officers, {sum(map(len, technologies.values()))} technologies, "
        f"{len(blueprints)} blueprints, {len(skills)} energy tower skills, "
        f"{len(commander_skills)} commander skills, {len(equipment)} equipment"
    )


if __name__ == "__main__":
    main()
