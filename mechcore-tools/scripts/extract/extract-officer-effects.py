#!/usr/bin/env python3
"""Extract what an officer does to a fight (`officer_effects.json`).

    python3 scripts/extract/extract-officer-effects.py [--build BUILD]

`officers.json` carries what an officer does to a ledger: a discount, an
income, a squad it hands out. This carries the other half, the corrections it
writes onto a unit's numbers, from `ConfigDataContainer.officerDatas` as
`scripts/build_data.py` reads it. The fields are the ones `GameRiver.OfficerData`
answers `ICommonMechDataChangeDataSource` with, the interface `OfficerData`,
`TechnologyData`, `EquipmentData` and `EnergyTowerSkillData` all implement,
which is why one shape serves all four. Only the officers a standard 1v1 side
can hold are written (`extract_prices.standard_officers`).

Every percentage an officer's own English description states ("by 17%") has to
be one of the rates the table holds for it; a misparse would have to agree with
the game's text to pass.
"""

import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import ONE  # noqa: E402
import catalog_metadata  # noqa: E402
from extract_prices import standard_officers  # noqa: E402

OUT = catalog_metadata.extract_dir()
OUTPUT = OUT / "officer_effects.json"
UNIT_TECHS = OUT / "unit_techs.json"

# A rate is an `FPoint`, which the export writes as its Q32.32 raw integer. A
# value is a plain `int` in the runtime getter, and the export writes it as one.
RATES = (
    ("damage_rate", "damageChangeRate"),
    ("damage_rate_by_kill_count", "damageChangeRateByKillCount"),
    ("life_rate", "lifeChangeRate"),
    ("life_rate_by_kill_count", "lifeChangeRateByKillCount"),
    ("attack_interval_rate", "attackIntervalChangeRate"),
    ("attack_range_rate", "attackRangeChangeRate"),
    ("projectile_life_rate", "projectileLifeChangeRate"),
    ("tower_life_rate", "towerLifeChangeRate"),
    ("energy_shield_rate", "energyShieldChangeRate"),
    ("land_mine_rate", "landMineChangeRate"),
    ("super_deployment_time_rate", "superDeploymentTimeChangeRate"),
    # An int percentage on 1.11 builds, an FPoint rate from 2.0 on.
    ("exp_rate", "expChangeRate"),
)
# These are FPoint too, but they correct a number in its own units rather than
# by a proportion: ten metres of range, two fifths of a second of interval.
VALUES = (
    ("attack_range_value", "attackRangeChangeValue"),
    ("min_attack_range_value", "minAttackRangeChangeValue"),
    ("attack_interval_value", "attackIntervalChangeValue"),
    ("splash_range_value", "splashRangeChangeValue"),
    ("projectile_speed_value", "projectileSpeedChangeValue"),
)
# Plain integers, by the runtime getter's own return type.
INTEGERS = (
    ("speed_value", "speedChangeValue"),
    ("extra_life", "extraLife"),
)


def unit_names() -> dict[int, str]:
    """Unit IDs to the type names a document writes, from the staged unit_techs.json."""
    return {
        row["unit_id"]: row["type"]
        for row in catalog_metadata.load_staging(UNIT_TECHS)["units"]
    }


def raw(value) -> int:
    """An FPoint's raw integer, or a plain integer as it stands."""
    if isinstance(value, dict):
        return int(value.get("m_rawValue") or 0)
    return int(value or 0)


def crosscheck(entries: list[dict], officers: list[dict]) -> tuple[int, list[str]]:
    """Every percentage an officer's description states has to be in the table."""
    rows = {entry["id"]: entry for entry in entries}
    checked, disagreed = 0, []
    for row in officers:
        text = build_data.description("OfficerData", row)
        said = {abs(int(value)) for value in re.findall(r"by (\d+)%", text)}
        if row["id"] not in rows or not said:
            continue
        held = {
            round(abs(value) / ONE * 100)
            for name, value in rows[row["id"]].items()
            if "rate" in name
        }
        checked += 1
        if not said <= held:
            disagreed.append(f"officer {row['id']} reads {sorted(said)}% and the table holds {sorted(held)}")
    return checked, disagreed


def main() -> int:
    build_data.arguments(__doc__)
    structure = build_data.container()
    standard = standard_officers(structure)
    officers = [row for row in structure["officerDatas"] if row["id"] in standard]
    names = unit_names()

    entries = []
    for row in sorted(officers, key=lambda row: row["id"]):
        held = []
        for field_spec in (RATES, VALUES, INTEGERS):
            for name, field in field_spec:
                value = raw(row.get(field))
                if value:
                    held.append((name, value))
        if not held:
            continue
        entry = {"id": row["id"]}
        if row.get("name"):
            entry["name"] = row["name"]
        entry["mech_type"] = (row.get("mechType") or [0])[0]
        units = [names.get(unit, str(unit)) for unit in row.get("unitID") or []]
        if units:
            entry["units"] = units
        for name, value in held:
            entry[name] = value
        entries.append(entry)

    checked, disagreed = crosscheck(entries, officers)
    for problem in disagreed:
        print(f"error: {problem}", file=sys.stderr)
    if disagreed:
        return 1
    catalog_metadata.write_staging(OUTPUT, {
        "schema": "mechcore.officer_effects",
        "officers": entries,
    })
    print(
        f"{len(entries)} officers with a combat effect -> {OUTPUT}"
        f"; {checked} of them agree with the percentages their descriptions state"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
