#!/usr/bin/env python3
"""Extract what an EquipmentData row writes onto a unit into `config/equipment_effects.yaml`.

    python3 scripts/extract/extract-equipment-effects.py [--build BUILD] [--check]

The rows are every list of `EquipmentGroupData` in `level0`, as
`scripts/build_data.py` reads them, each with the list it comes from as its
`kind`. Every class is an `EquipmentData`, and `Equipment.AddData` writes its
plain `ICommonMechDataChangeDataSource` correction whatever the class, so
every row carries those fields; what a subclass does beyond them (a buff,
lifesteal, a shield and the rest) is its kind's mechanism. Only equipment
the standard 1v1 pool can deal or a standard officer can grant is included.
Test rows are left out. Q32.32 values are written as
raw integers; only the comment beside one reads it as a decimal.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_data  # noqa: E402
import catalog_metadata  # noqa: E402
from buff_rows import buff_lines  # noqa: E402
from extract_prices import standard_equipment  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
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


def production_lines(row):
    lines = ["    production:"]
    for name, field in PRODUCTION:
        lines.append(f"      {name}: {row[field]}")
    duration = raw(row["createDuration"])
    lines.append(f"      create_duration: {duration}{reading(duration)}")
    rate = raw(row["unitLifeChangerate"])
    lines.append(f"      unit_life_rate: {rate}{reading(rate) if rate else ''}")
    offsets = ", ".join(f"{{x: {raw(p['x'])}, z: {raw(p['y'])}}}" for p in row["positions"])
    lines.append(f"      positions: [{offsets}]")
    return lines


def raw(value):
    return value["m_rawValue"] if isinstance(value, dict) else value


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
         "projectile_life_rate")
VALUES = ("attack_range_value", "min_attack_range_value", "attack_interval_value",
          "splash_range_value", "projectile_speed_value")
INTEGERS = ("speed_value", "grade_upper_limit")
# An int percentage on 1.11 builds, an FPoint rate from 2.0 on.
RATES += ("exp_rate",)
# Which skills and for how long, written only when set.
FLAGS = ("main_skill_effect", "extra_skill_effect", "permanent_effect", "important_unit")


def reading(value):
    text = f"{value / (1 << 32):+.4f}".rstrip("0").rstrip(".")
    return f"  # {text}"


def render_entry(d, buffs, groups, indent="    ", include_name=True):
    lines = []
    if include_name:
        lines += build_data.name_lines(d, indent)
    lines.append(f"{indent}kind: {d['kind']}")
    lines.append(f"{indent}mech_type: [{', '.join(map(str, d['mech_type']))}]")
    if d["units"]:
        lines.append(f"{indent}units: [{', '.join(map(str, d['units']))}]")
    for flag in FLAGS:
        if d[flag]:
            lines.append(f"{indent}{flag}: true")
    for flag in OPTIONAL_FLAGS:
        if d.get(flag):
            lines.append(f"{indent}{flag}: true")
    if d["round_duration"]:
        lines.append(f"{indent}round_duration: {d['round_duration']}")
    for field in RATES + VALUES:
        if d[field]:
            lines.append(f"{indent}{field}: {d[field]}{reading(d[field])}")
    for field in INTEGERS:
        if d[field]:
            lines.append(f"{indent}{field}: {d[field]}")
    if "buff_row" in d:
        lines += buff_lines(d["buff_row"], buffs, indent=indent)
    if "production" in d:
        prod = production_lines(d["production"])
        if indent != "    ":
            extra = indent[4:]
            prod = [extra + line for line in prod]
        lines += prod
    if "buff_group" in d:
        group = groups[d["buff_group"]]
        lines.append(
            f"{indent}ignored_buffs: [{', '.join(map(str, group['buffs']))}]"
            + (f"  # {group['name']}" if group.get("name") else "")
        )
    if d.get("ignores_buff_effect"):
        lines.append(f"{indent}ignores_buff_effect: true")
        lines.append(f"{indent}ignored_buff_effect: {d['ignored_buff_effect']}")
    if d.get("ignore_controller_beam"):
        lines.append(f"{indent}ignore_controller_beam: true")
    if d.get("ignore_buff_duration"):
        dur = d["ignore_buff_duration"]
        lines.append(f"{indent}ignore_buff_duration: {dur}{reading(dur)}")
    for field in SUBCLASS_FIELDS:
        if field in d:
            comment = reading(d[field]) if d[field] and field not in SUBCLASS_INTEGERS else ""
            lines.append(f"{indent}{field}: {d[field]}{comment}")
    if d.get("composite_effects"):
        lines.append(f"{indent}composite_effects:")
        for sub in d["composite_effects"]:
            lines.append(f"{indent}  - id: {sub['id']}")
            lines += render_entry(sub, buffs, groups, indent=indent + "    ", include_name=False)
    return lines


def render(rows):
    buffs = {buff["id"]: buff for buff in build_data.container()["buffDatas"]}
    groups = {group["id"]: group for group in build_data.container()["buffGroups"]}
    lines = [
        "schema: mechcore.equipment_effects",
        "",
        "# What an EquipmentData row writes onto the unit that wears it, read out",
        "# of EquipmentGroupData by scripts/extract/extract-equipment-effects.py.",
        "# docs/rules/equipment_effects.md states what each field means. A field",
        "# is written only when it is set; what an equipment costs is",
        "# config/reinforce_items.yaml's, and its other pool fields are not here.",
        "#",
        "# A row's `kind` is the list of EquipmentGroupData it comes from:",
        "# `equipmentDatas` for an item that does nothing but correct its unit's",
        "# numbers, and a subclass's list for one that does something more.",
        "# Every class writes the corrections below, whatever else it does, and",
        "# a subclass's row also carries what it answers its own interface with:",
        "# a buff item what triggers it (`buff_trigger`, a BuffTechListener: 1",
        "# is the fight's start), whom it reaches (`buff_targets`, TargetTypes:",
        "# 1 is the unit itself), how likely, and the buffDatas row it adds;",
        "# an anti-interference item the `ignored_buffs` of its buff group;",
        "# a production line the `production` it runs: the unit it makes,",
        "# `max_batch` batches of `create_count_per_time` every `create_duration`",
        "# seconds while fewer than `max_alive` live, each at its `positions`",
        "# offset from its wearer, in FPoint raw metres;",
        "# a shield item its `shield_life_rate`, its shield's share of its",
        "# unit's maximum life; a barrier item the `barrier_radius`, in whole",
        "# metres, and `barrier_energy` of the battlefield shield it carries;",
        "# a lifesteal item its `lifesteal_multiplier`, the share of a hit's",
        "# damage its unit takes back as life, and a repair item the seconds",
        "# hurt before it repairs, the seconds between two repairs and the",
        "# share of maximum life each restores, and a splash item the",
        "# `splash_range` it adds to its unit's main skill.",
        "#",
        "# A rate is an FPoint Q32.32 raw integer: 3221225472 is +0.75. A value is",
        "# an FPoint in the number's own units: 85899345920 is +20 of range.",
        "",
        "equipment:",
    ]
    for d in rows:
        lines.append(f"  - id: {d['id']}")
        lines += render_entry(d, buffs, groups)
    return "\n".join(lines) + "\n"


def main():
    arguments = build_data.arguments(__doc__, lambda parser: parser.add_argument("--check", action="store_true"))
    output = catalog_metadata.extract_dir() / "equipment_effects.yaml"
    rows = extract()
    written = render(rows)
    if arguments.check:
        if not output.exists() or output.read_text() != written:
            sys.exit(f"{output} differs from the build's export")
        print(f"{len(rows)} EquipmentData rows agree byte for byte")
    else:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(written)
        print(f"{len(rows)} EquipmentData rows -> {output}")


if __name__ == "__main__":
    main()
