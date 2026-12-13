#!/usr/bin/env python3
"""Extract what an Energy Tower skill writes onto a unit (`energy_tower_skill_effects.json`).

    python3 scripts/extract/extract-energy-tower-skill-effects.py [--build BUILD] [--check]

The rows are `energyTowerSkillDatas` of the config container, as
`scripts/build_data.py` reads it. A skill reaches a fight only when
`EnergyTowerSkill.IsCommonEffect` holds, which reads two fields and no other:
its speed value and its attack range value. So a skill is written only when
one of them is set, with its targeting and those two fields; what it does to a
ledger is in `economy.json`. Q32.32 values are written as raw integers.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import raw  # noqa: E402
import catalog_metadata  # noqa: E402


def extract():
    rows = []
    for row in sorted(build_data.container()["energyTowerSkillDatas"], key=lambda row: row["id"]):
        speed = row.get("speedChangeValue", 0)
        attack_range = raw(row.get("attackRangeChangeValue", 0))
        if not speed and not attack_range:
            continue
        rows.append({
            "id": row["id"],
            "name": row.get("name"),
            "mech_type": row["mechType"],
            "units": row.get("unitID") or [],
            "attack_range_value": attack_range,
            "speed_value": speed,
        })
    return rows


def render(rows):
    skills = []
    for d in rows:
        item = {"id": d["id"]}
        if d.get("name"):
            item["name"] = d["name"]
        item["mech_type"] = d["mech_type"]
        if d["units"]:
            item["units"] = d["units"]
        if d["attack_range_value"]:
            item["attack_range_value"] = d["attack_range_value"]
        if d["speed_value"]:
            item["speed_value"] = d["speed_value"]
        skills.append(item)
    return catalog_metadata.dump_staging({
        "schema": "mechcore.energy_tower_skill_effects",
        "skills": skills,
    })


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    output = catalog_metadata.extract_dir() / "energy_tower_skill_effects.json"
    rows = extract()
    written = render(rows)
    if arguments.check:
        if not output.exists() or output.read_text() != written:
            sys.exit(f"{output} differs from the build's export")
        print(f"{len(rows)} energy tower skills agree byte for byte")
    else:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(written)
        print(f"{len(rows)} energy tower skills -> {output}")


if __name__ == "__main__":
    main()
