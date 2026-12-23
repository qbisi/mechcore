#!/usr/bin/env python3
"""Extract what an EquipmentData row writes onto a unit (`equipment_effects.json`).

    python3 scripts/extract/extract-equipment-effects.py [--build BUILD] [--check]

The rows are every list of `EquipmentGroupData` in `level0`, as
`scripts/build_data.py` reads them, each with the list it comes from as its
`kind`. Every class is an `EquipmentData`, and `Equipment.AddData` writes its
plain `ICommonMechDataChangeDataSource` correction whatever the class, so
every row carries those fields; what a subclass does beyond them (a buff,
lifesteal, a shield and the rest) is its kind's mechanism. Only equipment
the standard 1v1 pool can deal or a standard officer can grant is included.
Test rows are left out. Q32.32 values are written as raw integers.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import raw  # noqa: E402
import catalog_metadata  # noqa: E402
from buff_rows import buff_fields  # noqa: E402
from extract_prices import standard_equipment  # noqa: E402

# The build's field for each column this table writes.
FIELDS = {
    "life_rate": "lifeChangeRate", "damage_rate": "damageChangeRate",
    "speed_value": "speedChangeValue", "min_attack_range_value": "minAttackRangeChangeValue",
    "attack_range_value": "attackRangeChangeValue", "attack_range_rate": "attackRangeChangeRate",
    "attack_interval_value": "attackIntervalChangeValue", "attack_interval_rate": "attackIntervalChangeRate",
    "splash_range_value": "splashRangeChangeValue", "projectile_speed_value": "projectileSpeedChangeValue",
    "projectile_life_rate": "projectileLifeChangeRate", "important_unit": "importantUnit",
    "mech_type": "mechType", "units": "unitID", "exp_rate": "expChangeRate",
    "grade_upper_limit": "changeGradeUpperLimit", "round_duration": "roundDuration",
    "main_skill_effect": "mainSkillEffect", "extra_skill_effect": "extraSkillEffect",
    "permanent_effect": "permanentEffect",
}
LIST_FIELDS = {"mech_type", "units"}
# Optional flags on EquipmentData / subclasses written only when true.
OPTIONAL_FLAGS = {
    "inverse_air_attack": "isInverseAirAttack",
    "keep_air_attack": "isKeepAirAttack",
}
# What a subclass's row answers its own interface with, by the build's field
# and the list of `EquipmentGroupData` whose rows carry it.
SUBCLASS_FIELDS = {
    "lifesteal_multiplier": ("lifestealMultiplier", "lifestealEquipmentDatas"),
    "start_time": ("startTime", "autoRecoveryEquipmentDatas"),
    "recovery_duration": ("recoveryDuration", "autoRecoveryEquipmentDatas"),
    "recovery_life_rate": ("recoveryLifeRate", "autoRecoveryEquipmentDatas"),
    "splash_range": ("range", "splashEquipmentDatas"),
    "shield_life_rate": ("lifeRate", "energyShieldEquipmentDatas"),
    "barrier_radius": ("radius", "advancedEnergyShieldEquipmentDatas"),
    "barrier_energy": ("shieldValue", "advancedEnergyShieldEquipmentDatas"),
    "barrier_recover_time": ("recoverTime", "advancedEnergyShieldIntensifyEquipmentDatas"),
    "barrier_energy_change": ("energyChangeValue", "advancedEnergyShieldIntensifyEquipmentDatas"),
    "barrier_radius_change": ("radiusChangeValue", "advancedEnergyShieldIntensifyEquipmentDatas"),
    "barrier_energy_per_second": ("energyChangePerSecond", "advancedEnergyShieldIntensifyEquipmentDatas"),
    "in_shield_attack_range_value": ("inShieldAattackRangeChangeValue", "advancedEnergyShieldIntensifyEquipmentDatas"),
    "air_attack_range_value": ("airAttackRangeChangeValue", "airAttackEquipmentDatas"),
    "ground_attack_range_value": ("groundAttackRangeChangeValue", "airAttackEquipmentDatas"),
}
# The subclass fields that are plain integers rather than FPoint raw values.
SUBCLASS_INTEGERS = {
    "barrier_radius", "barrier_energy", "barrier_recover_time",
    "barrier_energy_change", "barrier_radius_change", "barrier_energy_per_second",
    "in_shield_attack_range_value",
}
# Subclass fields omitted when zero (keeping pre-2.1 and sparse rows concise).
SUBCLASS_OMIT_ZERO = {
    "barrier_recover_time", "barrier_energy_change", "barrier_radius_change",
    "barrier_energy_per_second", "in_shield_attack_range_value",
    "air_attack_range_value", "ground_attack_range_value",
}


# A production line's SupportUnitEquipmentData: what it makes, how many and
# how often, where around its wearer, and how its makes are corrected.
PRODUCTION = (
    ("support_unit_id", "supportUnitID"), ("unit_level", "unitLevel"),
    ("max_batch", "maxBatch"), ("max_alive", "maxCount"),
    ("create_count_per_time", "createCountPerTime"), ("start_time", "startTime"),
    ("appear_type", "appearType"), ("max_create_count", "maxCreateCount"),
)


def production_data(row):
    out = {name: row[field] for name, field in PRODUCTION}
    out["create_duration"] = raw(row["createDuration"])
    out["unit_life_rate"] = raw(row["unitLifeChangerate"])
    out["positions"] = [{"x": raw(p["x"]), "z": raw(p["y"])} for p in row["positions"]]
    return out


def scalar(value):
    """Unwrap a scalar or 0/1-element rank list into a single raw value."""
    if isinstance(value, list):
        if not value:
            return 0
        if len(value) != 1:
            raise SystemExit(f"expected scalar or single-element list, got {value!r}")
        return raw(value[0])
    return raw(value)


def extract_row(kind, row, all_by_id):
    entry = {"id": row["id"], "name": row.get("name"), "kind": kind}
    for column, field in FIELDS.items():
        value = row[field]
        entry[column] = value if column in LIST_FIELDS else scalar(value)
    for column, field in OPTIONAL_FLAGS.items():
        if row.get(field):
            entry[column] = True
    if row.get("equipmentActiveCondition"):
        entry["active_condition"] = row["equipmentActiveCondition"]
        entry["active_condition_param"] = [raw(v) for v in (row.get("equipmentActiveConditionParam") or [])]
    if row.get("relatedTDOfficerID"):
        entry["related_td_officer_id"] = row["relatedTDOfficerID"]
    for column, (field, owner) in SUBCLASS_FIELDS.items():
        if kind == owner:
            value = scalar(row.get(field, 0))
            if value or column not in SUBCLASS_OMIT_ZERO:
                entry[column] = value
    if kind == "buffEquipmentDatas":
        entry["buff_row"] = row
    if kind == "ignoreBuffEquipmentDatas":
        if row.get("useIgnoredBuffsGroup", True) and row.get("buffGroup"):
            entry["buff_group"] = row["buffGroup"]
        if row.get("useIgnoredBuffEffectType"):
            entry["ignores_buff_effect"] = True
            entry["ignored_buff_effect"] = row.get("buffEffectType", 0)
        if row.get("ignoreControllerBeam"):
            entry["ignore_controller_beam"] = True
        duration = scalar(row.get("duration", 0))
        if duration:
            entry["ignore_buff_duration"] = duration
    if kind == "supportUnitEquipmentDatas":
        entry["production"] = row
    if kind == "compositeEquipmentDatas":
        sub_entries = []
        for sub_id in row.get("compositeEquipmentDataIDs") or []:
            if sub_id not in all_by_id:
                raise SystemExit(f"composite equipment {row['id']} references missing sub-equipment {sub_id}")
            sub_kind, sub_row = all_by_id[sub_id]
            sub_entries.append(extract_row(sub_kind, sub_row, all_by_id))
        entry["composite_effects"] = sub_entries
    return entry


def extract():
    group = build_data.level0("EquipmentGroupData")
    all_by_id = {}
    for kind, entries in group.items():
        if not isinstance(entries, list):
            continue
        for row in entries:
            if isinstance(row, dict) and "id" in row:
                all_by_id[row["id"]] = (kind, row)
    rows = []
    obtainable = standard_equipment(build_data.container())
    for kind, entries in group.items():
        if not isinstance(entries, list):
            continue
        for row in entries:
            if row["isTestData"] or row["id"] not in obtainable:
                continue
            rows.append(extract_row(kind, row, all_by_id))
    return sorted(rows, key=lambda row: row["id"])


# What a row writes onto a unit, in the order an officer's table writes it.
# A rate and an FPoint value are Q32.32 raw integers, and a comment reads each
# one; speed and the two unit-effect integers are plain.
RATES = ("life_rate", "damage_rate", "attack_range_rate", "attack_interval_rate",
         "projectile_life_rate", "exp_rate")
VALUES = ("attack_range_value", "min_attack_range_value", "attack_interval_value",
          "splash_range_value", "projectile_speed_value")
INTEGERS = ("speed_value", "grade_upper_limit")
# Which skills and for how long, written only when set.
FLAGS = ("main_skill_effect", "extra_skill_effect", "permanent_effect", "important_unit")


def related_officer_data(td):
    """A `TDOfficerData` triggered while an equipment is worn (`relatedTDOfficerID`)."""
    unread = [
        field for field in (
            "lifeChangeRateByKillCount", "damageChangeRateByKillCount",
            "speedChangeValue", "minAttackRangeChangeValue",
            "attackRangeChangeValue", "attackRangeChangeRate",
            "attackIntervalChangeValue", "attackIntervalChangeRate",
            "splashRangeChangeValue", "projectileSpeedChangeValue",
            "expChangeRate", "upgradeSupplyChangeValue", "roundSupply",
            "conditionType", "conditionValues", "relateIds",
        )
        if raw(td.get(field)) not in (0, False, None, "", [], {})
    ]
    if unread:
        raise SystemExit(f"tdOfficerData {td['id']} sets unhandled fields: {unread}")
    out = {
        "id": td["id"],
        "effect_type": td["effectType"],
        "effect_values": list(td.get("effectValues") or []),
    }
    if raw(td.get("lifeChangeRate", 0)):
        out["life_rate"] = raw(td["lifeChangeRate"])
    if raw(td.get("damageChangeRate", 0)):
        out["damage_rate"] = raw(td["damageChangeRate"])
    return out


def entry_data(d, buffs, groups, td_officers, include_name=True):
    entry = {"id": d["id"]}
    if include_name and d.get("name"):
        entry["name"] = d["name"]
    entry["kind"] = d["kind"]
    entry["mech_type"] = d["mech_type"]
    if d["units"]:
        entry["units"] = d["units"]
    for flag in FLAGS:
        if d[flag]:
            entry[flag] = True
    for flag in OPTIONAL_FLAGS:
        if d.get(flag):
            entry[flag] = True
    if d.get("active_condition"):
        entry["active_condition"] = d["active_condition"]
        if d.get("active_condition_param"):
            entry["active_condition_param"] = d["active_condition_param"]
    if d.get("related_td_officer_id"):
        td_id = d["related_td_officer_id"]
        if td_id not in td_officers:
            raise SystemExit(f"equipment {d['id']} references missing tdOfficerData {td_id}")
        entry["related_officer"] = related_officer_data(td_officers[td_id])
    if d["round_duration"]:
        entry["round_duration"] = d["round_duration"]
    for field in RATES + VALUES + INTEGERS:
        if d[field]:
            entry[field] = d[field]
    if "buff_row" in d:
        entry.update(buff_fields(d["buff_row"], buffs))
    if "production" in d:
        entry["production"] = production_data(d["production"])
    if "buff_group" in d:
        entry["ignored_buffs"] = groups[d["buff_group"]]["buffs"]
    if d.get("ignores_buff_effect"):
        entry["ignores_buff_effect"] = True
        entry["ignored_buff_effect"] = d["ignored_buff_effect"]
    if d.get("ignore_controller_beam"):
        entry["ignore_controller_beam"] = True
    if d.get("ignore_buff_duration"):
        entry["ignore_buff_duration"] = d["ignore_buff_duration"]
    for field in SUBCLASS_FIELDS:
        if field in d:
            entry[field] = d[field]
    if d.get("composite_effects"):
        entry["composite_effects"] = [
            entry_data(sub, buffs, groups, td_officers, include_name=False)
            for sub in d["composite_effects"]
        ]
    return entry


def render(rows):
    container = build_data.container()
    buffs = {buff["id"]: buff for buff in container["buffDatas"]}
    groups = {group["id"]: group for group in container["buffGroups"]}
    td_officers = {td["id"]: td for td in container.get("tdOfficerDatas") or []}
    return catalog_metadata.dump_staging({
        "schema": "mechcore.equipment_effects",
        "equipment": [entry_data(d, buffs, groups, td_officers) for d in rows],
    })


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    output = catalog_metadata.extract_dir() / "equipment_effects.json"
    rows = extract()
    written = render(rows)
    if arguments.check:
        if not output.exists() or output.read_text(encoding="utf-8") != written:
            sys.exit(f"{output} differs from the build's export")
        print(f"{len(rows)} EquipmentData rows agree byte for byte")
    else:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(written, encoding="utf-8")
        print(f"{len(rows)} EquipmentData rows -> {output}")


if __name__ == "__main__":
    main()
